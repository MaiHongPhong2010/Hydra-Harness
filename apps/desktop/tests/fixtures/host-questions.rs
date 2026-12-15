//! Exercise human questions over the packaged Web wire and durable native tool results.

use super::*;

const TOOL: &str = "ask_user_question";

async fn start(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    fs::write(web.join("index.html"), "<title>Native questions</title>").unwrap();
    start_host(profile, web, endpoint).await
}

async fn create(origin: &str, web: &Path, session: &str, preset: &str) {
    let workspace = rpc(
        origin,
        "workspace.create",
        "question-workspace",
        json!({"path":web}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let opened = rpc(
        origin,
        "session.create",
        "question-session",
        json!({"sessionId":session,"workspaceId":workspace["value"]["workspace"]["workspaceId"],"agentPreset":preset}),
    )
    .await;
    assert_eq!(opened["ok"], true, "{opened}");
}

async fn submit(origin: &str, session: &str, text: &str) {
    let result = rpc(origin, "session.prompt", text, prompt(session, text)).await;
    assert_eq!(result["ok"], true, "{result}");
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn frame(mux: &mut WebSocketStream<TcpStream>, kind: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let envelope = next_envelope(mux).await;
            if envelope["method"] == kind {
                return envelope;
            }
        }
    })
    .await
    .unwrap()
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

fn answer(session: &str, answers: Value) -> Value {
    json!({"ok":true,"value":{"sessionId":session,"answer":{"answers":answers}}})
}

async fn history(origin: &str, session: &str) -> Value {
    let response = rpc(
        origin,
        "session.history",
        "question-history",
        json!({"sessionId":session,"maxMessages":1000}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["value"]["hasMore"], false);
    response
}

fn result_for<'a>(events: &'a [Value], call: &str) -> &'a Value {
    let matching: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["toolCallId"] == call
        })
        .collect();
    assert_eq!(matching.len(), 1, "{events:?}");
    matching[0]
}

fn offered(call: &ModelCall) -> Vec<&str> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_question_reconnects_rejects_invalid_answers_and_commits_before_model_continuation() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let session = "native-question-reconnect";
    create(&origin, web.path(), session, "standard").await;
    let permission = rpc(
        &origin,
        "commands/execute",
        "never-approval",
        json!({"args":{"agentId":session,"line":"/permission danger-full-access"}}),
    )
    .await;
    assert_eq!(permission["value"]["result"]["kind"], "success");
    let mut mux = socket(&origin, "events.mux").await;
    submit(
        &origin,
        session,
        "Ask for the delivery format and recipient name.",
    )
    .await;
    let first = next(&mut calls).await;
    assert!(offered(&first).contains(&TOOL));
    let questions = json!([
        {"id":"format","question":"Which delivery format?","header":"Format","options":[
            {"label":"PDF","description":"Preserve the page layout."},{"label":"Markdown"}]},
        {"id":"recipient","question":"Whose name should appear on the document?"}
    ]);
    mcp::tool_call(
        &first,
        "question-success",
        TOOL,
        json!({"questions":questions}),
    )
    .await;
    let pending = frame(&mut mux, "question/requested").await;
    assert_eq!(pending["payload"]["sessionId"], session);
    assert_eq!(pending["payload"]["questions"], questions);
    assert!(calls.try_recv().is_err());
    drop(mux);
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(frame(&mut mux, "question/requested").await, pending);
    let valid = json!([
        {"id":"format","selected":["PDF"]},
        {"id":"recipient","selected":[],"custom":"Lan"}
    ]);
    let mut receipts = Vec::new();
    for result in [
        answer("different-session", valid.clone()),
        answer(
            session,
            json!([{"id":"format","selected":["Other format"]},{"id":"recipient","selected":[],"custom":"Lan"}]),
        ),
        answer(
            session,
            json!([{"id":"format","selected":["PDF","PDF"]},{"id":"recipient","selected":[],"custom":"Lan"}]),
        ),
        answer(session, json!([{"id":"format","selected":["PDF"]}])),
    ] {
        let receipt = respond(&origin, &pending, result).await;
        assert_eq!(receipt, json!({"accepted":false,"reason":"bad-response"}));
        receipts.push(receipt);
    }
    assert!(calls.try_recv().is_err());
    let accepted = respond(&origin, &pending, answer(session, valid.clone())).await;
    assert_eq!(accepted, json!({"accepted":true}));
    let resolved = frame(&mut mux, "question/resolved").await;
    assert_eq!(resolved["payload"]["questionRpcId"], pending["rpcId"]);
    assert_eq!(resolved["payload"]["outcome"], "answered");
    let duplicate = respond(&origin, &pending, answer(session, valid.clone())).await;
    assert_eq!(duplicate, json!({"accepted":false,"reason":"not-pending"}));
    let continuation = next(&mut calls).await;
    let messages = continuation.payload["messages"].as_array().unwrap();
    let result = messages.last().unwrap();
    assert_eq!(result["role"], "tool");
    assert_eq!(result["tool_call_id"], "question-success");
    let value: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    assert_eq!(value, json!({"answers":valid}));
    let committed = history_events(&history(&origin, session).await);
    let saved = result_for(&committed, "question-success");
    let content = &saved["data"]["message"]["content"][0];
    assert_eq!(content["isError"], false);
    assert_eq!(
        serde_json::from_str::<Value>(content["content"][0]["text"].as_str().unwrap()).unwrap(),
        value
    );
    continuation
        .answer("The PDF will be addressed to Lan.")
        .await;
    assert_eq!(ended(&mut mux).await["data"]["reason"]["kind"], "completed");
    let stored = history_events(&history(&origin, session).await);
    stop(child).await;
    let (restarted, origin) = start(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history_events(&history(&origin, session).await), stored);
    let replay = respond(&origin, &pending, answer(session, valid)).await;
    assert_eq!(replay, json!({"accepted":false,"reason":"not-pending"}));
    assert!(calls.try_recv().is_err());
    stop(restarted).await;
    let actual = json!({"questions":questions,"rejected":receipts,"accepted":accepted,"duplicate":duplicate,
        "outcome":resolved["payload"]["outcome"],"result":value,"afterRestart":replay});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-questions.json")).unwrap();
    assert_eq!(
        actual,
        expected,
        "{}",
        serde_json::to_string_pretty(&actual).unwrap()
    );
}

