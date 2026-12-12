//! Exact-caller inbox waits through the native Host and Code Mode worker.

use super::*;

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn event(mux: &mut WebSocketStream<TcpStream>, kind: &str, call: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let event = next_event(mux).await;
            if event["type"] == kind
                && (call.is_empty()
                    || event["data"]["subCallId"] == call
                    || event["data"]["callId"] == call)
            {
                return event;
            }
        }
    })
    .await
    .unwrap()
}

async fn submit(origin: &str, session: &str, text: &str, mode: &str) {
    let mut arguments = prompt(session, text);
    arguments["mode"] = json!(mode);
    let reply = rpc(origin, "session.prompt", text, arguments).await;
    assert_eq!(reply["ok"], true, "{reply}");
}

async fn open(origin: &str, id: &str, work: &Path) {
    let opened = rpc(
        origin,
        "session.create",
        id,
        json!({"sessionId":id,"cwd":work}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
}

#[tokio::test]
async fn code_wait_requires_new_exact_caller_next_step_input_in_one_root_call() {
    let work = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(work.path().join("index.html"), "<title>Agent wait</title>").unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        "tools:\n  mode: code\n",
    );
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), work.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    open(&origin, "wait-caller", work.path()).await;
    open(&origin, "wait-foreign", work.path()).await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, "wait-foreign", "Hold the foreign request", "queue").await;
    let foreign = next(&mut calls).await;
    submit(&origin, "wait-caller", "Wait twice in one program", "queue").await;
    let initial = next(&mut calls).await;
    submit(&origin, "wait-caller", "first caller steering", "steer").await;
    mcp::tool_call(
        &initial,
        "wait-code",
        "run_code",
        json!({"code":"const first = await tools.wait_agent({timeout_ms:10000}); const second = await tools.wait_agent({timeout_ms:10000}); return {first, second};","description":"Wait for two distinct caller inbox updates"}),
    )
    .await;
    let first = event(&mut mux, "tool/code-dispatch", "wait-code:code:1").await;
    assert_eq!(first["data"]["isError"], false);
    event(&mut mux, "tool/code-dispatch-start", "wait-code:code:2").await;
    submit(&origin, "wait-caller", "queued for the next turn", "queue").await;
    submit(&origin, "wait-foreign", "foreign steering", "steer").await;
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    submit(&origin, "wait-caller", "second caller steering", "steer").await;
    let resumed = next(&mut calls).await;
    let messages = resumed.payload["messages"].as_array().unwrap();
    let result = messages
        .iter()
        .find(|message| message["tool_call_id"] == "wait-code")
        .unwrap();
    assert_eq!(
        result["content"],
        "{\"first\":{\"timedOut\":false},\"second\":{\"timedOut\":false}}"
    );
    let serialized = resumed.payload["messages"].to_string();
    assert!(serialized.contains("first caller steering"));
    assert!(serialized.contains("second caller steering"));
    assert!(!serialized.contains("queued for the next turn"));
    assert!(!serialized.contains("foreign steering"));
    resumed.answer("Both inbox updates arrived.").await;
    assert_eq!(
        event(&mut mux, "turn/end", "").await["data"]["reason"]["kind"],
        "completed"
    );
    let queued = next(&mut calls).await;
    assert!(queued.payload["messages"]
        .to_string()
        .contains("queued for the next turn"));
    queued.answer("The queued turn is complete.").await;
    assert_eq!(
        event(&mut mux, "turn/end", "").await["data"]["reason"]["kind"],
        "completed"
    );
    let history = rpc(
        &origin,
        "session.history",
        "wait-history",
        json!({"sessionId":"wait-caller","maxMessages":100}),
    )
    .await;
    let transcript: Vec<_> = history_events(&history)
        .into_iter()
        .filter(|event| event["type"] == "tool/code-dispatch")
        .map(|event| json!([event["type"], event["data"]]))
        .collect();
    assert_eq!(
        json!(transcript),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-subagent-wait.json"))
            .unwrap()
    );
    drop(foreign);
    stop(child).await;
}

#[tokio::test]
async fn wait_rejects_fractional_timeout_and_cancels_without_a_model_continuation() {
    let work = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Agent wait cancellation</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    open(&origin, "wait-cancel", work.path()).await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(
        &origin,
        "wait-cancel",
        "Validate and cancel an inbox wait",
        "queue",
    )
    .await;
    let initial = next(&mut calls).await;
    mcp::tool_call(
        &initial,
        "invalid-wait",
        "wait_agent",
        json!({"timeout_ms":10000.5}),
    )
    .await;
    let rejected = next(&mut calls).await;
    let messages = rejected.payload["messages"].as_array().unwrap();
    assert_eq!(
        messages
            .iter()
            .find(|message| message["tool_call_id"] == "invalid-wait")
            .unwrap()["content"],
        "timeout_ms must be an integer from 10000 through 3600000"
    );
    mcp::tool_call(
        &rejected,
        "cancel-wait",
        "wait_agent",
        json!({"timeout_ms":10000}),
    )
    .await;
    event(&mut mux, "tool/call", "cancel-wait").await;
    let cancelled = rpc(
        &origin,
        "session.cancel",
        "cancel-wait",
        json!({"sessionId":"wait-cancel"}),
    )
    .await;
    assert_eq!(cancelled["ok"], true, "{cancelled}");
    assert_eq!(
        event(&mut mux, "turn/end", "").await["data"]["reason"]["kind"],
        "aborted"
    );
    assert!(timeout(Duration::from_millis(100), calls.recv())
        .await
        .is_err());
    stop(child).await;
}
