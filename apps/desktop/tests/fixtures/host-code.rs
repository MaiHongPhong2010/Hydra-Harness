//! Replay the public Code Mode tool through the native Host and its worker.

use super::*;

async fn start(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    let mut command = host_command(profile, web, endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    start_command(command).await
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) -> Value {
    timeout(WAIT, async {
        loop {
            let event = next_event(mux).await;
            if event["type"] == "turn/end" {
                return event;
            }
        }
    })
    .await
    .unwrap()
}

async fn submit(origin: &str, session: &str, turn: &str) {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            turn,
            prompt(session, "Run a program")
        )
        .await["ok"],
        true
    );
}

async fn program(call: &ModelCall, id: &str, source: &str) {
    mcp::tool_call(
        call,
        id,
        "run_code",
        json!({"code":source,"description":"Run the native Code Mode fixture"}),
    )
    .await;
}

fn result(call: &ModelCall) -> &str {
    let message = call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| !responses::is_time_context_message(message))
        .last()
        .unwrap();
    assert_eq!(message["role"], "tool");
    message["content"].as_str().unwrap()
}

fn tool_names(call: &ModelCall) -> Vec<&str> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn code_mode_runs_typescript_and_replays_only_the_curated_result() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let settings = profile.path().join("settings.yaml");
    fs::write(
        web.path().join("index.html"),
        "<title>Code Mode fixture</title>",
    )
    .unwrap();
    private_document(&settings, "tools:\n  mode: code\n");
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let opened = rpc(&origin, "session.create", "open", json!({"cwd":web.path()})).await;
    let id = opened["value"]["sessionId"].as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, id, "fixture").await;
    let initial = next(&mut calls).await;
    assert_eq!(tool_names(&initial), ["ask_user_question", "run_code"]);
    assert!(initial.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("todo_write"));
    mcp::tool_call(
        &initial,
        "direct",
        "todo_write",
        json!({"todos":[{"content":"Direct mutation","status":"completed"}]}),
    )
    .await;
    let rejected = next(&mut calls).await;
    assert_eq!(result(&rejected), "Unknown tool");
    program(
        &rejected,
        "compile",
        r#"
type Task = { content: string, status: 'completed' };
const entries: Task[] = [{ content: 'Typed task', status: 'completed' }];
await tools.todo_write({ todos: entries });
let imports = 'open';
try { await import('node:fs'); } catch { imports = 'blocked'; }
console.log('Code fixture', typeof process, typeof fetch, typeof require, imports);
return { count: entries.length };
"#,
    )
    .await;
    let executed = next(&mut calls).await;
    assert_eq!(
        result(&executed),
        "Code fixture undefined undefined undefined blocked\n{\"count\":1}"
    );
    assert!(!executed.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| {
            message["role"] == "tool"
                && message["content"].to_string().contains("Updated todo list")
        }));
    program(
        &executed,
        "memory",
        "return new ArrayBuffer(64 * 1024 * 1024);",
    )
    .await;
    let memory = next(&mut calls).await;
    assert!(
        result(&memory).to_lowercase().contains("out of memory"),
        "{}",
        result(&memory)
    );
    program(&memory, "deadline", "for (;;) {}").await;
    let bounded = timeout(Duration::from_secs(38), calls.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result(&bounded), "Code Mode execution timed out");
    program(&bounded, "fresh", "return 6 * 7;").await;
    let recovered = next(&mut calls).await;
    assert_eq!(result(&recovered), "42");
    recovered.answer("Done.").await;
    assert_eq!(ended(&mut mux).await["data"]["reason"]["kind"], "completed");
    let history = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":id}),
    )
    .await;
    let events = history_events(&history);
    let code_events: Vec<_> = events
        .iter()
        .filter(|event| {
            matches!(
                event["type"].as_str(),
                Some("todo/write" | "tool/code-dispatch-start" | "tool/code-dispatch")
            )
        })
        .map(|event| json!([event["type"], event["data"]]))
        .collect();
    assert_eq!(
        json!(code_events),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-code-mode.json")).unwrap()
    );
    stop(child).await;

    private_document(&settings, "tools:\n  mode: both\n");
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let reopened = rpc(&origin, "session.create", "reopen", json!({"sessionId":id})).await;
    assert_eq!(reopened["ok"], true);
    submit(&origin, id, "resume").await;
    let replayed = next(&mut calls).await;
    assert!(tool_names(&replayed).contains(&"todo_write"));
    assert!(tool_names(&replayed).contains(&"run_code"));
    let messages = replayed.payload["messages"].as_array().unwrap();
    for expected in ["Code Mode execution timed out", "42"] {
        assert!(
            messages
                .iter()
                .any(|message| message["role"] == "tool" && message["content"] == expected),
            "missing replayed tool output {expected}"
        );
    }
    replayed.finish().await;
    ended(&mut mux).await;
    stop(child).await;
}

