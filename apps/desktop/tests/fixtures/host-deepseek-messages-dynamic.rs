//! Replay native Plan disclosure and system changes through the Messages HTTP transport.

use super::*;

const POLICY: &str = "DYNAMIC_PLAN_POLICY: inspect only and request review before implementation.";
const PATH: &str = "/anthropic/v1/messages";
const BETA: &str = "mid-conversation-tool-changes-2026-07-01";

fn policy(active: bool) -> String {
    let status = if active {
        "Plan mode is active. Follow the plan-mode instructions."
    } else {
        "Plan mode is inactive. The plan-mode instructions no longer apply."
    };
    format!(
        "The following instructions apply only while plan mode is active.\n\n{POLICY}\n\n{status}"
    )
}

fn configure_dynamic(profile: &Path, base: &str, dynamic: bool) {
    let mut model = json!({"id":MODEL_ID,"inputModalities":["text"],"contextWindow":1_000_000});
    if dynamic {
        model["systemPromptUpdate"] = json!("in-history");
        model["toolUpdate"] = json!("addition-only");
    }
    configure(profile, base, json!({"models":[model]}));
    let path = profile.join("settings.yaml");
    let mut settings: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    settings["plan-mode"] = json!({"section":POLICY});
    private_document(&path, &settings.to_string());
}

async fn command(origin: &str, session: &str, line: &str) -> Value {
    request(
        origin,
        "commands/execute",
        json!({"args":{"agentId":session,"line":line,"images":[]}}),
    )
    .await["result"]
        .clone()
}

async fn todo(call: ModelCall, id: &str) {
    begin(&call).await;
    block(
        &call,
        0,
        json!({"type":"tool_use","id":id,"name":"todo_write","input":{}}),
    )
    .await;
    delta(
        &call,
        0,
        json!({"type":"input_json_delta","partial_json":"{\"todos\":[]}"}),
    )
    .await;
    close(&call, 0).await;
    stop_message(&call, "tool_use").await;
}

fn tools(payload: &Value) -> &[Value] {
    payload["tools"].as_array().unwrap()
}

fn exit_tool(payload: &Value) -> Option<&Value> {
    tools(payload)
        .iter()
        .find(|tool| tool["name"] == "exit_plan_mode")
}

fn exit_schema(deferred: bool) -> Value {
    let mut schema = json!({"name":"exit_plan_mode","description":"Use only in plan mode. Present your complete plan for the user's review and leave plan mode only on approval. When the user keeps planning, revise the plan using their feedback and present it again.",
        "input_schema":{"type":"object","properties":{"plan":{"type":"string","description":"The complete plan as markdown, starting with a # heading that names it."}},"required":["plan"],"additionalProperties":false}});
    if deferred {
        schema["defer_loading"] = json!(true);
    }
    schema
}

fn beta(call: &ModelCall) -> bool {
    call.headers.get("anthropic-beta").is_some_and(|value| {
        value
            .to_str()
            .unwrap()
            .split(',')
            .any(|value| value == BETA)
    })
}

fn messages(payload: &Value) -> &[Value] {
    payload["messages"].as_array().unwrap()
}

fn assert_prefix(before: &Value, after: &Value) {
    let before = messages(before);
    assert!(messages(after).len() > before.len());
    assert_eq!(&messages(after)[..before.len()], before);
}

fn assert_tool_pair(payload: &Value, id: &str) {
    let rows = messages(payload);
    let index = rows
        .iter()
        .position(|row| {
            row["role"] == "assistant"
                && row["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|part| part["type"] == "tool_use" && part["id"] == id)
        })
        .unwrap();
    assert_eq!(rows[index + 1]["role"], "user");
    let result = rows[index + 1]["content"]
        .as_array()
        .unwrap()
        .first()
        .unwrap();
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], id);
    assert_eq!(result["is_error"], false);
}

