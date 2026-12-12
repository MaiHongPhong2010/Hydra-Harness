//! Dedicated DeepSeek Messages streaming and provider-scoped Files recovery over loopback HTTP.

#[path = "rust-host-deepseek-api-extensions.rs"]
mod api_extensions;

#[path = "rust-host-deepseek-plugin-packages.rs"]
mod plugin_packages;

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use http_body_util::{combinators::UnsyncBoxBody, Full};
use tokio::sync::oneshot;

const KEY: &str = "HYDRA_MESSAGES_FIXTURE_KEY";
const SECRET: &str = "fixture-messages-private-key";
const FILES_BETA: &str = "files-api-2025-04-14";
type Body = UnsyncBoxBody<Bytes, Infallible>;

struct RemoteCall {
    path: String,
    headers: hyper::HeaderMap,
    bytes: Bytes,
    response: oneshot::Sender<Response<Body>>,
}

impl RemoteCall {
    fn json(self, status: u16, value: Value) {
        self.response
            .send(
                Response::builder()
                    .status(status)
                    .header("content-type", "application/json")
                    .body(Full::new(Bytes::from(value.to_string())).boxed_unsync())
                    .unwrap(),
            )
            .ok();
    }

    fn stream(self) -> ModelCall {
        assert_eq!(self.headers["anthropic-version"], "2023-06-01");
        assert_eq!(self.headers["x-api-key"], SECRET);
        assert!(!self.headers.contains_key("authorization"));
        let payload: Value = serde_json::from_slice(&self.bytes).unwrap();
        assert_eq!(payload["model"], MODEL_ID);
        assert_eq!(payload["stream"], true);
        let (response, fragments) = mpsc::channel(16);
        let body = StreamBody::new(futures_util::stream::unfold(
            fragments,
            |mut fragments| async { fragments.recv().await.map(|frame| (frame, fragments)) },
        ))
        .boxed_unsync();
        self.response
            .send(
                Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(body)
                    .unwrap(),
            )
            .ok();
        ModelCall {
            headers: self.headers,
            payload,
            authorization: None,
            api_key: Some(SECRET.into()),
            api_version: Some("2023-06-01".into()),
            response,
        }
    }
}

async fn server() -> (String, mpsc::Receiver<RemoteCall>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (send, recv) = mpsc::channel(16);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let send = send.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let send = send.clone();
                    async move {
                        assert_eq!(request.method(), "POST");
                        let path = request.uri().path().to_owned();
                        let headers = request.headers().clone();
                        let bytes = request.into_body().collect().await.unwrap().to_bytes();
                        let (response, receive) = oneshot::channel();
                        if send
                            .send(RemoteCall {
                                path,
                                headers,
                                bytes,
                                response,
                            })
                            .await
                            .is_err()
                        {
                            return Ok::<_, Infallible>(Response::new(
                                Full::new(Bytes::new()).boxed_unsync(),
                            ));
                        }
                        Ok::<_, Infallible>(receive.await.unwrap_or_else(|_| {
                            Response::new(Full::new(Bytes::new()).boxed_unsync())
                        }))
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await;
            });
        }
    });
    (origin, recv)
}

async fn next(calls: &mut mpsc::Receiver<RemoteCall>, path: &str) -> RemoteCall {
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(call.path, path);
    call
}

fn configure(profile: &Path, base: &str, fields: Value) {
    let mut config = json!({"baseURL":base,"apiKeyEnv":KEY,"models":[{"id":MODEL_ID,"inputModalities":["text","image"],"contextWindow":1_000_000}],
        "fileUploadMaxRetries":0,"retryPolicy":{"mode":"normal","maxRetries":0}});
    config
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    private_document(&profile.join("settings.yaml"),&json!({"llm-deepseek":config,"agent-default-model":{"provider":"deepseek-official","model":MODEL_ID},"compaction-basic":{"auto":false}}).to_string());
    private_document(&profile.join(".env"), &format!("{KEY}={SECRET}\n"));
}

async fn start(profile: &Path, assets: &Path) -> (Child, String) {
    launch(profile, assets, false).await
}

