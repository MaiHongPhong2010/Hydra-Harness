//! Replayable Shell and job views for history entries and live event envelopes.

use serde_json::{json, Value};

fn arguments(event: &Value) -> Option<(&str, Value)> {
    if event["type"] != "tool/call" {
        return None;
    }
    let name = event["data"]["name"].as_str()?;
    let arguments = serde_json::from_str::<Value>(event["data"]["arguments"].as_str()?).ok()?;
    arguments.as_object()?;
    Some((name, arguments))
}

/// Derive the pending view from a top-level logged call's name and arguments.
pub fn call(event: &Value) -> Option<Value> {
    let (name, args) = arguments(event)?;
    let view = match name {
        "bash" | "pwsh" => {
            let command = args["command"].as_str()?;
            if args["run_in_background"] == true {
                json!({"card":"generic","title":command,"kind":"execute","rawInput":command,
                    "content":[{"type":"text","text":args["description"].as_str()?}]})
            } else {
                let mut view = json!({"card":"terminal","title":command});
                for (source, target) in [("description", "description"), ("workdir", "cwd")] {
                    if let Some(value) = args[source].as_str() {
                        view[target] = json!(value);
                    }
                }
                view
            }
        }
        "job_list" => json!({"card":"generic","title":"List background jobs","kind":"read"}),
        "job_output" | "job_kill" => {
            let id = args["job_id"].as_str()?;
            let (verb, kind) = if name == "job_output" {
                ("Read output from", "read")
            } else {
                ("Kill", "execute")
            };
            json!({"card":"generic","title":format!("{verb} background job {id}"),"kind":kind,"rawInput":id})
        }
        _ => return None,
    };
    Some(json!({"for":"call","view":view}))
}

/// Derive a result view only when its top-level logged call is available and paired.
/// Presentation stays on the delivery envelope; the event and model-facing text remain unchanged.
pub fn result(event: &Value, paired_call: &Value) -> Option<Value> {
    if event["type"] != "tool/result" {
        return None;
    }
    let (name, args) = arguments(paired_call)?;
    let id = paired_call["data"]["callId"].as_str()?;
    if id.is_empty() || event["data"]["message"]["source"]["callId"].as_str()? != id {
        return None;
    }
    let results = event["data"]["message"]["content"].as_array()?;
    if results.len() != 1 {
        return None;
    }
    let output = &results[0];
    if output["type"] != "tool-result" || output["toolCallId"].as_str()? != id {
        return None;
    }
    let view = match name {
        "job_list" | "job_output" | "job_kill" => return None,
        "bash" | "pwsh" => {
            let blocks = output["content"].as_array()?;
            if blocks.len() != 1 || blocks[0]["type"] != "text" {
                return None;
            }
            let text = blocks[0]["text"].as_str()?;
            if args["run_in_background"] == true || output["isError"] == true {
                json!({"card":"generic","content":[{"type":"text",
                    "text":format!("```console\n{}\n```", text.trim_end_matches('\n'))}]})
            } else {
                terminal_result(text)
            }
        }
        _ => return None,
    };
    Some(json!({"for":"result","view":view}))
}

