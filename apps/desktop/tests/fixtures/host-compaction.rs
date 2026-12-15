//! Exercise durable replacement, overflow recovery and idle maintenance through native entry points.

use super::*;

fn configure(profile: &Path, endpoint: &str, compaction: Value, capacity: u64) {
    private_document(&profile.join("settings.yaml"), &json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":MODEL_ID,"contextWindow":capacity}],"retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},"compaction-basic":compaction,
    }).to_string());
}

fn configured(profile: &Path, work: &Path) -> Command {
    let mut command = headless(profile, work, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    command
}

async fn web(profile: &Path, endpoint: &str) -> (tempfile::TempDir, Child, String, String) {
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Compaction fixture</title>",
    )
    .unwrap();
    let (child, origin) = start_host(profile, assets.path(), endpoint).await;
    let list = rpc(&origin, "session.list", "list", json!({})).await;
    let id = list["value"]["items"][0]["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    (assets, child, origin, id)
}

async fn seed(profile: &Path, work: &Path, calls: &mut mpsc::Receiver<ModelCall>, text: &str) {
    let child = configured(profile, work).arg(text).spawn().unwrap();
    next_call(calls)
        .await
        .answer("Established background.")
        .await;
    let output = finish(child).await;
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn command(origin: &str, id: &str, line: &str) -> Value {
    rpc(
        origin,
        "commands/execute",
        "compact",
        json!({"args":{"agentId":id,"line":line}}),
    )
    .await
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    history_events(
        &rpc(
            origin,
            "session.history",
            "history",
            json!({"sessionId":id,"limit":500}),
        )
        .await,
    )
}

async fn wait_turn(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

fn summaries(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|event| event["type"] == "compaction/summary")
        .collect()
}

#[tokio::test]
async fn overflow_compacts_below_pressure_and_preserves_the_newest_tool_unit() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(
        profile.path(),
        &endpoint,
        json!({"maxTokens":64}),
        1_000_000,
    );
    let old = "HISTORICAL_DETAIL ".repeat(500);
    let child = configured(profile.path(), work.path())
        .arg(&old)
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    mcp::tool_call(
        &first,
        "current-tool",
        "todo_write",
        json!({"todos":[{"content":"Keep the newest tool unit","status":"in_progress"}]}),
    )
    .await;
    let failed = next_call(&mut calls).await;
    let tools = failed.payload["tools"].clone();
    failed.event(json!({"error":{"type":"context_length_exceeded","message":"provider-private-context"}})).await;
    drop(failed);
    let summary = next_call(&mut calls).await;
    assert_eq!(summary.payload["max_tokens"], 64);
    assert_eq!(summary.payload["tools"], tools);
    let input = summary.payload["messages"].as_array().unwrap();
    assert!(input.iter().any(|message| message["content"] == old));
    assert!(!input.iter().any(|message| message["role"] == "tool"));
    assert!(input.last().unwrap()["content"]
        .as_str()
        .unwrap()
        .starts_with("You are now acting as a compaction engine"));
    summary.answer("Preserve the requested task.").await;
    let recovered = next_call(&mut calls).await;
    let input = recovered.payload["messages"].as_array().unwrap();
    assert!(!input.iter().any(|message| message["content"] == old));
    assert!(input.iter().any(|message| message["content"]
        .as_str()
        .is_some_and(|s| s.contains("<compacted-summary>"))));
    let directory = input.last().unwrap();
    assert_eq!(directory["role"], "user");
    assert_eq!(directory["content"], working_directory_context(work.path()));
    let last = &input[input.len() - 2];
    assert_eq!(last["role"], "tool");
    assert_eq!(
        input[input.len() - 3]["tool_calls"][0]["id"],
        last["tool_call_id"]
    );
    recovered.answer("Recovered.").await;
    let output = finish(child).await;
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events = saved_events(profile.path(), &endpoint).await;
    assert_eq!(summaries(&events).len(), 1);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "turn/start")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "llm/retry")
            .count(),
        0
    );
    let observed: Vec<_> = events
        .iter()
        .filter_map(|event| match event["type"].as_str()? {
            "compaction/start" => Some(json!(["start", event["data"]["turn"].is_number()])),
            "compaction/summary" => Some(json!([
                "summary",
                event["data"]["shadowedSeqs"].as_array().unwrap().len(),
                event["data"]["provider"],
                event["data"]["maxTokens"]
            ])),
            "user/message" if event["surfaceOp"].is_object() => {
                Some(json!(["replacement", event["data"]["source"]["plugin"]]))
            }
            "compaction/end" => Some(json!(["end", event["data"].get("error").is_none()])),
            _ => None,
        })
        .collect();
    assert_eq!(
        json!(observed),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-compaction-turn.json"))
            .unwrap()
    );
}