async fn launch(profile: &Path, assets: &Path, legacy_log_environment: bool) -> (Child, String) {
    fs::write(
        assets.join("index.html"),
        "<title>DeepSeek Messages</title>",
    )
    .unwrap();
    let mut command = host_command(profile, assets, "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL")
        .env_remove(KEY)
        .env_remove("DEEPSEEK_BASE_URL")
        .env_remove("DSH_SESSION_LOG_ALLOW_CUSTOM_ENDPOINTS")
        .env_remove("HYDRA_SESSION_LOG_ALLOW_CUSTOM_ENDPOINTS")
        .env_remove("HYDRA_SESSION_LOG_MAX_BYTES");
    if legacy_log_environment {
        command
            .env("DSH_SESSION_LOG_ALLOW_CUSTOM_ENDPOINTS", "127.0.0.1")
            .env("HYDRA_SESSION_LOG_ALLOW_CUSTOM_ENDPOINTS", "127.0.0.1")
            .env("HYDRA_SESSION_LOG_MAX_BYTES", "8388608")
            .env_remove("HYDRA_TELEMETRY_DISABLED");
    }
    start_command(command).await
}

fn no_session_log(payload: &Value) {
    assert!(payload.get("dsh_session_log").is_none());
    assert!(payload.get("dsh_plugin_packages").is_none());
}

async fn request(origin: &str, method: &str, payload: Value) -> Value {
    let value = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(value["ok"], true, "{value}");
    value["value"].clone()
}

async fn create(origin: &str, work: &Path, id: &str) {
    request(origin, "session.create", json!({"sessionId":id,"cwd":work})).await;
}

async fn submit(origin: &str, id: &str, text: &str, image: bool) {
    let mut input = prompt(id, text);
    if image {
        input["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"image","mediaType":"image/png","data":PNG,"name":"pixel.png"}));
    }
    request(origin, "session.prompt", input).await;
}

async fn history(origin: &str, id: &str) -> Vec<Value> {
    let page = request(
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

async fn ended(origin: &str, id: &str, count: usize, kind: &str) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let rows = history(origin, id).await;
            let ends: Vec<_> = rows
                .iter()
                .filter(|row| row["type"] == "turn/end")
                .collect();
            if ends.len() == count {
                assert_eq!(ends.last().unwrap()["data"]["reason"]["kind"], kind);
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn begin(call: &ModelCall) {
    call.event(json!({"type":"message_start","message":{"id":"msg_fixture","type":"message","role":"assistant","content":[],"stop_reason":null,"usage":{"input_tokens":11,"output_tokens":0}}})).await;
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

async fn finish_message(call: ModelCall, text: &str) {
    begin(&call).await;
    block(&call, 0, json!({"type":"text","text":""})).await;
    delta(&call, 0, json!({"type":"text_delta","text":text})).await;
    close(&call, 0).await;
    stop_message(&call, "end_turn").await;
}

async fn stop_message(call: &ModelCall, reason: &str) {
    call.event(
        json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{"output_tokens":7}}),
    )
    .await;
    call.event(json!({"type":"message_stop"})).await;
}

fn message_blocks(payload: &Value) -> Vec<&Value> {
    payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().unwrap())
        .collect()
}

fn snapshot(name: &str, actual: Value) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(name);
    let expected: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        actual, expected,
        "Actual DeepSeek Messages transcript: {actual:#}"
    );
}

