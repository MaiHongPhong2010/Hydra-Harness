//! Observe repeat-call notices through real model requests and durable native Agent events.

use super::*;

const GENTLE: &str = "You are repeating the exact same tool call with identical arguments. Carefully analyze the previous result before calling again: if the task is not complete, try a different approach or different arguments instead of repeating the call.";
const TODO: &str = r#"{"todos":[{"content":"Repeat safely","status":"completed"}]}"#;
const REORDERED_TODO: &str = r#"{"todos":[{"status":"completed","content":"Repeat safely"}]}"#;

async fn launch(
    profile: &Path,
    web: &Path,
    settings: Value,
) -> (Child, String, Value, mpsc::Receiver<ModelCall>) {
    fs::write(
        web.join("index.html"),
        "<title>Repeat tool guard fixture</title>",
    )
    .unwrap();
    private_document(&profile.join("settings.yaml"), &settings.to_string());
    let (endpoint, calls) = start_model().await;
    let (child, origin) = start_host(profile, web, &endpoint).await;
    let created = rpc(&origin, "session.create", "repeat-open", json!({"cwd":web})).await;
    assert_eq!(created["ok"], true, "{created}");
    (child, origin, created["value"]["sessionId"].clone(), calls)
}

async fn submit(origin: &str, session: &Value, text: &str) {
    let request_id = format!("repeat-human-{}", uuid::Uuid::new_v4());
    let response = rpc(
        origin,
        "session.prompt",
        &request_id,
        prompt(session.as_str().unwrap(), text),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn dispatch(call: &ModelCall, id: &str, tool: &str, arguments: &str) {
    call.event(
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,
        "function":{"name":tool,"arguments":arguments}}]},"finish_reason":"tool_calls"}]}),
    )
    .await;
    call.send("data: [DONE]\n\n").await;
}

fn result<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing tool result {id}: {}", call.payload))["content"]
        .as_str()
        .unwrap()
}

fn visible_notices(call: &ModelCall) -> Vec<String> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str())
        .filter(|text| *text == GENTLE || text.starts_with("Repeated tool call detected:\n"))
        .map(str::to_owned)
        .collect()
}

async fn events(origin: &str, session: &Value) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "repeat-history",
        json!({"sessionId":session,"limit":500}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    history_events(&response)
}