fn assert_policy(payload: &Value, active: bool, dynamic: bool) {
    let expected = policy(active);
    let top = payload["system"].as_str().unwrap();
    if dynamic {
        assert!(!top.contains(POLICY));
        let rows = messages(payload);
        let expected = update_policy(active);
        let index = rows
            .iter()
            .rposition(|row| row["role"] == "system" && update_text(row).contains(&expected))
            .expect("exact changed Plan sections in a system update");
        let preceding = rows[..index]
            .iter()
            .rev()
            .find(|row| row["role"] != "system")
            .unwrap();
        assert_eq!(preceding["role"], "user");
    } else {
        assert!(top.contains(&expected));
        assert!(messages(payload).iter().all(|row| row["role"] != "system"));
    }
}

fn update_policy(active: bool) -> String {
    if active {
        policy(true)
    } else {
        "The following replaces the earlier instructions from plan-mode-status.\n\nPlan mode is inactive. The plan-mode instructions no longer apply.".to_owned()
    }
}

fn update_text(row: &Value) -> String {
    row["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|part| (part["type"] == "text").then(|| part["text"].as_str().unwrap()))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn references(payload: &Value) -> Vec<Value> {
    messages(payload)
        .iter()
        .flat_map(|row| {
            row["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|part| {
                    if matches!(
                        part["type"].as_str(),
                        Some("tool_addition" | "tool_removal")
                    ) {
                        assert_eq!(row["role"], "system");
                        Some(part.clone())
                    } else {
                        None
                    }
                })
        })
        .collect()
}

fn assert_tools(initial: &Value, later: &Value, dynamic: bool) {
    assert_eq!(exit_tool(later), Some(&exit_schema(dynamic)));
    let initial_names: Vec<_> = tools(initial)
        .iter()
        .map(|tool| tool["name"].clone())
        .collect();
    assert!(initial_names.contains(&json!("todo_write")));
    for tool in tools(initial) {
        assert_eq!(
            tools(later)
                .iter()
                .find(|later| later["name"] == tool["name"]),
            Some(tool)
        );
    }
    assert_eq!(tools(later).len(), tools(initial).len() + 1);
    assert_eq!(
        references(later),
        if dynamic {
            vec![
                json!({"type":"tool_addition","tool":{"type":"tool_reference","name":"exit_plan_mode"}}),
            ]
        } else {
            Vec::new()
        }
    );
    if dynamic {
        let rows = messages(later);
        let index = rows
            .iter()
            .position(|row| {
                row["content"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|part| part["type"] == "tool_addition")
            })
            .unwrap();
        let preceding = rows[..index]
            .iter()
            .rev()
            .find(|row| row["role"] != "system")
            .unwrap();
        assert_eq!(preceding["role"], "user");
        assert!(preceding["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|part| part["type"] == "tool_result"
                && part["tool_use_id"] == "dynamic-before-plan"));
    }
}

fn updates(payload: &Value) -> Vec<Value> {
    messages(payload)
        .iter()
        .filter(|row| row["role"] == "system")
        .filter_map(|row| {
            let text = update_text(row);
            for active in [true, false] {
                let expected = update_policy(active);
                if text.contains(&expected) {
                    return Some(
                        json!({"role":"system","content":[{"type":"text","text":expected}]}),
                    );
                }
            }
            let references: Vec<_> = row["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|part| {
                    matches!(
                        part["type"].as_str(),
                        Some("tool_addition" | "tool_removal")
                    )
                })
                .cloned()
                .collect();
            (!references.is_empty()).then(|| json!({"role":"system","content":references}))
        })
        .collect()
}

fn timeline(payload: &Value) -> Vec<String> {
    let mut roles = Vec::new();
    for row in messages(payload) {
        let role = row["role"].as_str().unwrap().to_owned();
        if roles.last() != Some(&role) {
            roles.push(role);
        }
    }
    roles
}