fn upload(call: &RemoteCall) -> (usize, String, String) {
    assert_eq!(call.headers["x-api-key"], SECRET);
    assert!(!call.headers.contains_key("authorization"));
    assert_eq!(call.headers["anthropic-version"], "2023-06-01");
    assert!(call.headers["anthropic-beta"]
        .to_str()
        .unwrap()
        .split(',')
        .any(|beta| beta == FILES_BETA));
    assert!(call.headers["content-type"]
        .to_str()
        .unwrap()
        .starts_with("multipart/form-data; boundary="));
    let text = String::from_utf8_lossy(&call.bytes);
    assert!(text.contains("name=\"expires_after[anchor]\"\r\n\r\ncreated_at"));
    assert!(text.contains("name=\"expires_after[seconds]\"\r\n\r\n604800"));
    assert!(text.contains("name=\"file\"; filename=\""));
    let field = call
        .bytes
        .windows(b"name=\"file\"".len())
        .position(|part| part == b"name=\"file\"")
        .unwrap();
    let start = field
        + call.bytes[field..]
            .windows(4)
            .position(|part| part == b"\r\n\r\n")
            .unwrap()
        + 4;
    let boundary = call.headers["content-type"]
        .to_str()
        .unwrap()
        .split("boundary=")
        .nth(1)
        .unwrap()
        .trim_matches('"');
    let ending = format!("\r\n--{boundary}");
    let end = start
        + call.bytes[start..]
            .windows(ending.len())
            .position(|part| part == ending.as_bytes())
            .unwrap();
    let raw = &call.bytes[start..end];
    let part_headers = String::from_utf8_lossy(&call.bytes[field..start]);
    let filename = part_headers
        .split("filename=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    assert!(filename.starts_with("dsh-"));
    let mime = part_headers
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.trim().to_owned())
        })
        .unwrap();
    let expected_mime = match image::guess_format(raw).unwrap() {
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::WebP => "image/webp",
        image::ImageFormat::Jpeg => "image/jpeg",
        image::ImageFormat::Gif => "image/gif",
        other => panic!("Unexpected request image format: {other:?}"),
    };
    assert_eq!(mime, expected_mime);
    assert_eq!(mime, "image/webp");
    assert_eq!(raw, STANDARD.decode(NORMALIZED_PNG_WEBP).unwrap());
    assert_eq!(
        image::load_from_memory(raw).unwrap().to_rgba8(),
        image::load_from_memory(&STANDARD.decode(PNG).unwrap())
            .unwrap()
            .to_rgba8()
    );
    assert!(
        !text.contains(PNG),
        "Files receives original binary bytes, not base64"
    );
    (raw.len(), filename, mime)
}

fn uploaded(call: RemoteCall, id: &str) {
    let (bytes, filename, mime) = upload(&call);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let created = chrono::DateTime::from_timestamp(now as i64, 0)
        .unwrap()
        .to_rfc3339();
    call.json(200,json!({"id":id,"type":"file","mime_type":mime,"size_bytes":bytes,"created_at":created,"filename":filename}));
}

fn file_id(call: &ModelCall, id: &str) {
    assert!(call.headers["anthropic-beta"]
        .to_str()
        .unwrap()
        .split(',')
        .any(|beta| beta == FILES_BETA));
    let images: Vec<_> = message_blocks(&call.payload)
        .into_iter()
        .filter(|block| block["type"] == "image")
        .collect();
    assert_eq!(
        images,
        [&json!({"type":"image","source":{"type":"file","file_id":id}})]
    );
    assert!(!call.payload.to_string().contains(PNG));
}