#[tokio::test]
async fn manual_compaction_keeps_raw_provenance_private_and_replays_only_the_checkpoint() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(
        profile.path(),
        &endpoint,
        json!({"auto":false,"maxTokens":64}),
        131072,
    );
    let old = "OLD_CONTEXT ".repeat(800);
    seed(profile.path(), work.path(), &mut calls, &old).await;
    let (_assets, child, origin, id) = web(profile.path(), &endpoint).await;
    let list = rpc(
        &origin,
        "commands/list",
        "commands",
        json!({"args":{"agentId":id}}),
    )
    .await;
    assert!(list["value"]
        .as_array()
        .unwrap()
        .iter()
        .any(|command| command["name"] == "compact"));
    let bad = command(&origin, &id, "/compact extra").await;
    assert_eq!(
        bad["value"]["result"]["text"],
        "Usage: /compact (no arguments)"
    );
    let request = tokio::spawn({
        let origin = origin.clone();
        let id = id.clone();
        async move { command(&origin, &id, "/compact").await }
    });
    let summary = next_call(&mut calls).await;
    summary.event(json!({"choices":[{"delta":{"reasoning_content":"SUMMARY_PRIVATE_REASONING","content":"Keep the background."}}]})).await;
    summary.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"summary-tool","type":"function","function":{"name":"write","arguments":"{\"file_path\":\"must-not-exist.txt\",\"content\":\"bad\"}"}}]}}]})).await;
    summary.finish().await;
    let receipt = request.await.unwrap();
    assert_eq!(receipt["value"]["result"]["kind"], "success", "{receipt}");
    assert!(!work.path().join("must-not-exist.txt").exists());
    let events = history(&origin, &id).await;
    let saved = summaries(&events)[0];
    assert_eq!(receipt["value"]["result"]["sourceEventSeq"], saved["seq"]);
    assert_eq!(
        saved["data"]["sourceCommandId"],
        receipt["value"]["commandId"]
    );
    assert!(saved["data"]["rawOutput"]
        .as_array()
        .unwrap()
        .iter()
        .any(|block| block["type"] == "tool-call"));
    assert!(saved["data"]["summary"]
        .as_array()
        .unwrap()
        .iter()
        .all(|block| block["type"] == "text"));
    let start = events
        .iter()
        .find(|event| event["type"] == "compaction/start")
        .unwrap();
    assert!(start["data"]["turn"].is_null());
    stop(child).await;
    let (_assets, child, origin, reopened) = web(profile.path(), &endpoint).await;
    assert_eq!(id, reopened);
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "continue",
            prompt(&id, "Continue.")
        )
        .await["ok"],
        true
    );
    let next = next_call(&mut calls).await;
    let serialized = next.payload.to_string();
    assert!(serialized.contains("Keep the background."));
    assert!(!serialized.contains("OLD_CONTEXT"));
    assert!(!serialized.contains("SUMMARY_PRIVATE_REASONING"));
    assert!(!serialized.contains("summary-tool"));
    next.answer("Continued.").await;
    wait_turn(&mut mux).await;
    stop(child).await;
}

#[tokio::test]
async fn manual_compaction_reserves_idle_admission_and_cancel_closes_once() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, json!({"auto":false}), 131072);
    seed(
        profile.path(),
        work.path(),
        &mut calls,
        &"CANCEL_HISTORY ".repeat(500),
    )
    .await;
    let (_assets, child, origin, id) = web(profile.path(), &endpoint).await;
    let request = tokio::spawn({
        let origin = origin.clone();
        let id = id.clone();
        async move { command(&origin, &id, "/compact").await }
    });
    let held = next_call(&mut calls).await;
    let busy = command(&origin, &id, "/compact").await;
    assert_eq!(busy["value"]["result"]["kind"], "error");
    assert!(busy["value"]["result"]["text"]
        .as_str()
        .unwrap()
        .contains("not idle"));
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "blocked",
            prompt(&id, "Not admitted.")
        )
        .await["error"]["code"],
        "agent-busy"
    );
    assert_eq!(
        rpc(&origin, "session.cancel", "cancel", json!({"sessionId":id})).await["ok"],
        true
    );
    let receipt = request.await.unwrap();
    assert_eq!(receipt["value"]["result"]["text"], "Compaction cancelled.");
    drop(held);
    let events = history(&origin, &id).await;
    assert!(summaries(&events).is_empty());
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "compaction/start")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "compaction/end")
            .count(),
        1
    );
    assert!(!events
        .iter()
        .any(|event| event["data"]["content"][0]["text"] == "Not admitted."));
    stop(child).await;
}

