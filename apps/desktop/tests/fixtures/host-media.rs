//! Real native media consumers against isolated HTTP providers and durable session storage.

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::collections::BTreeMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(super) fn assert_normalized_fixture_image(value: &Value) {
    assert_eq!(value["data"], NORMALIZED_PNG_WEBP);
    assert_eq!(value["attachment"]["mediaType"], "image/webp");
    let stored = STANDARD.decode(value["data"].as_str().unwrap()).unwrap();
    assert_eq!(value["attachment"]["bytes"], stored.len());
    let normalized = image::load_from_memory(&stored).unwrap();
    let original = image::load_from_memory(&STANDARD.decode(PNG).unwrap()).unwrap();
    assert_eq!((normalized.width(), normalized.height()), (1, 1));
    assert_eq!(normalized.to_rgba8(), original.to_rgba8());
}

struct MediaHttp {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
    reply: tokio::sync::oneshot::Sender<(u16, String, Vec<u8>)>,
}

impl MediaHttp {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
    fn answer(self, status: u16, mime: &str, body: impl Into<Vec<u8>>) {
        assert!(self.reply.send((status, mime.into(), body.into())).is_ok());
    }
    fn image(self) {
        self.answer(
            200,
            "application/json",
            json!({"data":[{"b64_json":PNG}]}).to_string(),
        );
    }
}

async fn media_http() -> (String, mpsc::Receiver<MediaHttp>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = mpsc::channel(32);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let send = send.clone();
            tokio::spawn(async move {
                let mut data = Vec::new();
                let mut bytes = [0; 4096];
                let end = loop {
                    let count = socket.read(&mut bytes).await.unwrap();
                    if count == 0 {
                        return;
                    }
                    data.extend_from_slice(&bytes[..count]);
                    assert!(data.len() < 1_000_000);
                    if let Some(end) = data.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let header = std::str::from_utf8(&data[..end]).unwrap();
                let mut lines = header.split("\r\n");
                let mut first = lines.next().unwrap().split_whitespace();
                let method = first.next().unwrap().to_owned();
                let path = first.next().unwrap().to_owned();
                let headers: BTreeMap<_, _> = lines
                    .filter_map(|line| line.split_once(':'))
                    .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
                    .collect();
                let length = headers
                    .get("content-length")
                    .map(|value| value.parse::<usize>().unwrap())
                    .unwrap_or(0);
                while data.len() - end < length {
                    let count = socket.read(&mut bytes).await.unwrap();
                    assert_ne!(count, 0);
                    data.extend_from_slice(&bytes[..count]);
                }
                let (reply, response) = tokio::sync::oneshot::channel();
                if send
                    .send(MediaHttp {
                        method,
                        path,
                        headers,
                        body: data[end..end + length].to_vec(),
                        reply,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
                let Ok((status, mime, body)) = response.await else {
                    return;
                };
                let header=format!("HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n",body.len());
                if socket.write_all(header.as_bytes()).await.is_ok() {
                    let _ = socket.write_all(&body).await;
                }
            });
        }
    });
    (origin, receive)
}

