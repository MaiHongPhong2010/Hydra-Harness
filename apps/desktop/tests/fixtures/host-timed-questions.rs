//! Replay claimed waits, pending results, and durable late replies through native Web.

use super::*;

const ASK: &str = "ask_user_question";
const PENDING_NOTICE: &str = "No answer batch arrived before the timeout. This is pending, not a skipped answer. Continue useful independent work. The user can still answer; their reply will be a user message identified as answer_to_pending_question with this callId and the original questions. Do not treat this as permission.";

fn questions() -> Value {
    json!([{"id":"status","question":"Which status label should appear in the report?","header":"Status",
        "options":[{"label":"Approved"},{"label":"Draft"}]}])
}

fn answers() -> Value {
    json!({"answers":[{"id":"status","selected":["Approved"]}]})
}

async fn start(profile: &Path, frontend: &Path, endpoint: &str) -> (Child, String) {
    fs::write(
        frontend.join("index.html"),
        "<title>Timed questions</title>",
    )
    .unwrap();
    start_host(profile, frontend, endpoint).await
}

async fn create(origin: &str, session: &str) {
    let result = rpc(
        origin,
        "session.create",
        session,
        json!({"sessionId":session,"agentPreset":"timed"}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}

async fn submit(origin: &str, session: &str, text: &str) {
    let result = rpc(origin, "session.prompt", text, prompt(session, text)).await;
    assert_eq!(result["ok"], true, "{result}");
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn question(mux: &mut WebSocketStream<TcpStream>, call: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let frame = next_envelope(mux).await;
            if frame["method"] == "question/requested" && frame["payload"]["wait"]["callId"] == call
            {
                return frame;
            }
        }
    })
    .await
    .unwrap()
}