#[tokio::test]
async fn failed_overflow_summary_preserves_the_original_provider_error_and_surface() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, json!({"maxTokens":64}), 131072);
    let old = "KEEP_ON_FAILURE ".repeat(500);
    let child = configured(profile.path(), work.path())
        .arg(&old)
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    mcp::tool_call(
        &first,
        "current-tool",
        "todo_write",
        json!({"todos":[{"content":"Pair","status":"in_progress"}]}),
    )
    .await;
    let failed = next_call(&mut calls).await;
    failed
        .event(json!({"error":{"type":"context_length_exceeded","message":"private"}}))
        .await;
    drop(failed);
    let summary = next_call(&mut calls).await;
    summary
        .event(json!({"error":{"type":"server_error","message":"private summary failure"}}))
        .await;
    drop(summary);
    let output = finish(child).await;
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("CONTEXT_WINDOW_EXCEEDED"));
    let events = saved_events(profile.path(), &endpoint).await;
    assert!(summaries(&events).is_empty());
    assert_eq!(
        events.last().unwrap()["data"]["reason"]["error"]["code"],
        "CONTEXT_WINDOW_EXCEEDED"
    );
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "user/message"
                && event["data"]["content"][0]["text"] == old)
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "compaction/end")
            .count(),
        1
    );
}

#[tokio::test]
async fn pressure_compacts_committed_history_before_the_next_model_request() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(
        profile.path(),
        &endpoint,
        json!({"maxTokens":64,"retainTokens":0,"headroomTokens":0}),
        10000,
    );
    let old = "PRESSURE_HISTORY ".repeat(1400);
    seed(profile.path(), work.path(), &mut calls, &old).await;
    let (_assets, child, origin, id) = web(profile.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "continue",
            prompt(&id, "Newest indivisible message.")
        )
        .await["ok"],
        true
    );
    let summary = next_call(&mut calls).await;
    assert!(summary.payload.to_string().contains("PRESSURE_HISTORY"));
    assert!(!summary
        .payload
        .to_string()
        .contains("Newest indivisible message."));
    summary.answer("Established background.").await;
    let next = next_call(&mut calls).await;
    assert!(!next.payload.to_string().contains("PRESSURE_HISTORY"));
    assert!(next
        .payload
        .to_string()
        .contains("Newest indivisible message."));
    next.answer("Continued.").await;
    wait_turn(&mut mux).await;
    assert_eq!(summaries(&history(&origin, &id).await).len(), 1);
    stop(child).await;
}

