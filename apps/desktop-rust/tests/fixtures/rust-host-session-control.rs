//! Deliver model-authored messages between independent native Web sessions.

use super::*;

const TOOL: &str = "session_send_message";
const SENDER: &str = "control-sender";
const TARGET: &str = "control-target";

fn configure(profile: &Path, enabled: bool) {
    private_document(&profile.join("settings.yaml"), &json!({"plugins":{"enabled":{"hydra-native:session-control":enabled}},"compaction-basic":{"auto":false}}).to_string());
}

async fn apply(origin: &str, method: &str, args: Value) -> Value {
    let value = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), args).await;
    assert_eq!(value["ok"], true, "{method}: {value}");
    value["value"].clone()
}

async fn create(origin: &str, id: &str, cwd: &Path, preset: &str) {
    let workspace = apply(origin, "workspace.create", json!({"path":cwd})).await;
    apply(origin, "session.create", json!({"sessionId":id,"workspaceId":workspace["workspace"]["workspaceId"],"agentPreset":preset})).await;
}

async fn submit(origin: &str, id: &str, text: &str) {
    apply(origin, "session.prompt", prompt(id, text)).await;
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let page = apply(
        origin,
        "session.history",
        json!({"sessionId":id,"maxMessages":1000}),
    )
    .await;
    page["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["event"].clone())
        .collect()
}

async fn idle(origin: &str, id: &str) {
    timeout(WAIT, async {
        loop {
            let rows = apply(origin, "session.list", json!({})).await;
            if rows["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["sessionId"] == id && row["running"] == false)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

fn schema() -> Value {
    json!({"name":TOOL,"description":"Send a message to an independent session. Use this tool only when the user explicitly asks you to send a message to another session.",
        "parameters":{"type":"object","properties":{"session_id":{"type":"string","description":"The target session ID."},"message":{"type":"string","description":"Nonblank message to deliver."}},"required":["session_id","message"],"additionalProperties":false}})
}

fn schemas(call: &ModelCall) -> Vec<Value> {
    call.payload["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|tool| tool["function"]["name"] == TOOL)
        .map(|tool| tool["function"].clone())
        .collect()
}

fn result<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

fn has_result(call: &ModelCall, id: &str) -> bool {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["role"] == "tool" && message["tool_call_id"] == id)
}

fn receipt(call: &ModelCall, id: &str) -> String {
    let value: Value = serde_json::from_str(result(call, id)).unwrap();
    assert_eq!(value.as_object().unwrap().len(), 1);
    let message = value["message_id"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(message).is_ok());
    message.to_owned()
}

fn relay(id: &str, text: &str) -> Value {
    json!({"id":id,"role":"user","content":[{"type":"text","text":format!("Session {SENDER} sent a message: ")},{"type":"text","text":text}],"source":{"kind":"agent-message","form":"relay","senderSessionId":SENDER}})
}

fn inbox(rows: &[Value], id: &str, text: &str) -> Value {
    let entries: Vec<_> = rows
        .iter()
        .filter(|row| row["type"] == "agent/inbox/spliced")
        .flat_map(|row| {
            row["data"]["inserted"]
                .as_array()
                .unwrap()
                .iter()
                .filter(move |message| message["id"] == id)
                .map(move |message| {
                    assert_eq!(row["data"]["target"], "next-step");
                    message.clone()
                })
        })
        .collect();
    assert_eq!(entries, vec![relay(id, text)]);
    entries[0].clone()
}

fn model_relay(call: &ModelCall, text: &str) {
    let expected = format!("Session {SENDER} sent a message: {text}");
    let users: Vec<_> = call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user" && message["content"] == expected)
        .collect();
    assert_eq!(
        users.len(),
        1,
        "Completions projects the exact relay text: {}",
        call.payload
    );
}

fn admitted(rows: &[Value], id: &str, text: &str) {
    let messages: Vec<_> = rows
        .iter()
        .filter(|row| row["type"] == "user/message" && row["data"]["id"] == id)
        .map(|row| row["data"].clone())
        .collect();
    assert_eq!(messages, vec![relay(id, text)]);
}

fn snapshot(section: &str, value: Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-session-control.json")).unwrap();
    assert_eq!(
        value, expected[section],
        "Actual session-control {section}: {value:#}"
    );
}

#[tokio::test]
async fn session_control_is_off_by_default_and_once_per_web_preset_when_enabled() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Session control exposure</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    create(&origin, "control-off", web.path(), "standard").await;
    submit(&origin, "control-off", "Inspect default tools.").await;
    let call = next(&mut calls).await;
    assert!(schemas(&call).is_empty());
    call.answer("The optional tool is absent.").await;
    idle(&origin, "control-off").await;
    stop(child).await;
    configure(profile.path(), true);
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut presets = Vec::new();
    for preset in ["standard", "code", "minimal", "cordis"] {
        let id = format!("control-{preset}");
        create(&origin, &id, web.path(), preset).await;
        submit(&origin, &id, "Inspect the independent session tool.").await;
        let call = next(&mut calls).await;
        assert_eq!(schemas(&call), vec![schema()]);
        if preset == "code" {
            let system = call.payload["messages"][0]["content"].as_str().unwrap();
            let nested = system.split_once("Available tools:\n").unwrap().1;
            let nested: Value = serde_json::Deserializer::from_str(nested)
                .into_iter()
                .next()
                .unwrap()
                .unwrap();
            assert!(nested
                .as_array()
                .unwrap()
                .iter()
                .all(|tool| tool["name"] != TOOL));
        }
        call.answer("Exactly one independent tool is available.")
            .await;
        idle(&origin, &id).await;
        presets.push(json!({"preset":preset,"count":1}));
    }
    snapshot(
        "exposure",
        json!({"defaultCount":0,"presets":presets,"schema":schema(),"ptcNestedCount":0}),
    );
    stop(child).await;
}

async fn delivered(calls: &mut mpsc::Receiver<ModelCall>, call_id: &str) -> (ModelCall, ModelCall) {
    let first = next(calls).await;
    let second = next(calls).await;
    if has_result(&first, call_id) {
        (first, second)
    } else {
        assert!(has_result(&second, call_id));
        (second, first)
    }
}

#[tokio::test]
async fn session_messages_commit_before_completion_steer_busy_targets_and_restore_cold_targets() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Session control delivery</title>",
    )
    .unwrap();
    configure(profile.path(), true);
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    create(&origin, SENDER, web.path(), "standard").await;
    create(&origin, TARGET, other.path(), "standard").await;
    submit(&origin, TARGET, "Hold the target's existing turn.").await;
    let target = next(&mut calls).await;
    submit(
        &origin,
        SENDER,
        "The user asks to send a message to the other session.",
    )
    .await;
    let sender = next(&mut calls).await;
    let busy_text = "busy relay keeps whitespace \n and text exactly";
    mcp::tool_call(
        &sender,
        "send-busy",
        TOOL,
        json!({"session_id":TARGET,"message":busy_text}),
    )
    .await;
    let accepted = next(&mut calls).await;
    let busy_id = receipt(&accepted, "send-busy");
    let pending = history(&origin, TARGET).await;
    inbox(&pending, &busy_id, busy_text);
    assert!(pending.iter().all(|row| row["type"] != "turn/end"));
    assert!(!pending
        .iter()
        .any(|row| row["type"] == "user/message" && row["data"]["id"] == busy_id));
    apply(&origin, "session.cancel", json!({"sessionId":SENDER})).await;
    drop(accepted);
    idle(&origin, SENDER).await;
    mcp::tool_call(&target, "target-yield", "todo_write", json!({"todos":[]})).await;
    let next_step = next(&mut calls).await;
    model_relay(&next_step, busy_text);
    next_step
        .answer("Busy relay was processed on the next step.")
        .await;
    idle(&origin, TARGET).await;
    admitted(&history(&origin, TARGET).await, &busy_id, busy_text);

    submit(
        &origin,
        SENDER,
        "The user asks to send to the now idle target.",
    )
    .await;
    let sender = next(&mut calls).await;
    mcp::tool_call(
        &sender,
        "send-idle",
        TOOL,
        json!({"session_id":TARGET,"message":"idle relay"}),
    )
    .await;
    let (accepted, target) = delivered(&mut calls, "send-idle").await;
    let idle_id = receipt(&accepted, "send-idle");
    let rows = history(&origin, TARGET).await;
    inbox(&rows, &idle_id, "idle relay");
    model_relay(&target, "idle relay");
    assert_eq!(
        rows.iter().filter(|row| row["type"] == "turn/end").count(),
        1
    );
    accepted.answer("Idle delivery accepted.").await;
    target.answer("Idle relay complete.").await;
    idle(&origin, SENDER).await;
    idle(&origin, TARGET).await;
    let saved = history(&origin, TARGET).await;
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(history(&origin, TARGET).await, saved);
    submit(
        &origin,
        SENDER,
        "The user asks to message the saved cold target.",
    )
    .await;
    let sender = next(&mut calls).await;
    mcp::tool_call(
        &sender,
        "send-cold",
        TOOL,
        json!({"session_id":TARGET,"message":"cold relay after restart"}),
    )
    .await;
    let (accepted, target) = delivered(&mut calls, "send-cold").await;
    let cold_id = receipt(&accepted, "send-cold");
    inbox(
        &history(&origin, TARGET).await,
        &cold_id,
        "cold relay after restart",
    );
    model_relay(&target, "cold relay after restart");
    accepted.answer("Cold delivery accepted.").await;
    target.answer("Cold relay complete.").await;
    idle(&origin, SENDER).await;
    idle(&origin, TARGET).await;
    let rows = history(&origin, TARGET).await;
    for (id, text) in [
        (&busy_id, busy_text),
        (&idle_id, "idle relay"),
        (&cold_id, "cold relay after restart"),
    ] {
        admitted(&rows, id, text);
    }
    let messages = [
        relay("$BUSY_MESSAGE", busy_text),
        relay("$IDLE_MESSAGE", "idle relay"),
        relay("$COLD_MESSAGE", "cold relay after restart"),
    ];
    snapshot(
        "delivery",
        json!({"messages":messages,"receiptMatchesInbox":true,"busyNextStep":true,"senderCancellationIndependent":true,"crossWorkspace":true,"restartHistoryExact":true,"coldTargetStarted":true,"targetCompletedTurns":rows.iter().filter(|row|row["type"] == "turn/end").count()}),
    );
    stop(child).await;
}

#[tokio::test]
async fn session_control_rejects_invalid_target_and_authored_sender_without_delivery() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Session control refusals</title>",
    )
    .unwrap();
    configure(profile.path(), true);
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    create(&origin, SENDER, web.path(), "standard").await;
    create(&origin, "control-archived", web.path(), "standard").await;
    apply(
        &origin,
        "workspace.archiveSession",
        json!({"sessionId":"control-archived"}),
    )
    .await;
    let before = history(&origin, "control-archived").await;
    submit(
        &origin,
        SENDER,
        "Exercise the user's requested deliveries with invalid targets.",
    )
    .await;
    let mut model = next(&mut calls).await;
    let mut errors = Vec::new();
    for (id, args, code) in [
        (
            "self",
            json!({"session_id":SENDER,"message":"self"}),
            "SESSION_MESSAGE_SELF",
        ),
        (
            "archived",
            json!({"session_id":"control-archived","message":"archived"}),
            "SESSION_MESSAGE_ARCHIVED",
        ),
        (
            "missing",
            json!({"session_id":"control-does-not-exist","message":"missing"}),
            "session/not-found",
        ),
        (
            "blank",
            json!({"session_id":"control-archived","message":" \n\t "}),
            "INVALID_ARGS",
        ),
        (
            "spoof",
            json!({"session_id":"control-archived","message":"spoof","senderSessionId":"spoofed-sender"}),
            "INVALID_ARGS",
        ),
    ] {
        mcp::tool_call(&model, id, TOOL, args).await;
        model = next(&mut calls).await;
        let rows = history(&origin, SENDER).await;
        let event = rows
            .iter()
            .find(|row| {
                row["type"] == "tool/result"
                    && row["data"]["message"]["content"][0]["toolCallId"] == id
            })
            .unwrap();
        assert_eq!(event["data"]["message"]["content"][0]["isError"], true);
        assert_eq!(event["data"]["error"]["code"], code, "{event}");
        errors.push(json!({"case":id,"code":event["data"]["error"]["code"]}));
    }
    model.answer("Invalid deliveries were refused.").await;
    idle(&origin, SENDER).await;
    assert_eq!(history(&origin, "control-archived").await, before);
    assert!(calls.try_recv().is_err());
    snapshot(
        "refusals",
        json!({"errors":errors,"archivedHistoryUnchanged":true,"noTargetModelRequests":true}),
    );
    stop(child).await;
}

#[tokio::test]
async fn session_control_refuses_a_real_subagent_owned_target() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Owned target refusal</title>",
    )
    .unwrap();
    configure(profile.path(), true);
    let (endpoint, mut calls) = start_model().await;
    let (process, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    create(&origin, SENDER, web.path(), "standard").await;
    submit(
        &origin,
        SENDER,
        "Start a held child before checking independent-session delivery.",
    )
    .await;
    let model = next(&mut calls).await;
    mcp::tool_call(&model, "owned-spawn", "subagent", json!({"description":"Session control owned target","prompt":"Hold this child model request.","run_in_background":true})).await;
    let (parent, child) = delivered(&mut calls, "owned-spawn").await;
    let entries = apply(&origin, "subagent.list", json!({"parentSessionId":SENDER})).await;
    let child_id = entries["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["label"] == "Session control owned target")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let address = json!({"parentSessionId":SENDER,"childSessionId":child_id,"mode":"continuable","maxMessages":1000});
    let before = apply(&origin, "subagent.history", address.clone()).await;
    mcp::tool_call(
        &parent,
        "owned-send",
        TOOL,
        json!({"session_id":child_id,"message":"This delivery must be refused."}),
    )
    .await;
    let refused = next(&mut calls).await;
    assert!(has_result(&refused, "owned-send"));
    let rows = history(&origin, SENDER).await;
    let error = rows
        .iter()
        .find(|row| {
            row["type"] == "tool/result"
                && row["data"]["message"]["content"][0]["toolCallId"] == "owned-send"
        })
        .unwrap();
    assert_eq!(
        error["data"]["error"]["code"],
        "SESSION_MESSAGE_SUBAGENT_OWNED"
    );
    assert_eq!(error["data"]["message"]["content"][0]["isError"], true);
    assert_eq!(apply(&origin, "subagent.history", address).await, before);
    snapshot(
        "subagentOwned",
        json!({"code":error["data"]["error"]["code"],"childHistoryUnchanged":true}),
    );
    stop(process).await;
    drop(refused);
    drop(child);
}

#[tokio::test]
async fn enabled_session_control_stays_out_of_headless_sdk_and_acp() {
    let mut surfaces = Vec::new();
    for mode in ["headless", "jsonrpc", "acp"] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        configure(profile.path(), true);
        let (endpoint, mut calls) = start_model().await;
        if mode == "headless" {
            fixture_title_composition(profile.path());
            let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
            command
                .args(["--profile", "headless", "Check carrier tools"])
                .current_dir(work.path())
                .env("HYDRA_HOME", profile.path())
                .env("HYDRA_AGENTS_HOME", profile.path().join("empty-agents"))
                .env("HYDRA_RUST_CHAT_ENDPOINT", &endpoint)
                .env("HYDRA_RUST_CHAT_MODEL", MODEL_ID)
                .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1")
                .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
                .env_remove("HYDRA_PERMISSION_MODE")
                .env_remove("HYDRA_RUST_CHAT_API_KEY")
                .env("PATH", profile.path().join("empty-path"))
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            let child = command.spawn().unwrap();
            let call = next(&mut calls).await;
            assert!(schemas(&call).is_empty());
            call.answer("Carrier tools checked.").await;
            let output = timeout(WAIT, child.wait_with_output())
                .await
                .unwrap()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        } else {
            let mut peer = jsonrpc::Peer::start(mode, profile.path(), &endpoint);
            let initialize = if mode == "acp" {
                json!({"protocolVersion":1,"clientCapabilities":{}})
            } else {
                json!({"cwd":work.path()})
            };
            peer.send(1, "initialize", initialize).await;
            assert!(peer.frame().await.get("result").is_some());
            let session = if mode == "acp" {
                peer.send(2, "session/new", json!({"cwd":work.path(),"mcpServers":[]}))
                    .await;
                peer.frame().await["result"]["sessionId"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            } else {
                "control-sdk".to_owned()
            };
            let args = if mode == "acp" {
                json!({"sessionId":session,"prompt":[{"type":"text","text":"Check carrier tools"}]})
            } else {
                json!({"sessionId":session,"contentBlocks":[{"type":"text","text":"Check carrier tools"}]})
            };
            peer.send(3, "session/prompt", args).await;
            let call = next(&mut calls).await;
            assert!(schemas(&call).is_empty());
            call.answer("Carrier tools checked.").await;
            loop {
                if peer.frame().await["id"] == 3 {
                    break;
                }
            }
            peer.eof().await;
        }
        surfaces.push(json!({"carrier":mode,"count":0}));
    }
    snapshot("carriers", json!(surfaces));
}
