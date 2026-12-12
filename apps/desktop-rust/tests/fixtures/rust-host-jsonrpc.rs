//! Test the SDK wire protocol against the common native chat driver.

use super::*;
use tokio::{
    io::{AsyncWriteExt, Lines},
    process::{ChildStdin, ChildStdout},
};

pub(super) struct Peer {
    child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

impl Peer {
    pub(super) fn start(mode: &str, profile: &Path, endpoint: &str) -> Self {
        Self::launch(mode, profile, Some(endpoint))
    }

    pub(super) fn configured(mode: &str, profile: &Path) -> Self {
        Self::launch(mode, profile, None)
    }

    fn launch(mode: &str, profile: &Path, endpoint: Option<&str>) -> Self {
        Self::launch_with_zone(mode, profile, endpoint, None)
    }

    fn launch_with_zone(
        mode: &str,
        profile: &Path,
        endpoint: Option<&str>,
        zone: Option<&str>,
    ) -> Self {
        fixture_title_composition(profile);
        let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
        command
            .arg(mode)
            .env("HYDRA_HOME", profile)
            .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1")
            .env("HYDRA_AGENTS_HOME", profile.join("empty-agents"))
            .env_remove("HYDRA_BUNDLED_SKILL_DIR")
            .env("PATH", profile.join("missing-node"))
            .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
            .env_remove("HYDRA_RUST_CHAT_MODEL")
            .env_remove("HYDRA_RUST_CHAT_API_KEY")
            .env_remove("HYDRA_PERMISSION_MODE")
            .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(endpoint) = endpoint {
            command
                .env("HYDRA_RUST_CHAT_ENDPOINT", endpoint)
                .env("HYDRA_RUST_CHAT_MODEL", MODEL_ID);
        }
        if let Some(zone) = zone {
            command.env("TZ", zone);
        }
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            input,
            output,
        }
    }

    pub(super) async fn send(&mut self, id: u64, method: &str, params: Value) {
        let frame = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        self.write(frame).await;
    }

    pub(super) async fn write(&mut self, frame: Value) {
        self.input
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
    }

    pub(super) async fn frame(&mut self) -> Value {
        let line = timeout(WAIT, self.output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let frame: Value = serde_json::from_str(&line).expect("all stdout frames are JSON");
        assert_eq!(frame["jsonrpc"], "2.0");
        frame
    }

    async fn shutdown(mut self, id: u64) {
        self.send(id, "shutdown", Value::Null).await;
        loop {
            let frame = self.frame().await;
            if frame["id"] == id {
                assert_eq!(frame["result"], json!({}));
                break;
            }
        }
        let result = timeout(WAIT, self.child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
        assert!(result.stderr.is_empty());
    }

    pub(super) async fn eof(self) {
        drop(self.input);
        let result = timeout(WAIT, self.child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
    }
}

fn prompt(session: &str, text: &str) -> Value {
    json!({"sessionId":session,"contentBlocks":[{"type":"text","text":text}]})
}

async fn image_turn(peer: &mut Peer, id: u64, session: &str) -> Vec<Value> {
    let mut events = Vec::new();
    let mut receipt = None;
    let mut completed = false;
    let mut idle = false;
    while receipt.is_none() || !completed || !idle {
        let frame = peer.frame().await;
        if frame["id"] == id {
            assert!(frame.get("error").is_none(), "{frame}");
            receipt = frame["result"]["messageId"].as_str().map(String::from);
            assert!(receipt.is_some());
        } else if frame["method"] == "session.event" {
            assert_eq!(frame["params"]["sessionId"], session);
            let event = frame["params"]["event"].clone();
            if event["type"] == "turn/end" {
                assert_eq!(event["data"]["reason"]["kind"], "completed");
                completed = true;
            }
            events.push(event);
        } else if frame["method"] == "session.status" {
            assert_eq!(frame["params"]["sessionId"], session);
            idle = completed && frame["params"]["status"] == "idle";
        } else {
            panic!("unexpected SDK image frame {frame}");
        }
    }
    let user = events
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap();
    assert_eq!(user["data"]["id"], receipt.unwrap());
    events
}

fn image_reply(events: &[Value]) -> String {
    events
        .iter()
        .filter(|event| event["type"] == "assistant/message")
        .flat_map(|event| event["data"]["message"]["content"].as_array().unwrap())
        .filter(|part| part["type"] == "text")
        .map(|part| part["text"].as_str().unwrap())
        .collect::<String>()
}

fn text_inputs<'a>(call: &'a ModelCall, cwd: &Path) -> Vec<&'a str> {
    let expected = working_directory_context(cwd);
    let inputs = model_inputs(call);
    assert_eq!(inputs.iter().filter(|text| **text == expected).count(), 1);
    inputs.into_iter().filter(|text| *text != expected).collect()
}

fn image_users(call: &ModelCall, cwd: &Path) -> Vec<Value> {
    let expected = json!({"role":"user","content":working_directory_context(cwd)});
    let messages = responses::without_time_context(&call.payload["messages"]);
    assert_eq!(
        messages.iter().filter(|message| **message == expected).count(),
        1
    );
    messages
        .into_iter()
        .filter(|message| message["role"] == "user" && *message != expected)
        .collect()
}

struct QueryTrace {
    reply: Value,
    frames: Vec<Value>,
}

impl QueryTrace {
    fn events(&self) -> impl Iterator<Item = &Value> {
        self.frames
            .iter()
            .filter(|frame| frame["method"] == "session.event")
            .map(|frame| &frame["params"]["event"])
    }

