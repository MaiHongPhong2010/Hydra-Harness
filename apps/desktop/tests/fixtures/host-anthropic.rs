//! Native Anthropic tool turns, signed replay, stream failures and model listing.

use super::super::jsonrpc::Peer;
use super::*;

fn settings(profile: &Path, endpoint: &str, key: bool) {
    private_document(&profile.join("settings.yaml"), &format!(
        "llm-pi-ai:\n  providers:\n    fixture:\n      retryPolicy: {{mode: normal, maxRetries: 0}}\n      api: anthropic-messages\n      baseURL: {endpoint}\n{}      models: [{{id: {MODEL_ID}, maxTokens: 256, input: [text, image]}}]\nagent-default-model:\n  provider: fixture\n  model: {MODEL_ID}\n",
        if key {"      apiKeyEnv: HYDRA_FIXTURE_ANTHROPIC_KEY\n"} else {""}
    ));
}

fn command(profile: &Path, cwd: &Path) -> Command {
    let mut command = headless(profile, cwd, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    command
}

async fn start(call: &ModelCall) {
    assert_eq!(call.api_version.as_deref(), Some("2023-06-01"));
    assert!(call.authorization.is_none());
    assert_eq!(call.payload["max_tokens"], 256);
    assert!(call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .all(|tool| tool["input_schema"].is_object() && tool.get("function").is_none()));
    call.event(json!({"type":"message_start","message":{"id":"msg_fixture","type":"message","role":"assistant","content":[],"stop_reason":null}})).await;
}

async fn block(call: &ModelCall, index: u64, value: Value) {
    call.event(json!({"type":"content_block_start","index":index,"content_block":value}))
        .await;
}

async fn delta(call: &ModelCall, index: u64, value: Value) {
    call.event(json!({"type":"content_block_delta","index":index,"delta":value}))
        .await;
}

async fn close(call: &ModelCall, index: u64) {
    call.event(json!({"type":"content_block_stop","index":index}))
        .await;
}

async fn stop_message(call: &ModelCall, reason: &str) {
    call.event(
        json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{"output_tokens":10}}),
    )
    .await;
    call.event(json!({"type":"message_stop"})).await;
}

async fn text(call: &ModelCall, index: u64, text: &str) {
    block(call, index, json!({"type":"text","text":""})).await;
    delta(call, index, json!({"type":"text_delta","text":text})).await;
    close(call, index).await;
}

async fn thinking(call: &ModelCall, index: u64) {
    block(
        call,
        index,
        json!({"type":"thinking","thinking":"","signature":""}),
    )
    .await;
    delta(
        call,
        index,
        json!({"type":"thinking_delta","thinking":"Checking the workspace."}),
    )
    .await;
    delta(
        call,
        index,
        json!({"type":"signature_delta","signature":"signed-"}),
    )
    .await;
    delta(
        call,
        index,
        json!({"type":"signature_delta","signature":"fixture"}),
    )
    .await;
    close(call, index).await;
}

async fn tool(call: &ModelCall, index: u64, id: &str, args: &str) {
    block(
        call,
        index,
        json!({"type":"tool_use","id":id,"name":"write","input":{}}),
    )
    .await;
    for fragment in [
        args.get(..1).unwrap_or_default(),
        args.get(1..).unwrap_or_default(),
    ] {
        delta(
            call,
            index,
            json!({"type":"input_json_delta","partial_json":fragment}),
        )
        .await;
    }
    close(call, index).await;
}

async fn initialized(profile: &Path, cwd: &Path) -> Peer {
    let mut peer = Peer::configured("jsonrpc", profile);
    peer.send(1, "initialize", json!({"cwd":cwd})).await;
    assert!(peer.frame().await.get("error").is_none());
    peer
}

async fn prompt(peer: &mut Peer, id: &str) {
    peer.send(
        2,
        "session/prompt",
        json!({"sessionId":id,"contentBlocks":[{"type":"text","text":"continue"}]}),
    )
    .await;
}

async fn idle(peer: &mut Peer) {
    loop {
        let frame = peer.frame().await;
        assert!(frame.get("error").is_none(), "{frame}");
        if frame["method"] == "session.status" && frame["params"]["status"] == "idle" {
            break;
        }
    }
}

