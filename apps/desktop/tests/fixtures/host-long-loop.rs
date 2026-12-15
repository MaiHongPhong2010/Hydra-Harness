//! Run changing workspace tools beyond the former step limit and preserve queue cancellation.

use super::*;

async fn start(profile: &Path, work: &Path, endpoint: &str) -> (Child, String) {
    fs::write(work.join("index.html"), "<title>Long agent loop</title>").unwrap();
    start_host(profile, work, endpoint).await
}

async fn create(origin: &str, work: &Path, session: &str) {
    let registration = rpc(
        origin,
        "workspace.create",
        "loop-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(registration["ok"], true, "{registration}");
    let workspace = &registration["value"]["workspace"]["workspaceId"];
    assert!(workspace.is_string(), "{registration}");
    let opened = rpc(
        origin,
        "session.create",
        "loop-session",
        json!({"sessionId":session,"workspaceId":workspace}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
}

async fn submit(origin: &str, session: &str, text: &str, mode: &str) {
    let mut request = prompt(session, text);
    request["mode"] = json!(mode);
    let result = rpc(origin, "session.prompt", text, request).await;
    assert_eq!(result["ok"], true, "{result}");
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn invoke(call: &ModelCall, id: &str, name: &str, arguments: Value) {
    assert!(
        call.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == name),
        "tool {name} is absent: {}",
        call.payload
    );
    mcp::tool_call(call, id, name, arguments).await;
}

fn result(call: &ModelCall) -> &str {
    let message = call.payload["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(message["role"], "tool", "{message}");
    message["content"].as_str().unwrap()
}

async fn idle(host: &mut WebSocketStream<TcpStream>, session: &str) {
    loop {
        let frame = next_frame(host).await;
        if frame["type"] == "host/session-status"
            && frame["sessionId"] == session
            && frame["running"] == false
        {
            return;
        }
    }
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "long-loop-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    history_events(&response)
}

fn steps(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| event["type"] == "step/start")
        .map(|event| event["data"]["step"].clone())
        .collect()
}

fn tool_results(events: &[Value]) -> Vec<&Value> {
    events
        .iter()
        .filter(|event| event["type"] == "tool/result")
        .map(|event| {
            let result = &event["data"]["message"]["content"][0];
            assert_ne!(result["isError"], true, "{event}");
            result
        })
        .collect()
}

#[tokio::test]
async fn changing_workspace_tools_complete_twenty_nine_steps_and_replay_the_entire_turn() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let mut host = socket(&origin, "events.host").await;
    let session = "long-workspace-turn";
    create(&origin, work.path(), session).await;
    submit(
        &origin,
        session,
        "Write and verify fourteen distinct files",
        "queue",
    )
    .await;
    let mut call = next(&mut calls).await;
    let mut transcript = Vec::new();
    for cycle in 1..=14 {
        let file = format!("item-{cycle:02}.txt");
        let contents = format!("verified item {cycle}\n");
        let write_id = format!("write-{cycle:02}");
        let write_args = json!({"file_path":file,"content":contents});
        invoke(&call, &write_id, "write", write_args.clone()).await;
        let written = next(&mut calls).await;
        assert!(
            result(&written).contains("Created file"),
            "{}",
            result(&written)
        );
        assert_eq!(
            fs::read_to_string(work.path().join(&file)).unwrap(),
            contents
        );
        transcript.push(json!({"callId":write_id,"name":"write","arguments":write_args,"result":result(&written)}));
        let read_id = format!("read-{cycle:02}");
        let read_args = json!({"file_path":file});
        invoke(&written, &read_id, "read", read_args.clone()).await;
        call = next(&mut calls).await;
        assert!(
            result(&call).contains(&format!("1: verified item {cycle}")),
            "{}",
            result(&call)
        );
        transcript.push(
            json!({"callId":read_id,"name":"read","arguments":read_args,"result":result(&call)}),
        );
    }
    call.answer("Verified all fourteen files in one uninterrupted turn.")
        .await;
    idle(&mut host, session).await;
    let events = history(&origin, session).await;
    let observed_steps = steps(&events);
    assert_eq!(
        observed_steps,
        (1..=29).map(Value::from).collect::<Vec<_>>()
    );
    assert_eq!(tool_results(&events).len(), 28);
    for step in [8, 9, 28] {
        assert!(events
            .iter()
            .any(|event| event["type"] == "tool/result" && event["data"]["step"] == step));
    }
    let finished = events
        .iter()
        .rev()
        .find(|event| event["type"] == "turn/end")
        .unwrap();
    assert_eq!(finished["data"]["reason"]["kind"], "completed");
    let assistant = events
        .iter()
        .rev()
        .find(|event| event["type"] == "assistant/message")
        .unwrap();
    let content = assistant["data"]["message"]["content"].clone();
    assert_eq!(
        content,
        json!([{"type":"text","text":"Verified all fourteen files in one uninterrupted turn."}])
    );
    assert!(calls.try_recv().is_err());
    drop(host);
    stop(child).await;
    let path = transcript_path(profile.path(), session);
    let durable_bytes = fs::read(&path).unwrap();
    let (restarted, origin) = start(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history(&origin, session).await, events);
    assert_eq!(fs::read(&path).unwrap(), durable_bytes);
    assert!(calls.try_recv().is_err());
    stop(restarted).await;
    let actual = json!({"steps":observed_steps,"tools":transcript,"assistant":content,"end":finished["data"]["reason"]});
    let expected = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-long-loop.json"),
    )
    .unwrap();
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(&expected).unwrap(),
        "actual assembled long-loop transcript:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

#[tokio::test]
async fn mutations_recheck_files_keep_a_full_read_and_replay_tool_results() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let path = work.path().join("items.txt");
    let initial = (1..=80)
        .map(|n| format!("item {n:03}\n"))
        .collect::<String>();
    fs::write(&path, &initial).unwrap();
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let mut host = socket(&origin, "events.host").await;
    let session = "observed-results";
    create(&origin, work.path(), session).await;
    submit(&origin, session, "Verify changes to items.txt", "queue").await;
    let mut call = next(&mut calls).await;
    let read = json!({"file_path":"items.txt"});
    invoke(&call, "first", "read", read.clone()).await;
    call = next(&mut calls).await;
    assert!(result(&call).contains("item 080"));
    invoke(&call, "same", "read", read.clone()).await;
    call = next(&mut calls).await;
    let same = result(&call).to_owned();
    fs::write(&path, initial.replace("item 040", "outside")).unwrap();
    invoke(
        &call,
        "stale",
        "edit",
        json!({"file_path":"items.txt","old_string":"item 040","new_string":"wrong"}),
    )
    .await;
    call = next(&mut calls).await;
    assert!(result(&call).contains("Read the current file version"));
    invoke(&call, "external", "read", read.clone()).await;
    call = next(&mut calls).await;
    let external = result(&call).to_owned();
    invoke(
        &call,
        "edit",
        "edit",
        json!({"file_path":"items.txt","old_string":"outside","new_string":"changed"}),
    )
    .await;
    call = next(&mut calls).await;
    let saved = result(&call).to_owned();
    invoke(
        &call,
        "forced",
        "read",
        json!({"file_path":"items.txt","full":true}),
    )
    .await;
    call = next(&mut calls).await;
    let actual = json!({"same":same,"external":external,"saved":saved,
        "complete":result(&call).contains("1: item 001") && result(&call).contains("40: changed") && result(&call).contains("80: item 080")});
    call.answer("Checked.").await;
    idle(&mut host, session).await;
    let before = history(&origin, session).await;
    let kinds: Vec<_> = before
        .iter()
        .filter(|e| e["type"] == "tool/result")
        .map(|e| e["data"]["meta"]["mutation"]["kind"].clone())
        .collect();
    assert_eq!(
        json!(kinds),
        json!(["full", "unchanged", null, "delta", "verified", "full"])
    );
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        initial.replace("item 040", "changed")
    );
    drop(host);
    stop(child).await;
    let (restart, origin) = start(profile.path(), work.path(), &endpoint).await;
    assert_eq!(history(&origin, session).await, before);
    stop(restart).await;
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-mutations.json")).unwrap();
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn queued_human_and_steering_survive_cancellation_after_the_ninth_real_tool() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), work.path(), &endpoint).await;
    let mut host = socket(&origin, "events.host").await;
    let session = "long-cancelled-turn";
    create(&origin, work.path(), session).await;
    submit(
        &origin,
        session,
        "Start a changing workspace operation",
        "queue",
    )
    .await;
    let mut held = next(&mut calls).await;
    for step in 1..=9 {
        let file = format!("before-cancel-{step:02}.txt");
        let contents = format!("completed operation {step}\n");
        invoke(
            &held,
            &format!("before-cancel-{step:02}"),
            "write",
            json!({"file_path":file,"content":contents}),
        )
        .await;
        held = next(&mut calls).await;
        assert!(result(&held).contains("Created file"), "{}", result(&held));
        assert_eq!(
            fs::read_to_string(work.path().join(file)).unwrap(),
            contents
        );
    }
    submit(&origin, session, "Keep this human message queued", "queue").await;
    submit(&origin, session, "Steer after the ninth operation", "steer").await;
    invoke(
        &held,
        "read-after-steering",
        "read",
        json!({"file_path":"before-cancel-09.txt"}),
    )
    .await;
    let steered = next(&mut calls).await;
    assert_eq!(
        model_inputs(&steered),
        [
            "Start a changing workspace operation",
            working_directory_context(work.path()).as_str(),
            "Steer after the ninth operation"
        ]
    );
    let read_result = steered.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| {
            message["role"] == "tool" && message["tool_call_id"] == "read-after-steering"
        })
        .unwrap();
    assert!(read_result["content"]
        .as_str()
        .unwrap()
        .contains("completed operation 9"));
    let cancelled = rpc(
        &origin,
        "session.cancel",
        "cancel-long-loop",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(cancelled["ok"], true, "{cancelled}");
    idle(&mut host, session).await;
    drop(steered);
    let events = history(&origin, session).await;
    assert_eq!(
        steps(&events),
        (1..=11).map(Value::from).collect::<Vec<_>>()
    );
    assert_eq!(tool_results(&events).len(), 10);
    let ending = events
        .iter()
        .rev()
        .find(|event| event["type"] == "turn/end")
        .unwrap();
    assert_eq!(
        ending["data"]["reason"],
        json!({"kind":"aborted","reason":{"kind":"user"}})
    );
    let mut mux = socket(&origin, "events.mux").await;
    let queued = next_queue(&mut mux, 1).await;
    assert_eq!(queued[0]["placement"], "queued");
    assert_eq!(
        queued[0]["message"]["content"],
        json!([{"type":"text","text":"Keep this human message queued"}])
    );
    assert!(calls.try_recv().is_err());
    drop(mux);
    drop(host);
    stop(child).await;
    let (restarted, origin) = start(profile.path(), work.path(), &endpoint).await;
    create(&origin, work.path(), session).await;
    assert_eq!(history(&origin, session).await, events);
    let mut reconnected = socket(&origin, "events.mux").await;
    assert_eq!(next_queue(&mut reconnected, 1).await, queued);
    assert!(calls.try_recv().is_err());
    drop(reconnected);
    stop(restarted).await;
}