#[tokio::test]
async fn empty_manual_history_has_a_durable_command_receipt_without_a_model_call() {
    let profile = tempfile::tempdir().unwrap();
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Empty history</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), assets.path(), &endpoint).await;
    let id = "empty-compact";
    assert_eq!(
        rpc(
            &origin,
            "session.create",
            "create",
            json!({"sessionId":id,"cwd":assets.path()})
        )
        .await["ok"],
        true
    );
    let result = command(&origin, id, "/compact").await;
    assert_eq!(
        result["value"]["result"],
        json!({"kind":"success","text":"No compactable history yet."})
    );
    let events = history(&origin, id).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "command/run")
            .count(),
        1
    );
    assert_eq!(events.last().unwrap()["type"], "command/done");
    assert!(!events
        .iter()
        .any(|event| event["type"] == "compaction/start"));
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn restart_closes_orphan_maintenance_and_recovers_only_an_incomplete_physical_tail() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, json!({"auto":false}), 131072);
    seed(
        profile.path(),
        work.path(),
        &mut calls,
        &"RESTART_HISTORY ".repeat(500),
    )
    .await;
    let (assets, mut child, origin, id) = web(profile.path(), &endpoint).await;
    let request = tokio::spawn({
        let origin = origin.clone();
        let id = id.clone();
        async move {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .post(format!("{origin}/api/commands/execute"))
                .header("origin", &origin)
                .json(
                    &json!({"type":"client-request","method":"commands/execute","rpcId":"abandoned",
                    "payload":{"args":{"agentId":id,"line":"/compact"}}}),
                )
                .send()
                .await
        }
    });
    let held = next_call(&mut calls).await;
    let before = history(&origin, &id).await;
    let orphan = before
        .iter()
        .find(|event| event["type"] == "compaction/start")
        .unwrap()["data"]
        .clone();
    child.kill().await.unwrap();
    request.abort();
    drop(held);
    let path = transcript_path(profile.path(), &id);
    let mut tail = checksummed_frame(
        json!({"type":"session/title","seq":before.len(),"time":1,"data":{"title":"unfinished"}}),
    );
    tail.truncate(tail.len() - 4);
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&tail)
        .unwrap();
    let (child, origin) = start_host(profile.path(), assets.path(), &endpoint).await;
    let interrupted_bytes = fs::read(&path).unwrap();
    assert_eq!(history(&origin, &id).await, before);
    assert_eq!(fs::read(&path).unwrap(), interrupted_bytes);
    let before_len = fs::metadata(&path).unwrap().len();
    let request = tokio::spawn({
        let origin = origin.clone();
        let id = id.clone();
        async move { command(&origin, &id, "/compact").await }
    });
    let summary = next_call(&mut calls).await;
    summary.answer("Recovered background.").await;
    assert_eq!(request.await.unwrap()["value"]["result"]["kind"], "success");
    let events = history(&origin, &id).await;
    assert!(events.iter().any(|event| event["type"] == "compaction/end"
        && event["data"]["compactionId"] == orphan["compactionId"]
        && event["data"]["error"] == "Compaction interrupted by restart"));
    assert!(events.iter().any(|event| event["type"] == "command/done"
        && event["data"]["commandId"] == orphan["sourceCommandId"]));
    assert!(!events
        .iter()
        .any(|event| event["type"] == "session/title" && event["data"]["title"] == "unfinished"));
    stop(child).await;
    let invalid = checksummed_frame(json!({"type":"user/message","seq":events.len(),"time":1,
        "data":{"id":"invalid-replacement","role":"user","content":[{"type":"text","text":"bad"}],"source":{"kind":"user"}},
        "surfaceOp":{"op":"replace","start":999999,"end":999999},"sourceEventSeqs":[999999]}));
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(&invalid)
        .unwrap();
    let corrupt = fs::read(&path).unwrap();
    assert!(corrupt.len() as u64 > before_len);
    let (child, origin) = start_host(profile.path(), assets.path(), &endpoint).await;
    assert_eq!(command(&origin, &id, "/compact").await["ok"], false);
    assert_eq!(fs::read(&path).unwrap(), corrupt);
    stop(child).await;
}

