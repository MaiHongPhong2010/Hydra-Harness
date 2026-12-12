//! Replay Ralph through real model requests, fresh Workflow children and durable results.

use super::*;

const OBJECTIVE: &str = "RALPH_OBJECTIVE: verify the workspace and finish the requested task.";
const PARENT_PRIVATE: &str = "PARENT_ONLY_RALPH_TRANSCRIPT";
const CHILD_PRIVATE: &str = "FIRST_CHILD_PRIVATE_WORKING_TEXT";

async fn start(profile: &Path, web: &Path, endpoint: &str, preset: &str) -> (Child, String) {
    fs::write(web.join("index.html"), "<title>Ralph fixture</title>").unwrap();
    let (child, origin) = start_host(profile, web, endpoint).await;
    let workspace = rpc(
        &origin,
        "workspace.create",
        "ralph-workspace",
        json!({"path":web}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let created = rpc(&origin, "session.create", "ralph-session", json!({
        "sessionId":"ralph-fixture","workspaceId":workspace["value"]["workspace"]["workspaceId"],"agentPreset":preset
    })).await;
    assert_eq!(created["ok"], true, "{created}");
    (child, origin)
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn submit(origin: &str) {
    let submitted = rpc(
        origin,
        "session.prompt",
        "ralph-prompt",
        prompt(
            "ralph-fixture",
            &format!("Please explicitly run a Ralph fresh-agent loop. {PARENT_PRIVATE}"),
        ),
    )
    .await;
    assert_eq!(submitted["ok"], true, "{submitted}");
}

async fn history(origin: &str) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "ralph-history",
        json!({"sessionId":"ralph-fixture","maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    history_events(&response)
}

async fn ended(origin: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let events = history(origin).await;
            if events.last().is_some_and(|e| e["type"] == "turn/end") {
                assert_eq!(
                    events.last().unwrap()["data"]["reason"]["kind"],
                    "completed"
                );
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn schema<'a>(call: &'a ModelCall, name: &str) -> Option<&'a Value> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["function"]["name"] == name)
        .map(|tool| &tool["function"]["parameters"])
}

fn text<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing result {id}: {}", call.payload))["content"]
        .as_str()
        .unwrap()
}

fn committed<'a>(events: &'a [Value], id: &str) -> &'a Value {
    let matches: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["toolCallId"] == id
        })
        .collect();
    assert_eq!(matches.len(), 1, "{events:?}");
    &matches[0]["data"]["message"]["content"][0]
}

fn report(status: &str, summary: &str) -> Value {
    json!({"status":status,"summary":summary,
        "evidence":["Workspace check recorded."],
        "nextSteps":if status=="continue" {vec!["Verify the remaining change."]} else {vec![]},
        "blocker":if status=="blocked" {"A required external input is unavailable."} else {""}})
}

fn worker(call: &ModelCall, round: usize) -> String {
    let messages = call.payload["messages"].to_string();
    assert!(messages.contains(OBJECTIVE));
    assert!(
        messages.contains(&format!("Ralph round: {round} of")),
        "{messages}"
    );
    assert!(!messages.contains(PARENT_PRIVATE));
    assert!(!messages.contains(CHILD_PRIVATE));
    let output =
        schema(call, "structured_output").expect("fresh child must capture a structured report");
    assert_eq!(output["additionalProperties"], false);
    for field in ["status", "summary", "evidence", "nextSteps", "blocker"] {
        assert!(output["required"]
            .as_array()
            .unwrap()
            .contains(&json!(field)));
    }
    messages
}

fn snapshot(actual: &Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-ralph.json")).unwrap();
    assert_eq!(
        actual,
        &expected,
        "{}",
        serde_json::to_string_pretty(actual).unwrap()
    );
}