    fn completion(&self) -> Option<&Value> {
        self.frames
            .iter()
            .find(|frame| frame["method"] == "session.query.completed")
            .map(|frame| &frame["params"])
    }

    fn command(&self, session: &str, name: &str) -> String {
        assert_eq!(self.reply["kind"], "command");
        let execution = &self.reply["execution"];
        let id = execution["commandId"].as_str().unwrap();
        assert!(!id.is_empty());
        let matching: Vec<_> = self
            .events()
            .filter(|event| event["data"]["commandId"] == id)
            .collect();
        assert_eq!(matching.len(), 2);
        assert_eq!(matching[0]["type"], "command/run");
        assert_eq!(matching[0]["data"]["name"], name);
        assert_eq!(matching[1]["type"], "command/done");
        let mut done = matching[1]["data"].clone();
        done.as_object_mut().unwrap().remove("commandId");
        assert_eq!(done, execution["result"]);
        if let Some(completion) = self.completion() {
            assert_eq!(completion["sessionId"], session);
            assert_eq!(completion["commandId"], id);
        }
        id.to_owned()
    }
}

async fn query_ack(peer: &mut Peer, request: u64, session: &str) -> QueryTrace {
    let mut frames = Vec::new();
    loop {
        let frame = peer.frame().await;
        if frame["id"] == request {
            assert!(frame.get("error").is_none(), "{frame}");
            return QueryTrace {
                reply: frame["result"].clone(),
                frames,
            };
        }
        assert_eq!(frame["params"]["sessionId"], session, "{frame}");
        assert!(matches!(
            frame["method"].as_str(),
            Some("session.event" | "session.status" | "session.query.completed")
        ));
        frames.push(frame);
    }
}

async fn query_completion(peer: &mut Peer, trace: &mut QueryTrace, session: &str) -> Value {
    while trace.completion().is_none() {
        let frame = peer.frame().await;
        assert_eq!(frame["params"]["sessionId"], session);
        trace.frames.push(frame);
    }
    let completion = trace.completion().unwrap();
    assert_eq!(
        completion["commandId"],
        trace.reply["execution"]["commandId"]
    );
    assert!(completion["finalResponse"].is_string());
    completion.clone()
}

async fn query_idle(peer: &mut Peer, trace: &mut QueryTrace, session: &str) {
    loop {
        let ended = trace.events().any(|event| event["type"] == "turn/end");
        let idle = trace
            .frames
            .iter()
            .rev()
            .find(|frame| frame["method"] == "session.status")
            .is_some_and(|frame| frame["params"]["status"] == "idle");
        if ended && idle {
            return;
        }
        assert!(
            trace.completion().is_none(),
            "query completion preceded its terminal turn or idle notification"
        );
        let frame = peer.frame().await;
        assert_eq!(frame["params"]["sessionId"], session);
        trace.frames.push(frame);
    }
}

async fn query_still_running(peer: &mut Peer, trace: &mut QueryTrace, session: &str) {
    while let Ok(frame) = timeout(Duration::from_millis(75), peer.frame()).await {
        assert_eq!(frame["params"]["sessionId"], session);
        trace.frames.push(frame);
        assert!(
            trace.completion().is_none(),
            "query completed before its model work"
        );
    }
    assert!(trace.completion().is_none());
}

async fn initialize_questions(peer: &mut Peer, workspace: &Path) {
    peer.send(
        1,
        "initialize",
        json!({"cwd":workspace,"capabilities":{"sessionQuery":true,"userQuestions":true}}),
    )
    .await;
    let initialized = peer.frame().await;
    assert_eq!(initialized["id"], 1);
    assert_eq!(
        initialized["result"]["capabilities"],
        json!({"sessionQuery":true,"userQuestions":true})
    );
}

async fn sdk_plan_question(
    peer: &mut Peer,
    calls: &mut mpsc::Receiver<ModelCall>,
    request: u64,
    session: &str,
) -> (QueryTrace, Value) {
    peer.send(
        request,
        "session/query",
        prompt(session, "/plan Prepare the SDK review plan."),
    )
    .await;
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(call.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is active."));
    let mut trace = query_ack(peer, request, session).await;
    trace.command(session, "plan");
    call.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"sdk-plan-review","type":"function","function":{"name":"exit_plan_mode","arguments":"{\"plan\":\"# SDK implementation plan\\n\\nUse the native runtime and verify its result.\"}"}}]}}]})).await;
    call.send(
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
    )
    .await;
    loop {
        let frame = peer.frame().await;
        assert_eq!(frame["params"]["sessionId"], session, "{frame}");
        trace.frames.push(frame.clone());
        assert!(
            trace.completion().is_none(),
            "review completed without its human answer"
        );
        if frame["method"] == "user-question/ask" {
            let params = &frame["params"];
            assert_eq!(params.as_object().unwrap().len(), 3);
            let request_id = params["requestId"].as_str().unwrap();
            assert!(uuid::Uuid::parse_str(request_id).is_ok());
            assert_eq!(frame["id"], format!("sdk-question:{request_id}"));
            assert_eq!(params["questions"].as_array().unwrap().len(), 1);
            let question = &params["questions"][0];
            assert_eq!(question["id"], "plan-review");
            assert_eq!(question["intent"]["kind"], "plan-review");
            assert_eq!(
                question["detail"],
                "# SDK implementation plan\n\nUse the native runtime and verify its result."
            );
            let approve = question["intent"]["approve"].as_str().unwrap();
            assert!(question["options"]
                .as_array()
                .unwrap()
                .iter()
                .any(|option| option["label"] == approve));
            return (trace, frame);
        }
        assert_ne!(frame["method"], "user-question.cancelled");
    }
}

