//! Keep automation requests open through their own Goal continuation and durable settlement.

use super::super::jsonrpc::Peer;
use super::*;

fn value(call: &ModelCall, id: &str) -> Value {
    let message = call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing {id}: {}", call.payload));
    serde_json::from_str(message["content"].as_str().unwrap()).unwrap()
}

async fn begin_goal(
    call: ModelCall,
    calls: &mut mpsc::Receiver<ModelCall>,
    objective: &str,
) -> (ModelCall, Value) {
    mcp::tool_call(
        &call,
        "human-create",
        "create_goal",
        json!({"objective":objective,"max_goal_rounds":4}),
    )
    .await;
    let created = next_call(calls).await;
    let goal = value(&created, "human-create");
    assert_eq!(goal["goal"]["phase"], "active");
    assert_eq!(goal["activation"], "armed");
    created.answer("Initial goal accepted.").await;
    let automatic = next_call(calls).await;
    assert!(model_inputs(&automatic)
        .last()
        .unwrap()
        .contains("<goal_round>"));
    (automatic, goal)
}

async fn complete_round(
    call: ModelCall,
    calls: &mut mpsc::Receiver<ModelCall>,
    created: &Value,
    closing: &str,
) {
    mcp::tool_call(&call, "round-get", "get_goal", json!({})).await;
    let read = next_call(calls).await;
    let current = value(&read, "round-get");
    assert_eq!(current["goal"]["id"], created["goal"]["id"]);
    assert_eq!(current["goal"]["roundsStarted"], 1);
    mcp::tool_call(
        &read,
        "round-complete",
        "update_goal",
        json!({"goal_id":current["goal"]["id"],
        "revision":current["goal"]["revision"],"action":"complete"}),
    )
    .await;
    let wrapup = next_call(calls).await;
    assert_eq!(
        value(&wrapup, "round-complete")["goal"]["phase"],
        "complete"
    );
    assert!(model_inputs(&wrapup)
        .last()
        .unwrap()
        .contains("<goal_complete>"));
    wrapup.answer(closing).await;
}

fn terminal_goal(events: &[Value]) -> &Value {
    &events
        .iter()
        .rev()
        .find(|event| event["type"] == "goal/change")
        .unwrap()["data"]["goal"]
}

#[tokio::test]
async fn headless_waits_for_automatic_goal_round_and_prints_its_final_wrapup() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let child = headless(profile.path(), work.path(), &endpoint)
        .arg("Continue until this local objective is verified.")
        .spawn()
        .unwrap();
    let human = next_call(&mut calls).await;
    let (automatic, created) =
        begin_goal(human, &mut calls, "Verify the complete headless objective").await;
    complete_round(
        automatic,
        &mut calls,
        &created,
        "Headless goal verified and complete.",
    )
    .await;
    let output = finish(child).await;
    assert_eq!(output.status.code(), Some(0), "{:?}", output.stderr);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Headless goal verified and complete.\n"
    );
    let (_, events) = saved_session(profile.path(), &endpoint).await;
    assert_eq!(terminal_goal(&events)["phase"], "complete");
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "goal")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "turn/end")
            .count(),
        2
    );
    assert!(calls.try_recv().is_err());
}

async fn reply(peer: &mut Peer, id: u64) -> Value {
    loop {
        let frame = peer.frame().await;
        if frame["id"] == id {
            return frame;
        }
        assert!(frame["id"].is_null(), "unexpected early response: {frame}");
        assert_eq!(frame["method"], "session/update");
    }
}

async fn acp(profile: &Path, endpoint: &str) -> Peer {
    let mut peer = Peer::start("acp", profile, endpoint);
    peer.send(
        1,
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{}}),
    )
    .await;
    assert_eq!(
        reply(&mut peer, 1).await["result"]["agentInfo"]["name"],
        "hydra-harness-acp"
    );
    peer
}

async fn session(peer: &mut Peer, id: u64, work: &Path) -> String {
    peer.send(id, "session/new", json!({"cwd":work,"mcpServers":[]}))
        .await;
    let frame = reply(peer, id).await;
    assert!(frame.get("error").is_none(), "{frame}");
    frame["result"]["sessionId"].as_str().unwrap().to_owned()
}