#[tokio::test]
async fn headless_anthropic_preserves_signed_blocks_tools_and_errors_across_restart() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/messages").await;
    settings(profile.path(), &endpoint, true);
    let secret = profile.path().join(".credentials.yaml");
    private_document(
        &secret,
        "version: 1\nrefs:\n  HYDRA_FIXTURE_ANTHROPIC_KEY: first-anthropic-key\n",
    );
    let child = command(profile.path(), work.path())
        .arg("save a note")
        .spawn()
        .unwrap();
    let first = next_call(&mut calls).await;
    assert_eq!(first.api_key.as_deref(), Some("first-anthropic-key"));
    start(&first).await;
    thinking(&first, 0).await;
    block(
        &first,
        1,
        json!({"type":"redacted_thinking","data":"encrypted-fixture"}),
    )
    .await;
    close(&first, 1).await;
    text(&first, 2, "Writing the note.").await;
    tool(
        &first,
        3,
        "toolu_note",
        r#"{"file_path":"note.txt","content":"saved by Rust"}"#,
    )
    .await;
    let blocked = profile.path().join("blocked.txt");
    tool(
        &first,
        4,
        "toolu_outside",
        &json!({"file_path":blocked,"content":"blocked"}).to_string(),
    )
    .await;
    stop_message(&first, "tool_use").await;
    drop(first);
    let second = next_call(&mut calls).await;
    assert_eq!(
        fs::read_to_string(work.path().join("note.txt")).unwrap(),
        "saved by Rust"
    );
    assert!(!blocked.exists());
    let messages = responses::without_time_context(&second.payload["messages"]);
    assert_eq!(messages.len(), 3);
    assert_eq!(
        messages[1]["content"][0],
        json!({"type":"thinking","thinking":"Checking the workspace.","signature":"signed-fixture"})
    );
    assert_eq!(
        messages[1]["content"][1],
        json!({"type":"redacted_thinking","data":"encrypted-fixture"})
    );
    assert_eq!(messages[2]["role"], "user");
    assert_eq!(messages[2]["content"][0]["tool_use_id"], "toolu_note");
    assert_eq!(messages[2]["content"][0]["is_error"], false);
    assert_eq!(messages[2]["content"][1]["is_error"], true);
    start(&second).await;
    text(&second, 0, "Đã lưu.").await;
    stop_message(&second, "end_turn").await;
    drop(second);
    let result = finish(child).await;
    assert_eq!(result.status.code(), Some(0), "{:?}", result.stderr);
    assert_eq!(result.stdout, "Đã lưu.\n".as_bytes());
    assert!(result.stderr.is_empty());
    let (session, events) = saved_session(profile.path(), &endpoint).await;
    let transcript: Vec<_> = events
        .iter()
        .filter_map(|event| match event["type"].as_str()? {
            "assistant/message" => {
                let msg = &event["data"]["message"];
                Some(json!([
                    "assistant",
                    msg["content"]
                        .as_array()?
                        .iter()
                        .map(|part| if part["type"] == "tool-call" {
                            json!({"type":"tool-call","id":part["id"],"name":part["name"]})
                        } else {
                            part.clone()
                        })
                        .collect::<Vec<_>>(),
                    msg["source"]["replayState"]["response"]["kind"]
                ]))
            }
            "tool/result" => Some(json!([
                "result",
                event["data"]["message"]["source"]["callId"],
                event["data"]["message"]["content"][0]["isError"]
            ])),
            "turn/end" => Some(json!(["end", event["data"]["reason"]["kind"]])),
            _ => None,
        })
        .collect();
    assert_eq!(
        json!(transcript),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-anthropic-turn.json"))
            .unwrap()
    );
    let mut peer = initialized(profile.path(), work.path()).await;
    prompt(&mut peer, &session).await;
    let resumed = next_call(&mut calls).await;
    assert_eq!(
        responses::without_time_context(&resumed.payload["messages"])[1]["content"][0]["signature"],
        "signed-fixture"
    );
    assert_eq!(
        responses::without_time_context(&resumed.payload["messages"])[1]["content"][1]["data"],
        "encrypted-fixture"
    );
    start(&resumed).await;
    text(&resumed, 0, "Remembered.").await;
    stop_message(&resumed, "end_turn").await;
    drop(resumed);
    idle(&mut peer).await;
    peer.eof().await;
    let settings_path = profile.path().join("settings.yaml");
    let original = fs::read_to_string(&settings_path).unwrap();
    let disabled = original
        .replace(
            "      models:",
            "      reasoning: off\n      compat: {forceAdaptiveThinking: true}\n      models:",
        )
        .replace(
            "maxTokens: 256",
            "maxTokens: 256, reasoningEfforts: {off: null, high: high}",
        );
    assert_ne!(original, disabled);
    private_document(&settings_path, &disabled);
    let mut peer = initialized(profile.path(), work.path()).await;
    prompt(&mut peer, &session).await;
    let off = next_call(&mut calls).await;
    assert_eq!(off.payload["thinking"], json!({"type":"disabled"}));
    assert!(!off.payload.to_string().contains("signed-fixture"));
    assert!(!off.payload.to_string().contains("encrypted-fixture"));
    start(&off).await;
    text(&off, 0, "Thinking disabled.").await;
    stop_message(&off, "end_turn").await;
    drop(off);
    idle(&mut peer).await;
    peer.eof().await;
    private_document(&settings_path, &original);
    private_document(
        &secret,
        "version: 1\nrefs:\n  HYDRA_FIXTURE_ANTHROPIC_KEY: second-anthropic-key\n",
    );
    let mut peer = initialized(profile.path(), work.path()).await;
    prompt(&mut peer, &session).await;
    let rotated = next_call(&mut calls).await;
    assert_eq!(rotated.api_key.as_deref(), Some("second-anthropic-key"));
    assert!(rotated.payload.get("thinking").is_none());
    assert!(!rotated.payload.to_string().contains("signed-fixture"));
    assert!(!rotated.payload.to_string().contains("encrypted-fixture"));
    assert_eq!(
        responses::without_time_context(&rotated.payload["messages"])[1]["content"][1]["type"],
        "tool_use"
    );
    start(&rotated).await;
    text(&rotated, 0, "Visible history retained.").await;
    stop_message(&rotated, "end_turn").await;
    drop(rotated);
    idle(&mut peer).await;
    peer.eof().await;
}