fn approve_sdk_question(question: &Value) -> Value {
    let item = &question["params"]["questions"][0];
    json!({"jsonrpc":"2.0","id":question["id"],"result":{"answers":[{"id":item["id"],"selected":[item["intent"]["approve"]]}]}})
}

async fn shutdown_questions(mut peer: Peer, request: u64, pending: Option<&Value>) {
    peer.send(request, "shutdown", Value::Null).await;
    let mut cancelled = false;
    loop {
        let frame = peer.frame().await;
        if frame["method"] == "user-question.cancelled" {
            let question =
                pending.expect("answered or dismissed questions must not be reported aborted");
            assert!(!cancelled, "one cancellation per pending question");
            assert!(frame.get("id").is_none());
            assert_eq!(
                frame["params"],
                json!({"requestId":question["params"]["requestId"],"sessionId":question["params"]["sessionId"]})
            );
            cancelled = true;
        }
        if frame["id"] == request {
            assert_eq!(frame["result"], json!({}));
            assert_eq!(
                cancelled,
                pending.is_some(),
                "pending cancellation precedes shutdown acknowledgement"
            );
            break;
        }
    }
    let result = timeout(WAIT, peer.child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(result.status.success(), "{:?}", result.stderr);
    assert!(result.stderr.is_empty());
}

#[tokio::test]
async fn sdk_user_question_approval_exits_plan_before_command_completion() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut peer = Peer::start("jsonrpc", profile.path(), &endpoint);
    initialize_questions(&mut peer, work.path()).await;
    let session = "sdk-plan-question-approve";
    let (mut trace, question) = sdk_plan_question(&mut peer, &mut calls, 2, session).await;
    peer.write(approve_sdk_question(&question)).await;
    let continued = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(continued.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is inactive."));
    assert!(continued.payload["messages"]
        .to_string()
        .contains("Plan approved"));
    continued
        .answer("The SDK-approved plan was implemented.")
        .await;
    let completion = query_completion(&mut peer, &mut trace, session).await;
    assert_eq!(completion["finishReason"], "completed");
    assert_eq!(
        completion["finalResponse"],
        "The SDK-approved plan was implemented."
    );
    query_idle(&mut peer, &mut trace, session).await;
    assert!(!trace
        .frames
        .iter()
        .any(|frame| frame["method"] == "user-question.cancelled"));
    assert!(calls.try_recv().is_err());
    shutdown_questions(peer, 3, None).await;
}

#[tokio::test]
async fn sdk_dismissal_and_invalid_late_answers_preserve_plan_without_abort_notifications() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut peer = Peer::start("jsonrpc", profile.path(), &endpoint);
    initialize_questions(&mut peer, work.path()).await;
    let dismissed = "sdk-plan-question-dismiss";
    let (mut trace, question) = sdk_plan_question(&mut peer, &mut calls, 2, dismissed).await;
    peer.write(json!({"jsonrpc":"2.0","id":question["id"],"result":{"cancelled":true}}))
        .await;
    let completion = query_completion(&mut peer, &mut trace, dismissed).await;
    assert_eq!(completion["finishReason"], "completed");
    query_idle(&mut peer, &mut trace, dismissed).await;
    assert!(trace.events().any(|event| event["type"] == "tool/result"
        && event["data"]
            .to_string()
            .contains("dismissed the plan review")));
    assert!(!trace
        .frames
        .iter()
        .any(|frame| frame["method"] == "user-question.cancelled"));
    assert!(calls.try_recv().is_err());
    let invalid = "sdk-plan-question-invalid";
    let (mut trace, question) = sdk_plan_question(&mut peer, &mut calls, 3, invalid).await;
    peer.write(json!({"jsonrpc":"2.0","id":question["id"],"result":{"answers":[{"id":"plan-review","selected":["not an offered label"]}]}})).await;
    peer.write(approve_sdk_question(&question)).await;
    let continued = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(continued.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is active."));
    assert!(continued.payload["messages"]
        .to_string()
        .contains("invalid answer"));
    continued
        .answer("The invalid answer did not approve the plan.")
        .await;
    assert_eq!(
        query_completion(&mut peer, &mut trace, invalid).await["finishReason"],
        "completed"
    );
    query_idle(&mut peer, &mut trace, invalid).await;
    assert!(!trace
        .frames
        .iter()
        .any(|frame| frame["method"] == "user-question.cancelled"));
    peer.send(
        4,
        "session/query",
        prompt(invalid, "Check that the late approval left Plan active."),
    )
    .await;
    let final_call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(final_call.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is active."));
    let mut final_trace = query_ack(&mut peer, 4, invalid).await;
    assert_eq!(final_trace.reply["kind"], "prompt");
    final_call
        .answer("Plan remains active after the late response.")
        .await;
    query_idle(&mut peer, &mut final_trace, invalid).await;
    assert!(calls.try_recv().is_err());
    shutdown_questions(peer, 5, None).await;
}

#[tokio::test]
async fn sdk_shutdown_notifies_pending_user_question_before_acknowledgement() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut peer = Peer::start("jsonrpc", profile.path(), &endpoint);
    initialize_questions(&mut peer, work.path()).await;
    let (_trace, question) =
        sdk_plan_question(&mut peer, &mut calls, 2, "sdk-plan-question-shutdown").await;
    assert!(calls.try_recv().is_err());
    shutdown_questions(peer, 3, Some(&question)).await;
}

#[tokio::test]
async fn sdk_query_keeps_prompt_fallbacks_and_correlates_instant_commands() {
    let profile = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "sdk-query-dispatch";
    let mut sdk = Peer::start("jsonrpc", profile.path(), &endpoint);
    sdk.send(
        1,
        "initialize",
        json!({"cwd":workspace.path(),"capabilities":{"sessionQuery":true}}),
    )
    .await;
    let initialized = sdk.frame().await;
    assert!(initialized["result"]["serverInfo"].is_object());
    assert_eq!(
        initialized["result"]["capabilities"],
        json!({"sessionQuery":true})
    );
    sdk.send(2, "session/query", prompt(session, "/压缩")).await;
    let compact = query_ack(&mut sdk, 2, session).await;
    let compact_id = compact.command(session, "compact");
    let compact_completion = compact.completion().expect("immediate compact completion");
    assert_eq!(compact_completion["commandId"], compact_id);
    assert_eq!(compact_completion["finishReason"], "completed");
    assert!(calls.try_recv().is_err());
    let mut prompts = Vec::new();
    for (index, text) in [
        "Ordinary query.",
        "/unknown-sdk-command keep as text",
        "/permission",
        "/compact unexpected-argument",
    ]
    .into_iter()
    .enumerate()
    {
        let request = 10 + index as u64;
        sdk.send(request, "session/query", prompt(session, text))
            .await;
        let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
        assert_eq!(
            text_inputs(&call, workspace.path()).last().copied(),
            Some(text)
        );
        let mut trace = query_ack(&mut sdk, request, session).await;
        assert_eq!(trace.reply["kind"], "prompt");
        let message = trace.reply["messageId"].as_str().unwrap().to_owned();
        call.answer("Prompt query retained.").await;
        query_idle(&mut sdk, &mut trace, session).await;
        assert!(trace.completion().is_none());
        assert!(!trace
            .events()
            .any(|event| matches!(event["type"].as_str(), Some("command/run" | "command/done"))));
        assert!(trace
            .events()
            .any(|event| event["type"] == "user/message" && event["data"]["id"] == message));
        prompts.push(json!({"text":text,"kind":trace.reply["kind"]}));
    }
    sdk.send(
        20,
        "session/query",
        json!({"sessionId":session,"contentBlocks":[
            {"type":"text","text":"/permission read-only"},{"type":"text","text":"extra block"}
        ]}),
    )
    .await;
    let refused = sdk.frame().await;
    assert_eq!(refused["id"], 20);
    assert_eq!(refused["error"]["code"], -32603);
    assert!(calls.try_recv().is_err());
    let mut commands = Vec::new();
    for (request, line, kind, finish) in [
        (21, "/permission read-only", "success", "completed"),
        (22, "/permission invalid", "error", "error"),
        (
            23,
            "\u{3000}/权限\u{a0}workspace-write\u{3000}",
            "success",
            "completed",
        ),
    ] {
        sdk.send(request, "session/query", prompt(session, line))
            .await;
        let mut trace = query_ack(&mut sdk, request, session).await;
        let id = trace.command(session, "permission");
        assert_eq!(trace.reply["execution"]["result"]["kind"], kind);
        assert!(
            trace.completion().is_some(),
            "instant completion must precede its acknowledgement"
        );
        let completion = query_completion(&mut sdk, &mut trace, session).await;
        assert_eq!(completion["commandId"], id);
        assert_eq!(completion["finishReason"], finish);
        assert_eq!(
            completion["finalResponse"],
            trace.reply["execution"]["result"]["text"]
        );
        commands.push(json!({"line":line,"kind":kind,"finishReason":completion["finishReason"],
            "text":completion["finalResponse"].as_str().unwrap().split(" (available:").next().unwrap()}));
        assert!(calls.try_recv().is_err());
    }
    sdk.shutdown(30).await;
    let events = headless::saved_events(profile.path(), &endpoint).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "command/run")
            .count(),
        4
    );
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-sdk-query.json")).unwrap();
    assert_eq!(
        json!({"prompts":prompts,"multiTextRefusal":refused["error"]["code"],"commands":commands,
            "compact":{"finishReason":compact_completion["finishReason"],"text":compact_completion["finalResponse"]}}),
        expected["dispatch"]
    );
}