#[tokio::test]
async fn ralph_passes_only_the_previous_structured_handoff_between_fresh_children() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint, "standard").await;
    submit(&origin).await;
    let parent = next(&mut calls).await;
    let args_schema = schema(&parent, "ralph")
        .expect("Standard must offer Ralph")
        .clone();
    assert_eq!(args_schema["required"], json!(["objective"]));
    assert!(schema(&parent, "structured_output").is_none());
    mcp::tool_call(
        &parent,
        "ralph-run",
        "ralph",
        json!({"objective":OBJECTIVE,"maxRounds":2}),
    )
    .await;
    let first = next(&mut calls).await;
    worker(&first, 1);
    let first_report = report("continue", "FIRST_HANDOFF_ONLY: one change remains.");
    first
        .event(json!({"choices":[{"delta":{"content":CHILD_PRIVATE}}]}))
        .await;
    mcp::tool_call(
        &first,
        "ralph-report-1",
        "structured_output",
        first_report.clone(),
    )
    .await;
    let second = next(&mut calls).await;
    worker(&second, 2);
    let prompt = second.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["content"].as_str())
        .find(|text| text.contains("Previous structured handoff:\n"))
        .unwrap();
    let encoded = prompt
        .split("Previous structured handoff:\n")
        .nth(1)
        .unwrap();
    let previous = serde_json::Deserializer::from_str(encoded)
        .into_iter::<Value>()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(previous, first_report);
    let final_report = report("complete", "Final workspace verification passed.");
    mcp::tool_call(
        &second,
        "ralph-report-2",
        "structured_output",
        final_report.clone(),
    )
    .await;
    let continuation = next(&mut calls).await;
    let terminal = text(&continuation, "ralph-run").to_owned();
    assert!(
        terminal.contains("worker reported completion after 2 rounds"),
        "{terminal}"
    );
    assert!(terminal.contains("Final workspace verification passed."));
    assert!(!terminal.contains("FIRST_HANDOFF_ONLY"));
    assert!(!continuation.payload["messages"]
        .to_string()
        .contains(CHILD_PRIVATE));
    let saved = history(&origin).await;
    let output = committed(&saved, "ralph-run");
    assert_eq!(output["isError"], false);
    assert_eq!(output["content"][0]["text"], terminal);
    let starts: Vec<_> = saved
        .iter()
        .filter(|e| e["type"] == "tool-workflow/agent-start")
        .collect();
    assert_eq!(starts.len(), 2);
    assert_ne!(starts[0]["data"]["childId"], starts[1]["data"]["childId"]);
    assert_eq!(starts[0]["data"]["runId"], starts[1]["data"]["runId"]);
    assert!(!saved
        .iter()
        .any(|e| e["type"] == "tool/call" && e["data"]["name"] == "structured_output"));
    snapshot(
        &json!({"terminalText":terminal,"finalReport":final_report,"freshChildren":starts.len(),
        "previousHandoffExact":previous==first_report,"parentPrivateTextSeeded":false,"childPrivateTextSeeded":false}),
    );
    continuation
        .answer("The Ralph worker reported completion with workspace evidence.")
        .await;
    let saved = ended(&origin).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin).await, saved);
    stop(child).await;
}

