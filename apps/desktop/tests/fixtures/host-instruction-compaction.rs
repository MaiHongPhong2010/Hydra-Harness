//! Restore instruction baselines in the first real request after pressure or overflow compaction.

use super::*;

const INSTRUCTIONS: &str =
    "NATIVE_BASELINE_AFTER_COMPACTION: verify the current workspace before acting.";

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn history(origin: &str, session: &str) -> Vec<Value> {
    let response = rpc(
        origin,
        "session.history",
        "instruction-compaction-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    history_events(&response)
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

fn user_texts(call: &ModelCall) -> Vec<String> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .map(|message| message["content"].as_str().unwrap().to_owned())
        .collect()
}

async fn exercise(trigger: &str) -> Value {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>Instruction compaction</title>",
    )
    .unwrap();
    fs::write(work.path().join("AGENTS.md"), INSTRUCTIONS).unwrap();
    let (endpoint, mut calls) = start_model().await;
    let capacity = if trigger == "pressure" {
        7000
    } else {
        1_000_000
    };
    private_document(&profile.path().join("settings.yaml"), &json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,
            "models":[{"id":MODEL_ID,"contextWindow":capacity}],"retryPolicy":{"mode":"normal","maxRetries":0}}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},
        "compaction-basic":{"maxTokens":64,"headroomTokens":0,"retainTokens":0,"compactionRetries":0},
    }).to_string());
    let mut command = host_command(profile.path(), work.path(), &endpoint);
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    let (child, origin) = start_command(command).await;
    let mut host = socket(&origin, "events.host").await;
    let registered = rpc(
        &origin,
        "workspace.create",
        "instruction-compact-workspace",
        json!({"path":work.path()}),
    )
    .await;
    assert_eq!(registered["ok"], true, "{registered}");
    let workspace = &registered["value"]["workspace"]["workspaceId"];
    assert!(workspace.is_string());
    let session = format!("instruction-compact-{trigger}");
    let opened = rpc(
        &origin,
        "session.create",
        "instruction-compact-session",
        json!({"sessionId":session,"workspaceId":workspace}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
    let old = "SHADOW_THIS_HISTORICAL_CONTEXT ".repeat(1400);
    let admitted = rpc(
        &origin,
        "session.prompt",
        "instruction-compact-initial",
        prompt(&session, &old),
    )
    .await;
    assert_eq!(admitted["ok"], true, "{admitted}");
    let first = next(&mut calls).await;
    let baseline_text = user_texts(&first)
        .into_iter()
        .find(|text| text.contains(INSTRUCTIONS))
        .unwrap();
    let initial = history(&origin, &session).await;
    let baseline = initial
        .iter()
        .find(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "agent-instructions"
        })
        .unwrap();
    let baseline_source = baseline["data"]["source"].clone();
    let baseline_seq = baseline["seq"].clone();
    assert_eq!(baseline_source["baseline"], true);
    if trigger == "pressure" {
        first.answer("The historical task was recorded.").await;
        idle(&mut host, &session).await;
        let admitted = rpc(
            &origin,
            "session.prompt",
            "instruction-compact-pressure",
            prompt(
                &session,
                "Continue using the current workspace instructions.",
            ),
        )
        .await;
        assert_eq!(admitted["ok"], true, "{admitted}");
    } else {
        assert!(first.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == "todo_write"));
        mcp::tool_call(
            &first,
            "keep-current-unit",
            "todo_write",
            json!({"todos":[{"content":"Preserve the newest tool unit","status":"in_progress"}]}),
        )
        .await;
        let failed = next(&mut calls).await;
        assert!(user_texts(&failed)
            .iter()
            .any(|text| text == &baseline_text));
        failed.event(json!({"error":{"type":"context_length_exceeded","message":"fixture context overflow"}})).await;
        drop(failed);
    }
    let summary = next(&mut calls).await;
    assert_eq!(summary.payload["max_tokens"], 64, "{}", summary.payload);
    assert!(user_texts(&summary)
        .iter()
        .any(|text| text == &baseline_text));
    assert!(user_texts(&summary).iter().any(|text| text == &old));
    assert!(user_texts(&summary)
        .last()
        .unwrap()
        .starts_with("You are now acting as a compaction engine"));
    summary
        .answer("Retain the user's requested task and inspect current evidence.")
        .await;
    let recovered = next(&mut calls).await;
    let mut recovered_inputs = user_texts(&recovered);
    let directory_context = working_directory_context(work.path());
    assert_eq!(
        recovered_inputs
            .iter()
            .filter(|text| *text == &directory_context)
            .count(),
        1
    );
    assert_eq!(
        recovered_inputs
            .iter()
            .filter(|text| *text == &baseline_text)
            .count(),
        1,
        "{trigger}: {}",
        recovered.payload
    );
    assert!(!recovered_inputs.iter().any(|text| text == &old));
    assert!(recovered_inputs
        .iter()
        .any(|text| text.contains("<compacted-summary>")));
    if trigger == "overflow" {
        assert!(recovered.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == "tool"
                && message["tool_call_id"] == "keep-current-unit"));
    }
    let events = history(&origin, &session).await;
    let compacted = events
        .iter()
        .find(|event| event["type"] == "compaction/summary")
        .unwrap();
    assert!(compacted["data"]["shadowedSeqs"]
        .as_array()
        .unwrap()
        .contains(&baseline_seq));
    let restored: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "agent-instructions"
        })
        .collect();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[1]["data"]["source"], baseline_source);
    assert_eq!(restored[1]["data"]["content"], baseline["data"]["content"]);
    let compaction_end = events
        .iter()
        .find(|event| event["type"] == "compaction/end")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let reentered = restored[1]["seq"].as_u64().unwrap();
    let request = events
        .iter()
        .rev()
        .find(|event| {
            event["type"] == "llm/call-start" && event["data"]["purpose"] == "conversation"
        })
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    assert!(
        compaction_end < reentered && reentered < request,
        "{trigger}: context must enter between compaction/end and the following conversation request"
    );
    let steps: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "step/start")
        .map(|event| json!({"turn":event["data"]["turn"],"step":event["data"]["step"]}))
        .collect();
    assert_eq!(
        steps,
        if trigger == "pressure" {
            vec![json!({"turn":1,"step":1}), json!({"turn":2,"step":1})]
        } else {
            vec![json!({"turn":1,"step":1}), json!({"turn":1,"step":2})]
        }
    );
    recovered
        .answer("The current instructions were restored before this request.")
        .await;
    idle(&mut host, &session).await;
    assert!(calls.try_recv().is_err());
    drop(host);
    stop(child).await;
    for text in &mut recovered_inputs {
        if *text == directory_context {
            *text = "Current runtime context. This snapshot supersedes earlier runtime-context snapshots.\n\nCurrent working directory: \"$WORK\".".to_owned();
        }
    }
    json!({"trigger":trigger,"recoveredUserMessages":recovered_inputs,"source":baseline_source,"steps":steps})
}

#[tokio::test]
async fn pressure_and_overflow_reinsert_shadowed_baselines_in_the_immediate_following_request() {
    let actual = json!([exercise("pressure").await, exercise("overflow").await]);
    let expected = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/snapshots/native-instruction-compaction.json"),
    )
    .unwrap();
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(&expected).unwrap(),
        "actual assembled instruction compaction transcript:\n{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}
