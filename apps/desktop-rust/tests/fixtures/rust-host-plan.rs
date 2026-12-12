//! Exercise Plan commands, step boundaries and human review through the native Host.

use super::*;

async fn create(origin: &str, work: &Path, session: &str) {
    let workspace = rpc(
        origin,
        "workspace.create",
        "plan-workspace",
        json!({"path":work}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let created = rpc(
        origin,
        "session.create",
        "plan-session",
        json!({"sessionId":session,"workspaceId":workspace["value"]["workspace"]["workspaceId"]}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
}

async fn command(origin: &str, session: &str, line: &str) -> Value {
    let result = rpc(
        origin,
        "commands/execute",
        line,
        json!({"args":{"agentId":session,"line":line,"images":[]}}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"]["result"].clone()
}

async fn history(origin: &str, session: &str) -> Value {
    let result = rpc(
        origin,
        "session.history",
        "plan-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    result
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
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

fn schemas(call: &ModelCall) -> Vec<&str> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["function"]["name"].as_str())
        .collect()
}

async fn review_call(call: ModelCall) {
    call.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"plan-review-call","type":"function","function":{"name":"exit_plan_mode","arguments":serde_json::to_string(&json!({"plan":"# Implement the native feature\n\nUse the existing runtime and verify the result."})).unwrap()}}]}}]})).await;
    call.send(
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
    )
    .await;
}

async fn question(mux: &mut WebSocketStream<TcpStream>) -> Value {
    loop {
        let envelope = next_envelope(mux).await;
        if envelope["payload"]["type"] == "question/requested" {
            return envelope;
        }
    }
}