#[tokio::test]
async fn sdk_query_plan_images_wait_for_the_command_model_work() {
    let profile = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "sdk-query-plan";
    let mut sdk = Peer::start("jsonrpc", profile.path(), &endpoint);
    sdk.send(1, "initialize", json!({"cwd":workspace.path()}))
        .await;
    assert!(sdk.frame().await.get("result").is_some());
    sdk.send(
        2,
        "session/query",
        json!({"sessionId":session,"contentBlocks":[
            {"type":"text","text":"/plan Inspect the reference."},
            {"type":"image","data":PNG,"mimeType":"image/png","name":"reference.png"}
        ]}),
    )
    .await;
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(call.payload["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Plan mode is active."));
    let mut trace = query_ack(&mut sdk, 2, session).await;
    let id = trace.command(session, "plan");
    assert_eq!(trace.reply["execution"]["result"]["kind"], "success");
    let inputs = image_users(&call, workspace.path());
    let parts: Vec<_> = inputs
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .collect();
    assert!(parts
        .iter()
        .any(|part| part["text"] == "Inspect the reference."));
    assert_eq!(
        parts
            .iter()
            .find(|part| part["type"] == "image_url")
            .unwrap()["image_url"]["url"],
        format!("data:image/webp;base64,{NORMALIZED_PNG_WEBP}")
    );
    query_still_running(&mut sdk, &mut trace, session).await;
    call.answer("The reference plan is ready.").await;
    let completion = query_completion(&mut sdk, &mut trace, session).await;
    assert_eq!(completion["commandId"], id);
    assert_eq!(completion["finalResponse"], "The reference plan is ready.");
    assert_eq!(completion["finishReason"], "completed");
    query_idle(&mut sdk, &mut trace, session).await;
    sdk.send(
        3,
        "session/query",
        json!({"sessionId":session,"contentBlocks":[
            {"type":"text","text":"/plan off"},{"type":"image","data":PNG,"mimeType":"image/png"}
        ]}),
    )
    .await;
    let mut refused = query_ack(&mut sdk, 3, session).await;
    refused.command(session, "plan");
    assert_eq!(refused.reply["execution"]["result"]["kind"], "error");
    let refusal = query_completion(&mut sdk, &mut refused, session).await;
    assert_eq!(refusal["finishReason"], "error");
    assert_eq!(
        refusal["finalResponse"],
        "Attachments cannot accompany /plan off."
    );
    assert!(calls.try_recv().is_err());
    sdk.shutdown(4).await;
    let events = headless::saved_events(profile.path(), &endpoint).await;
    let users: Vec<_> = events
        .iter()
        .filter(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
        })
        .collect();
    assert_eq!(users.len(), 1);
    assert_eq!(
        users[0]["data"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["type"] == "image")
            .unwrap()["attachment"]["bytes"],
        44
    );
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-sdk-query.json")).unwrap();
    assert_eq!(
        json!({"completion":{"finalResponse":completion["finalResponse"],"finishReason":completion["finishReason"]},
        "refusal":{"finalResponse":refusal["finalResponse"],"finishReason":refusal["finishReason"]}}),
        expected["plan"]
    );
}

