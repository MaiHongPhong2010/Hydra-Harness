//! Drive ACP sessions over stdio with a keyless local model and MCP peer.

use super::{jsonrpc::Peer, *};

async fn start(profile: &Path, endpoint: &str) -> Peer {
    let mut peer = Peer::start("acp", profile, endpoint);
    peer.send(
        1,
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{}}),
    )
    .await;
    assert_eq!(
        peer.frame().await["result"],
        json!({
            "protocolVersion":1,"agentInfo":{"name":"hydra-harness-acp","version":"0.0.1"},
            "agentCapabilities":{"loadSession":false,"promptCapabilities":{"image":true,"audio":false,"embeddedContext":false}},
            "authMethods":[]
        })
    );
    peer
}

async fn session(peer: &mut Peer, id: u64, cwd: &Path) -> String {
    peer.send(id, "session/new", json!({"cwd":cwd,"mcpServers":[]}))
        .await;
    let frame = peer.frame().await;
    assert_eq!(frame["id"], id);
    assert!(frame.get("error").is_none(), "{frame}");
    frame["result"]["sessionId"].as_str().unwrap().to_owned()
}

async fn prompt(peer: &mut Peer, id: u64, session: &str, text: &str) {
    peer.send(
        id,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":text}]}),
    )
    .await;
}

async fn next_call(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn text(call: &ModelCall, value: &str) {
    call.event(json!({"choices":[{"delta":{"content":value}}]}))
        .await;
}

#[tokio::test]
async fn acp_admits_images_and_publishes_only_committed_assistant_text() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut peer = start(profile.path(), &endpoint).await;
    let id = session(&mut peer, 2, work.path()).await;

    peer.send(
        3,
        "session/prompt",
        json!({"sessionId":id,"prompt":[
            {"type":"text","text":"Ignore this"},
            {"type":"image","data":"invalid","mimeType":"image/png"}
        ]}),
    )
    .await;
    assert_eq!(peer.frame().await["error"]["code"], -32602);
    assert!(calls.try_recv().is_err());
    peer.send(4, "session/prompt", json!({"sessionId":id,"prompt":[
        {"type":"text","text":"Look."},{"type":"resource_link","name":"note","uri":"file:///note"},
        {"type":"image","data":PNG,"mimeType":"image/png"},{"type":"text","text":"Thanks."}
    ]})).await;
    let call = next_call(&mut calls).await;
    let users: Vec<_> = call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user" && !responses::is_time_context_message(message))
        .collect();
    assert_eq!(users.len(), 2);
    assert_eq!(
        users[1],
        &json!({"role":"user","content":working_directory_context(work.path())})
    );
    let blocks = &users[0]["content"];
    assert_eq!(
        blocks[0]["text"],
        "Look.\n[resource_link name=\"note\" uri=\"file:///note\"]\n"
    );
    assert_eq!(
        blocks[1]["image_url"]["url"],
        format!("data:image/webp;base64,{NORMALIZED_PNG_WEBP}")
    );
    assert_eq!(blocks[2]["text"], "Thanks.");
    text(&call, "Image ").await;
    assert!(timeout(Duration::from_millis(100), peer.frame())
        .await
        .is_err());
    text(&call, "saved.").await;
    call.finish().await;
    let mut update = peer.frame().await;
    assert_eq!(update["params"]["sessionId"], id);
    update["params"]["sessionId"] = json!("session");
    let reply = peer.frame().await;
    assert_eq!(
        json!([update, reply]),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-acp-turn.json")).unwrap()
    );
    peer.eof().await;

    let events = headless::saved_events(profile.path(), &endpoint).await;
    let user = events
        .iter()
        .find(|event| event["type"] == "user/message")
        .unwrap();
    assert_eq!(user["data"]["content"][1]["type"], "image");
    assert!(user["data"]["content"][1]["attachment"]["attachmentId"].is_string());
    let user_wire = user.to_string();
    assert!(!user_wire.contains(PNG) && !user_wire.contains(NORMALIZED_PNG_WEBP));
}

