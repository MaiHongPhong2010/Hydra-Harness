//! Exercise native Codex sockets and HTTP fallback against a real upgrade endpoint.

use super::*;

#[path = "rust-host-title-codex-ws.rs"]
mod title_ws;
use futures_util::SinkExt;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tokio::sync::Mutex as AsyncMutex;
use tokio_tungstenite::tungstenite::{
    handshake::server::{ErrorResponse, Request as UpgradeRequest, Response as UpgradeResponse},
    Message,
};

struct Call {
    model: ModelCall,
    connection: u64,
    raw: Option<mpsc::Sender<Message>>,
}
struct Server {
    base: String,
    calls: mpsc::Receiver<Call>,
    closed: mpsc::Receiver<u64>,
    upgrades: Arc<AtomicU64>,
}

async fn server(reject: Option<u16>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (send, calls) = mpsc::channel(16);
    let (close, closed) = mpsc::channel(16);
    let upgrades = Arc::new(AtomicU64::new(0));
    let attempts = Arc::clone(&upgrades);
    tokio::spawn(async move {
        let mut count = 0;
        while let Ok((socket, _)) = listener.accept().await {
            count += 1;
            let connection = count;
            let send = send.clone();
            let close = close.clone();
            let attempts = Arc::clone(&attempts);
            tokio::spawn(async move {
                let mut initial = [0; 4];
                let bytes = loop {
                    let bytes = socket.peek(&mut initial).await.unwrap();
                    if bytes == 0 || bytes >= 4 {
                        break bytes;
                    }
                    tokio::time::sleep(Duration::from_millis(1)).await;
                };
                if &initial[..bytes.min(4)] == b"POST" {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let send = send.clone();
                        async move {
                            assert_eq!(request.uri().path(), "/codex/responses");
                            let headers = request.headers().clone();
                            let payload = serde_json::from_slice(
                                &request.into_body().collect().await.unwrap().to_bytes(),
                            )
                            .unwrap();
                            let (response, fragments) = mpsc::channel(16);
                            send.send(Call {
                                model: ModelCall {
                                    authorization: headers
                                        .get("authorization")
                                        .map(|v| v.to_str().unwrap().to_owned()),
                                    headers,
                                    payload,
                                    response,
                                    api_key: None,
                                    api_version: None,
                                },
                                connection,
                                raw: None,
                            })
                            .await
                            .ok();
                            let body = StreamBody::new(futures_util::stream::unfold(
                                fragments,
                                |mut fragments| async {
                                    fragments.recv().await.map(|frame| (frame, fragments))
                                },
                            ));
                            Ok::<_, Infallible>(
                                Response::builder()
                                    .header("content-type", "Text/Event-Stream ; charset=utf-8")
                                    .body(body)
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(socket), service)
                        .await;
                    return;
                }
                attempts.fetch_add(1, Ordering::Relaxed);
                if reject == Some(0) {
                    std::future::pending::<()>().await;
                }
                let captured = Arc::new(std::sync::Mutex::new(None));
                let capture = Arc::clone(&captured);
                let socket = tokio_tungstenite::accept_hdr_async(
                    socket,
                    move |request: &UpgradeRequest, response: UpgradeResponse| {
                        assert_eq!(request.uri().path(), "/codex/responses");
                        *capture.lock().unwrap() = Some(request.headers().clone());
                        if let Some(status) = reject {
                            let mut response =
                                ErrorResponse::new(Some("fixture upgrade unavailable".into()));
                            *response.status_mut() = status.try_into().unwrap();
                            return Err(response);
                        }
                        Ok(response)
                    },
                )
                .await;
                let Ok(socket) = socket else { return };
                let headers = captured.lock().unwrap().clone().unwrap();
                let (sink, mut incoming) = socket.split();
                let sink = Arc::new(AsyncMutex::new(sink));
                let (raw, mut commands) = mpsc::channel::<Message>(8);
                let writer = Arc::clone(&sink);
                tokio::spawn(async move {
                    while let Some(message) = commands.recv().await {
                        if writer.lock().await.send(message).await.is_err() {
                            break;
                        }
                    }
                });
                while let Some(Ok(message)) = incoming.next().await {
                    if let Message::Text(text) = message {
                        let payload: Value = serde_json::from_str(&text).unwrap();
                        let (response, mut fragments) =
                            mpsc::channel::<Result<Frame<Bytes>, Infallible>>(16);
                        let writer = Arc::clone(&sink);
                        tokio::spawn(async move {
                            while let Some(Ok(frame)) = fragments.recv().await {
                                let bytes = frame.into_data().unwrap();
                                let text = std::str::from_utf8(&bytes).unwrap();
                                let text = text.strip_prefix("data: ").unwrap().trim();
                                if writer
                                    .lock()
                                    .await
                                    .send(Message::Text(text.to_owned().into()))
                                    .await
                                    .is_err()
                                {
                                    break;
                                }
                            }
                        });
                        if send
                            .send(Call {
                                model: ModelCall {
                                    authorization: headers
                                        .get("authorization")
                                        .map(|v| v.to_str().unwrap().to_owned()),
                                    headers: headers.clone(),
                                    payload,
                                    response,
                                    api_key: None,
                                    api_version: None,
                                },
                                connection,
                                raw: Some(raw.clone()),
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    } else if let Message::Close(_) = message {
                        break;
                    }
                }
                let _ = close.send(connection).await;
            });
        }
    });
    Server {
        base,
        calls,
        closed,
        upgrades,
    }
}

async fn next(server: &mut Server) -> Call {
    timeout(WAIT, server.calls.recv()).await.unwrap().unwrap()
}

fn setup(profile: &Path, base: &str, transport: &str, users: &[&str]) {
    configure(profile, base, "http://127.0.0.1:1", users, 9000000000000);
    let file = profile.join("settings.yaml");
    let mut value: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    value["llm-account-auth"]["providers"]["chatgpt"]["transport"] = json!(transport);
    private_document(&file, &value.to_string());
}

async fn answer(call: &Call, id: &str, text: &str) {
    let item = responses::message(id, text);
    responses::added(&call.model, 0, &item).await;
    responses::done(&call.model, 0, &item).await;
    call.model.event(json!({"type":"response.done","response":{"id":format!("resp_{id}"),"status":"completed","output":[item]}})).await;
}

#[tokio::test]
async fn cached_socket_tier_change_sends_full_history_and_preserves_actual_finish_metadata() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = server(None).await;
    setup(profile.path(), &server.base, "websocket-cached", &["alice"]);
    let file = profile.path().join("settings.yaml");
    let mut settings: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    settings["llm-speed"] = json!({"tier":"priority"});
    private_document(&file, &settings.to_string());
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    prompt(&mut peer, "tier-socket", 2, "Remember the first request.").await;
    let first = next(&mut server).await;
    let connection = first.connection;
    assert_eq!(first.model.payload["service_tier"], "priority");
    let item = responses::message("tier_first", "Remembered.");
    responses::added(&first.model, 0, &item).await;
    responses::done(&first.model, 0, &item).await;
    first.model.event(json!({"type":"response.done","response":{"id":"resp_tier_first","status":"completed","output":[item],"service_tier":"default"}})).await;
    drop(first);
    let first_events = responses::idle(&mut peer).await;
    let reported = |events: &[Value]| {
        events
            .iter()
            .filter(|event| {
                event["type"] == "assistant/chunk" && event["data"]["chunk"]["type"] == "finish"
            })
            .map(|event| event["data"]["chunk"]["serviceTier"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(reported(&first_events), vec![json!("default")]);
    settings["llm-speed"]["tier"] = json!("standard");
    private_document(&file, &settings.to_string());
    prompt(&mut peer, "tier-socket", 3, "Recall the first request.").await;
    let second = next(&mut server).await;
    assert_eq!(second.connection, connection);
    assert_eq!(second.model.payload["service_tier"], "default");
    assert!(second.model.payload.get("previous_response_id").is_none());
    assert!(second.model.payload["input"].as_array().unwrap().len() >= 3);
    answer(&second, "tier_second", "Recalled.").await;
    drop(second);
    let events = responses::idle(&mut peer).await;
    assert_eq!(reported(&events), vec![Value::Null]);
    let header = &events
        .iter()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"];
    assert_eq!(header["config"]["serviceTier"], "standard");
    assert_eq!(header["adapterDefaults"]["serviceTier"], true);
    peer.eof().await;
    assert_eq!(
        timeout(WAIT, server.closed.recv()).await.unwrap(),
        Some(connection)
    );
}

#[tokio::test]
async fn websocket_usage_has_the_same_disjoint_counters_as_account_sse() {
    for transport in ["websocket", "websocket-cached"] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let mut server = server(None).await;
        setup(profile.path(), &server.base, transport, &["alice"]);
        let mut peer = responses::initialized(profile.path(), work.path()).await;
        prompt(&mut peer, "usage-socket", 2, "Report socket usage.").await;
        let call = next(&mut server).await;
        assert!(call.raw.is_some());
        let connection = call.connection;
        let item = responses::message("usage", "Recorded.");
        responses::added(&call.model, 0, &item).await;
        responses::done(&call.model, 0, &item).await;
        call.model.event(json!({"type":"response.done","response":{"id":"resp_usage","status":"completed","output":[item],"usage":{"input_tokens":41,"output_tokens":19,"input_tokens_details":{"cached_tokens":13,"cache_write_tokens":17},"output_tokens_details":{"reasoning_tokens":7}}}})).await;
        drop(call);
        let events = responses::idle(&mut peer).await;
        let expected = json!({"inputTokens":11,"outputTokens":19,"cacheReadTokens":13,"cacheWriteTokens":17,"reasoningTokens":7});
        assert_eq!(
            events
                .iter()
                .find(|e| e["type"] == "assistant/chunk" && e["data"]["chunk"]["type"] == "usage")
                .unwrap()["data"]["chunk"]["usage"],
            expected
        );
        assert_eq!(
            events
                .iter()
                .find(|e| e["type"] == "assistant/message")
                .unwrap()["data"]["usage"],
            expected
        );
        peer.eof().await;
        assert_eq!(
            timeout(WAIT, server.closed.recv()).await.unwrap(),
            Some(connection)
        );
    }
}

async fn prompt(
    peer: &mut super::super::super::super::jsonrpc::Peer,
    session: &str,
    id: u64,
    text: &str,
) {
    peer.send(
        id,
        "session/prompt",
        json!({"sessionId":session,"contentBlocks":[{"type":"text","text":text}]}),
    )
    .await;
}

#[tokio::test]
async fn cached_websocket_reuses_one_account_socket_and_only_sends_new_tool_and_user_items() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = server(None).await;
    setup(profile.path(), &server.base, "websocket-cached", &["alice"]);
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    prompt(&mut peer, "cached-tools", 2, "save a note").await;
    let first = next(&mut server).await;
    assert!(first.raw.is_some());
    assert_eq!(user(&first.model), "alice");
    assert_eq!(
        first.model.headers["openai-beta"],
        "responses_websockets=2026-02-06"
    );
    assert_eq!(first.model.headers["chatgpt-account-id"], "workspace");
    assert_eq!(first.model.payload["type"], "response.create");
    assert_eq!(first.model.payload["store"], false);
    let call = json!({"id":"fc_ws","type":"function_call","status":"completed","call_id":"call_ws","name":"write","arguments":r#"{"file_path":"ws.txt","content":"cached socket"}"#});
    responses::added(&first.model, 0, &call).await;
    responses::done(&first.model, 0, &call).await;
    first.model.event(json!({"type":"response.completed","response":{"id":"resp_tool","status":"completed","output":[call]}})).await;
    let connection = first.connection;
    drop(first);
    let second = next(&mut server).await;
    assert_eq!(second.connection, connection);
    assert_eq!(second.model.payload["previous_response_id"], "resp_tool");
    let input = responses::without_time_context(&second.model.payload["input"]);
    assert_eq!(input.len(), 1);
    assert_eq!(input[0]["type"], "function_call_output");
    assert_eq!(input[0]["call_id"], "call_ws");
    assert_eq!(
        fs::read_to_string(work.path().join("ws.txt")).unwrap(),
        "cached socket"
    );
    answer(&second, "saved", "Saved.").await;
    drop(second);
    let events = responses::idle(&mut peer).await;
    assert!(events.iter().any(|event| event["type"] == "tool/result"));
    prompt(&mut peer, "cached-tools", 3, "remember it").await;
    let third = next(&mut server).await;
    assert_eq!(third.connection, connection);
    assert_eq!(third.model.payload["previous_response_id"], "resp_saved");
    assert_eq!(
        json!(responses::without_time_context(
            &third.model.payload["input"]
        )),
        json!([{"role":"user","content":"remember it"}])
    );
    answer(&third, "remembered", "Remembered.").await;
    drop(third);
    responses::idle(&mut peer).await;
    peer.eof().await;
    assert_eq!(
        timeout(WAIT, server.closed.recv()).await.unwrap(),
        Some(connection)
    );
    assert_eq!(server.upgrades.load(Ordering::Relaxed), 1);
    let (_, events) =
        saved_session(profile.path(), &format!("{}/chat/completions", server.base)).await;
    let transcript = events
        .iter()
        .filter_map(|event| match event["type"].as_str()? {
            "assistant/message" => Some(json!([
                "assistant",
                event["data"]["message"]["content"],
                event["data"]["message"]["source"]["replayState"]["response"]["transport"]
            ])),
            "tool/call" => Some(json!([
                "tool",
                event["data"]["callId"],
                event["data"]["name"]
            ])),
            "turn/end" => Some(json!(["end", event["data"]["reason"]["kind"]])),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        json!(transcript),
        serde_json::from_str::<Value>(include_str!(
            "../snapshots/native-codex-websocket-turn.json"
        ))
        .unwrap()
    );
}

#[tokio::test]
async fn full_websocket_reuses_the_connection_without_remote_continuation_and_cache_none_reconnects(
) {
    for cache in [true, false] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let mut server = server(None).await;
        setup(profile.path(), &server.base, "websocket", &["alice"]);
        if !cache {
            let file = profile.path().join("settings.yaml");
            let mut value: Value =
                serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
            value["llm-account-auth"]["providers"]["chatgpt"]["cacheRetention"] = json!("none");
            private_document(&file, &value.to_string());
        }
        let mut peer = responses::initialized(profile.path(), work.path()).await;
        let session = format!("session-{}", "x".repeat(74));
        let mut previous = None;
        for (id, text) in [(2, "first"), (3, "second")] {
            prompt(&mut peer, &session, id, text).await;
            let call = next(&mut server).await;
            assert!(call.raw.is_some());
            assert!(call.model.payload.get("previous_response_id").is_none());
            if let Some(previous) = previous {
                assert_eq!(call.connection == previous, cache);
                assert!(call.model.payload["input"]
                    .to_string()
                    .contains("Answered."));
            }
            if cache {
                assert_eq!(call.model.payload["prompt_cache_key"], &session[..64]);
                assert_eq!(
                    call.model.headers["session-id"].to_str().unwrap(),
                    &session[..64]
                );
            }
            if !cache {
                assert!(call.model.payload.get("prompt_cache_key").is_none());
                assert!(call.model.headers.get("session-id").is_some());
            }
            previous = Some(call.connection);
            answer(&call, "answer", "Answered.").await;
            drop(call);
            responses::idle(&mut peer).await;
        }
        peer.eof().await;
    }
}

#[tokio::test]
async fn upgrade_rejection_falls_back_to_http_and_is_not_repeated_for_the_same_session_route() {
    for transport in ["auto", "websocket", "websocket-cached"] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let mut server = server(Some(426)).await;
        setup(profile.path(), &server.base, transport, &["alice"]);
        let mut peer = responses::initialized(profile.path(), work.path()).await;
        for (id, text) in [(2, "first"), (3, "second")] {
            prompt(&mut peer, "fallback", id, text).await;
            let call = next(&mut server).await;
            assert!(call.raw.is_none());
            assert_eq!(user(&call.model), "alice");
            call.model.send("\u{feff}: keepalive\r\r").await;
            answer(&call, "http", "HTTP fallback.").await;
            drop(call);
            responses::idle(&mut peer).await;
        }
        assert_eq!(server.upgrades.load(Ordering::Relaxed), 1);
        peer.eof().await;
    }
}

#[tokio::test]
async fn account_rotation_never_reuses_another_accounts_socket_or_continuation() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = server(None).await;
    setup(profile.path(), &server.base, "auto", &["alice", "bob"]);
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    let mut previous = None;
    for (id, expected) in [(2, "alice"), (3, "bob"), (4, "alice")] {
        prompt(&mut peer, "rotating", id, "hello").await;
        let call = next(&mut server).await;
        assert_eq!(user(&call.model), expected);
        assert!(call.model.payload.get("previous_response_id").is_none());
        assert_ne!(previous, Some(call.connection));
        previous = Some(call.connection);
        answer(&call, "rotated", "Rotated.").await;
        drop(call);
        responses::idle(&mut peer).await;
    }
    peer.eof().await;
    assert_eq!(server.upgrades.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn a_missing_continuation_reconnects_with_canonical_history_without_repeating_a_visible_reply(
) {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = server(None).await;
    setup(profile.path(), &server.base, "websocket-cached", &["alice"]);
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    prompt(&mut peer, "recover", 2, "first").await;
    let first = next(&mut server).await;
    let connection = first.connection;
    answer(&first, "first", "First answer.").await;
    drop(first);
    responses::idle(&mut peer).await;
    prompt(&mut peer, "recover", 3, "second").await;
    let second = next(&mut server).await;
    assert_eq!(second.connection, connection);
    assert_eq!(second.model.payload["previous_response_id"], "resp_first");
    second.model.event(json!({"type":"error","error":{"code":"previous_response_not_found","message":"private-model-error"}})).await;
    drop(second);
    let recovered = next(&mut server).await;
    assert_ne!(recovered.connection, connection);
    assert!(recovered.raw.is_some());
    assert!(recovered
        .model
        .payload
        .get("previous_response_id")
        .is_none());
    assert!(recovered.model.payload["input"]
        .to_string()
        .contains("First answer."));
    answer(&recovered, "recovered", "Recovered.").await;
    drop(recovered);
    responses::idle(&mut peer).await;
    peer.eof().await;
}

#[tokio::test]
async fn socket_errors_after_text_or_progress_never_restart_the_same_account_over_http() {
    for visible in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let mut server = server(None).await;
        setup(profile.path(), &server.base, "auto", &["alice"]);
        let child = command(profile.path(), work.path())
            .arg("hello")
            .spawn()
            .unwrap();
        let call = next(&mut server).await;
        if visible {
            let item = responses::message("msg_partial", "Partial");
            let mut added = item.clone();
            added["content"] = json!([]);
            added["status"] = json!("in_progress");
            call.raw
                .as_ref()
                .unwrap()
                .send(Message::Text(
                    json!({"type":"response.output_item.added","output_index":0,"item":added})
                        .to_string()
                        .into(),
                ))
                .await
                .unwrap();
            call.raw.as_ref().unwrap().send(Message::Text(json!({"type":"response.output_text.delta","output_index":0,"item_id":"msg_partial","content_index":0,"delta":"Partial"}).to_string().into())).await.unwrap();
        } else {
            call.raw.as_ref().unwrap().send(Message::Text(json!({"type":"response.created","response":{"id":"resp_partial","status":"in_progress"}}).to_string().into())).await.unwrap();
        }
        call.raw
            .as_ref()
            .unwrap()
            .send(Message::Close(None))
            .await
            .unwrap();
        drop(call);
        let result = finish(child).await;
        assert!(!result.status.success());
        assert!(server.calls.try_recv().is_err());
        assert_eq!(server.upgrades.load(Ordering::Relaxed), 1);
    }
}

#[tokio::test]
async fn malformed_json_and_api_errors_are_not_reinterpreted_as_upgrade_failures() {
    for malformed in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let mut server = server(None).await;
        setup(profile.path(), &server.base, "auto", &["alice"]);
        let child = command(profile.path(), work.path())
            .arg("hello")
            .spawn()
            .unwrap();
        let call = next(&mut server).await;
        if malformed {
            call.raw
                .as_ref()
                .unwrap()
                .send(Message::Text("{broken private-response".into()))
                .await
                .unwrap();
        } else {
            call.model.event(json!({"type":"error","error":{"code":"usage_limit_reached","message":"private-model-error"}})).await;
        }
        drop(call);
        let result = finish(child).await;
        assert!(!result.status.success());
        assert!(!String::from_utf8_lossy(&result.stderr).contains("private-model-error"));
        assert!(server.calls.try_recv().is_err());
    }
}

#[tokio::test]
async fn idle_socket_expiry_and_eof_close_the_reader_and_reopen_full_context() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = server(None).await;
    setup(profile.path(), &server.base, "websocket-cached", &["alice"]);
    let file = profile.path().join("settings.yaml");
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    config["llm-account-auth"]["providers"]["chatgpt"]["streamIdleTimeoutMs"] = json!(150);
    private_document(&file, &config.to_string());
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    prompt(&mut peer, "expiry", 2, "first").await;
    let first = next(&mut server).await;
    let connection = first.connection;
    answer(&first, "expiry", "Answered.").await;
    drop(first);
    responses::idle(&mut peer).await;
    assert_eq!(
        timeout(WAIT, server.closed.recv()).await.unwrap(),
        Some(connection)
    );
    prompt(&mut peer, "expiry", 3, "again").await;
    let second = next(&mut server).await;
    assert_ne!(second.connection, connection);
    assert!(second.model.payload.get("previous_response_id").is_none());
    let connection = second.connection;
    peer.eof().await;
    drop(second);
    assert_eq!(
        timeout(WAIT, server.closed.recv()).await.unwrap(),
        Some(connection)
    );
    assert!(server.calls.try_recv().is_err());
}

#[tokio::test]
async fn idle_read_timeout_aborts_a_partial_stream_without_dispatching_tools() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = server(None).await;
    setup(profile.path(), &server.base, "websocket", &["alice"]);
    let file = profile.path().join("settings.yaml");
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    config["llm-account-auth"]["providers"]["chatgpt"]["streamIdleTimeoutMs"] = json!(150);
    private_document(&file, &config.to_string());
    let child = command(profile.path(), work.path())
        .arg("save a note")
        .spawn()
        .unwrap();
    let call = next(&mut server).await;
    let function = json!({"id":"fc_partial","type":"function_call","call_id":"call_partial","name":"write","arguments":""});
    responses::added(&call.model, 0, &function).await;
    let result = finish(child).await;
    assert!(!result.status.success());
    assert!(server.calls.try_recv().is_err());
    drop(call);
    assert!(fs::read_dir(work.path()).unwrap().next().is_none());
}

#[tokio::test]
async fn connection_limit_reconnects_once_and_changed_request_headers_drop_cached_context() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = server(None).await;
    setup(profile.path(), &server.base, "websocket-cached", &["alice"]);
    let mut peer = responses::initialized(profile.path(), work.path()).await;
    prompt(&mut peer, "limit", 2, "hello").await;
    let first = next(&mut server).await;
    let connection = first.connection;
    first
        .model
        .event(json!({"type":"error","error":{"code":"websocket_connection_limit_reached"}}))
        .await;
    drop(first);
    let next_call = next(&mut server).await;
    assert_ne!(next_call.connection, connection);
    assert!(next_call.raw.is_some());
    let connection = next_call.connection;
    answer(&next_call, "first", "First answer.").await;
    drop(next_call);
    responses::idle(&mut peer).await;
    let file = profile.path().join("settings.yaml");
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    config["llm-account-auth"]["providers"]["chatgpt"]["transport"] = json!("websocket");
    private_document(&file, &config.to_string());
    prompt(&mut peer, "limit", 3, "second").await;
    let second = next(&mut server).await;
    assert_eq!(second.connection, connection);
    assert!(second.model.payload.get("previous_response_id").is_none());
    assert!(second.model.payload["input"]
        .to_string()
        .contains("First answer."));
    answer(&second, "second", "Second.").await;
    drop(second);
    responses::idle(&mut peer).await;
    peer.eof().await;
}