fn terminal_result(text: &str) -> Value {
    if let Some((body, last)) = text.rsplit_once('\n') {
        if let Some(signal) = last
            .strip_prefix("[killed by signal: ")
            .and_then(|value| value.strip_suffix(']'))
            .filter(|value| !value.is_empty() && !value.contains([']', '\n']))
        {
            return json!({"card":"terminal","output":body,"signal":signal});
        }
        if let Some(code) = last
            .strip_prefix("[exit code: ")
            .and_then(|value| value.strip_suffix(']'))
            .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        {
            let number = code.parse::<u64>().map(Value::from).unwrap_or_else(|_| {
                // The JavaScript presenter converts an oversized numeric marker through Number.
                json!(code.parse::<f64>().unwrap_or(f64::INFINITY))
            });
            return json!({"card":"terminal","output":body,"exitCode":number});
        }
    }
    json!({"card":"terminal","output":text,"exitCode":0})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invocation(name: &str, args: Value) -> Value {
        json!({"type":"tool/call","data":{"callId":"call-1","name":name,"arguments":args.to_string()}})
    }

    fn completed(text: &str, error: bool) -> Value {
        json!({"type":"tool/result","data":{"message":{"source":{"kind":"tool","callId":"call-1"},
            "content":[{"type":"tool-result","toolCallId":"call-1","isError":error,
                "content":[{"type":"text","text":text}]}]}}})
    }

    #[test]
    fn foreground_calls_declare_terminal_command_description_and_optional_directory() {
        for name in ["pwsh", "bash"] {
            let event = invocation(
                name,
                json!({"command":"echo hello","description":"Print a greeting","workdir":"src"}),
            );
            assert_eq!(
                call(&event),
                Some(json!({"for":"call","view":{"card":"terminal",
                "title":"echo hello","description":"Print a greeting","cwd":"src"}}))
            );
            let event = invocation(
                name,
                json!({"command":"echo hello","description":"Print a greeting"}),
            );
            assert!(call(&event).unwrap()["view"].get("cwd").is_none());
        }
    }

    #[test]
    fn background_shell_and_job_controls_declare_generic_intent() {
        let event = invocation(
            "pwsh",
            json!({"command":"Start-Sleep 2","description":"Wait briefly","run_in_background":true}),
        );
        assert_eq!(
            call(&event),
            Some(json!({"for":"call","view":{"card":"generic",
            "title":"Start-Sleep 2","kind":"execute","rawInput":"Start-Sleep 2",
            "content":[{"type":"text","text":"Wait briefly"}]}}))
        );
        for (name, title, kind) in [
            (
                "job_output",
                "Read output from background job job-1",
                "read",
            ),
            ("job_kill", "Kill background job job-1", "execute"),
        ] {
            let event = invocation(name, json!({"job_id":"job-1"}));
            assert_eq!(
                call(&event),
                Some(json!({"for":"call","view":{"card":"generic",
                "title":title,"kind":kind,"rawInput":"job-1"}}))
            );
            assert!(result(&completed("job status", false), &event).is_none());
        }
        let event = invocation("job_list", json!({}));
        assert_eq!(
            call(&event),
            Some(
                json!({"for":"call","view":{"card":"generic","title":"List background jobs","kind":"read"}})
            )
        );
        assert!(result(&completed("job status", false), &event).is_none());
    }

    #[test]
    fn foreground_results_split_only_canonical_final_exit_markers() {
        let event = invocation(
            "pwsh",
            json!({"command":"echo hello","description":"Print"}),
        );
        for (text, expected) in [
            (
                "hello\n",
                json!({"card":"terminal","output":"hello\n","exitCode":0}),
            ),
            (
                "hello\n[exit code: 7]",
                json!({"card":"terminal","output":"hello","exitCode":7}),
            ),
            (
                "hello\n[exit code: 007]",
                json!({"card":"terminal","output":"hello","exitCode":7}),
            ),
            (
                "hello\n[timed out after 50ms]\n[killed by signal: SIGTERM]",
                json!({"card":"terminal","output":"hello\n[timed out after 50ms]","signal":"SIGTERM"}),
            ),
            (
                "[exit code: 7]",
                json!({"card":"terminal","output":"[exit code: 7]","exitCode":0}),
            ),
            (
                "hello\n[exit code: -1]",
                json!({"card":"terminal","output":"hello\n[exit code: -1]","exitCode":0}),
            ),
            (
                "hello\n[exit code: 7]\n",
                json!({"card":"terminal","output":"hello\n[exit code: 7]\n","exitCode":0}),
            ),
        ] {
            assert_eq!(
                result(&completed(text, false), &event),
                Some(json!({"for":"result","view":expected}))
            );
        }
    }

    #[test]
    fn errors_and_background_acknowledgements_have_no_terminal_exit_status() {
        for (background, error) in [(false, true), (true, false)] {
            let event = invocation(
                "bash",
                json!({"command":"echo hello","description":"Print","run_in_background":background}),
            );
            assert_eq!(
                result(&completed("message\n\n", error), &event),
                Some(json!({"for":"result",
                "view":{"card":"generic","content":[{"type":"text","text":"```console\nmessage\n```"}]}}))
            );
        }
    }

    #[test]
    fn malformed_arguments_missing_pairs_and_nested_dispatches_have_no_view() {
        for args in [Value::Null, json!([]), json!("bad")] {
            assert!(call(&invocation("pwsh", args)).is_none());
        }
        assert!(call(&invocation("unrelated_tool", json!({}))).is_none());
        assert!(call(&invocation("job_output", json!({}))).is_none());
        let event = invocation(
            "pwsh",
            json!({"command":"echo hello","description":"Print"}),
        );
        let mut malformed = event.clone();
        malformed["data"]["arguments"] = json!("{");
        assert!(call(&malformed).is_none());
        assert!(result(&completed("hello", false), &Value::Null).is_none());
        let mut mismatched = event.clone();
        mismatched["data"]["callId"] = json!("another-call");
        assert!(result(&completed("hello", false), &mismatched).is_none());
        let mut nested = event.clone();
        nested["type"] = json!("tool/code-dispatch-start");
        assert!(call(&nested).is_none());
        assert!(result(&completed("hello", false), &nested).is_none());
        let mut mixed = completed("hello", false);
        mixed["data"]["message"]["content"][0]["content"] = json!([]);
        assert!(result(&mixed, &event).is_none());
        let mut wrong = completed("hello", false);
        wrong["data"]["message"]["content"][0]["toolCallId"] = json!("another-call");
        assert!(result(&wrong, &event).is_none());
    }
}