#[tokio::test]
async fn acp_cancel_keeps_the_other_session_and_rejects_a_second_inflight_prompt() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut peer = start(profile.path(), &endpoint).await;
    let first_session = session(&mut peer, 2, work.path()).await;
    let second_session = session(&mut peer, 3, work.path()).await;
    prompt(&mut peer, 4, &first_session, "hold this turn").await;
    let _held = next_call(&mut calls).await;
    prompt(&mut peer, 5, &first_session, "duplicate must not be queued").await;
    assert_eq!(peer.frame().await["error"]["code"], -32602);
    prompt(&mut peer, 6, &second_session, "second session").await;
    let second = next_call(&mut calls).await;
    let directory_context = working_directory_context(work.path());
    assert_eq!(
        model_inputs(&second),
        ["second session", directory_context.as_str()]
    );
    peer.write(
        json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":first_session}}),
    )
    .await;
    assert_eq!(
        peer.frame().await,
        json!({"jsonrpc":"2.0","id":4,"result":{"stopReason":"cancelled"}})
    );
    text(&second, "Independent reply").await;
    second.finish().await;
    assert_eq!(peer.frame().await["params"]["sessionId"], second_session);
    assert_eq!(peer.frame().await["result"]["stopReason"], "end_turn");

    prompt(&mut peer, 7, &first_session, "continue after cancel").await;
    let next = next_call(&mut calls).await;
    assert_eq!(
        model_inputs(&next),
        [
            "hold this turn",
            directory_context.as_str(),
            "continue after cancel"
        ]
    );
    next.answer("Resumed reply").await;
    let update = peer.frame().await;
    assert_eq!(update["method"], "session/update");
    assert_eq!(update["params"]["sessionId"], first_session);
    assert_eq!(
        update["params"]["update"]["content"]["text"],
        "Resumed reply"
    );
    assert_eq!(
        peer.frame().await,
        json!({"jsonrpc":"2.0","id":7,"result":{"stopReason":"end_turn"}})
    );
    peer.eof().await;
}

#[tokio::test]
async fn acp_approval_is_correlated_and_recorded_before_mcp_dispatch() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (url, mut requests) = mcp::mcp_server().await;
    private_document(&profile.path().join("settings.yaml"),
        &format!("mcp-servers:\n  servers:\n    - name: fixture\n      enabled: true\n      transport: streamable-http\n      url: '{url}'\n      headers:\n        authorization: 'Bearer fixture-private-mcp'\n"));
    let mut peer = start(profile.path(), &endpoint).await;
    let id = session(&mut peer, 2, work.path()).await;
    prompt(&mut peer, 3, &id, "find weather").await;
    let first = next_call(&mut calls).await;
    mcp::tool_call(
        &first,
        "search",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let searched = next_call(&mut calls).await;
    mcp::load_weather(&searched).await;
    let second = next_call(&mut calls).await;
    mcp::tool_call(&second, "weather", mcp::TOOL, json!({"city":"Hue"})).await;
    let approval = peer.frame().await;
    assert_eq!(approval["method"], "session/request_permission");
    assert_eq!(approval["params"]["toolCall"]["toolCallId"], "weather");
    assert_eq!(approval["params"]["sessionId"], id);
    assert_eq!(approval["params"]["options"][0]["kind"], "allow_once");
    while requests.try_recv().is_ok() {}
    let decision = json!({"outcome":{"outcome":"selected","optionId":"allow-once"}});
    peer.write(json!({"jsonrpc":"2.0","id":"different-call","result":decision}))
        .await;
    assert!(timeout(Duration::from_millis(100), requests.recv())
        .await
        .is_err());
    peer.write(json!({"jsonrpc":"2.0","id":approval["id"],"result":decision}))
        .await;
    let last = next_call(&mut calls).await;
    assert_eq!(
        timeout(WAIT, requests.recv()).await.unwrap().unwrap()["method"],
        "tools/call"
    );
    assert!(
        last.payload["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("Hue: sunny")
    );
    last.answer("Hue: sunny").await;
    let update = peer.frame().await;
    assert_eq!(update["method"], "session/update");
    assert_eq!(update["params"]["sessionId"], id);
    assert_eq!(update["params"]["update"]["content"]["text"], "Hue: sunny");
    assert_eq!(peer.frame().await["result"]["stopReason"], "end_turn");
    peer.eof().await;
    let events = headless::saved_events(profile.path(), &endpoint).await;
    let asked = events
        .iter()
        .position(|event| event["type"] == "approval/asked")
        .unwrap();
    assert_eq!(events[asked + 1]["type"], "approval/decided");
    assert_eq!(events[asked + 1]["data"]["outcome"], "allowed-once");
    assert_eq!(events[asked + 2]["type"], "tool/result");
}