#[tokio::test]
async fn websocket_connect_deadline_falls_back_before_the_overall_request_deadline() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = server(Some(0)).await;
    setup(profile.path(), &server.base, "auto", &["alice"]);
    let file = profile.path().join("settings.yaml");
    let mut config: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    config["llm-account-auth"]["providers"]["chatgpt"]["websocketConnectTimeoutMs"] = json!(100);
    config["llm-account-auth"]["providers"]["chatgpt"]["timeoutMs"] = json!(3000);
    private_document(&file, &config.to_string());
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    let call = next(&mut server).await;
    assert!(call.raw.is_none());
    answer(&call, "connect-timeout", "Fallback.").await;
    drop(call);
    let result = finish(child).await;
    assert!(result.status.success(), "{:?}", result.stderr);
    assert_eq!(result.stdout, b"Fallback.\n");
    assert_eq!(server.upgrades.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn repeated_connection_limit_is_bounded_and_can_use_http_before_output() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut server = server(None).await;
    setup(profile.path(), &server.base, "auto", &["alice"]);
    let child = command(profile.path(), work.path())
        .arg("hello")
        .spawn()
        .unwrap();
    for _ in 0..2 {
        let call = next(&mut server).await;
        assert!(call.raw.is_some());
        call.model
            .event(json!({"type":"error","error":{"code":"websocket_connection_limit_reached"}}))
            .await;
        drop(call);
    }
    let fallback = next(&mut server).await;
    assert!(fallback.raw.is_none());
    assert!(fallback.model.payload.get("previous_response_id").is_none());
    answer(&fallback, "limited", "Limited fallback.").await;
    drop(fallback);
    assert!(finish(child).await.status.success());
    assert_eq!(server.upgrades.load(Ordering::Relaxed), 2);
    assert!(server.calls.try_recv().is_err());
}