#[tokio::test]
async fn native_messages_plan_updates_follow_tool_results_and_survive_restart() {
    let mut observed = Vec::new();
    for dynamic in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        assert!(fs::read_dir(profile.path()).unwrap().next().is_none());
        let work = tempfile::tempdir().unwrap();
        let (remote, mut calls) = server().await;
        configure_dynamic(profile.path(), &format!("{remote}/anthropic"), dynamic);
        let (child, origin) = start(profile.path(), work.path()).await;
        let id = "messages-dynamic-plan";
        create(&origin, work.path(), id).await;
        submit(
            &origin,
            id,
            "Inspect the checklist before changing modes.",
            false,
        )
        .await;
        let first = next(&mut calls, PATH).await.stream();
        let initial = first.payload.clone();
        assert!(exit_tool(&initial).is_none());
        assert!(!initial["system"].as_str().unwrap().contains(POLICY));
        assert!(references(&initial).is_empty());
        assert!(!beta(&first));
        assert!(tools(&initial)
            .iter()
            .all(|tool| tool.get("defer_loading").is_none()));
        let entering = command(&origin, id, "/plan").await;
        assert_eq!(
            entering,
            json!({"kind":"success","text":"Entering plan mode (applies from the next step). Use /plan off to leave."})
        );
        assert!(calls.try_recv().is_err());
        todo(first, "dynamic-before-plan").await;
        let second = next(&mut calls, PATH).await.stream();
        let active = second.payload.clone();
        assert_tool_pair(&active, "dynamic-before-plan");
        assert_policy(&active, true, dynamic);
        assert_tools(&initial, &active, dynamic);
        assert_eq!(beta(&second), dynamic);
        assert_prefix(&initial, &active);
        if dynamic {
            assert_eq!(active["system"], initial["system"]);
        }
        let leaving = command(&origin, id, "/plan off").await;
        assert_eq!(
            leaving,
            json!({"kind":"success","text":"Leaving plan mode (applies from the next step)."})
        );
        assert!(calls.try_recv().is_err());
        todo(second, "dynamic-during-plan").await;
        let third = next(&mut calls, PATH).await.stream();
        let inactive = third.payload.clone();
        assert_tool_pair(&inactive, "dynamic-before-plan");
        assert_tool_pair(&inactive, "dynamic-during-plan");
        assert_policy(&inactive, false, dynamic);
        assert_tools(&initial, &inactive, dynamic);
        assert_eq!(inactive["tools"], active["tools"]);
        assert_eq!(beta(&third), dynamic);
        assert_prefix(&active, &inactive);
        if dynamic {
            assert_eq!(inactive["system"], initial["system"]);
        }
        finish_message(third, "The checklist is complete and Plan mode is off.").await;
        let saved = ended(&origin, id, 1, "completed").await;
        stop(child).await;
        let (child, origin) = start(profile.path(), work.path()).await;
        assert_eq!(history(&origin, id).await, saved);
        submit(
            &origin,
            id,
            "Recall the previous mode and checklist steps.",
            false,
        )
        .await;
        let replay = next(&mut calls, PATH).await.stream();
        assert_prefix(&inactive, &replay.payload);
        assert_eq!(replay.payload["system"], inactive["system"]);
        assert_eq!(replay.payload["tools"], inactive["tools"]);
        assert_eq!(references(&replay.payload), references(&inactive));
        assert_policy(&replay.payload, false, dynamic);
        assert_eq!(beta(&replay), dynamic);
        observed.push(json!({"mode":if dynamic {"in-history/addition-only"} else {"replacement"},
            "initialTimeline":timeline(&initial),"activeTimeline":timeline(&active),"inactiveTimeline":timeline(&inactive),"restartTimeline":timeline(&replay.payload),
            "enter":entering,"leave":leaving,"activePolicy":policy(true),"inactivePolicy":policy(false),
            "systemUpdates":updates(&replay.payload),
            "exitTool":exit_tool(&replay.payload),"toolReferences":references(&replay.payload),"toolChangesBeta":beta(&replay),
            "priorWireExact":true,"restartHistoryExact":true}));
        finish_message(
            replay,
            "Both tool results and mode changes survived restart.",
        )
        .await;
        ended(&origin, id, 2, "completed").await;
        assert!(calls.try_recv().is_err());
        stop(child).await;
    }
    snapshot("native-deepseek-messages-dynamic.json", json!(observed));
}
