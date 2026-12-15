//! Exercise terminal model reasons through real workspace tools and durable replay.

use super::*;

async fn start(
    profile: &Path,
    work: &Path,
    endpoint: &str,
    id: &str,
) -> (Child, String, WebSocketStream<TcpStream>) {
    fs::write(
        work.join("index.html"),
        "<title>Loop finish reasons</title>",
    )
    .unwrap();
    let (child, origin) = start_host(profile, work, endpoint).await;
    let registered = rpc(
        &origin,
        "workspace.create",
        "finish-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(registered["ok"], true, "{registered}");
    let workspace = &registered["value"]["workspace"]["workspaceId"];
    let created = rpc(
        &origin,
        "session.create",
        "finish-session",
        json!({"sessionId":id,"workspaceId":workspace}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let events = socket(&origin, "events.host").await;
    (child, origin, events)
}

async fn submit(origin: &str, id: &str, text: &str) {
    let response = rpc(origin, "session.prompt", text, prompt(id, text)).await;
    assert_eq!(response["ok"], true, "{response}");
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn idle(events: &mut WebSocketStream<TcpStream>, id: &str) {
    let mut started = false;
    loop {
        let event = next_frame(events).await;
        if event["type"] == "host/session-status" && event["sessionId"] == id {
            if event["running"] == true {
                started = true;
            }
            if started && event["running"] == false {
                return;
            }
        }
    }
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let result = rpc(
        origin,
        "session.history",
        "finish-history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["value"]["hasMore"], false);
    history_events(&result)
}

fn calls(id: &str, file: &str) -> Value {
    json!([
        {"index":0,"id":format!("{id}-todo"),"function":{"name":"todo_write","arguments":json!({"todos":[{"content":"Keep the terminal reason","status":"completed"}]}).to_string()}},
        {"index":1,"id":format!("{id}-write"),"function":{"name":"write","arguments":json!({"file_path":file,"content":"written after a stop finish\n"}).to_string()}}
    ])
}

#[tokio::test]
async fn normal_stop_with_complete_tool_calls_executes_tools_and_continues_the_turn() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut model_calls) = start_model().await;
    let id = "stop-with-tools";
    let (child, origin, mut events) = start(profile.path(), work.path(), &endpoint, id).await;
    submit(&origin, id, "Write the file and record completion.").await;
    let call = next(&mut model_calls).await;
    call.event(json!({"choices":[{"delta":{"tool_calls":calls("stopped", "stop-result.txt")},"finish_reason":"stop"}]})).await;
    call.send("data: [DONE]\n\n").await;
    drop(call);

    let resumed = next(&mut model_calls).await;
    assert_eq!(
        fs::read_to_string(work.path().join("stop-result.txt")).unwrap(),
        "written after a stop finish\n"
    );
    let results: Vec<_> = resumed.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect();
    assert_eq!(results.len(), 2);
    assert!(results[0]["content"]
        .as_str()
        .unwrap()
        .contains("Updated todo list"));
    assert!(results[1]["content"]
        .as_str()
        .unwrap()
        .contains("Created file"));
    let encoded = fs::read(transcript_path(profile.path(), id)).unwrap();
    let mut remaining = encoded.as_slice();
    let mut final_tool_frame = None;
    while !remaining.is_empty() {
        let mut decoder = zstd::stream::read::Decoder::with_buffer(remaining)
            .unwrap()
            .single_frame();
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut bytes).unwrap();
        remaining = decoder.finish();
        let rows: Vec<Value> = bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
        if rows.iter().any(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["source"]["callId"] == "stopped-write"
        }) {
            final_tool_frame = Some(rows);
        }
    }
    let final_tool_frame = final_tool_frame.expect("the final tool result was durable before continuation");
    assert_eq!(final_tool_frame.last().unwrap()["type"], "step/end");
    assert_eq!(final_tool_frame.last().unwrap()["data"]["step"], 1);
    assert_eq!(final_tool_frame.iter().filter(|event| event["type"] == "tool/result").count(), 1);
    resumed.answer("Both tools completed after stop.").await;
    idle(&mut events, id).await;
    let saved = history(&origin, id).await;
    assert_eq!(
        saved
            .iter()
            .filter(|event| event["type"] == "tool/call")
            .count(),
        2
    );
    let results: Vec<_> = saved
        .iter()
        .filter(|event| event["type"] == "tool/result")
        .collect();
    assert_eq!(results.len(), 2);
    assert!(results
        .iter()
        .all(|event| event["data"]["message"]["content"][0]["isError"] == false));
    assert_eq!(
        saved
            .iter()
            .filter(|event| event["type"] == "todo/write")
            .count(),
        1
    );
    assert_eq!(
        saved
            .iter()
            .filter(|event| event["type"] == "step/start")
            .map(|event| event["data"]["step"].clone())
            .collect::<Vec<_>>(),
        [json!(1), json!(2)]
    );
    assert_eq!(
        saved
            .iter()
            .filter(|event| event["type"] == "turn/end")
            .map(|event| event["data"]["reason"]["kind"].clone())
            .collect::<Vec<_>>(),
        [json!("completed")]
    );
    assert!(model_calls.try_recv().is_err());
    stop(child).await;

    let (child, reopened) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history(&reopened, id).await, saved);
    stop(child).await;
}

#[tokio::test]
async fn max_tokens_keeps_safe_text_without_dispatching_even_complete_tool_arguments() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut model_calls) = start_model().await;
    let id = "truncated-tools";
    let (child, origin, mut events) = start(profile.path(), work.path(), &endpoint, id).await;
    submit(&origin, id, "The capped call must not write.").await;
    let call = next(&mut model_calls).await;
    call.event(json!({"choices":[{"delta":{"content":"Keep this partial reply.","tool_calls":calls("capped", "must-not-write.txt")},"finish_reason":"length"}]})).await;
    call.send("data: [DONE]\n\n").await;
    drop(call);
    idle(&mut events, id).await;
    assert!(model_calls.try_recv().is_err());
    assert!(!work.path().join("must-not-write.txt").exists());
    let saved = history(&origin, id).await;
    assert!(!saved.iter().any(|event| matches!(
        event["type"].as_str(),
        Some("tool/call" | "tool/result" | "todo/write")
    )));
    let assistant = saved
        .iter()
        .find(|event| event["type"] == "assistant/message")
        .unwrap();
    assert_eq!(
        assistant["data"]["message"]["content"],
        json!([{"type":"text","text":"Keep this partial reply."}])
    );
    assert_eq!(
        saved
            .iter()
            .find(|event| event["type"] == "turn/end")
            .unwrap()["data"]["reason"]["kind"],
        "max-tokens"
    );

    submit(&origin, id, "Continue safely after the cap.").await;
    let resumed = next(&mut model_calls).await;
    let messages = resumed.payload["messages"].as_array().unwrap();
    assert!(messages.iter().any(|message| message["role"] == "assistant"
        && message["content"] == "Keep this partial reply."));
    assert!(!messages
        .iter()
        .any(|message| message["role"] == "tool" || message.get("tool_calls").is_some()));
    assert!(!resumed.payload["messages"]
        .to_string()
        .contains("must-not-write.txt"));
    resumed.answer("The follow-up has balanced history.").await;
    idle(&mut events, id).await;
    let continued = history(&origin, id).await;
    assert_eq!(
        continued
            .iter()
            .filter(|event| event["type"] == "turn/end")
            .map(|event| event["data"]["reason"]["kind"].clone())
            .collect::<Vec<_>>(),
        [json!("max-tokens"), json!("completed")]
    );
    assert!(!work.path().join("must-not-write.txt").exists());
    stop(child).await;
}