async fn respond(origin: &str, rpc_id: &Value, result: Value) -> Value {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{origin}/api/respond"))
        .header("origin", origin)
        .json(&json!({"type":"client-response","rpcId":rpc_id,"result":result}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn plan_commands_commit_idle_state_queue_open_turn_selection_and_restore_disclosure() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(work.path().join("index.html"), "<title>Native Plan</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let session = "native-plan-boundaries";
    create(&origin, work.path(), session).await;
    let before = rpc(
        &origin,
        "session.prompt",
        "before-plan",
        prompt(session, "Inspect the tool menu before Plan mode."),
    )
    .await;
    assert_eq!(before["ok"], true);
    let first = next(&mut calls).await;
    assert!(!schemas(&first).contains(&"exit_plan_mode"));
    let queued = command(&origin, session, "/plan").await;
    assert_eq!(
        queued["text"],
        "Entering plan mode (applies from the next step). Use /plan off to leave."
    );
    assert_eq!(
        history(&origin, session).await["value"]["projections"]["values"]["plan"],
        json!({"active":false,"pending":true})
    );
    let cancelled = command(&origin, session, "/plan off").await;
    assert_eq!(cancelled["text"], "Plan mode entry cancelled.");
    let mut host = socket(&origin, "events.host").await;
    first.answer("The tool menu was inspected.").await;
    idle(&mut host, session).await;
    let enabled = command(&origin, session, "/plan").await;
    assert_eq!(enabled["text"], "Plan mode on. Use /plan off to leave.");
    assert!(calls.try_recv().is_err());
    assert_eq!(
        history(&origin, session).await["value"]["projections"]["values"]["plan"],
        json!({"active":true,"pending":false})
    );
    let off = command(&origin, session, "/plan off").await;
    assert_eq!(off["text"], "Plan mode off.");
    stop(child).await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    assert_eq!(
        history(&origin, session).await["value"]["projections"]["values"]["plan"],
        json!({"active":false,"pending":false})
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "after-plan",
            prompt(session, "Continue after leaving Plan mode.")
        )
        .await["ok"],
        true
    );
    let restored = next(&mut calls).await;
    assert!(schemas(&restored).contains(&"exit_plan_mode"));
    let system = restored.payload["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("Plan mode is inactive."));
    let mut host = socket(&origin, "events.host").await;
    restored.answer("The mode remains inactive.").await;
    idle(&mut host, session).await;
    let actual = json!({"queued":queued,"cancelled":cancelled,"enabled":enabled,"off":off,"restored":{"active":false,"pending":false},"exitToolRetained":true});
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-plan-command.json"))
            .unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn approved_plan_review_changes_the_next_request_and_preserves_the_exit_schema() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(work.path().join("index.html"), "<title>Plan review</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let session = "native-plan-approve";
    create(&origin, work.path(), session).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        command(
            &origin,
            session,
            "/plan Design the requested implementation"
        )
        .await["kind"],
        "success"
    );
    let first = next(&mut calls).await;
    assert!(schemas(&first).contains(&"exit_plan_mode"));
    assert!(first.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is active."));
    review_call(first).await;
    let pending = question(&mut mux).await;
    assert_eq!(
        pending["payload"]["questions"][0]["intent"]["kind"],
        "plan-review"
    );
    assert_eq!(
        pending["payload"]["questions"][0]["detail"],
        "# Implement the native feature\n\nUse the existing runtime and verify the result."
    );
    let answered=respond(&origin,&pending["rpcId"],json!({"ok":true,"value":{"sessionId":session,"answer":{"answers":[{"id":"plan-review","selected":["Approve"]}]}}})).await;
    assert_eq!(answered["accepted"], true);
    let second = next(&mut calls).await;
    assert!(schemas(&second).contains(&"exit_plan_mode"));
    assert!(second.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is inactive."));
    assert_eq!(
        second.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"],
        "Plan approved — plan mode exited; carry out the plan starting with your next step."
    );
    assert_eq!(
        history(&origin, session).await["value"]["projections"]["values"]["plan"],
        json!({"active":false,"pending":false})
    );
    let mut host = socket(&origin, "events.host").await;
    second
        .answer("The approved implementation can proceed.")
        .await;
    idle(&mut host, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn dismissed_plan_review_ends_the_turn_and_keeps_plan_mode_active() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Dismiss plan</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let session = "native-plan-dismiss";
    create(&origin, work.path(), session).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        command(&origin, session, "/plan Prepare a plan").await["kind"],
        "success"
    );
    review_call(next(&mut calls).await).await;
    let pending = question(&mut mux).await;
    assert_eq!(respond(&origin,&pending["rpcId"],json!({"ok":false,"error":{"code":"cancelled","message":"User dismissed the review","details":{}}})).await["accepted"],true);
    while next_event(&mut mux).await["type"] != "turn/end" {}
    assert!(calls.try_recv().is_err());
    let stored = history(&origin, session).await;
    assert_eq!(
        stored["value"]["projections"]["values"]["plan"],
        json!({"active":true,"pending":false})
    );
    let events = history_events(&stored);
    assert_eq!(
        events
            .iter()
            .rev()
            .find(|event| event["type"] == "turn/end")
            .unwrap()["data"]["reason"]["kind"],
        "completed"
    );
    assert!(events.iter().any(|event| event["type"] == "tool/result"
        && event["data"]
            .to_string()
            .contains("The user dismissed the plan review")));
    stop(child).await;
}

#[tokio::test]
async fn plan_review_feedback_reaches_the_model_and_a_later_user_selection_wins() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Plan feedback</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let session = "native-plan-feedback";
    create(&origin, work.path(), session).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        command(&origin, session, "/plan Prepare a plan").await["kind"],
        "success"
    );
    review_call(next(&mut calls).await).await;
    let pending = question(&mut mux).await;
    let answer = json!({"ok":true,"value":{"sessionId":session,"answer":{"answers":[{"id":"plan-review","selected":[],"custom":"Keep the database migration reversible."}]}}});
    assert_eq!(
        respond(&origin, &pending["rpcId"], answer).await["accepted"],
        true
    );
    let second = next(&mut calls).await;
    assert!(second.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is active."));
    assert!(second.payload["messages"]
        .to_string()
        .contains("Keep the database migration reversible."));
    second.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"plan-revised-call","type":"function","function":{"name":"exit_plan_mode","arguments":"{\"plan\":\"# Reversible implementation\\n\\nRetain a safe rollback.\"}"}}]}}]})).await;
    second.send("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n").await;
    let pending = question(&mut mux).await;
    assert_eq!(
        command(&origin, session, "/plan off").await["kind"],
        "success"
    );
    let answer = json!({"ok":true,"value":{"sessionId":session,"answer":{"answers":[{"id":"plan-review","selected":["Approve"]}]}}});
    assert_eq!(
        respond(&origin, &pending["rpcId"], answer).await["accepted"],
        true
    );
    let third = next(&mut calls).await;
    assert!(third.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is inactive."));
    assert!(third.payload["messages"]
        .to_string()
        .contains("Plan mode changed while this review was open"));
    let mut host = socket(&origin, "events.host").await;
    third
        .answer("The latest user selection was preserved.")
        .await;
    idle(&mut host, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn plan_command_images_enter_with_the_mode_and_off_cannot_carry_images() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(work.path().join("index.html"), "<title>Plan images</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), work.path(), &endpoint).await;
    let session = "native-plan-images";
    create(&origin, work.path(), session).await;
    let image = json!({"mediaType":"image/png","data":PNG});
    let result = rpc(
        &origin,
        "commands/execute",
        "plan-image",
        json!({"args":{"agentId":session,"line":"/plan","images":[image]}}),
    )
    .await;
    assert_eq!(result["value"]["result"]["kind"], "success", "{result}");
    let first = next(&mut calls).await;
    assert!(first.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is active."));
    assert_eq!(
        first.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(
                |message| message["role"] == "user" && !responses::is_time_context_message(message)
            )
            .flat_map(|message| message["content"].as_array().into_iter().flatten())
            .find(|part| part["type"] == "image_url")
            .unwrap()["image_url"]["url"],
        format!("data:image/webp;base64,{NORMALIZED_PNG_WEBP}")
    );
    let off = rpc(
        &origin,
        "commands/execute",
        "plan-off-image",
        json!({"args":{"agentId":session,"line":"/plan off","images":[image]}}),
    )
    .await;
    assert_eq!(off["value"]["result"]["kind"], "error");
    assert_eq!(
        history(&origin, session).await["value"]["projections"]["values"]["plan"],
        json!({"active":true,"pending":false})
    );
    let mut host = socket(&origin, "events.host").await;
    first.answer("The plan reference image was received.").await;
    idle(&mut host, session).await;
    let stored = history(&origin, session).await;
    let rows = history_events(&stored);
    let command_id = &result["value"]["commandId"];
    let index = rows
        .iter()
        .position(|event| {
            event["type"] == "command/run" && event["data"]["commandId"] == *command_id
        })
        .unwrap();
    assert_eq!(rows[index + 1]["type"], "plan/mode");
    assert_eq!(rows[index + 2]["type"], "agent/inbox/spliced");
    assert_eq!(rows[index + 3]["type"], "command/done");
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn pending_plan_selection_waits_through_same_step_request_retry() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(work.path().join("index.html"), "<title>Plan retry</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({
            "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
                "models":[{"id":MODEL_ID}],"retryPolicy":{"mode":"normal","maxRetries":1,
                    "backoff":{"initialDelayMs":1,"maxDelayMs":1,"jitterRatio":0}}}}},
            "agent-default-model":{"provider":"fixture","model":MODEL_ID}
        })
        .to_string(),
    );
    let mut command_line = host_command(profile.path(), work.path(), &endpoint);
    command_line
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    let (child, origin) = start_command(command_line).await;
    let session = "native-plan-retry";
    create(&origin, work.path(), session).await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "retry-before-plan",
            prompt(session, "Inspect the initial request.")
        )
        .await["ok"],
        true
    );
    let first = next(&mut calls).await;
    let first_payload = first.payload.clone();
    assert_eq!(command(&origin, session, "/plan").await["kind"], "success");
    first
        .event(json!({"error":{"type":"server_error","message":"retry fixture"}}))
        .await;
    drop(first);
    let retry = next(&mut calls).await;
    assert_eq!(retry.payload, first_payload);
    assert!(!schemas(&retry).contains(&"exit_plan_mode"));
    let mut host = socket(&origin, "events.host").await;
    retry
        .answer("The original request completed after retry.")
        .await;
    idle(&mut host, session).await;
    assert_eq!(
        history(&origin, session).await["value"]["projections"]["values"]["plan"],
        json!({"active":false,"pending":true})
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "next-plan-step",
            prompt(session, "Design the pending plan now.")
        )
        .await["ok"],
        true
    );
    let planned = next(&mut calls).await;
    assert!(schemas(&planned).contains(&"exit_plan_mode"));
    assert!(planned.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is active."));
    planned
        .answer("The pending Plan selection applies to this request.")
        .await;
    idle(&mut host, session).await;
    assert!(calls.try_recv().is_err());
    stop(child).await;
}