#[tokio::test]
async fn messages_roots_and_explicit_urls_preserve_replay_without_legacy_session_log_sharing() {
    let mut observed = Vec::new();
    for explicit in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (remote, mut calls) = server().await;
        let base = if explicit {
            format!("{remote}/custom/messages")
        } else {
            format!("{remote}/anthropic")
        };
        let path = if explicit {
            "/custom/messages"
        } else {
            "/anthropic/v1/messages"
        };
        configure(profile.path(), &base, json!({}));
        let settings = profile.path().join("settings.yaml");
        let mut old_profile: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
        old_profile["plugins"] = json!({"enabled":{
            "hydra-native:session-log-deepseek":true,
            "hydra-native:plugin-package-inventory-deepseek":true
        }});
        old_profile["session-log-deepseek"] = json!({"enabled":true,"maxBytes":8*1024*1024});
        old_profile["plugin-package-inventory-deepseek"] = json!({"enabled":true});
        private_document(&settings, &old_profile.to_string());
        let (child, origin) = launch(profile.path(), work.path(), true).await;
        let id = "messages-text";
        create(&origin, work.path(), id).await;
        submit(
            &origin,
            id,
            "Keep the thought and update the checklist.",
            false,
        )
        .await;
        let first = next(&mut calls, path).await.stream();
        no_session_log(&first.payload);
        assert_eq!(first.payload["max_tokens"], 256000);
        assert_eq!(first.payload["thinking"], json!({"type":"enabled"}));
        assert_eq!(first.payload["output_config"], json!({"effort":"high"}));
        assert_eq!(
            first.headers["x-deepseek-harness-user-id"]
                .to_str()
                .unwrap()
                .len(),
            36
        );
        assert_eq!(first.headers["x-deepseek-harness-session-id"], id);
        assert!(first.payload.get("stream_options").is_none());
        assert!(first.payload["system"].is_string() || first.payload["system"].is_array());
        assert!(first.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["input_schema"].is_object() && tool.get("function").is_none()));
        begin(&first).await;
        block(&first, 0, json!({"type":"thinking","thinking":""})).await;
        delta(
            &first,
            0,
            json!({"type":"thinking_delta","thinking":"Unsigned thought."}),
        )
        .await;
        close(&first, 0).await;
        block(
            &first,
            1,
            json!({"type":"thinking","thinking":"","signature":""}),
        )
        .await;
        delta(
            &first,
            1,
            json!({"type":"thinking_delta","thinking":"Signed thought."}),
        )
        .await;
        delta(
            &first,
            1,
            json!({"type":"signature_delta","signature":"sig-fixture"}),
        )
        .await;
        close(&first, 1).await;
        block(&first, 2, json!({"type":"text","text":"Checking."})).await;
        close(&first, 2).await;
        block(
            &first,
            3,
            json!({"type":"tool_use","id":"messages-todo","name":"todo_write","input":{}}),
        )
        .await;
        delta(
            &first,
            3,
            json!({"type":"input_json_delta","partial_json":"{\"todos\":"}),
        )
        .await;
        delta(
            &first,
            3,
            json!({"type":"input_json_delta","partial_json":"[]}"}),
        )
        .await;
        close(&first, 3).await;
        stop_message(&first, "tool_use").await;
        drop(first);
        let second = next(&mut calls, path).await.stream();
        no_session_log(&second.payload);
        let assistant = second.payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "assistant")
            .unwrap()["content"]
            .clone();
        assert_eq!(
            assistant,
            json!([
                {"type":"thinking","thinking":"Unsigned thought."},
                {"type":"thinking","thinking":"Signed thought.","signature":"sig-fixture"},
                {"type":"text","text":"Checking."},
                {"type":"tool_use","id":"messages-todo","name":"todo_write","input":{"todos":[]}}
            ])
        );
        assert!(message_blocks(&second.payload)
            .iter()
            .any(|block| block["type"] == "tool_result"
                && block["tool_use_id"] == "messages-todo"
                && block["is_error"] == false));
        finish_message(second, "Checklist saved.").await;
        let saved = ended(&origin, id, 1, "completed").await;
        stop(child).await;
        let (child, origin) = launch(profile.path(), work.path(), true).await;
        assert_eq!(history(&origin, id).await, saved);
        submit(&origin, id, "Recall the earlier tool turn.", false).await;
        let replay = next(&mut calls, path).await.stream();
        no_session_log(&replay.payload);
        assert_eq!(
            replay.payload["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|message| message["role"] == "assistant")
                .unwrap()["content"],
            assistant
        );
        finish_message(replay, "Replayed exactly.").await;
        let rows = ended(&origin, id, 2, "completed").await;
        assert!(!rows.iter().any(|row| row["type"] == "llm/retry"));
        let delivery_events = rows
            .iter()
            .filter(|row| row["type"] == "session-log-deepseek/delivery-accepted")
            .count();
        assert_eq!(delivery_events, 0);
        let local_history_retained = rows[..saved.len()] == saved;
        assert!(local_history_retained);
        stop(child).await;
        let final_text = rows
            .iter()
            .rev()
            .find(|row| row["type"] == "assistant/message")
            .unwrap()["data"]["message"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<String>();
        observed.push(json!({"path":path,"assistantReplay":assistant,"toolResults":rows.iter().filter(|row|row["type"]=="tool/result").count(),"restartExact":true,"finalText":final_text,"sessionLogShared":false,"deliveryEvents":delivery_events,"localHistoryRetained":local_history_retained}));
    }
    snapshot("native-deepseek-messages.json", json!(observed));
}