#[tokio::test]
async fn headless_anthropic_truncation_keeps_signed_reasoning_and_discards_partial_calls() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/messages").await;
    settings(profile.path(), &endpoint, false);
    let child = command(profile.path(), work.path())
        .arg("truncate")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    start(&call).await;
    thinking(&call, 0).await;
    text(&call, 1, "Partial.").await;
    tool(&call, 2, "toolu_partial", "{").await;
    stop_message(&call, "max_tokens").await;
    drop(call);
    let result = finish(child).await;
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(result.stdout, b"Partial.\n");
    let (session, events) = saved_session(profile.path(), &endpoint).await;
    assert!(!events.iter().any(|event| event["type"] == "tool/call"));
    let mut peer = initialized(profile.path(), work.path()).await;
    prompt(&mut peer, &session).await;
    let next = next_call(&mut calls).await;
    assert_eq!(
        responses::without_time_context(&next.payload["messages"])[1]["content"],
        json!([
            {"type":"thinking","thinking":"Checking the workspace.","signature":"signed-fixture"},
            {"type":"text","text":"Partial."}
        ])
    );
    start(&next).await;
    text(&next, 0, "Continued.").await;
    stop_message(&next, "end_turn").await;
    drop(next);
    idle(&mut peer).await;
    peer.eof().await;
}

#[tokio::test]
async fn headless_anthropic_end_turn_with_a_complete_tool_call_continues_after_execution() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/messages").await;
    settings(profile.path(), &endpoint, false);
    let child = command(profile.path(), work.path())
        .arg("Write and verify the note.")
        .spawn()
        .unwrap();
    let call = next_call(&mut calls).await;
    start(&call).await;
    tool(
        &call,
        0,
        "toolu_end_turn",
        r#"{"file_path":"end-turn.txt","content":"valid Anthropic end_turn tool"}"#,
    )
    .await;
    stop_message(&call, "end_turn").await;
    drop(call);
    let next = next_call(&mut calls).await;
    assert_eq!(
        fs::read_to_string(work.path().join("end-turn.txt")).unwrap(),
        "valid Anthropic end_turn tool"
    );
    assert!(next.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| {
            message["role"] == "user"
                && message["content"].as_array().is_some_and(|blocks| {
                    blocks.iter().any(|block| {
                        block["type"] == "tool_result"
                            && block["tool_use_id"] == "toolu_end_turn"
                            && block["is_error"] == false
                    })
                })
        }));
    start(&next).await;
    text(&next, 0, "Anthropic stop tool completed.").await;
    stop_message(&next, "end_turn").await;
    drop(next);
    let result = finish(child).await;
    assert_eq!(result.status.code(), Some(0), "{:?}", result.stderr);
    assert_eq!(result.stdout, "Anthropic stop tool completed.\n".as_bytes());
    let events = saved_events(profile.path(), &endpoint).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "tool/call")
            .count(),
        1
    );
    let results: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "tool/result")
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0]["data"]["message"]["content"][0]["isError"],
        false
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "step/start")
            .map(|event| event["data"]["step"].clone())
            .collect::<Vec<_>>(),
        [json!(1), json!(2)]
    );
    assert_eq!(
        events
            .iter()
            .find(|event| event["type"] == "turn/end")
            .unwrap()["data"]["reason"]["kind"],
        "completed"
    );
    assert!(calls.try_recv().is_err());
}