#[tokio::test]
async fn sdk_query_goal_completion_waits_through_rounds_and_final_wrapup() {
    let profile = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "sdk-query-goal";
    let mut sdk = Peer::start("jsonrpc", profile.path(), &endpoint);
    sdk.send(1, "initialize", json!({"cwd":workspace.path()}))
        .await;
    assert!(sdk.frame().await.get("result").is_some());
    sdk.send(
        2,
        "session/query",
        prompt(
            session,
            "/goal Verify both automatic rounds and the final answer.",
        ),
    )
    .await;
    let first = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(text_inputs(&first, workspace.path())
        .last()
        .unwrap()
        .contains("<goal_round>"));
    let mut trace = query_ack(&mut sdk, 2, session).await;
    let command = trace.command(session, "goal");
    assert_eq!(trace.reply["execution"]["result"]["kind"], "success");
    query_still_running(&mut sdk, &mut trace, session).await;
    first
        .answer("The first round left verification work.")
        .await;
    let second = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(text_inputs(&second, workspace.path())
        .last()
        .unwrap()
        .contains("<goal_round>"));
    query_still_running(&mut sdk, &mut trace, session).await;
    assert!(trace.events().any(|event| event["type"] == "turn/end"));
    mcp::tool_call(&second, "query-goal-get", "get_goal", json!({})).await;
    let read = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let tool = read.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == "query-goal-get")
        .unwrap();
    let current: Value = serde_json::from_str(tool["content"].as_str().unwrap()).unwrap();
    assert_eq!(current["goal"]["roundsStarted"], 2);
    assert_eq!(current["activation"], "armed");
    mcp::tool_call(&read, "query-goal-complete", "update_goal", json!({
        "goal_id":current["goal"]["id"],"revision":current["goal"]["revision"],"action":"complete"
    })).await;
    let wrapup = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(text_inputs(&wrapup, workspace.path())
        .last()
        .unwrap()
        .contains("<goal_complete>"));
    query_still_running(&mut sdk, &mut trace, session).await;
    assert!(trace.events().any(
        |event| event["type"] == "goal/change" && event["data"]["goal"]["phase"] == "complete"
    ));
    wrapup
        .answer("Both goal rounds and the final wrapup are verified.")
        .await;
    let completion = query_completion(&mut sdk, &mut trace, session).await;
    assert_eq!(completion["commandId"], command);
    assert_eq!(completion["finishReason"], "completed");
    assert_eq!(
        completion["finalResponse"],
        "Both goal rounds and the final wrapup are verified."
    );
    query_idle(&mut sdk, &mut trace, session).await;
    sdk.shutdown(3).await;
    let events = headless::saved_events(profile.path(), &endpoint).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "goal")
            .count(),
        2
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "command/run")
            .count(),
        1
    );
    let terminal = events
        .iter()
        .rev()
        .find(|event| event["type"] == "goal/change")
        .unwrap();
    assert_eq!(terminal["data"]["goal"]["phase"], "complete");
    assert!(calls.try_recv().is_err());
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-sdk-query.json")).unwrap();
    assert_eq!(
        json!({"roundsStarted":current["goal"]["roundsStarted"],
        "finalResponse":completion["finalResponse"],"finishReason":completion["finishReason"]}),
        expected["goal"]
    );
}