#[tokio::test]
async fn ralph_validates_call_limits_before_starting_any_child() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"tool-ralph":{"maxRounds":2,"maxResultChars":96}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint, "standard").await;
    submit(&origin).await;
    let mut parent = next(&mut calls).await;
    let invalid = [
        json!({}),
        json!({"objective":" "}),
        json!({"objective":OBJECTIVE,"maxRounds":0}),
        json!({"objective":OBJECTIVE,"maxRounds":1.5}),
        json!({"objective":OBJECTIVE,"maxRounds":3}),
        json!({"objective":OBJECTIVE,"script":"return 1"}),
        json!({"objective":OBJECTIVE,"run_in_background":true}),
    ];
    for (index, args) in invalid.into_iter().enumerate() {
        let id = format!("ralph-invalid-{index}");
        mcp::tool_call(&parent, &id, "ralph", args).await;
        parent = next(&mut calls).await;
        assert!(!text(&parent, &id).is_empty());
        let saved = history(&origin).await;
        assert_eq!(committed(&saved, &id)["isError"], true);
        assert!(!saved
            .iter()
            .any(|e| e["type"] == "tool-workflow/agent-start"));
    }
    mcp::tool_call(
        &parent,
        "ralph-budget",
        "ralph",
        json!({"objective":OBJECTIVE,"maxRounds":1}),
    )
    .await;
    let round = next(&mut calls).await;
    worker(&round, 1);
    mcp::tool_call(
        &round,
        "ralph-budget-report",
        "structured_output",
        report("continue", "More work remains."),
    )
    .await;
    let parent = next(&mut calls).await;
    let output = text(&parent, "ralph-budget");
    assert!(output.contains("limit"), "{output}");
    assert!(text(&parent, "ralph-budget").encode_utf16().count() <= 96);
    assert!(text(&parent, "ralph-budget").ends_with("… [truncated]"));
    assert_eq!(
        history(&origin)
            .await
            .iter()
            .filter(|e| e["type"] == "tool-workflow/agent-start")
            .count(),
        1
    );
    parent
        .answer("The round limit stopped the loop with work remaining.")
        .await;
    ended(&origin).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn ralph_rejects_oversized_and_semantically_invalid_structured_handoffs() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"tool-ralph":{"maxRounds":2,"maxHandoffChars":220}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint, "standard").await;
    submit(&origin).await;
    let mut parent = next(&mut calls).await;
    let mut missing_evidence = report("complete", "An unsupported completion claim.");
    missing_evidence["evidence"] = json!([]);
    for (index, value) in [report("continue", &"x".repeat(300)), missing_evidence]
        .into_iter()
        .enumerate()
    {
        let id = format!("ralph-bad-handoff-{index}");
        mcp::tool_call(
            &parent,
            &id,
            "ralph",
            json!({"objective":OBJECTIVE,"maxRounds":2}),
        )
        .await;
        let round = next(&mut calls).await;
        worker(&round, 1);
        mcp::tool_call(&round, "ralph-invalid-report", "structured_output", value).await;
        parent = next(&mut calls).await;
        assert!(!text(&parent, &id).is_empty());
        assert_eq!(committed(&history(&origin).await, &id)["isError"], true);
        assert!(schema(&parent, "structured_output").is_none());
    }
    parent
        .answer("Both invalid Ralph handoffs were rejected.")
        .await;
    ended(&origin).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn code_mode_gets_the_canonical_ralph_result_and_minimal_keeps_it_absent() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"tool-ralph":{"maxRounds":2,"maxResultChars":96}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint, "code").await;
    submit(&origin).await;
    let parent = next(&mut calls).await;
    assert!(schema(&parent, "run_code").is_some());
    let code = format!("const value=await tools.ralph({{objective:{},maxRounds:1}});console.log('RALPH_CANONICAL '+JSON.stringify(value));", json!(OBJECTIVE));
    mcp::tool_call(
        &parent,
        "ralph-code",
        "run_code",
        json!({"code":code,"description":"Run one Ralph round and inspect its canonical result."}),
    )
    .await;
    let round = next(&mut calls).await;
    worker(&round, 1);
    let final_report = report(
        "complete",
        "Complete canonical result survives the rendering limit.",
    );
    mcp::tool_call(
        &round,
        "ralph-code-report",
        "structured_output",
        final_report.clone(),
    )
    .await;
    let parent = next(&mut calls).await;
    let printed = text(&parent, "ralph-code");
    let encoded = printed
        .split("RALPH_CANONICAL ")
        .nth(1)
        .unwrap_or_else(|| panic!("{printed}"));
    let canonical = serde_json::Deserializer::from_str(encoded)
        .into_iter::<Value>()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(canonical["kind"], "foreground");
    assert!(canonical["runId"].as_str().is_some_and(|id| !id.is_empty()));
    assert_eq!(canonical["agentsStarted"], 1);
    assert_eq!(
        canonical["result"],
        json!({"status":"complete","roundsStarted":1,"report":final_report})
    );
    parent
        .answer("Code Mode received the full canonical Ralph result.")
        .await;
    ended(&origin).await;
    stop(child).await;

    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (child, origin) = start(profile.path(), web.path(), &endpoint, "minimal").await;
    submit(&origin).await;
    let parent = next(&mut calls).await;
    assert!(schema(&parent, "ralph").is_none());
    parent
        .answer("The minimal preset has no Ralph consumer.")
        .await;
    ended(&origin).await;
    stop(child).await;
}