async fn completed(origin: &str, session: &Value, turns: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = events(origin, session).await;
            let ended: Vec<_> = events
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .collect();
            if ended.len() == turns {
                assert!(
                    ended
                        .iter()
                        .all(|event| event["data"]["reason"]["kind"] == "completed"),
                    "{ended:?}"
                );
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn notices(events: &[Value]) -> Vec<Value> {
    assert_notice_admission_order(events);
    events
        .iter()
        .filter(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["plugin"] == "repeat-tool-reminder"
        })
        .map(|event| {
            let message = &event["data"];
            assert!(
                message["id"].as_str().is_some_and(|id| !id.is_empty()),
                "{message}"
            );
            assert_eq!(message["role"], "user");
            json!({"source":message["source"],"text":message["content"][0]["text"]})
        })
        .collect()
}

fn assert_notice_admission_order(events: &[Value]) {
    let mut pending = Vec::<Value>::new();
    let mut queued = std::collections::HashMap::new();
    let mut claimed = std::collections::HashMap::new();
    for (index, event) in events.iter().enumerate() {
        if event["type"] == "agent/inbox/spliced" && event["data"]["target"] == "next-step" {
            let data = &event["data"];
            let start = data["start"].as_u64().unwrap() as usize;
            let removed = data["removedCount"].as_u64().unwrap_or(0) as usize;
            for message in &pending[start..start + removed] {
                if message["source"]["plugin"] == "repeat-tool-reminder" {
                    claimed.insert(message["id"].as_str().unwrap().to_owned(), index);
                }
            }
            let inserted = data["inserted"].as_array().unwrap().clone();
            for message in &inserted {
                if message["source"]["plugin"] == "repeat-tool-reminder" {
                    queued.insert(
                        message["id"].as_str().unwrap().to_owned(),
                        (index, message.clone()),
                    );
                }
            }
            pending.splice(start..start + removed, inserted);
        }
        if event["type"] != "user/message"
            || event["data"]["source"]["plugin"] != "repeat-tool-reminder"
        {
            continue;
        }
        let id = event["data"]["id"].as_str().unwrap();
        let (insertion, original) = queued
            .get(id)
            .unwrap_or_else(|| panic!("notice {id} was never queued"));
        assert_eq!(
            original, &event["data"],
            "notice changed between queue insertion and admission"
        );
        let claim = *claimed
            .get(id)
            .unwrap_or_else(|| panic!("notice {id} was never claimed"));
        let next_step = events[..index]
            .iter()
            .rposition(|event| event["type"] == "step/start")
            .unwrap();
        let producing_step = events[..*insertion]
            .iter()
            .rposition(|event| event["type"] == "step/start")
            .unwrap();
        let producing_end = events[*insertion + 1..claim]
            .iter()
            .position(|event| event["type"] == "step/end")
            .map(|offset| insertion + 1 + offset)
            .expect("the producing step must end before notice claim");
        assert_eq!(
            events[producing_step]["data"],
            events[producing_end]["data"]
        );
        assert!(
            *insertion < producing_end
                && producing_end < claim
                && claim < next_step
                && next_step < index
        );
        let root_result = events[..*insertion]
            .iter()
            .rposition(|event| event["type"] == "tool/result")
            .expect("a repeat notice must follow its producing root result");
        assert!(producing_step < root_result && root_result < *insertion);
        let call_id = &events[root_result]["data"]["message"]["source"]["callId"];
        let root_call = events[producing_step + 1..root_result]
            .iter()
            .find(|event| event["type"] == "tool/call" && event["data"]["callId"] == *call_id)
            .expect("the producing result must belong to a dispatched root call");
        let tracked_tool = event["data"]["source"]["summary"]
            .as_str()
            .unwrap()
            .split_once(" × ")
            .unwrap()
            .0;
        assert!(
            root_call["data"]["name"] == tracked_tool || root_call["data"]["name"] == "run_code"
        );
        let results = events[producing_step + 1..producing_end]
            .iter()
            .enumerate()
            .filter(|(_, event)| {
                matches!(
                    event["type"].as_str(),
                    Some("tool/result" | "tool/code-dispatch")
                )
            })
            .map(|(offset, _)| producing_step + 1 + offset)
            .collect::<Vec<_>>();
        assert!(
            !results.is_empty(),
            "a repeat notice must follow an actual dispatched result"
        );
        assert!(
            results
                .iter()
                .all(|result| *result < claim && *result < next_step),
            "notice claimed before all producing-step results"
        );
    }
}

fn gentle(tool: &str) -> Value {
    json!({"source":{"kind":"plugin","plugin":"repeat-tool-reminder","form":"notice",
        "summary":format!("{tool} × 3")},"text":GENTLE})
}

#[tokio::test]
async fn identical_calls_reach_default_three_five_eight_notices_and_continue_past_the_last_threshold(
) {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"native"}}),
    )
    .await;
    submit(
        &origin,
        &session,
        "Repeat the same bookkeeping action nine times",
    )
    .await;
    let mut call = next(&mut calls).await;
    assert!(visible_notices(&call).is_empty());
    let mut actual_counts = Vec::new();
    for count in 1..=9 {
        let id = format!("repeat-{count}");
        dispatch(
            &call,
            &id,
            "todo_write",
            if count % 2 == 0 { REORDERED_TODO } else { TODO },
        )
        .await;
        call = next(&mut calls).await;
        assert_eq!(
            result(&call, &id),
            "Updated todo list: 0 pending, 0 in progress, 1 completed."
        );
        actual_counts.push(visible_notices(&call).len());
    }
    assert_eq!(actual_counts, [0, 0, 1, 1, 2, 2, 2, 3, 3]);
    let model_notices = visible_notices(&call);
    call.answer("All nine calls completed; the guard remained advisory.")
        .await;
    let events = completed(&origin, &session, 1).await;
    let durable = notices(&events);
    assert_eq!(
        model_notices,
        durable
            .iter()
            .map(|notice| notice["text"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    );
    let actual = json!({"toolCalls":events.iter().filter(|event|event["type"]=="tool/call").count(),
        "toolResults":events.iter().filter(|event|event["type"]=="tool/result").count(),"notices":durable});
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(include_str!(
            "../snapshots/native-repeat-tool-reminder.json"
        ))
        .unwrap(),
        "actual assembled repeat-tool transcript:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn a_claimed_human_message_resets_the_existing_live_agents_repeat_chain() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"native"}}),
    )
    .await;
    for turn in 1..=2 {
        submit(&origin, &session, &format!("Human revision {turn}")).await;
        let mut call = next(&mut calls).await;
        assert_eq!(visible_notices(&call).len(), turn - 1);
        for count in 1..=3 {
            let id = format!("human-{turn}-{count}");
            dispatch(&call, &id, "todo_write", TODO).await;
            call = next(&mut calls).await;
            assert!(result(&call, &id).starts_with("Updated todo list:"));
            assert_eq!(
                visible_notices(&call).len(),
                turn - 1 + usize::from(count == 3)
            );
        }
        call.answer("Revision completed.").await;
        let recorded = completed(&origin, &session, turn).await;
        assert_eq!(notices(&recorded), vec![gentle("todo_write"); turn]);
    }
    stop(child).await;
}