#[tokio::test]
async fn headless_anthropic_invalid_streams_never_dispatch_tools() {
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/messages").await;
    let mut outcomes = Vec::new();
    for case in [
        "eof",
        "error",
        "before-start",
        "duplicate-id",
        "delta-after-close",
        "missing-block-stop",
        "invalid-json",
        "missing-signature",
        "unsupported-content",
        "unknown-stop",
        "duplicate-message",
        "oversized",
        "duplicate-stop",
    ] {
        let profile = tempfile::tempdir().unwrap();
        settings(profile.path(), &endpoint, false);
        let child = command(profile.path(), work.path())
            .arg(case)
            .spawn()
            .unwrap();
        let call = next_call(&mut calls).await;
        if case != "before-start" {
            start(&call).await;
        }
        block(&call,0,json!({"type":"tool_use","id":"toolu_blocked","name":"write","input":{"file_path":format!("{case}.txt"),"content":"blocked"}})).await;
        match case {
            "eof" | "before-start" => {},
            "error" => call.event(json!({"type":"error","error":{"message":"private-provider-error"}})).await,
            "duplicate-id" => block(&call,1,json!({"type":"tool_use","id":"toolu_blocked","name":"write","input":{}})).await,
            "delta-after-close" => { close(&call,0).await; delta(&call,0,json!({"type":"input_json_delta","partial_json":"{}"})).await; },
            "missing-block-stop" => call.event(json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}})).await,
            "invalid-json" => { delta(&call,0,json!({"type":"input_json_delta","partial_json":"{"})).await; close(&call,0).await; stop_message(&call,"tool_use").await; },
            "missing-signature" => {
                close(&call,0).await;
                block(&call,1,json!({"type":"thinking","thinking":"unsigned","signature":""})).await;
                close(&call,1).await;
                stop_message(&call,"tool_use").await;
            },
            "unsupported-content" => block(&call,1,json!({"type":"server_tool_use","id":"srv","name":"web_search","input":{}})).await,
            "unknown-stop" => { close(&call,0).await; call.event(json!({"type":"message_delta","delta":{"stop_reason":"unknown"}})).await; },
            "duplicate-message" => call.event(json!({"type":"message_start","message":{"type":"message","role":"assistant","content":[]}})).await,
            "oversized" => delta(&call,0,json!({"type":"input_json_delta","partial_json":"x".repeat(1024*1024)})).await,
            "duplicate-stop" => {
                close(&call,0).await;
                call.event(json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}})).await;
                call.event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}})).await;
            },
            _ => unreachable!(),
        }
        drop(call);
        let result = finish(child).await;
        assert_eq!(result.status.code(), Some(1), "{case}: {:?}", result.stderr);
        assert!(!String::from_utf8_lossy(&result.stderr).contains("private-provider-error"));
        assert!(!work.path().join(format!("{case}.txt")).exists());
        let events = saved_events(profile.path(), &endpoint).await;
        assert!(!events.iter().any(|event| event["type"] == "tool/call"));
        outcomes.push(json!([
            case,
            events.last().unwrap()["data"]["reason"]["kind"]
        ]));
    }
    assert_eq!(
        json!(outcomes),
        serde_json::from_str::<Value>(
            &fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/snapshots/native-anthropic-failures.json")
            )
            .unwrap()
        )
        .unwrap()
    );
}