#[tokio::test]
async fn dismissed_and_aborted_questions_release_pending_state_and_record_tool_failures() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let session = "native-question-cancel";
    create(&origin, web.path(), session, "standard").await;
    let mut mux = socket(&origin, "events.mux").await;
    for (call, abort, code) in [
        ("question-dismissed", false, "ASK_CANCELLED"),
        ("question-aborted", true, "ASK_ABORTED"),
    ] {
        submit(&origin, session, call).await;
        let initial = next(&mut calls).await;
        mcp::tool_call(&initial, call, TOOL, json!({"questions":[{"id":"destination","question":"Where should the document be saved?"}]})).await;
        let pending = frame(&mut mux, "question/requested").await;
        if abort {
            let canceled = rpc(
                &origin,
                "session.cancel",
                "cancel-question",
                json!({"sessionId":session}),
            )
            .await;
            assert_eq!(canceled["ok"], true);
        } else {
            let response = respond(&origin, &pending, json!({"ok":false,"error":{"code":"cancelled","message":"The user closed the question.","details":{}}})).await;
            assert_eq!(response, json!({"accepted":true}));
        }
        let resolved = frame(&mut mux, "question/resolved").await;
        assert_eq!(resolved["payload"]["questionRpcId"], pending["rpcId"]);
        assert_eq!(resolved["payload"]["outcome"], "cancelled");
        if !abort {
            let continuation = next(&mut calls).await;
            assert_eq!(
                continuation.payload["messages"]
                    .as_array()
                    .unwrap()
                    .last()
                    .unwrap()["role"],
                "tool"
            );
            continuation
                .answer("I will wait for the missing destination.")
                .await;
        }
        assert_eq!(
            ended(&mut mux).await["data"]["reason"]["kind"],
            if abort { "aborted" } else { "completed" }
        );
        let events = history_events(&history(&origin, session).await);
        let result = result_for(&events, call);
        assert_eq!(result["data"]["message"]["content"][0]["isError"], true);
        assert_eq!(result["data"]["error"]["code"], code);
        assert_eq!(
            respond(
                &origin,
                &pending,
                answer(
                    session,
                    json!([{"id":"destination","selected":[],"custom":"late"}])
                )
            )
            .await,
            json!({"accepted":false,"reason":"not-pending"})
        );
        assert!(calls.try_recv().is_err());
    }
    stop(child).await;
}

#[tokio::test]
async fn ptc_exposes_human_questions_without_wrapping_them_in_a_program() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let session = "native-question-ptc";
    create(&origin, web.path(), session, "code").await;
    let mut mux = socket(&origin, "events.mux").await;
    submit(&origin, session, "Ask which output name I want.").await;
    let initial = next(&mut calls).await;
    let tools = offered(&initial);
    assert!(tools.contains(&"run_code"));
    assert!(tools.contains(&TOOL));
    mcp::tool_call(
        &initial,
        "question-ptc",
        TOOL,
        json!({"questions":[{"id":"name","question":"What should the output be called?"}]}),
    )
    .await;
    let pending = frame(&mut mux, "question/requested").await;
    assert_eq!(
        respond(
            &origin,
            &pending,
            answer(
                session,
                json!([{"id":"name","selected":[],"custom":"report.md"}])
            )
        )
        .await,
        json!({"accepted":true})
    );
    let continuation = next(&mut calls).await;
    let result = continuation.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(result["role"], "tool");
    assert!(result["content"].as_str().unwrap().contains("report.md"));
    continuation.answer("I will use report.md.").await;
    assert_eq!(ended(&mut mux).await["data"]["reason"]["kind"], "completed");
    stop(child).await;
}