#[tokio::test]
async fn failed_and_unknown_dispatched_attempts_count_toward_the_same_guard_threshold() {
    for (tool, arguments, expected) in [
        ("todo_write", r#"{"todos":"invalid"}"#, None),
        (
            "fixture_unknown_repeat_tool",
            r#"{"input":"unchanged"}"#,
            Some("Unknown tool"),
        ),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let web = tempfile::tempdir().unwrap();
        let (child, origin, session, mut calls) = launch(
            profile.path(),
            web.path(),
            json!({"tools":{"mode":"native"}}),
        )
        .await;
        submit(
            &origin,
            &session,
            "Observe unsuccessful repeated dispatches",
        )
        .await;
        let mut call = next(&mut calls).await;
        for count in 1..=3 {
            let id = format!("unsuccessful-{count}");
            dispatch(&call, &id, tool, arguments).await;
            call = next(&mut calls).await;
            if let Some(expected) = expected {
                assert_eq!(result(&call, &id), expected);
            } else {
                assert!(!result(&call, &id).is_empty());
            }
            assert_eq!(visible_notices(&call).len(), usize::from(count == 3));
        }
        call.answer("Repeated failures still receive a reminder.")
            .await;
        let recorded = completed(&origin, &session, 1).await;
        assert_eq!(notices(&recorded), [gentle(tool)]);
        let results: Vec<_> = recorded
            .iter()
            .filter(|event| event["type"] == "tool/result")
            .collect();
        assert_eq!(results.len(), 3);
        assert!(
            results
                .iter()
                .all(|event| event["data"]["message"]["content"][0]["isError"] == true),
            "{results:?}"
        );
        stop(child).await;
    }
}

#[tokio::test]
async fn rejected_approvals_count_without_executing_the_external_tool() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (url, mut mcp_requests) = mcp::mcp_server().await;
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"native"},
        "mcp-servers":{"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http",
        "url":url,"headers":{"authorization":"Bearer fixture-private-mcp"}}]}}),
    )
    .await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(
        &origin,
        &session,
        "Reject three identical external requests",
    )
    .await;
    let first = next(&mut calls).await;
    mcp::tool_call(
        &first,
        "discover-repeat",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let searched = next(&mut calls).await;
    mcp::tool_call(
        &searched,
        "load-repeat",
        "capability_load",
        json!({"names":[mcp::TOOL]}),
    )
    .await;
    let mut call = next(&mut calls).await;
    for count in 1..=3 {
        let id = format!("rejected-{count}");
        mcp::tool_call(&call, &id, mcp::TOOL, json!({"city":"Hue"})).await;
        let pending = mcp::pending(&mut mux).await;
        assert_eq!(
            mcp::approval(&origin, &pending, "rejected", &session).await,
            json!({"accepted":true})
        );
        call = next(&mut calls).await;
        assert_eq!(result(&call, &id), "User rejected the tool call");
        assert_eq!(visible_notices(&call).len(), usize::from(count == 3));
    }
    call.answer("Repeated denials were counted without bypassing approval.")
        .await;
    let recorded = completed(&origin, &session, 1).await;
    assert_eq!(notices(&recorded), [gentle(mcp::TOOL)]);
    assert_eq!(
        recorded
            .iter()
            .filter(|event| event["type"] == "approval/decided"
                && event["data"]["outcome"] == "rejected")
            .count(),
        3
    );
    assert!(!std::iter::from_fn(|| mcp_requests.try_recv().ok())
        .any(|request| request["method"] == "tools/call"));
    stop(child).await;
}