async fn request_weather(calls: &mut mpsc::Receiver<ModelCall>, root: &str) {
    let first = next(calls).await;
    assert_eq!(tool_names(&first), ["ask_user_question", "run_code"]);
    assert!(!first.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains(mcp::TOOL));
    program(
        &first,
        "search",
        "return await tools.capability_search({query: 'weather'});",
    )
    .await;
    let found = next(calls).await;
    assert!(result(&found).contains(mcp::TOOL));
    assert!(!found.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains(mcp::TOOL));
    program(
        &found,
        "load",
        r#"
await tools.capability_load({names: ['mcp__fixture__lookup']});
return typeof tools.mcp__fixture__lookup;
"#,
    )
    .await;
    let loaded = next(calls).await;
    assert_eq!(result(&loaded), "undefined");
    assert!(loaded.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains(mcp::TOOL));
    program(
        &loaded,
        root,
        "const reply = await tools.mcp__fixture__lookup({city: 'Hue'}); return reply.content[0].text;",
    )
    .await;
}

#[tokio::test]
async fn code_subtasks_require_approval_and_recover_before_their_parent() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Code Mode approval fixture</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (url, mut mcp_requests) = mcp::mcp_server().await;
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"tools":{"mode":"code"},
        "mcp-servers":{"servers":[{"name":"fixture","enabled":true,"transport":"streamable-http",
            "url":url,"headers":{"authorization":"Bearer fixture-private-mcp"}}]}})
        .to_string(),
    );
    let (mut child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let created = rpc(&origin, "session.create", "open", json!({"cwd":web.path()})).await;
    let session = &created["value"]["sessionId"];
    let id = session.as_str().unwrap();
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, id, "allowed").await;
    request_weather(&mut calls, "weather").await;
    let pending = mcp::pending(&mut mux).await;
    assert_eq!(pending["payload"]["callId"], "weather:code:1");
    while let Ok(request) = mcp_requests.try_recv() {
        assert_ne!(request["method"], "tools/call");
    }
    assert_eq!(
        mcp::approval(&origin, &pending, "allowed-once", session).await,
        json!({"accepted":true})
    );
    let response = next(&mut calls).await;
    assert_eq!(result(&response), "Hue: sunny");
    response.finish().await;
    ended(&mut mux).await;
    assert_eq!(mcp_requests.try_recv().unwrap()["method"], "tools/call");

    submit(&origin, id, "cancel").await;
    request_weather(&mut calls, "cancel-weather").await;
    let pending = mcp::pending(&mut mux).await;
    assert_eq!(pending["payload"]["callId"], "cancel-weather:code:1");
    assert_eq!(
        rpc(
            &origin,
            "session.cancel",
            "cancel",
            json!({"sessionId":session})
        )
        .await["ok"],
        true
    );
    assert_eq!(ended(&mut mux).await["data"]["reason"]["kind"], "aborted");

    submit(&origin, id, "crash").await;
    request_weather(&mut calls, "interrupted-weather").await;
    let pending = mcp::pending(&mut mux).await;
    assert_eq!(pending["payload"]["callId"], "interrupted-weather:code:1");
    child.kill().await.unwrap();
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let reopened = rpc(
        &origin,
        "session.create",
        "reopen",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(reopened["ok"], true);
    submit(&origin, id, "resume").await;
    let replayed = next(&mut calls).await;
    assert!(replayed.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| {
            message["role"] == "tool"
                && message["content"] == "Host stopped before the tool reported an outcome"
        }));
    replayed.finish().await;
    ended(&mut mux).await;
    while let Ok(request) = mcp_requests.try_recv() {
        assert_ne!(request["method"], "tools/call");
    }
    let history = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":session,"maxMessages":100}),
    )
    .await;
    let events = history_events(&history);
    for call in ["cancel-weather", "interrupted-weather"] {
        let nested = format!("{call}:code:1");
        let sub = events
            .iter()
            .find(|event| {
                event["type"] == "tool/code-dispatch" && event["data"]["subCallId"] == nested
            })
            .unwrap();
        let parent = events
            .iter()
            .find(|event| {
                event["type"] == "tool/result"
                    && event["data"]["message"]["source"]["callId"] == call
            })
            .unwrap();
        assert_eq!(sub["data"]["isError"], true);
        assert_eq!(sub["data"]["parentCallId"], call);
        let approval = events
            .iter()
            .find(|event| event["type"] == "approval/asked" && event["data"]["callId"] == nested)
            .unwrap();
        let decided = events
            .iter()
            .find(|event| {
                event["type"] == "approval/decided" && event["data"]["id"] == approval["data"]["id"]
            })
            .unwrap();
        assert_eq!(decided["data"]["outcome"], "cancelled");
        assert!(decided["seq"].as_u64().unwrap() < sub["seq"].as_u64().unwrap());
        assert!(sub["seq"].as_u64().unwrap() < parent["seq"].as_u64().unwrap());
    }
    stop(child).await;
}