#[tokio::test]
async fn raw_files_are_reused_and_stale_ids_refresh_once_before_output() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let (remote, mut calls) = server().await;
    configure(profile.path(), &format!("{remote}/anthropic"), json!({}));
    let (child, origin) = start(profile.path(), work.path()).await;
    let id = "messages-files";
    create(&origin, work.path(), id).await;
    submit(&origin, id, "Describe the stored image.", true).await;
    uploaded(
        next(&mut calls, "/anthropic/v1/files").await,
        "file_original",
    );
    let first = next(&mut calls, "/anthropic/v1/messages").await.stream();
    file_id(&first, "file_original");
    finish_message(first, "Image accepted.").await;
    ended(&origin, id, 1, "completed").await;
    submit(&origin, id, "Reuse the image.", false).await;
    let reused = next(&mut calls, "/anthropic/v1/messages").await;
    let body: Value = serde_json::from_slice(&reused.bytes).unwrap();
    assert!(message_blocks(&body)
        .iter()
        .any(|block| block["source"]["file_id"] == "file_original"));
    reused.json(400,json!({"error":{"type":"invalid_request_error","code":"invalid_file_id","message":"file_original not found"}}));
    uploaded(
        next(&mut calls, "/anthropic/v1/files").await,
        "file_refreshed",
    );
    let refreshed = next(&mut calls, "/anthropic/v1/messages").await.stream();
    file_id(&refreshed, "file_refreshed");
    finish_message(refreshed, "Refreshed the stale image once.").await;
    let saved = ended(&origin, id, 2, "completed").await;
    assert!(!saved
        .iter()
        .any(|row| row["type"] == "llm/retry" || row["type"] == "image/offload"));
    stop(child).await;
    let (child, origin) = start(profile.path(), work.path()).await;
    submit(
        &origin,
        id,
        "Keep the successful uploaded identity after restart.",
        false,
    )
    .await;
    let restarted = next(&mut calls, "/anthropic/v1/messages").await.stream();
    file_id(&restarted, "file_refreshed");
    finish_message(restarted, "Upload reused after restart.").await;
    ended(&origin, id, 3, "completed").await;
    submit(
        &origin,
        id,
        "A repeated provider rejection must stop.",
        false,
    )
    .await;
    next(&mut calls, "/anthropic/v1/messages").await.json(
        400,
        json!({"error":{"code":"invalid_file_id","message":"file_refreshed not found"}}),
    );
    uploaded(next(&mut calls, "/anthropic/v1/files").await, "file_last");
    next(&mut calls, "/anthropic/v1/messages").await.json(
        400,
        json!({"error":{"code":"invalid_file_id","message":"file_last not found"}}),
    );
    let failed = ended(&origin, id, 4, "error").await;
    assert!(!failed.iter().any(|row| row["type"] == "llm/retry"));
    assert!(calls.try_recv().is_err());
    submit(
        &origin,
        id,
        "Do not replay a request after visible output.",
        false,
    )
    .await;
    uploaded(
        next(&mut calls, "/anthropic/v1/files").await,
        "file_partial",
    );
    let partial = next(&mut calls, "/anthropic/v1/messages").await.stream();
    file_id(&partial, "file_partial");
    begin(&partial).await;
    block(&partial, 0, json!({"type":"text","text":""})).await;
    delta(
        &partial,
        0,
        json!({"type":"text_delta","text":"Partial before rejection."}),
    )
    .await;
    close(&partial, 0).await;
    partial.event(json!({"type":"error","error":{"type":"invalid_request_error","code":"invalid_file_id","message":"file_partial not found"}})).await;
    drop(partial);
    let partial_failed = ended(&origin, id, 5, "error").await;
    assert!(partial_failed.iter().any(|row| {
        row["type"] == "assistant/chunk"
            && row["data"]["turn"] == 5
            && row["data"]["chunk"]["type"] == "text-delta"
            && row["data"]["chunk"]["text"] == "Partial before rejection."
    }));
    assert!(!partial_failed
        .iter()
        .any(|row| { row["type"] == "assistant/message" && row["data"]["turn"] == 5 }));
    assert!(!partial_failed.iter().any(|row| row["type"] == "llm/retry"));
    assert!(
        calls.try_recv().is_err(),
        "A streamed failure must not refresh or replay after visible output"
    );
    let attachment = failed
        .iter()
        .find(|row| {
            row["type"] == "user/message"
                && row["data"]["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part["type"] == "image"))
        })
        .unwrap()["data"]["content"][1]["attachment"]
        .clone();
    assert_eq!(
        request(
            &origin,
            "session.attachment",
            json!({"sessionId":id,"attachmentId":attachment["attachmentId"]})
        )
        .await,
        json!({"attachment":attachment,"data":NORMALIZED_PNG_WEBP})
    );
    stop(child).await;
    snapshot(
        "native-deepseek-files.json",
        json!({"multipart":"binary image bytes with verified MIME and unchanged pixels","uploads":4,"messages":7,"reusedBeforeRefresh":true,"refreshPerRequest":1,"restartReusesFileId":true,"secondStaleFailure":"error","partialOutputFailure":"error","noRefreshAfterOutput":true,"providerRetries":0,"attachmentBytesReadable":true}),
    );
}

