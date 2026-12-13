//! Child-owned structured results and capture from authoritative tool outcomes.

use serde_json::{json, Value};
use std::{collections::HashMap, io};

pub(super) const NAME: &str = "structured_output";
pub(super) const INSTRUCTION: &str = "When you have your final answer, you MUST report it by calling the `structured_output` tool with arguments matching its parameter schema exactly. Do not finish with a plain text answer: only the tool call counts as your result.";
pub(super) const RECORDED: &str = "Structured output recorded.";

/// Require the shared enforced schema subset with an object root.
pub(super) fn validate_schema(value: &Value) -> io::Result<()> {
    super::inspection::supported_schema(value)?;
    if value["type"] != "object" || !lossless_numbers(value) {
        return Err(invalid(
            "Structured output requires a supported object JSON schema.",
        ));
    }
    Ok(())
}

/// Describe the child-local terminal tool with the caller's validated parameters.
pub(super) fn schema(parameters: &Value) -> Value {
    json!({"name":NAME,"description":"Report your final structured result. Call this exactly once, when your answer is complete; the arguments must match this tool's parameter schema exactly.","parameters":parameters})
}

/// Parse and validate the result before the tool can prepare a successful outcome.
pub(super) fn validate_args(parameters: &Value, arguments: &str) -> Result<Value, String> {
    validate_schema(parameters).map_err(|_| "Unsupported structured output schema.".to_owned())?;
    let value: Value = serde_json::from_str(arguments)
        .map_err(|_| "Structured output arguments must be a JSON object.".to_owned())?;
    if !lossless_numbers(&value) || !matches_schema(parameters, &value) {
        return Err("Structured output arguments do not match the declared schema.".to_owned());
    }
    Ok(value)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn lossless_numbers(value: &Value) -> bool {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::Array(items) => pending.extend(items),
            Value::Object(fields) => pending.extend(fields.values()),
            Value::Number(number) => {
                let Some(number) = number.as_f64() else {
                    return false;
                };
                if !number.is_finite() || number == 0.0 && number.is_sign_negative() {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

fn equal_scalar(left: &Value, right: &Value) -> bool {
    left == right || left.is_number() && right.is_number() && left.as_f64() == right.as_f64()
}

enum Check<'a> {
    Value(&'a Value, &'a Value),
    All(usize),
    ExactlyOne(usize),
}

/// Evaluate nested containers and exact-one unions without recursing on the Rust stack.
pub(super) fn matches_schema(schema: &Value, value: &Value) -> bool {
    let mut pending = vec![Check::Value(schema, value)];
    let mut results = Vec::new();
    while let Some(check) = pending.pop() {
        match check {
            Check::All(count) | Check::ExactlyOne(count) => {
                let start = results.len() - count;
                let matches = results.drain(start..).filter(|valid| *valid).count();
                results.push(match check {
                    Check::All(_) => matches == count,
                    Check::ExactlyOne(_) => matches == 1,
                    Check::Value(_, _) => unreachable!("aggregate check was selected"),
                });
            }
            Check::Value(schema, value) => {
                if let Some(branches) = schema["oneOf"].as_array() {
                    pending.push(Check::ExactlyOne(branches.len()));
                    pending.extend(branches.iter().map(|branch| Check::Value(branch, value)));
                    continue;
                }
                match schema["type"].as_str() {
                    None => results.push(true),
                    Some("object") => {
                        let Some(fields) = value.as_object() else {
                            results.push(false);
                            continue;
                        };
                        let properties = schema["properties"].as_object();
                        let missing = schema["required"].as_array().is_some_and(|required| {
                            required
                                .iter()
                                .any(|key| !fields.contains_key(key.as_str().unwrap()))
                        });
                        let extra = schema["additionalProperties"] == false
                            && fields.keys().any(|key| {
                                properties.is_none_or(|declared| !declared.contains_key(key))
                            });
                        if missing || extra {
                            results.push(false);
                            continue;
                        }
                        let children: Vec<_> = properties
                            .into_iter()
                            .flat_map(|properties| properties.iter())
                            .filter_map(|(key, schema)| {
                                fields.get(key).map(|value| Check::Value(schema, value))
                            })
                            .collect();
                        pending.push(Check::All(children.len()));
                        pending.extend(children);
                    }
                    Some("array") => {
                        let Some(items) = value.as_array() else {
                            results.push(false);
                            continue;
                        };
                        if let Some(schema) = schema.get("items") {
                            pending.push(Check::All(items.len()));
                            pending.extend(items.iter().map(|value| Check::Value(schema, value)));
                        } else {
                            results.push(true);
                        }
                    }
                    Some(kind) => {
                        let typed = match kind {
                            "string" => value.is_string(),
                            "number" => value.is_number(),
                            "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
                            "boolean" => value.is_boolean(),
                            "null" => value.is_null(),
                            _ => false,
                        };
                        let allowed = schema["enum"].as_array().is_none_or(|allowed| {
                            allowed
                                .iter()
                                .any(|candidate| equal_scalar(candidate, value))
                        });
                        let fixed = schema
                            .get("const")
                            .is_none_or(|candidate| equal_scalar(candidate, value));
                        let bounded = value.as_f64().is_none_or(|number| {
                            schema["minimum"]
                                .as_f64()
                                .is_none_or(|minimum| number >= minimum)
                                && schema["maximum"]
                                    .as_f64()
                                    .is_none_or(|maximum| number <= maximum)
                        });
                        results.push(typed && allowed && fixed && bounded);
                    }
                }
            }
        }
    }
    results == [true]
}

struct Call<'a> {
    id: &'a str,
    name: &'a str,
    arguments: &'a str,
}

struct Nested<'a> {
    root: u64,
    arguments: &'a Value,
}

/// Recover the first committed capture from a child's selected activation events.
/// Nested captures become authoritative only after the enclosing Code Mode call succeeds.
pub(super) fn captured(events: &[Value], parameters: &Value) -> io::Result<Option<Value>> {
    validate_schema(parameters)?;
    let mut calls = HashMap::new();
    let mut roots = HashMap::new();
    let mut nested = HashMap::new();
    let mut staged = HashMap::new();
    let mut captured = None;
    for event in events {
        let data = &event["data"];
        match event["type"].as_str() {
            Some("tool/call") => {
                let (Some(seq), Some(id), Some(name), Some(arguments)) = (
                    event["seq"].as_u64(),
                    data["callId"].as_str(),
                    data["name"].as_str(),
                    data["arguments"].as_str(),
                ) else {
                    continue;
                };
                calls.insert(
                    seq,
                    Call {
                        id,
                        name,
                        arguments,
                    },
                );
                roots.insert(id, seq);
            }
            Some("tool/code-dispatch-start") if data["name"] == NAME => {
                let (Some(id), Some(root)) =
                    (data["subCallId"].as_str(), data["rootCallId"].as_str())
                else {
                    continue;
                };
                if let Some(root) = roots
                    .get(root)
                    .filter(|seq| calls.get(*seq).is_some_and(|call| call.name == "run_code"))
                {
                    nested.insert(
                        id,
                        Nested {
                            root: *root,
                            arguments: &data["arguments"],
                        },
                    );
                }
            }
            Some("tool/code-dispatch") if data["name"] == NAME && data["isError"] == false => {
                let Some(start) = data["subCallId"].as_str().and_then(|id| nested.remove(id))
                else {
                    continue;
                };
                if calls
                    .get(&start.root)
                    .is_none_or(|root| data["rootCallId"] != root.id)
                {
                    return Err(invalid(
                        "Structured output dispatch changed its parent call.",
                    ));
                }
                if start.arguments != &data["arguments"] {
                    return Err(invalid(
                        "Structured output dispatch arguments changed after admission.",
                    ));
                }
                let value = validate_args(parameters, &start.arguments.to_string())
                    .map_err(|_| invalid("Invalid committed structured output."))?;
                if captured.is_some() || staged.insert(start.root, value).is_some() {
                    return Err(invalid("Structured output was captured more than once."));
                }
            }
            Some("tool/result") => {
                let Some(seq) = event["sourceEventSeqs"]
                    .as_array()
                    .filter(|seqs| seqs.len() == 1)
                    .and_then(|seqs| seqs[0].as_u64())
                else {
                    continue;
                };
                let Some(call) = calls.get(&seq) else {
                    continue;
                };
                let message = &data["message"];
                let block = &message["content"][0];
                let succeeded = block["isError"] == false
                    && block["type"] == "tool-result"
                    && block["toolCallId"] == call.id
                    && message["role"] == "user"
                    && message["source"]["kind"] == "tool"
                    && message["source"]["callId"] == call.id;
                let value = match call.name {
                    NAME if succeeded => Some(
                        validate_args(parameters, call.arguments)
                            .map_err(|_| invalid("Invalid committed structured output."))?,
                    ),
                    "run_code" => staged.remove(&seq).filter(|_| succeeded),
                    _ => None,
                };
                if let Some(value) = value {
                    if captured.replace(value).is_some() {
                        return Err(invalid("Structured output was captured more than once."));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(captured)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parameters() -> Value {
        json!({"type":"object","properties":{
            "answer":{"type":"integer","minimum":1,"maximum":5},
            "tags":{"type":"array","items":{"type":"string","enum":["one","two"]}},
            "choice":{"oneOf":[{"type":"number"},{"type":"string","const":"auto"}]}
        },"required":["answer"],"additionalProperties":false})
    }

    fn call(seq: u64, id: &str, name: &str, value: Value) -> Value {
        json!({"type":"tool/call","seq":seq,"data":{"callId":id,"name":name,"arguments":value.to_string()}})
    }

    fn result(seq: u64, source: u64, id: &str, error: bool) -> Value {
        json!({"type":"tool/result","seq":seq,"sourceEventSeqs":[source],"data":{"message":{"role":"user","source":{"kind":"tool","callId":id},"content":[{"type":"tool-result","toolCallId":id,"isError":error,"content":[{"type":"text","text":RECORDED}]}]}}})
    }

    #[test]
    fn validates_the_shared_schema_subset_and_nested_values() {
        let parameters = parameters();
        assert_eq!(
            validate_args(
                &parameters,
                r#"{"answer":3.0,"tags":["one"],"choice":"auto"}"#
            )
            .unwrap()["answer"],
            3.0
        );
        for value in [
            json!({}),
            json!({"answer":0}),
            json!({"answer":6}),
            json!({"answer":2.5}),
            json!({"answer":3,"tags":["three"]}),
            json!({"answer":3,"choice":true}),
            json!({"answer":3,"extra":true}),
        ] {
            assert!(
                validate_args(&parameters, &value.to_string()).is_err(),
                "{value}"
            );
        }
        assert!(validate_args(&parameters, r#"{"answer":-0.0}"#).is_err());
        let ambiguous = json!({"type":"object","properties":{"value":{"oneOf":[{"type":"number"},{"type":"integer"}]}}});
        assert!(validate_args(&ambiguous, r#"{"value":1}"#).is_err());
        assert!(validate_args(&ambiguous, r#"{"value":1.5}"#).is_ok());
        for value in [
            json!({"type":"array"}),
            json!({"description":"Any value"}),
            json!({"type":"object","oneOf":[{},{}]}),
            json!({"type":"object","patternProperties":{}}),
            json!({"type":"object","required":["missing"]}),
            json!({"type":"object","properties":{"value":{"type":"string","minimum":1}}}),
        ] {
            assert!(validate_schema(&value).is_err(), "{value}");
        }
        assert_eq!(schema(&parameters)["parameters"], parameters);
    }

    #[test]
    fn capture_requires_the_exact_successful_call_sequence() {
        let parameters = parameters();
        let mut events = vec![
            call(0, "reused", NAME, json!({"answer":1})),
            result(1, 0, "reused", true),
            call(2, "reused", NAME, json!({"answer":3})),
        ];
        assert_eq!(captured(&events, &parameters).unwrap(), None);
        events.push(result(3, 0, "reused", true));
        assert_eq!(captured(&events, &parameters).unwrap(), None);
        events.push(result(4, 2, "wrong", false));
        assert_eq!(captured(&events, &parameters).unwrap(), None);
        events.push(result(5, 2, "reused", false));
        assert_eq!(
            captured(&events, &parameters).unwrap(),
            Some(json!({"answer":3}))
        );
        events.push(result(6, 2, "reused", false));
        assert!(captured(&events, &parameters).is_err());
    }

    #[test]
    fn code_capture_waits_for_its_successful_outer_result() {
        let parameters = parameters();
        let mut events = vec![
            call(
                0,
                "program",
                "run_code",
                json!({"code":"return tools.structured_output({answer:2});"}),
            ),
            json!({"type":"tool/code-dispatch-start","seq":1,"data":{"rootCallId":"program","subCallId":"program:code:1","name":NAME,"arguments":{"answer":2}}}),
            json!({"type":"tool/code-dispatch","seq":2,"data":{"rootCallId":"program","subCallId":"program:code:1","name":NAME,"arguments":{"answer":2},"isError":false}}),
        ];
        assert_eq!(captured(&events, &parameters).unwrap(), None);
        events.push(result(3, 0, "program", true));
        assert_eq!(captured(&events, &parameters).unwrap(), None);
        events[3] = result(3, 0, "program", false);
        assert_eq!(
            captured(&events, &parameters).unwrap(),
            Some(json!({"answer":2}))
        );
        events[2]["data"]["arguments"]["answer"] = json!(4);
        assert!(captured(&events, &parameters).is_err());
    }
}