#[tokio::test]
async fn sdk_inline_images_share_web_normalization_and_replay_after_restart() {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use sha2::{Digest, Sha256};
    let profile = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let session = "sdk-inline-images";
    let mut sdk = Peer::start("jsonrpc", profile.path(), &endpoint);
    sdk.send(1, "initialize", json!({"cwd":workspace.path()}))
        .await;
    assert!(sdk.frame().await.get("result").is_some());
    let valid = json!({"type":"image","data":PNG,"mimeType":"image/png","name":"pixel.png"});
    let mut rejected = Vec::new();
    for (index, (case, blocks)) in [
        ("unknown-type", json!([{"type":"resource","data":PNG,"mimeType":"image/png"}])),
        ("mime-wrong-type", json!([{"type":"image","data":PNG,"mimeType":7}])),
        ("unsupported-mime", json!([{"type":"image","data":PNG,"mimeType":"image/bmp"}])),
        ("mismatched-mime", json!([{"type":"image","data":PNG,"mimeType":"image/jpeg"}])),
        ("base64-wrong-type", json!([{"type":"image","data":7,"mimeType":"image/png"}])),
        ("malformed-base64", json!([{"type":"image","data":"!not-base64!","mimeType":"image/png"}])),
        ("invalid-later-batch-member", json!([{"type":"text","text":"Reject this batch."},valid.clone(),{"type":"image","data":"bm90LWFuLWltYWdl","mimeType":"image/png"}])),
        ("wrong-content-blocks-container", json!({"type":"text","text":"Reject this batch."})),
    ].into_iter().enumerate() {
        let id = index as u64 + 10;
        sdk.send(id, "session/prompt", json!({"sessionId":session,"contentBlocks":blocks})).await;
        let frame = sdk.frame().await;
        assert_eq!(frame["id"], id);
        assert_eq!(frame["error"]["code"], -32603);
        assert!(calls.try_recv().is_err(), "refused {case} reached the provider");
        assert!(!profile.path().join("attachments").exists(), "refused {case} published an image");
        rejected.push(json!({"case":case,"code":frame["error"]["code"]}));
    }
    sdk.send(
        30,
        "session/prompt",
        json!({"sessionId":session,"contentBlocks":[
            {"type":"text","text":"Before."},valid,{"type":"text","text":"After."}
        ]}),
    )
    .await;
    let first = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let first_users = image_users(&first, workspace.path());
    assert_eq!(first_users.len(), 1);
    let content = first_users[0]["content"].clone();
    assert_eq!(
        content,
        json!([
            {"type":"text","text":"Before."},
            {"type":"image_url","image_url":{"url":format!("data:image/webp;base64,{NORMALIZED_PNG_WEBP}")}},
            {"type":"text","text":"After."}
        ])
    );
    first.answer("Inline image retained.").await;
    let first_events = image_turn(&mut sdk, 30, session).await;
    let durable = first_events
        .iter()
        .find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        .unwrap()["data"]["content"]
        .clone();
    let reference = &durable[1]["attachment"];
    let stored = STANDARD.decode(NORMALIZED_PNG_WEBP).unwrap();
    let digest: String = Sha256::digest(&stored)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        digest,
        "e68bb6828d842a6c845223b2966aef7c28134491c003f940020e17ee8b06391d"
    );
    assert_eq!(
        reference,
        &json!({"attachmentId":format!("sha256:{digest}"),"mediaType":"image/webp",
        "bytes":44,"width":1,"height":1,"name":"pixel.png"})
    );
    let path = normalized_fixture_image(profile.path(), &digest);
    assert_eq!(fs::read(&path).unwrap(), stored);
    assert!(path.metadata().unwrap().permissions().readonly());
    sdk.send(31, "session/prompt", prompt(session, "Continue."))
        .await;
    let second = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let same_process = image_users(&second, workspace.path());
    assert_eq!(same_process.len(), 2);
    assert_eq!(same_process[0], first_users[0]);
    second.answer("Same process replay retained.").await;
    let second_events = image_turn(&mut sdk, 31, session).await;
    sdk.shutdown(32).await;
    let before_restart = headless::saved_events(profile.path(), &endpoint).await;
    let mut sdk = Peer::start("jsonrpc", profile.path(), &endpoint);
    sdk.send(1, "initialize", json!({"cwd":workspace.path()}))
        .await;
    assert!(sdk.frame().await.get("result").is_some());
    sdk.send(2, "session/prompt", prompt(session, "After restart."))
        .await;
    let third = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let restarted = image_users(&third, workspace.path());
    assert_eq!(restarted.len(), 3);
    assert_eq!(restarted[..2], same_process);
    third.answer("Restart replay retained.").await;
    let third_events = image_turn(&mut sdk, 2, session).await;
    sdk.shutdown(3).await;
    let saved = headless::saved_events(profile.path(), &endpoint).await;
    assert_eq!(&saved[..before_restart.len()], before_restart);
    let wire = serde_json::to_string(&saved).unwrap();
    assert!(!wire.contains(PNG) && !wire.contains(NORMALIZED_PNG_WEBP));
    assert!(!wire.contains("Reject this batch."));
    assert_eq!(
        saved
            .iter()
            .filter(|event| event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "user")
            .count(),
        3
    );
    assert_eq!(fs::read(&path).unwrap(), stored);
    let observed = json!({"rejections":rejected,"modelContent":content,"durableContent":durable,
        "replayUserCounts":[first_users.len(),same_process.len(),restarted.len()],
        "replies":[image_reply(&first_events),image_reply(&second_events),image_reply(&third_events)]});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-sdk-images.json")).unwrap();
    assert_eq!(observed, expected["inline"]);
}