async fn prompt(peer: &mut Peer, request: u64, id: &str, text: &str) {
    peer.send(
        request,
        "session/prompt",
        json!({"sessionId":id,"prompt":[{"type":"text","text":text}]}),
    )
    .await;
}

async fn read_sessions(profile: &Path, endpoint: &str, ids: &[&str]) -> Vec<Vec<Value>> {
    let assets = tempfile::tempdir().unwrap();
    fs::write(
        assets.path().join("index.html"),
        "<title>Goal automation history</title>",
    )
    .unwrap();
    let (child, origin) = start_host(profile, assets.path(), endpoint).await;
    let mut histories = Vec::new();
    for id in ids {
        let result = rpc(
            &origin,
            "session.history",
            "goal-automation-history",
            json!({"sessionId":id,"maxMessages":1000}),
        )
        .await;
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["value"]["hasMore"], false);
        histories.push(history_events(&result));
    }
    stop(child).await;
    histories
}

#[tokio::test]
async fn acp_goal_settlement_is_per_agent_and_delivers_the_final_text_before_its_response() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut peer = acp(profile.path(), &endpoint).await;
    let held_id = session(&mut peer, 2, work.path()).await;
    prompt(
        &mut peer,
        10,
        &held_id,
        "Keep pursuing the first objective.",
    )
    .await;
    let human = next_call(&mut calls).await;
    let (held, _) = begin_goal(human, &mut calls, "First independent objective").await;

    let completed_id = session(&mut peer, 3, work.path()).await;
    prompt(
        &mut peer,
        20,
        &completed_id,
        "Complete the second independent objective.",
    )
    .await;
    let human = next_call(&mut calls).await;
    let (automatic, created) = begin_goal(human, &mut calls, "Second independent objective").await;
    complete_round(
        automatic,
        &mut calls,
        &created,
        "Second goal verified and complete.",
    )
    .await;
    let mut final_text_seen = false;
    loop {
        let frame = peer.frame().await;
        if frame["id"] == 20 {
            assert!(
                final_text_seen,
                "prompt response preceded committed final text"
            );
            assert_eq!(frame["result"]["stopReason"], "end_turn");
            break;
        }
        assert!(
            frame["id"].is_null(),
            "held agent settled before cancellation: {frame}"
        );
        if frame["params"]["sessionId"] == completed_id {
            final_text_seen |= frame["params"]["update"]["content"]["text"]
                == "Second goal verified and complete.";
        }
    }
    peer.write(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":held_id}}))
        .await;
    assert_eq!(
        reply(&mut peer, 10).await["result"]["stopReason"],
        "cancelled"
    );
    drop(held);
    peer.eof().await;
    let histories = read_sessions(profile.path(), &endpoint, &[&held_id, &completed_id]).await;
    assert_eq!(terminal_goal(&histories[0])["phase"], "paused");
    assert_eq!(terminal_goal(&histories[1])["phase"], "complete");
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn acp_eof_disarms_an_active_goal_without_rewriting_its_durable_phase() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut peer = acp(profile.path(), &endpoint).await;
    let id = session(&mut peer, 2, work.path()).await;
    prompt(
        &mut peer,
        10,
        &id,
        "Continue this objective until told to stop.",
    )
    .await;
    let human = next_call(&mut calls).await;
    let (held, _) = begin_goal(
        human,
        &mut calls,
        "Retain the durable goal on connection closure",
    )
    .await;
    peer.eof().await;
    drop(held);
    let histories = read_sessions(profile.path(), &endpoint, &[&id]).await;
    assert_eq!(terminal_goal(&histories[0])["phase"], "active");
    assert_eq!(terminal_goal(&histories[0])["revision"], 1);
    assert_eq!(
        histories[0]
            .iter()
            .filter(|event| event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "goal")
            .count(),
        1
    );
    assert_eq!(
        histories[0]
            .iter()
            .rev()
            .find(|event| event["type"] == "turn/end")
            .unwrap()["data"]["reason"]["kind"],
        "aborted"
    );
    assert!(calls.try_recv().is_err());
}