#[tokio::test]
async fn anthropic_acp_images_and_stdio_cancellation_need_no_frontend() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model_at(&[MODEL_ID], "/v1/messages").await;
    settings(profile.path(), &endpoint, false);
    let mut peer = Peer::configured("acp", profile.path());
    peer.send(
        1,
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{}}),
    )
    .await;
    assert!(peer.frame().await.get("error").is_none());
    peer.send(2, "session/new", json!({"cwd":work.path(),"mcpServers":[]}))
        .await;
    let session = peer.frame().await["result"]["sessionId"].clone();
    peer.send(3,"session/prompt",json!({"sessionId":session,"prompt":[{"type":"text","text":"Look."},{"type":"image","data":PNG,"mimeType":"image/png"}]})).await;
    let call = next_call(&mut calls).await;
    assert!(call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "read_image"));
    let first = responses::without_time_context(&call.payload["messages"])[0]["content"].clone();
    let content = first.as_array().unwrap();
    assert_eq!(content.len(), 4);
    assert_eq!(
        content[3],
        json!({"type":"text","text":working_directory_context(work.path())})
    );
    assert_eq!(content[0], json!({"type":"text","text":"Look."}));
    assert_eq!(
        content[1],
        json!({"type":"text","text":responses::png_preview_descriptor(profile.path())})
    );
    let source = &content[2]["source"];
    let mime = source["media_type"].as_str().unwrap();
    let data = source["data"].as_str().unwrap();
    responses::assert_png_preview(mime, data);
    assert_eq!(
        content[2],
        json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}})
    );
    start(&call).await;
    text(&call, 0, "Image received.").await;
    stop_message(&call, "end_turn").await;
    drop(call);
    assert_eq!(
        peer.frame().await["params"]["update"]["content"]["text"],
        "Image received."
    );
    assert_eq!(peer.frame().await["result"]["stopReason"], "end_turn");
    peer.eof().await;
    let mut peer = initialized(profile.path(), work.path()).await;
    prompt(&mut peer, session.as_str().unwrap()).await;
    let held = next_call(&mut calls).await;
    assert_eq!(
        responses::without_time_context(&held.payload["messages"])[0]["content"],
        first
    );
    start(&held).await;
    text(&held, 0, "Partial.").await;
    loop {
        let frame = peer.frame().await;
        if frame["method"] == "session.event"
            && frame["params"]["event"]["type"] == "assistant/chunk"
            && frame["params"]["event"]["data"]["chunk"]["type"] == "text-delta"
        {
            break;
        }
    }
    peer.eof().await;
    drop(held);
    let events = saved_events(profile.path(), &endpoint).await;
    let user = events
        .iter()
        .find(|event| {
            event["type"] == "user/message" && event["data"]["source"]["kind"] != "time-context"
        })
        .unwrap();
    responses::assert_normalized_png_saved(profile.path(), user);
    assert_eq!(events.last().unwrap()["data"]["reason"]["kind"], "aborted");
    let last = events
        .iter()
        .rev()
        .find(|event| event["type"] == "assistant/message")
        .unwrap();
    assert!(last["data"]["message"]["source"]
        .get("replayState")
        .is_none());
}

async fn listing_server() -> (String, mpsc::Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (sent, calls) = mpsc::channel(128);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let sent = sent.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let sent = sent.clone();
                    async move {
                        assert_eq!(request.method(), "GET");
                        assert_eq!(
                            request.headers().get("user-agent").unwrap(),
                            concat!(
                                "hydra-harness/",
                                env!("CARGO_PKG_VERSION"),
                                " (+https://github.com/MaiHongPhong1902/Hydra-Harness)"
                            )
                        );
                        let path = request.uri().path();
                        let query = request.uri().query().unwrap_or_default();
                        let key = request
                            .headers()
                            .get("x-api-key")
                            .map(|value| value.to_str().unwrap());
                        sent.send(json!({"path":path,"query":query,"key":key,
                            "authorization":request.headers().get("authorization").map(|value|value.to_str().unwrap()),
                            "version":request.headers().get("anthropic-version").map(|value|value.to_str().unwrap())})).await.unwrap();
                        let (status, body) = if key == Some("stale-key") {
                            (401, json!({"error":"rejected"}))
                        } else if path.starts_with("/malformed/") {
                            (200, json!({"data":[],"has_more":"true"}))
                        } else if path.starts_with("/limit/") {
                            let next = query
                                .strip_prefix("after_id=")
                                .unwrap_or("0")
                                .parse::<usize>()
                                .unwrap()
                                + 1;
                            (
                                200,
                                json!({"data":[{"id":next.to_string()}],"has_more":true,"last_id":next.to_string()}),
                            )
                        } else if query.is_empty() || path.starts_with("/repeat/") {
                            (
                                200,
                                json!({"data":[{"id":"alpha","display_name":"Alpha","max_input_tokens":8192,"max_tokens":256}],"has_more":true,"last_id":"alpha"}),
                            )
                        } else {
                            assert_eq!(query, "after_id=alpha");
                            (
                                200,
                                json!({"data":[{"id":"beta","display_name":"Beta","max_tokens":512}],"has_more":false,"last_id":"beta"}),
                            )
                        };
                        Ok::<_, Infallible>(
                            Response::builder()
                                .status(status)
                                .header("content-type", "application/json")
                                .body(http_body_util::Full::new(Bytes::from(body.to_string())))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await;
            });
        }
    });
    (base, calls)
}