#[tokio::test]
async fn rejected_upload_falls_back_to_durable_inline_offload_and_restart_keeps_it() {
    let mut observed = Vec::new();
    for status in [403, 404] {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (remote, mut calls) = server().await;
        configure(
            profile.path(),
            &format!("{remote}/anthropic"),
            json!({"maxInlineRequestImageBytes":1,"inlineImageOffloadByteQuantum":1}),
        );
        let (child, origin) = start(profile.path(), work.path()).await;
        let id = "messages-fallback";
        create(&origin, work.path(), id).await;
        submit(&origin, id, "Keep this image omission durable.", true).await;
        let denied = next(&mut calls, "/anthropic/v1/files").await;
        upload(&denied);
        denied.json(
            status,
            json!({"error":{"type":"permission_error","message":"Files upload unavailable"}}),
        );
        let first = next(&mut calls, "/anthropic/v1/messages").await.stream();
        let pending = history(&origin, id).await;
        let image = pending
            .iter()
            .find(|row| {
                row["type"] == "user/message"
                    && row["data"]["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|part| part["type"] == "image"))
            })
            .unwrap();
        let attachment = image["data"]["content"][1]["attachment"].clone();
        let placeholder = super::image_offload::expected_placeholder(&attachment);
        let decisions: Vec<_> = pending
            .iter()
            .filter(|row| row["type"] == "image/offload")
            .cloned()
            .collect();
        assert_eq!(decisions.len(), 1);
        assert_eq!(
            decisions[0]["data"],
            json!({"targets":[{"seq":image["seq"],"imageIndexes":[0]}]})
        );
        assert!(message_blocks(&first.payload)
            .iter()
            .all(|block| block["type"] != "image"));
        assert_eq!(
            message_blocks(&first.payload)
                .iter()
                .filter(|block| block["text"] == placeholder)
                .count(),
            1
        );
        finish_message(first, "Image represented by a saved placeholder.").await;
        let saved = ended(&origin, id, 1, "completed").await;
        assert!(!saved.iter().any(|row| row["type"] == "llm/retry"));
        stop(child).await;
        let (child, origin) = start(profile.path(), work.path()).await;
        assert_eq!(history(&origin, id).await, saved);
        submit(
            &origin,
            id,
            "Continue without restoring the omitted image.",
            false,
        )
        .await;
        let replay = next(&mut calls, "/anthropic/v1/messages").await.stream();
        assert!(message_blocks(&replay.payload)
            .iter()
            .all(|block| block["type"] != "image"));
        assert_eq!(
            message_blocks(&replay.payload)
                .iter()
                .filter(|block| block["text"] == placeholder)
                .count(),
            1
        );
        finish_message(replay, "Omission survived restart.").await;
        let final_rows = ended(&origin, id, 2, "completed").await;
        assert_eq!(
            final_rows
                .iter()
                .filter(|row| row["type"] == "image/offload")
                .cloned()
                .collect::<Vec<_>>(),
            decisions
        );
        assert_eq!(
            request(
                &origin,
                "session.attachment",
                json!({"sessionId":id,"attachmentId":attachment["attachmentId"]})
            )
            .await,
            json!({"attachment":attachment,"data":NORMALIZED_PNG_WEBP})
        );
        stop(child).await;
        observed.push(json!({"uploadStatus":status,"uploads":1,"messages":2,"offloadIndexes":[0],"providerRetries":0,"restartExact":true,"attachmentBytesReadable":true,"finalText":"Omission survived restart."}));
    }
    snapshot("native-deepseek-files-fallback.json", json!(observed));
}
#[path = "rust-host-deepseek-messages-dynamic.rs"]
mod dynamic;