#[tokio::test]
async fn cancellation_keeps_the_queued_notice_unclaimed_until_a_later_human_turn() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (url, mut mcp_requests) = mcp::mcp_server().await;
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"native"},
        "mcp-servers":{"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http",
        "url":url,"headers":{"authorization":"Bearer fixture-private-mcp"}}]}}),
    )
    .await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(
        &origin,
        &session,
        "Repeat bookkeeping then wait for approval",
    )
    .await;
    let first = next(&mut calls).await;
    mcp::tool_call(
        &first,
        "discover-cancel",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let searched = next(&mut calls).await;
    mcp::tool_call(
        &searched,
        "load-cancel",
        "capability_load",
        json!({"names":[mcp::TOOL]}),
    )
    .await;
    let call = next(&mut calls).await;
    let mut batch = (0..3)
        .map(|index| {
            json!({"index":index,"id":format!("cancel-repeat-{index}"),
        "function":{"name":"todo_write","arguments":TODO}})
        })
        .collect::<Vec<_>>();
    batch.push(json!({"index":3,"id":"cancel-pending","function":{"name":mcp::TOOL,"arguments":"{\"city\":\"Hue\"}"}}));
    call.event(json!({"choices":[{"delta":{"tool_calls":batch},"finish_reason":"tool_calls"}]}))
        .await;
    call.send("data: [DONE]\n\n").await;
    let pending = mcp::pending(&mut mux).await;
    assert_eq!(pending["payload"]["callId"], "cancel-pending");
    // The approval request fences cancellation after all three repeated calls actually ran.
    let cancelled = rpc(
        &origin,
        "session.cancel",
        "cancel-before-notice-claim",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(cancelled["ok"], true, "{cancelled}");
    let cancelled_events = timeout(WAIT, async {
        loop {
            let recorded = events(&origin, &session).await;
            if let Some(end) = recorded.iter().find(|event| event["type"] == "turn/end") {
                assert_eq!(end["data"]["reason"]["kind"], "aborted");
                return recorded;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        notices(&cancelled_events).is_empty(),
        "cancellation fabricated a claimed notice"
    );
    let queued = cancelled_events
        .iter()
        .filter(|event| event["type"] == "agent/inbox/spliced")
        .flat_map(|event| event["data"]["inserted"].as_array().unwrap())
        .filter(|message| message["source"]["plugin"] == "repeat-tool-reminder")
        .collect::<Vec<_>>();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["content"][0]["text"], GENTLE);
    assert_eq!(queued[0]["source"], gentle("todo_write")["source"]);
    assert!(
        calls.try_recv().is_err(),
        "cancelled notice unexpectedly started another model request"
    );
    submit(&origin, &session, "Continue after my cancellation").await;
    let resumed = next(&mut calls).await;
    assert_eq!(visible_notices(&resumed), [GENTLE.to_owned()]);
    resumed
        .answer("The pending notice was claimed with the later human turn.")
        .await;
    let final_events = timeout(WAIT, async {
        loop {
            let recorded = events(&origin, &session).await;
            if recorded
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .count()
                == 2
            {
                assert_eq!(
                    recorded
                        .iter()
                        .rev()
                        .find(|event| event["type"] == "turn/end")
                        .unwrap()["data"]["reason"]["kind"],
                    "completed"
                );
                return recorded;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(notices(&final_events), [gentle("todo_write")]);
    let admitted = final_events
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["id"] == queued[0]["id"])
        .unwrap();
    assert!(
        admitted["seq"].as_u64().unwrap()
            > cancelled_events.last().unwrap()["seq"].as_u64().unwrap()
    );
    assert!(!std::iter::from_fn(|| mcp_requests.try_recv().ok())
        .any(|request| request["method"] == "tools/call"));
    stop(child).await;
}

#[tokio::test]
async fn excluded_calls_are_transparent_between_tracked_identical_calls() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (child, origin, session, mut calls) = launch(
        profile.path(),
        web.path(),
        json!({"tools":{"mode":"native"},
        "repeat-tool-reminder":{"exclude":["fixture_ignored_*"]}}),
    )
    .await;
    submit(
        &origin,
        &session,
        "Interleave excluded calls with three repeated calls",
    )
    .await;
    let mut call = next(&mut calls).await;
    for count in 1..=3 {
        dispatch(&call, &format!("tracked-{count}"), "todo_write", TODO).await;
        call = next(&mut calls).await;
        assert_eq!(visible_notices(&call).len(), usize::from(count == 3));
        dispatch(
            &call,
            &format!("excluded-{count}"),
            "fixture_ignored_bookkeeping",
            "{}",
        )
        .await;
        call = next(&mut calls).await;
        assert_eq!(visible_notices(&call).len(), usize::from(count == 3));
    }
    call.answer("Excluded calls preserved the tracked chain.")
        .await;
    assert_eq!(
        notices(&completed(&origin, &session, 1).await),
        [gentle("todo_write")]
    );
    stop(child).await;
}

#[tokio::test]
async fn nested_code_dispatches_keep_submission_order_and_the_outer_call_breaks_the_chain() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (child, origin, session, mut calls) =
        launch(profile.path(), web.path(), json!({"tools":{"mode":"code"}})).await;
    submit(
        &origin,
        &session,
        "Count actual nested tool attempts in submission order",
    )
    .await;
    let mut call = next(&mut calls).await;
    for count in 1..=2 {
        let id = format!("collapsed-{count}");
        dispatch(&call, &id, "todo_write", TODO).await;
        call = next(&mut calls).await;
        assert_eq!(result(&call, &id), "Unknown tool");
        assert!(visible_notices(&call).is_empty());
    }
    let different = r#"{"todos":[{"content":"Different action","status":"completed"}]}"#;
    let mut expected_arguments = Vec::new();
    for (round, arguments) in [
        vec![TODO, TODO, different, TODO, TODO, TODO],
        vec![TODO, TODO, TODO],
    ]
    .into_iter()
    .enumerate()
    {
        expected_arguments.extend(
            arguments
                .iter()
                .map(|arguments| serde_json::from_str::<Value>(arguments).unwrap()),
        );
        let code = format!(
            "await Promise.all([{}]); return {{ round: {} }};",
            arguments
                .iter()
                .map(|arguments| format!("tools.todo_write({arguments})"))
                .collect::<Vec<_>>()
                .join(","),
            round + 1
        );
        let id = format!("nested-round-{}", round + 1);
        mcp::tool_call(
            &call,
            &id,
            "run_code",
            json!({"code":code,"description":"Repeat nested bookkeeping"}),
        )
        .await;
        call = next(&mut calls).await;
        assert_eq!(
            serde_json::from_str::<Value>(result(&call, &id)).unwrap(),
            json!({"round":round + 1})
        );
        assert_eq!(visible_notices(&call), vec![GENTLE.to_owned(); round + 1]);
    }
    call.answer("Nested attempts and outer calls retained their execution order.")
        .await;
    let recorded = completed(&origin, &session, 1).await;
    assert_eq!(notices(&recorded), vec![gentle("todo_write"); 2]);
    let submitted = recorded
        .iter()
        .filter(|event| event["type"] == "tool/code-dispatch-start")
        .map(|event| {
            assert_eq!(event["data"]["name"], "todo_write");
            event["data"]["arguments"].clone()
        })
        .collect::<Vec<_>>();
    assert_eq!(submitted, expected_arguments);
    assert_eq!(
        recorded
            .iter()
            .filter(|event| event["type"] == "todo/write")
            .count(),
        9
    );
    stop(child).await;
}