#[tokio::test]
async fn sdk_inline_image_source_byte_cap_rejects_before_storage_and_allows_recovery() {
    let profile = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        "attachment-local:\n  maxImageBytes: 1\n",
    );
    let (endpoint, mut calls) = start_model().await;
    let mut sdk = Peer::start("jsonrpc", profile.path(), &endpoint);
    sdk.send(1, "initialize", json!({"cwd":workspace.path()}))
        .await;
    assert!(sdk.frame().await.get("result").is_some());
    sdk.send(
        2,
        "session/prompt",
        json!({"sessionId":"sdk-image-cap","contentBlocks":[
            {"type":"text","text":"Refuse oversized source."},
            {"type":"image","data":PNG,"mimeType":"image/png"}
        ]}),
    )
    .await;
    let refusal = sdk.frame().await;
    assert_eq!(refusal["id"], 2);
    assert_eq!(refusal["error"]["code"], -32603);
    assert!(calls.try_recv().is_err());
    assert!(!profile.path().join("attachments").exists());
    sdk.send(
        3,
        "session/prompt",
        prompt("sdk-image-cap", "Recover with text."),
    )
    .await;
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(text_inputs(&call, workspace.path()), ["Recover with text."]);
    call.answer("Recovered after image refusal.").await;
    let events = image_turn(&mut sdk, 3, "sdk-image-cap").await;
    sdk.shutdown(4).await;
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-sdk-images.json")).unwrap();
    assert_eq!(
        json!({"refusalCode":refusal["error"]["code"],"reply":image_reply(&events)}),
        expected["byteCap"]
    );
}

#[tokio::test]
async fn sdk_reports_the_committed_message_then_turn_and_idle_on_one_stream() {
    let profile = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut sdk = Peer::start("jsonrpc", profile.path(), &endpoint);
    sdk.input.write_all(b"{invalid json}\n").await.unwrap();
    sdk.send(
        1,
        "initialize",
        json!({"cwd":workspace.path(),"maxTokens":0}),
    )
    .await;
    let error = sdk.frame().await;
    assert_eq!(error["id"], 1);
    assert_eq!(error["error"]["code"], -32603);
    sdk.send(2, "initialize", json!({"cwd":workspace.path(),"provider":"rust-chat-completions","model":MODEL_ID,"maxTokens":19})).await;
    assert_eq!(
        sdk.frame().await,
        json!({"jsonrpc":"2.0","id":2,"result":{"serverInfo":{
            "name":"hydra-harness-sdk-runtime","version":"0.0.1"
        }}})
    );

    let id = "sdk-notifications";
    sdk.send(3, "session/prompt", prompt(id, "make a checklist"))
        .await;
    let first = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(first.payload["max_tokens"], 19);
    mcp::tool_call(
        &first,
        "todo-sdk",
        "todo_write",
        json!({"todos":[{"content":"SDK reply","status":"completed"}]}),
    )
    .await;
    let second = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(second.payload["max_tokens"], 19);
    second
        .event(json!({"choices":[{"delta":{"content":"Checklist saved."}}]}))
        .await;
    second.finish().await;
    let mut reply_id = None;
    let mut receipt_id = None;
    let mut events = Vec::new();
    let mut observed = Vec::new();
    let mut idle = false;
    while !idle || reply_id.is_none() {
        let frame = sdk.frame().await;
        let params = &frame["params"];
        match frame["method"].as_str() {
            Some("session.status") => {
                assert_eq!(params["sessionId"], id);
                let status = params["status"].as_str().unwrap();
                observed.push(status.to_owned());
                idle = status == "idle";
            }
            Some("session.event") => {
                assert_eq!(params["sessionId"], id);
                let event = params["event"].clone();
                match event["type"].as_str() {
                    Some("agent/inbox/spliced") if receipt_id.is_none() => {
                        receipt_id = Some(event["data"]["inserted"][0]["id"].clone());
                        observed.push("receipt".into());
                    }
                    Some("todo/write" | "turn/end") => {
                        observed.push(event["type"].as_str().unwrap().into());
                    }
                    _ => {}
                }
                events.push(event);
            }
            None if frame["id"] == 3 => reply_id = Some(frame["result"]["messageId"].clone()),
            _ => panic!("unexpected SDK frame {frame}"),
        }
    }
    assert!(reply_id.as_ref().unwrap().is_string());
    assert_eq!(reply_id, receipt_id);
    assert_eq!(
        json!(observed),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-sdk-notifications.json"))
            .unwrap()
    );
    assert_eq!(
        events.last().unwrap()["data"]["reason"]["kind"],
        "completed"
    );
    sdk.shutdown(4).await;
    assert_eq!(
        headless::saved_events(profile.path(), &endpoint).await,
        events
    );
}