async fn respond(origin: &str, frame: &Value, result: Value) -> Value {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
        .post(format!("{origin}/api/respond"))
        .header("origin", origin)
        .json(&json!({"type":"client-response","rpcId":frame["rpcId"],"result":result}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn resolved(mux: &mut WebSocketStream<TcpStream>, request: &Value, outcome: &str) {
    timeout(WAIT, async {
        loop {
            let frame = next_envelope(mux).await;
            if frame["method"] == "question/resolved"
                && frame["payload"]["questionRpcId"] == request["rpcId"]
            {
                assert_eq!(frame["payload"]["outcome"], outcome);
                return;
            }
        }
    })
    .await
    .unwrap();
}

async fn history(origin: &str, session: &str) -> Value {
    let result = rpc(
        origin,
        "session.history",
        "timed-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    result
}

fn projection(history: &Value) -> &Value {
    &history["value"]["projections"]["values"]["userQuestions"]
}

async fn completed(origin: &str, session: &str, count: usize) -> Value {
    timeout(WAIT, async {
        loop {
            let result = history(origin, session).await;
            let events = history_events(&result);
            let ends = events
                .iter()
                .filter(|event| event["type"] == "turn/end")
                .collect::<Vec<_>>();
            if ends.len() == count {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], "completed");
                return result;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

fn result_for<'a>(events: &'a [Value], call: &str) -> &'a Value {
    let rows = events
        .iter()
        .filter(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["toolCallId"] == call
        })
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 1);
    rows[0]
}

fn model_result(call: &ModelCall, id: &str) -> Value {
    let last = call.payload["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "tool");
    assert_eq!(last["tool_call_id"], id);
    serde_json::from_str(last["content"].as_str().unwrap()).unwrap()
}

fn policy(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| {
            matches!(
                event["type"].as_str(),
                Some("permission/preset" | "sandbox/mode" | "approval/policy" | "plan/mode")
            )
        })
        .cloned()
        .collect()
}

async fn late(origin: &str, session: &str, call: &str, answer: Value) -> Value {
    rpc(
        origin,
        "userQuestions.answer",
        &uuid::Uuid::new_v4().to_string(),
        json!({"sessionId":session,"callId":call,"answer":answer}),
    )
    .await
}

#[tokio::test]
async fn timed_wait_claims_and_late_answers_share_one_durable_question_lifecycle() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), frontend.path(), &endpoint).await;
    let preset = profile.path().join(".agent-presets/timed");
    fs::create_dir_all(&preset).unwrap();
    private_document(&preset.join("agent.cordis.yml"),"- id: presentation\n  name: '@hydraharness/harness-agent-tool-presentation'\n  config:\n    mode: native\n- id: tool-ask-user\n  name: '@hydraharness/harness-tool-ask-user'\n  config:\n    mode: timed\n    timeout: 1\n");
    let session = "timed-question-lifecycle";
    let foreign = "timed-question-foreign";
    create(&origin, session).await;
    create(&origin, foreign).await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, session, "Ask for the report status.").await;
    let first = next(&mut calls).await;
    let schemas = first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|schema| schema["function"]["name"] == ASK)
        .collect::<Vec<_>>();
    assert_eq!(schemas.len(), 1);
    assert_eq!(
        schemas[0]["function"]["parameters"]["properties"]["timeout"]["type"],
        "integer"
    );
    assert!(
        schemas[0]["function"]["parameters"]["properties"]["timeout"]["description"]
            .as_str()
            .unwrap()
            .contains("default 1")
    );
    let original_policy = policy(&history_events(&history(&origin, session).await));
    mcp::tool_call(
        &first,
        "timed-foreground",
        ASK,
        json!({"questions":questions(),"timeout":2}),
    )
    .await;
    let foreground = question(&mut mux, "timed-foreground").await;
    assert_eq!(foreground["payload"]["sessionId"], session);
    assert_eq!(foreground["payload"]["questions"], questions());
    assert_eq!(
        foreground["payload"]["wait"],
        json!({"callId":"timed-foreground","timed":true})
    );
    let mut claim = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
        .post(format!("{origin}/api/userQuestions.attachWait"))
        .header("origin", &origin)
        .json(&json!({"sessionId":session,"callId":"timed-foreground"}))
        .send()
        .await
        .unwrap();
    assert_eq!(claim.status(), 200);
    let mut bytes = Vec::new();
    while !bytes.contains(&b'\n') {
        bytes.extend_from_slice(&claim.chunk().await.unwrap().unwrap());
        assert!(bytes.len() < 2048);
    }
    let remaining: Value =
        serde_json::from_slice(bytes.split(|byte| *byte == b'\n').next().unwrap()).unwrap();
    assert!(remaining["remainingMs"]
        .as_u64()
        .is_some_and(|value| value > 0 && value <= 2000));
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert!(
        calls.try_recv().is_err(),
        "the claimed wait expired at the unclaimed deadline"
    );
    let accepted = respond(
        &origin,
        &foreground,
        json!({"ok":true,"value":{"sessionId":session,"answer":answers()}}),
    )
    .await;
    assert_eq!(accepted, json!({"accepted":true}));
    resolved(&mut mux, &foreground, "answered").await;
    drop(claim);
    let foreground_next = next(&mut calls).await;
    assert_eq!(
        model_result(&foreground_next, "timed-foreground"),
        answers()
    );
    foreground_next
        .answer("The report status label will be Approved.")
        .await;
    let answered = completed(&origin, session, 1).await;
    assert_eq!(
        projection(&answered),
        &json!({"active":[],"settled":[{"callId":"timed-foreground","answers":answers()["answers"]}]})
    );
    submit(
        &origin,
        session,
        "Ask again while continuing independent work.",
    )
    .await;
    let asking = next(&mut calls).await;
    mcp::tool_call(&asking, "timed-late", ASK, json!({"questions":questions()})).await;
    let pending_request = question(&mut mux, "timed-late").await;
    assert_eq!(
        pending_request["payload"]["wait"],
        json!({"callId":"timed-late","timed":true})
    );
    let continued = next(&mut calls).await;
    resolved(&mut mux, &pending_request, "continued").await;
    let pending = model_result(&continued, "timed-late");
    assert_eq!(
        pending,
        json!({"pending":true,"callId":"timed-late","message":PENDING_NOTICE})
    );
    let mid = history_events(&history(&origin, session).await);
    assert_eq!(result_for(&mid, "timed-late")["data"]["turn"], 2);
    assert_eq!(
        mid.iter()
            .filter(|event| event["type"] == "turn/start")
            .count(),
        2
    );
    assert_eq!(
        result_for(&mid, "timed-late")["data"]["message"]["content"][0]["isError"],
        false
    );
    continued
        .answer("Independent work is complete; the question remains open.")
        .await;
    let idle = completed(&origin, session, 2).await;
    assert_eq!(
        projection(&idle)["active"],
        json!([{"callId":"timed-late","questions":questions(),"state":"continued"}])
    );
    let idle_events = history_events(&idle);
    drop(mux);
    stop(child).await;
    let (child, origin) = start(profile.path(), frontend.path(), &endpoint).await;
    let replay = history(&origin, session).await;
    assert_eq!(history_events(&replay), idle_events);
    assert_eq!(projection(&replay), projection(&idle));
    let wrong = late(&origin, foreign, "timed-late", answers()).await;
    assert_eq!(wrong, json!({"ok":true,"value":{"accepted":false}}));
    let bad = late(
        &origin,
        session,
        "timed-late",
        json!({"answers":[{"id":"other","selected":[]}]}),
    )
    .await;
    assert_eq!(bad["error"]["code"], "BAD_ANSWER");
    assert!(calls.try_recv().is_err());
    submit(
        &origin,
        session,
        "Hold this step while I answer the earlier question.",
    )
    .await;
    let held = next(&mut calls).await;
    let queued = late(&origin, session, "timed-late", answers()).await;
    assert_eq!(queued, json!({"ok":true,"value":{"accepted":true}}));
    let duplicate = late(&origin, session, "timed-late", answers()).await;
    assert_eq!(duplicate["error"]["code"], "REPLY_QUEUED");
    let before_admission = history(&origin, session).await;
    assert_eq!(
        projection(&before_admission)["active"],
        projection(&idle)["active"]
    );
    let queued_events = history_events(&before_admission);
    let queued_messages = queued_events
        .iter()
        .filter(|event| event["type"] == "agent/inbox/spliced")
        .flat_map(|event| event["data"]["inserted"].as_array().unwrap())
        .filter(|message| message["source"]["kind"] == "user-question-reply")
        .collect::<Vec<_>>();
    assert_eq!(queued_messages.len(), 1);
    let queued_message = queued_messages[0].clone();
    assert_eq!(
        queued_message["source"],
        json!({"kind":"user-question-reply","callId":"timed-late","outcome":"answered"})
    );
    let expected_reply = json!({"kind":"answer_to_pending_question","tool":ASK,"callId":"timed-late","questions":questions(),"answers":answers()["answers"]});
    assert_eq!(
        serde_json::from_str::<Value>(queued_message["content"][0]["text"].as_str().unwrap())
            .unwrap(),
        expected_reply
    );
    assert!(!queued_events
        .iter()
        .any(|event| event["type"] == "user/message"
            && event["data"]["source"]["kind"] == "user-question-reply"));
    held.answer("I can continue with the newly supplied status.")
        .await;
    let late_next = next(&mut calls).await;
    let user = late_next.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .unwrap();
    let body = user["content"].as_str().expect("a text-only late reply");
    assert_eq!(serde_json::from_str::<Value>(body).unwrap(), expected_reply);
    let admitted = history(&origin, session).await;
    assert_eq!(projection(&admitted)["active"], json!([]));
    assert_eq!(
        projection(&admitted)["settled"],
        json!([
        {"callId":"timed-foreground","answers":answers()["answers"]},
        {"callId":"timed-late","answers":answers()["answers"]}])
    );
    let admitted_events = history_events(&admitted);
    let replies = admitted_events
        .iter()
        .filter(|event| {
            event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "user-question-reply"
        })
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["data"], queued_message);
    assert_eq!(
        result_for(&admitted_events, "timed-late"),
        result_for(&idle_events, "timed-late")
    );
    late_next
        .answer("The late status answer has been applied once.")
        .await;
    completed(&origin, session, 3).await;
    assert_eq!(
        late(&origin, session, "timed-late", answers()).await,
        json!({"ok":true,"value":{"accepted":false}})
    );
    let mut mux = socket(&origin, "events.mux").await;
    submit(
        &origin,
        session,
        "Ask a blocking question that I will dismiss.",
    )
    .await;
    let asking = next(&mut calls).await;
    mcp::tool_call(
        &asking,
        "timed-dismissed",
        ASK,
        json!({"questions":questions(),"timeout":-1}),
    )
    .await;
    let dismiss = question(&mut mux, "timed-dismissed").await;
    assert_eq!(
        dismiss["payload"]["wait"],
        json!({"callId":"timed-dismissed"})
    );
    assert_eq!(respond(&origin,&dismiss,json!({"ok":false,"error":{"code":"cancelled","message":"The user closed the question.","details":{}}})).await,json!({"accepted":true}));
    resolved(&mut mux, &dismiss, "cancelled").await;
    let dismissed_next = next(&mut calls).await;
    assert!(dismissed_next.payload["messages"]
        .to_string()
        .contains("dismiss"));
    dismissed_next
        .answer("I will continue without the dismissed answer.")
        .await;
    let final_history = completed(&origin, session, 4).await;
    let final_events = history_events(&final_history);
    assert_eq!(projection(&final_history), projection(&admitted));
    assert_eq!(
        result_for(&final_events, "timed-dismissed")["data"]["error"]["code"],
        "ASK_CANCELLED"
    );
    assert_eq!(
        policy(&final_events),
        original_policy,
        "an ordinary answer or pending result changed permission or Plan state"
    );
    drop(mux);
    stop(child).await;
    let (child, origin) = start(profile.path(), frontend.path(), &endpoint).await;
    let durable = history(&origin, session).await;
    assert_eq!(history_events(&durable), final_events);
    assert_eq!(projection(&durable), projection(&final_history));
    assert_eq!(
        late(&origin, session, "timed-late", answers()).await,
        json!({"ok":true,"value":{"accepted":false}})
    );
    assert!(calls.try_recv().is_err());
    let actual = json!({"tool":ASK,"defaultTimeoutSeconds":1,"claimedWaitOutlivesInitialDeadline":true,
        "foregroundResult":answers(),"pendingResult":pending,"lateReply":expected_reply,"projection":projection(&durable),
        "rejected":{"crossSessionAccepted":wrong["value"]["accepted"],"badAnswer":bad["error"]["code"],"queuedDuplicate":duplicate["error"]["code"]},
        "dismissedError":result_for(&final_events,"timed-dismissed")["data"]["error"]["code"],
        "lateReplyAdmittedExactlyOnce":true,"permissionAndPlanStateUnchanged":true,
        "assistantMessages":final_events.iter().filter(|event|event["type"]=="assistant/message")
            .flat_map(|event|event["data"]["message"]["content"].as_array().unwrap())
            .filter(|part|part["type"]=="text").map(|part|part["text"].clone()).collect::<Vec<_>>()});
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-timed-questions.json"))
            .unwrap(),
        "{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
    stop(child).await;
}