async fn media_next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}
async fn media_request(calls: &mut mpsc::Receiver<MediaHttp>) -> MediaHttp {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn media_launch(
    profile: &Path,
    web: &Path,
    settings: Value,
) -> (Child, String, Value, mpsc::Receiver<ModelCall>) {
    fs::write(
        web.join("index.html"),
        "<title>Native media fixture</title>",
    )
    .unwrap();
    private_document(&profile.join("settings.yaml"), &settings.to_string());
    let (endpoint, calls) = start_model().await;
    let mut command = host_command(profile, web, &endpoint);
    for name in [
        "OPENAI_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "MEDIA_FIXTURE_KEY",
    ] {
        command.env_remove(name);
    }
    let (child, origin) = start_command(command).await;
    let session = rpc(
        &origin,
        "session.create",
        "media-create",
        json!({"cwd":web}),
    )
    .await;
    assert_eq!(session["ok"], true, "{session}");
    (child, origin, session["value"]["sessionId"].clone(), calls)
}

async fn media_prompt(origin: &str, session: &Value, id: &str) {
    let result = rpc(
        origin,
        "session.prompt",
        id,
        prompt(session.as_str().unwrap(), id),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}
async fn media_history_page(origin: &str, session: &Value) -> Value {
    let result = rpc(
        origin,
        "session.history",
        "media-history",
        json!({"sessionId":session,"limit":500}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    result
}
async fn media_history(origin: &str, session: &Value) -> Vec<Value> {
    history_events(&media_history_page(origin, session).await)
}
async fn next_media_view(socket: &mut WebSocketStream<TcpStream>, event_type: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let frame = next_frame(socket).await;
            if frame["event"]["type"] == event_type {
                return frame["view"].clone();
            }
        }
    })
    .await
    .unwrap()
}
fn media_text<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}
fn media_result<'a>(events: &'a [Value], id: &str) -> &'a Value {
    events
        .iter()
        .find(|event| {
            event["type"] == "tool/result" && event["data"]["message"]["source"]["callId"] == id
        })
        .unwrap()
}
async fn media_complete(origin: &str, session: &Value, call: ModelCall) -> Vec<Value> {
    call.answer("The media fixture finished.").await;
    timeout(WAIT, async {
        loop {
            let events = media_history(origin, session).await;
            if events.iter().any(|event| event["type"] == "turn/end") {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}
async fn media_credential(origin: &str) {
    let result = rpc(
        origin,
        "credentials.set",
        "media-key",
        json!({"ref":"MEDIA_FIXTURE_KEY","value":"media-private-key"}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert!(!result.to_string().contains("media-private-key"));
}
fn media_no_images(call: &ModelCall) {
    assert!(!call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|message| message["content"]
            .as_array()
            .is_some_and(|parts| parts.iter().any(|part| part["type"] == "image_url"))));
    assert!(!call.payload.to_string().contains(PNG));
}

#[tokio::test]
async fn native_media_images_preserve_exact_prompts_admission_acknowledgements_and_restart_metadata(
) {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut provider) = media_http().await;
    let settings = json!({"tools":{"mode":"native"},"tool-media":{
        "openai":{"useProviderModels":false,"baseURL":format!("{base}/v1"),"apiKeyEnv":"MEDIA_FIXTURE_KEY","model":"first-image","fallbackModels":["second-image"]},
        "google":{"useProviderModels":false,"baseURL":format!("{base}/google"),"apiKeyEnv":"MEDIA_FIXTURE_KEY","model":"gemini-fixture-image"}}});
    let (child, origin, session, mut calls) =
        media_launch(profile.path(), web.path(), settings).await;
    let mut mux = socket(&origin, "events.mux").await;
    media_credential(&origin).await;
    assert!(
        provider.try_recv().is_err(),
        "mounting media tools must not contact a provider"
    );
    media_prompt(&origin, &session, "Generate precisely the requested image.").await;
    let first = media_next(&mut calls).await;
    let offered = first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|tool| {
            [
                "gemini_web_retrieve",
                "image_generate",
                "image_generate_google",
                "video_generate",
            ]
            .contains(&tool["function"]["name"].as_str().unwrap())
        })
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(offered.len(), 4);
    let prompt = "  Exactly “Xin chào” — keep every space.  ";
    mcp::tool_call(
        &first,
        "image-openai",
        "image_generate",
        json!({"prompt":prompt,"quality":"high"}),
    )
    .await;
    let request = media_request(&mut provider).await;
    let openai_call_view = next_media_view(&mut mux, "tool/call").await;
    assert_eq!(openai_call_view["for"], "call");
    assert_eq!(openai_call_view["view"]["card"], "media");
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/v1/images/generations");
    assert_eq!(request.headers["authorization"], "Bearer media-private-key");
    let first_body = request.json();
    assert_eq!(
        first_body,
        json!({"model":"first-image","prompt":prompt,"n":1,"size":"auto","quality":"high","output_format":"png","background":"auto"})
    );
    request.answer(
        404,
        "application/json",
        r#"{"error":"private-provider-body"}"#,
    );
    let request = media_request(&mut provider).await;
    let second_body = request.json();
    let mut expected = first_body.clone();
    expected["model"] = json!("second-image");
    assert_eq!(second_body, expected);
    request.image();
    let second = media_next(&mut calls).await;
    let openai_result_view = next_media_view(&mut mux, "tool/result").await;
    assert_eq!(openai_result_view["for"], "result");
    assert_eq!(openai_result_view["view"]["card"], "media");
    let first_text = media_text(&second, "image-openai").to_owned();
    assert!(first_text.starts_with("Generated 1 image(s) with OpenAI (second-image).\nImage attachments: [{\"attachmentId\":\"sha256:"));
    media_no_images(&second);
    mcp::tool_call(
        &second,
        "image-google",
        "image_generate_google",
        json!({"prompt":"One final image, no thought image."}),
    )
    .await;
    let request = media_request(&mut provider).await;
    let google_call_view = next_media_view(&mut mux, "tool/call").await;
    assert_eq!(google_call_view["for"], "call");
    assert_eq!(google_call_view["view"]["card"], "media");
    assert_eq!(
        request.path,
        "/google/models/gemini-fixture-image:generateContent"
    );
    assert_eq!(request.headers["x-goog-api-key"], "media-private-key");
    assert!(!request.headers.contains_key("authorization"));
    let google_body = request.json();
    assert_eq!(
        google_body,
        json!({"contents":[{"role":"user","parts":[{"text":"One final image, no thought image."}]}],"generationConfig":{"responseModalities":["IMAGE"]}})
    );
    request.answer(200,"application/json",json!({"candidates":[{"finishReason":"STOP","content":{"parts":[
        {"thought":true,"inlineData":{"mimeType":"image/png","data":"not-final-image"}},
        {"text":"private-provider-commentary"},{"inlineData":{"mimeType":"image/png","data":PNG}}]}}]}).to_string());
    let third = media_next(&mut calls).await;
    let google_result_view = next_media_view(&mut mux, "tool/result").await;
    assert_eq!(google_result_view["for"], "result");
    assert_eq!(google_result_view["view"]["card"], "media");
    let second_text = media_text(&third, "image-google").to_owned();
    assert!(second_text.starts_with(
        "Generated 1 image(s) with Google (gemini-fixture-image).\nImage attachments: "
    ));
    media_no_images(&third);
    let events = media_complete(&origin, &session, third).await;
    let first_result = media_result(&events, "image-openai");
    let second_result = media_result(&events, "image-google");
    for result in [first_result, second_result] {
        assert_eq!(result["data"]["message"]["content"][0]["isError"], false);
        assert_eq!(
            result["data"]["message"]["content"][0]["content"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(result["data"]["meta"]["kind"], "tool-images");
        assert_eq!(
            result["data"]["meta"]["images"].as_array().unwrap().len(),
            1
        );
        assert_eq!(
            result["data"]["meta"]["images"][0]["name"],
            "generated-1.png"
        );
    }
    let live_views = [openai_call_view, openai_result_view, google_call_view, google_result_view];
    let transcript = json!({"schemas":offered,"providerRequests":[first_body,second_body,google_body],"modelResults":[first_text,second_text],
        "metadata":[first_result["data"]["meta"],second_result["data"]["meta"]], "mediaViews":live_views});
    let logged = serde_json::to_string(&events).unwrap();
    assert!(!logged.contains("media-private-key"));
    assert!(!logged.contains("private-provider"));
    assert!(!logged.contains(PNG));
    let attachment = first_result["data"]["meta"]["images"][0].clone();
    let read = rpc(
        &origin,
        "session.attachment",
        "media-fetch",
        json!({"sessionId":session,"attachmentId":attachment["attachmentId"]}),
    )
    .await;
    assert_normalized_fixture_image(&read["value"]);
    stop(child).await;
    let (endpoint, _) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let reopened_page = media_history_page(&origin, &session).await;
    let history_views = reopened_page["value"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry.get("view").cloned())
        .collect::<Vec<_>>();
    assert_eq!(history_views, live_views);
    let reopened = history_events(&reopened_page);
    assert_eq!(
        media_result(&reopened, "image-openai")["data"]["meta"],
        first_result["data"]["meta"]
    );
    assert_eq!(
        media_result(&reopened, "image-google")["data"]["meta"],
        second_result["data"]["meta"]
    );
    assert_normalized_fixture_image(
        &rpc(
            &origin,
            "session.attachment",
            "media-fetch-again",
            json!({"sessionId":session,"attachmentId":attachment["attachmentId"]})
        )
        .await["value"],
    );
    stop(child).await;
    assert_eq!(
        transcript,
        serde_json::from_slice::<Value>(
            &fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/snapshots/native-media-images.json"),
            )
            .unwrap(),
        )
        .unwrap(),
        "native-media-images actual JSON: {transcript}"
    );
}

#[tokio::test]
async fn native_media_rejects_invalid_native_and_nested_calls_without_fallback_after_ambiguous_acceptance(
) {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut provider) = media_http().await;
    let settings = json!({"tools":{"mode":"both"},"tool-media":{"openai":{"useProviderModels":false,"baseURL":base,"apiKeyEnv":"MEDIA_FIXTURE_KEY","maxResponseBytes":1024,"fallbackModels":["second"]}}});
    let (child, origin, session, mut calls) =
        media_launch(profile.path(), web.path(), settings).await;
    media_credential(&origin).await;
    media_prompt(&origin, &session, "Check media admission.").await;
    let first = media_next(&mut calls).await;
    mcp::tool_call(
        &first,
        "transparent-jpeg",
        "image_generate",
        json!({"prompt":"p","format":"jpeg","background":"transparent"}),
    )
    .await;
    let second = media_next(&mut calls).await;
    assert_eq!(
        media_text(&second, "transparent-jpeg"),
        "Transparent backgrounds require PNG or WebP."
    );
    assert!(provider.try_recv().is_err());
    let media_names = [
        "gemini_web_retrieve",
        "image_generate",
        "image_generate_google",
        "video_generate",
    ];
    let guidance = second.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "system")
        .filter_map(|message| message["content"].as_str())
        .find_map(|text| {
            text.split_once("Available tools:\n")
                .map(|(_, schemas)| schemas)
        })
        .expect("Both mode declares the available Code Mode SDK");
    let sdk_schemas = serde_json::Deserializer::from_str(guidance)
        .into_iter::<Value>()
        .next()
        .unwrap()
        .unwrap();
    assert!(!sdk_schemas
        .as_array()
        .unwrap()
        .iter()
        .any(|schema| media_names.contains(&schema["name"].as_str().unwrap())));
    mcp::tool_call(&second,"nested-media","run_code",json!({"code":r#"const names = ['gemini_web_retrieve', 'image_generate', 'image_generate_google', 'video_generate'];
if (names.some(name => typeof tools[name] !== 'undefined')) throw new Error('Media unexpectedly entered the Code Mode SDK');
print('All four media tools are absent from the Code Mode SDK.');
return await tools.image_generate({prompt:'Do not bill a nested tool'});"#,"description":"Verify native media admission"})).await;
    let third = media_next(&mut calls).await;
    let nested = media_text(&third, "nested-media");
    let error = nested
        .strip_prefix("All four media tools are absent from the Code Mode SDK.\n")
        .unwrap_or_else(|| panic!("Missing actual SDK exclusion proof: {nested}"));
    assert!(
        error.starts_with("Code Mode execution failed: Error: not a function"),
        "Actual nested media refusal: {nested}"
    );
    assert!(provider.try_recv().is_err());
    mcp::tool_call(
        &third,
        "server-failure",
        "image_generate",
        json!({"prompt":"One submission only"}),
    )
    .await;
    let request = media_request(&mut provider).await;
    request.answer(
        503,
        "application/json",
        r#"{"secret":"do-not-log-provider-error"}"#,
    );
    let fourth = media_next(&mut calls).await;
    assert_eq!(media_text(&fourth,"server-failure"),"OpenAI image request failed (HTTP 503). Check credentials, model access, and account limits before retrying.");
    assert!(provider.try_recv().is_err());
    mcp::tool_call(
        &fourth,
        "oversized-media",
        "image_generate",
        json!({"prompt":"Enforce the reply budget"}),
    )
    .await;
    media_request(&mut provider)
        .await
        .answer(200, "application/json", vec![b'x'; 1025]);
    let fifth = media_next(&mut calls).await;
    assert_eq!(
        media_text(&fifth, "oversized-media"),
        "OpenAI image response exceeds maxResponseBytes."
    );
    assert!(provider.try_recv().is_err());
    mcp::tool_call(
        &fifth,
        "bad-batch",
        "image_generate",
        json!({"prompt":"Validate the whole batch","count":2}),
    )
    .await;
    media_request(&mut provider).await.answer(
        200,
        "application/json",
        json!({"data":[{"b64_json":PNG},{"b64_json":"invalid"}]}).to_string(),
    );
    let sixth = media_next(&mut calls).await;
    assert!(!media_text(&sixth, "bad-batch").contains("Generated"));
    let events = media_complete(&origin, &session, sixth).await;
    assert!(!events
        .iter()
        .any(|event| event["type"] == "tool/code-dispatch-start"
            && media_names.contains(&event["data"]["name"].as_str().unwrap_or(""))));
    for id in [
        "transparent-jpeg",
        "nested-media",
        "server-failure",
        "oversized-media",
        "bad-batch",
    ] {
        let result = media_result(&events, id);
        assert_eq!(
            result["data"]["message"]["content"][0]["isError"], true,
            "{result}"
        );
        assert!(result["data"].get("meta").is_none());
    }
    assert!(!profile.path().join("attachments/v1/objects").exists());
    let logged = serde_json::to_string(&events).unwrap();
    assert!(!logged.contains("do-not-log-provider-error"));
    assert!(!logged.contains("media-private-key"));
    stop(child).await;
}

#[tokio::test]
async fn native_media_video_stream_is_durable_but_cancel_and_disabled_tools_never_publish_media() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (base, mut provider) = media_http().await;
    let settings = json!({"tools":{"mode":"native"},"tool-media":{"video":{"pollIntervalMs":1}},"llm-pi-ai":{
        "providers":{"media-video":{"api":"openai-completions","baseURL":format!("{base}/v1"),"apiKeyEnv":"MEDIA_FIXTURE_KEY","models":[{"id":"future-video","endpoints":["videos"]}]}},
        "videoModel":{"provider":"media-video","model":"future-video"}}});
    let (child, origin, session, mut calls) =
        media_launch(profile.path(), web.path(), settings).await;
    media_credential(&origin).await;
    media_prompt(&origin, &session, "Make a local fixture video.").await;
    let first = media_next(&mut calls).await;
    mcp::tool_call(
        &first,
        "video-job",
        "video_generate",
        json!({"prompt":"A short exact shot.","seconds":4,"size":"1280x720"}),
    )
    .await;
    let submit = media_request(&mut provider).await;
    assert_eq!(submit.method, "POST");
    assert_eq!(submit.path, "/v1/videos");
    assert_eq!(submit.headers["authorization"], "Bearer media-private-key");
    assert!(submit.headers["content-type"].starts_with("multipart/form-data; boundary="));
    assert!(String::from_utf8_lossy(&submit.body).contains("A short exact shot."));
    submit.answer(
        200,
        "application/json",
        r#"{"id":"fixture-video","status":"queued"}"#,
    );
    let poll = media_request(&mut provider).await;
    assert_eq!(poll.method, "GET");
    assert_eq!(poll.path, "/v1/videos/fixture-video");
    poll.answer(
        200,
        "application/json",
        r#"{"id":"fixture-video","status":"completed"}"#,
    );
    let download = media_request(&mut provider).await;
    assert_eq!(download.path, "/v1/videos/fixture-video/content");
    let bytes = include_bytes!("../../../web/tests/snapshots/gemini-web/fixture.mp4");
    download.answer(200, "video/mp4; fixture=1", bytes.as_slice());
    let second = media_next(&mut calls).await;
    assert_eq!(
        media_text(&second, "video-job"),
        "Generated video with media-video (future-video)."
    );
    media_no_images(&second);
    let events = media_complete(&origin, &session, second).await;
    let result = media_result(&events, "video-job");
    assert_eq!(result["data"]["meta"]["kind"], "tool-videos");
    let attachment = &result["data"]["meta"]["videos"][0];
    assert_eq!(attachment["name"], "generated-video.mp4");
    assert_eq!(attachment["mediaType"], "video/mp4");
    assert_eq!(attachment["bytes"], bytes.len());
    assert_eq!(
        rpc(
            &origin,
            "session.attachment",
            "video-fetch",
            json!({"sessionId":session,"attachmentId":attachment["attachmentId"]})
        )
        .await["value"]["data"],
        STANDARD.encode(bytes)
    );
    stop(child).await;

    let canceled = tempfile::tempdir().unwrap();
    let web2 = tempfile::tempdir().unwrap();
    let (child,origin,session,mut calls)=media_launch(canceled.path(),web2.path(),json!({"tools":{"mode":"native"},"tool-media":{"openai":{"useProviderModels":false,"baseURL":base,"apiKeyEnv":"MEDIA_FIXTURE_KEY"}}})).await;
    media_credential(&origin).await;
    media_prompt(&origin, &session, "Cancel an accepted request.").await;
    let call = media_next(&mut calls).await;
    mcp::tool_call(
        &call,
        "cancel-media",
        "image_generate",
        json!({"prompt":"Do not retry"}),
    )
    .await;
    let held = media_request(&mut provider).await;
    let cancel = rpc(
        &origin,
        "session.cancel",
        "cancel",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(cancel["ok"], true, "{cancel}");
    timeout(WAIT, async {
        loop {
            if media_history(&origin, &session)
                .await
                .iter()
                .any(|event| event["type"] == "turn/end")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(provider.try_recv().is_err());
    assert!(!canceled.path().join("attachments/v1/objects").exists());
    drop(held);
    stop(child).await;

    let disabled = tempfile::tempdir().unwrap();
    let web3 = tempfile::tempdir().unwrap();
    let (child, origin, session, mut calls) = media_launch(
        disabled.path(),
        web3.path(),
        json!({"tools":{"mode":"native"},"plugins":{"enabled":{"hydra-native:tool-media":false}}}),
    )
    .await;
    media_prompt(&origin, &session, "Do not dispatch disabled media tools.").await;
    let mut call = media_next(&mut calls).await;
    for (index, name) in [
        "gemini_web_retrieve",
        "image_generate",
        "image_generate_google",
        "video_generate",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(!call.payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == name));
        let id = format!("disabled-media-{index}");
        mcp::tool_call(&call, &id, name, json!({"prompt":"must not dispatch"})).await;
        call = media_next(&mut calls).await;
        assert_eq!(media_text(&call, &id), "Unknown tool");
    }
    assert!(provider.try_recv().is_err());
    media_complete(&origin, &session, call).await;
    stop(child).await;
}