#[tokio::test]
async fn compaction_configuration_rejects_incomplete_pairs_and_conflicting_policies_before_dispatch(
) {
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    for invalid in [
        json!({"retainRatio":0.8}),
        json!({"retainRatio":0.2,"retainTokens":0}),
        json!({"summarizationProvider":""}),
        json!({"auto":null}),
        json!({"maxTokens":0}),
        json!({"unknown":true}),
        json!({"modelPolicies":[{"provider":"fixture","model":MODEL_ID},{"provider":"fixture","model":MODEL_ID}]}),
        json!({"modelPolicies":[{"provider":"fixture","model":MODEL_ID,"summarizationModel":"aux"}]}),
        json!({"modelPolicies":[{"provider":"fixture","model":MODEL_ID,"thresholdRatio":0.05}]}),
    ] {
        let profile = tempfile::tempdir().unwrap();
        configure(profile.path(), &endpoint, invalid.clone(), 131072);
        fixture_title_composition(profile.path());
        let before = fs::read(profile.path().join("settings.yaml")).unwrap();
        let output = finish(
            configured(profile.path(), work.path())
                .arg("Do not dispatch.")
                .spawn()
                .unwrap(),
        )
        .await;
        assert_eq!(
            output.status.code(),
            Some(1),
            "{invalid}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read(profile.path().join("settings.yaml")).unwrap(),
            before
        );
        assert!(calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn exact_target_policy_routes_summary_and_bounds_consecutive_overflow_recovery() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_with_ids(&[MODEL_ID, "summary-model"]).await;
    configure(
        profile.path(),
        &endpoint,
        json!({"maxTokens":512,"maxOverflowRetries":4,
        "modelPolicies":[{"provider":"fixture","model":MODEL_ID,"summarizationProvider":"fixture","summarizationModel":"summary-model","maxTokens":33,"maxOverflowRetries":1}]}),
        131072,
    );
    let path = profile.path().join("settings.yaml");
    let mut settings: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    settings["llm-pi-ai"]["providers"]["fixture"]["models"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"summary-model"}));
    private_document(&path, &settings.to_string());
    let child = configured(profile.path(), work.path())
        .arg("EXACT_TARGET_HISTORY ".repeat(500))
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    mcp::tool_call(
        &first,
        "paired",
        "todo_write",
        json!({"todos":[{"content":"Pair","status":"in_progress"}]}),
    )
    .await;
    let failed = next_call(&mut calls).await;
    failed
        .event(json!({"error":{"type":"context_length_exceeded"}}))
        .await;
    drop(failed);
    let summary = next_call(&mut calls).await;
    assert_eq!(summary.payload["model"], "summary-model");
    assert_eq!(summary.payload["max_tokens"], 33);
    summary.answer("Retain the task.").await;
    let final_request = next_call(&mut calls).await;
    assert_eq!(final_request.payload["model"], MODEL_ID);
    final_request
        .event(json!({"error":{"type":"context_length_exceeded"}}))
        .await;
    drop(final_request);
    assert_eq!(finish(child).await.status.code(), Some(1));
    let events = saved_events(profile.path(), &endpoint).await;
    assert_eq!(summaries(&events).len(), 1);
    assert_eq!(summaries(&events)[0]["data"]["model"], "summary-model");
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn imported_empty_assistant_records_do_not_add_context_tokens_or_model_messages() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    configure(profile.path(), &endpoint, json!({"auto":false}), 131072);
    let old = "EMPTY_ASSISTANT_HISTORY ".repeat(500);
    seed(profile.path(), work.path(), &mut calls, &old).await;
    let (assets, child, origin, id) = web(profile.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "next",
            prompt(&id, "Current work")
        )
        .await["ok"],
        true
    );
    next_call(&mut calls).await.answer("Newest tail.").await;
    wait_turn(&mut mux).await;
    stop(child).await;
    let path = transcript_path(profile.path(), &id);
    let decoded = zstd::stream::decode_all(fs::read(&path).unwrap().as_slice()).unwrap();
    let mut rows: Vec<Value> = std::str::from_utf8(&decoded)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let empty = rows
        .iter_mut()
        .find(|event| event["type"] == "assistant/message")
        .unwrap();
    empty["data"]["message"]["content"] = json!([]);
    empty["sourceEventSeqs"] = json!([]);
    let empty_seq = empty["seq"].clone();
    let encoded: Vec<u8> = rows.into_iter().flat_map(checksummed_frame).collect();
    fs::write(&path, encoded).unwrap();
    let (child, origin) = start_host(profile.path(), assets.path(), &endpoint).await;
    let request = tokio::spawn({
        let origin = origin.clone();
        let id = id.clone();
        async move { command(&origin, &id, "/compact").await }
    });
    let summary = next_call(&mut calls).await;
    assert!(!summary.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "assistant"));
    summary.answer("Background.").await;
    assert_eq!(request.await.unwrap()["value"]["result"]["kind"], "success");
    let events = history(&origin, &id).await;
    let summary = summaries(&events)[0];
    assert!(summary["data"]["shadowedSeqs"]
        .as_array()
        .unwrap()
        .contains(&empty_seq));
    let shadowed = summary["data"]["shadowedSeqs"].as_array().unwrap();
    let contexts: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "user/message"
                && (event["data"]["source"]["kind"] == "time-context"
                    || event["data"]["source"]["sections"]
                        .as_array()
                        .is_some_and(|sections| {
                            sections
                                .iter()
                                .any(|section| section["name"] == "working-directory:current")
                        }))
                && shadowed.contains(&event["seq"])
        })
        .collect();
    assert_eq!(contexts.len(), 2);
    let context_tokens: u64 = contexts
        .iter()
        .map(|event| {
            4 + event["data"]["content"]
                .as_array()
                .unwrap()
                .iter()
                .map(|part| {
                    4 + (part["text"].as_str().unwrap().encode_utf16().count() as u64).div_ceil(4)
                })
                .sum::<u64>()
        })
        .sum();
    assert_eq!(
        summary["data"]["shadowedTokenCount"],
        old.len().div_ceil(4) as u64 + 8 + 11 + context_tokens
    );
    stop(child).await;
}