#[tokio::test]
async fn sdk_eof_cancels_active_turn_and_releases_the_profile_writer() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut sdk = Peer::start("jsonrpc", profile.path(), &endpoint);
    sdk.send(1, "initialize", json!({"cwd":project.path()}))
        .await;
    assert_eq!(
        sdk.frame().await["result"]["serverInfo"]["name"],
        "hydra-harness-sdk-runtime"
    );
    sdk.send(2, "session/prompt", prompt("sdk-eof", "cancel this turn"))
        .await;
    let _held_stream = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    sdk.eof().await;
    let saved = headless::saved_events(profile.path(), &endpoint).await;
    assert_eq!(saved.last().unwrap()["data"]["reason"]["kind"], "aborted");
}

#[tokio::test]
async fn sdk_time_zone_is_canonical_durable_and_independent_of_prompt_text() {
    let profile = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut sdk = Peer::launch_with_zone(
        "jsonrpc",
        profile.path(),
        Some(&endpoint),
        Some("America/Los_Angeles"),
    );
    sdk.send(1, "initialize", json!({"cwd":project.path()}))
        .await;
    assert!(sdk.frame().await.get("result").is_some());
    for (index, zone) in [json!("Fake/Zone"), json!(" UTC"), Value::Null, json!(7)]
        .into_iter()
        .enumerate()
    {
        let id = 10 + index as u64;
        let mut payload = prompt(
            &format!("bad-zone-{index}"),
            "refuse before creating a session",
        );
        payload["timeZone"] = zone;
        sdk.send(id, "session/prompt", payload).await;
        let refusal = sdk.frame().await;
        assert_eq!(refusal["id"], id);
        assert!(refusal["error"]["message"]
            .as_str()
            .unwrap()
            .contains("timeZone"));
        assert!(calls.try_recv().is_err());
    }
    let mut observed = serde_json::Map::new();
    for (rpc_id, session, text, zone, canonical) in [
        (
            20,
            "sdk-explicit-zone",
            "Use my selected zone",
            Some("US/Eastern"),
            "America/New_York",
        ),
        (
            21,
            "sdk-process-zone",
            "Use the SDK process zone",
            None,
            "America/Los_Angeles",
        ),
    ] {
        let mut payload = prompt(session, text);
        if let Some(zone) = zone {
            payload["timeZone"] = json!(zone);
        }
        sdk.send(rpc_id, "session/prompt", payload).await;
        let model = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
        assert!(model.payload["messages"]
            .to_string()
            .contains(&format!("Browser time zone for this request: {canonical}.")));
        model.answer("SDK zone retained.").await;
        let mut receipt = None;
        let mut idle = false;
        let mut events = Vec::new();
        while receipt.is_none() || !idle {
            let frame = sdk.frame().await;
            if frame["id"] == rpc_id {
                assert!(frame.get("error").is_none(), "{frame}");
                receipt = frame["result"]["messageId"].as_str().map(String::from);
            } else if frame["method"] == "session.event" {
                events.push(frame["params"]["event"].clone());
            } else if frame["method"] == "session.status" && frame["params"]["status"] == "idle" {
                idle = true;
            }
        }
        let user = events
            .iter()
            .find(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
            })
            .unwrap();
        assert_eq!(user["data"]["id"], receipt.unwrap());
        let context = events
            .iter()
            .find(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "time-context"
            })
            .unwrap();
        assert_eq!(context["data"]["source"]["form"], "snapshot");
        assert_eq!(
            context["data"]["source"]["sections"][0]["name"],
            "time-context"
        );
        observed.insert(session.into(), json!({"sourceZone":user["data"]["source"]["clientTimeZone"],
            "prompt":user["data"]["content"][0]["text"],"contextSource":context["data"]["source"]["kind"]}));
    }
    assert_eq!(
        Value::Object(observed),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-sdk-time-zones.json"))
            .unwrap()
    );
    sdk.shutdown(30).await;
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>SDK zone history</title>",
    )
    .unwrap();
    let (host, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    for (session, canonical) in [
        ("sdk-explicit-zone", "America/New_York"),
        ("sdk-process-zone", "America/Los_Angeles"),
    ] {
        let history = history_events(
            &rpc(
                &origin,
                "session.history",
                "history",
                json!({"sessionId":session}),
            )
            .await,
        );
        let user = history
            .iter()
            .find(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
            })
            .unwrap();
        assert_eq!(user["data"]["source"]["clientTimeZone"], canonical);
    }
    let listing = rpc(&origin, "session.list", "list", json!({})).await;
    assert_eq!(listing["value"]["items"].as_array().unwrap().len(), 2);
    stop(host).await;
}