#[tokio::test]
async fn anthropic_model_listing_paginates_with_exact_auth_and_rejects_partial_results() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Headless protocol fixture</title>",
    )
    .unwrap();
    let (base, mut calls) = listing_server().await;
    settings(profile.path(), &format!("{base}/v1/messages"), true);
    let path = profile.path().join("settings.yaml");
    let configured = fs::read_to_string(&path).unwrap().replace("      apiKeyEnv: HYDRA_FIXTURE_ANTHROPIC_KEY\n", "      apiKeyEnv: HYDRA_FIXTURE_ANTHROPIC_KEY\n      apiKeyFallbackEnvs: [HYDRA_FIXTURE_ANTHROPIC_FALLBACK]\n");
    private_document(&path, &configured);
    private_document(&profile.path().join(".credentials.yaml"),"version: 1\nrefs:\n  HYDRA_FIXTURE_ANTHROPIC_KEY: stale-key\n  HYDRA_FIXTURE_ANTHROPIC_FALLBACK: usable-key\n");
    let mut launch = host_command(profile.path(), web.path(), "unused");
    launch
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(launch).await;
    let result = rpc(
        &origin,
        "llm.discoverModels",
        "saved",
        json!({"settingsNs":"llm-pi-ai","provider":"fixture"}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        result["value"]["models"],
        json!([
            {"id":"alpha","name":"Alpha","contextWindow":8192,"maxTokens":256},
            {"id":"beta","name":"Beta","maxTokens":512}
        ])
    );
    for query in ["", "after_id=alpha"] {
        for key in ["stale-key", "usable-key"] {
            let request = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
            assert_eq!(
                request,
                json!({"path":"/v1/models","query":query,"key":key,"authorization":null,"version":"2023-06-01"})
            );
        }
    }
    let changed_api = rpc(
        &origin,
        "llm.discoverModels",
        "changed-api",
        json!({"settingsNs":"llm-pi-ai","provider":"fixture","api":"openai-completions"}),
    )
    .await;
    assert_eq!(changed_api["ok"], true);
    let request = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(
        request["key"].is_null()
            && request["authorization"].is_null()
            && request["version"].is_null()
    );
    for (name, count) in [("repeat", 2), ("malformed", 1), ("limit", 32)] {
        let result = rpc(&origin,"llm.discoverModels",name,json!({"settingsNs":"llm-pi-ai","provider":"fixture","api":"anthropic-messages","baseURL":format!("{base}/{name}/v1"),"apiKey":"draft-key"})).await;
        assert_eq!(
            result["error"]["code"], "model-discovery-failed",
            "{result}"
        );
        for _ in 0..count {
            let request = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
            assert_eq!(request["key"], "draft-key");
            assert_eq!(request["version"], "2023-06-01");
        }
    }
    let descriptor = rpc(&origin, "settings.describe", "descriptor", json!({})).await;
    let namespace = descriptor["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "llm-pi-ai")
        .unwrap();
    let before = fs::read(&path).unwrap();
    let rejected = rpc(
        &origin,
        "settings.mutate",
        "invalid-cap",
        json!({"ns":"llm-pi-ai","expectedRevision":namespace["revision"],"ops":[
            {"op":"set","path":["providers","fixture","models"],"value":[{"id":MODEL_ID,"maxTokens":0}]}
        ]}),
    )
    .await;
    assert_eq!(rejected["ok"], false);
    assert_eq!(rejected["error"]["code"], "settings-rejected", "{rejected}");
    assert_eq!(fs::read(&path).unwrap(), before);
    stop(child).await;
}
