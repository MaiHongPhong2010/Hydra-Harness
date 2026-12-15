//! Global media choices round-trip through public settings without granting unsupported chat.

use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct ChatGptImageCall {
    path: String,
    headers: std::collections::BTreeMap<String, String>,
    body: Value,
    reply: tokio::sync::oneshot::Sender<(u16, Value)>,
}

async fn chatgpt_images_server() -> (
    String,
    tokio::sync::mpsc::UnboundedReceiver<ChatGptImageCall>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let end = loop {
                let mut buffer = [0; 4096];
                let n = socket.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buffer[..n]);
                if let Some(i) = bytes.windows(4).position(|b| b == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let text = String::from_utf8(bytes[..end].to_vec()).unwrap();
            let headers: std::collections::BTreeMap<_, _> = text
                .lines()
                .filter_map(|line| line.split_once(':'))
                .map(|(key, value)| (key.to_ascii_lowercase(), value.trim().to_owned()))
                .collect();
            let length = headers["content-length"].parse::<usize>().unwrap();
            while bytes.len() < end + length {
                let mut buffer = [0; 4096];
                let n = socket.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buffer[..n]);
            }
            let (reply, response) = tokio::sync::oneshot::channel();
            assert!(send
                .send(ChatGptImageCall {
                    path: text
                        .lines()
                        .next()
                        .unwrap()
                        .split_whitespace()
                        .nth(1)
                        .unwrap()
                        .into(),
                    headers,
                    body: serde_json::from_slice(&bytes[end..end + length]).unwrap(),
                    reply
                })
                .is_ok());
            let (status, value) = response.await.unwrap();
            let body = value.to_string();
            socket.write_all(format!("HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
    });
    (base, receive, task)
}

#[tokio::test]
async fn native_saved_chatgpt_image_preference_uses_owned_account_and_captured_routes() {
    let profile = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fs::write(
        work.path().join("index.html"),
        "<title>ChatGPT image route</title>",
    )
    .unwrap();
    let (base, mut image_calls, image_server) = chatgpt_images_server().await;
    let (endpoint, mut model_calls) = start_model().await;
    let mut settings = json!({"llm-account-auth":{"providers":{"chatgpt":{"endpoint":base,"timeoutMs":10000}}},
        "llm-pi-ai":{"imageModel":{"provider":"chatgpt","model":"gpt-image-1.5"}}});
    private_document(&profile.path().join("settings.yaml"), &settings.to_string());
    private_document(&profile.path().join(".credentials.yaml"),&json!({"version":1,"refs":{},"records":{"llm-account-auth/chatgpt":{"kind":"grant","payload":{"version":1,"accounts":[{"id":"fixture-chatgpt","label":"Fixture","credential":{"type":"oauth","access":"chatgpt-image-private-access","refresh":"chatgpt-image-private-refresh","expires":9000000000000u64,"accountId":"fixture-image-workspace"}}]}}}}).to_string());
    let (child, origin) = start_command(host_command(profile.path(), work.path(), &endpoint)).await;
    let catalog = rpc(&origin, "llm.models", "chatgpt-image-catalog", json!({})).await;
    let account = catalog["value"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "chatgpt")
        .unwrap();
    let images = account["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            row["endpoints"]
                .as_array()
                .is_some_and(|paths| paths.contains(&json!("images/generations")))
        })
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        images,
        vec![
            json!({"id":"gpt-image-1.5","name":"GPT Image 1.5","endpoints":["images/generations"]}),
            json!({"id":"gpt-image-2","name":"GPT Image 2","endpoints":["images/generations"]})
        ]
    );
    let created = rpc(
        &origin,
        "session.create",
        "chatgpt-image-session",
        json!({"cwd":work.path()}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    let session = created["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "chatgpt-image-prompt",
            prompt(session, "Generate the exact requested fixture image.")
        )
        .await["ok"],
        true
    );
    let first = next_call(&mut model_calls).await;
    mcp::tool_call(
        &first,
        "account-image",
        "image_generate",
        json!({"prompt":"exact ChatGPT fixture","quality":"high"}),
    )
    .await;
    let selected = timeout(WAIT, image_calls.recv()).await.unwrap().unwrap();
    assert_eq!(selected.path, "/codex/images/generations");
    assert_eq!(
        selected.headers["authorization"],
        "Bearer chatgpt-image-private-access"
    );
    assert_eq!(
        selected.headers["chatgpt-account-id"],
        "fixture-image-workspace"
    );
    assert_eq!(selected.headers["originator"], "pi");
    assert_eq!(selected.headers["accept"], "application/json");
    assert!(selected.headers["user-agent"].contains("hydra"));
    assert_eq!(selected.body["model"], "gpt-image-1.5");
    assert_eq!(selected.body["prompt"], "exact ChatGPT fixture");
    assert_eq!(rpc(&origin,"settings.mutate","change-image-preference",json!({"ns":"llm-pi-ai","ops":[{"op":"set","path":["imageModel"],"value":{"provider":"not-mounted","model":"new-image"}}]})).await["ok"],true);
    assert_eq!(rpc(&origin,"settings.mutate","change-image-base",json!({"ns":"llm-account-auth","ops":[{"op":"set","path":["providers","chatgpt","endpoint"],"value":"http://127.0.0.1:1"}]})).await["ok"],true);
    selected
        .reply
        .send((404, json!({"error":"private-entitlement-error"})))
        .unwrap();
    let fallback = timeout(WAIT, image_calls.recv()).await.unwrap().unwrap();
    assert_eq!(fallback.path, "/codex/images/generations");
    assert_eq!(fallback.body["model"], "gpt-image-2");
    assert_eq!(
        fallback.headers["authorization"],
        "Bearer chatgpt-image-private-access"
    );
    assert_eq!(
        fallback.headers["chatgpt-account-id"],
        "fixture-image-workspace"
    );
    fallback
        .reply
        .send((200, json!({"data":[{"b64_json":PNG}]})))
        .unwrap();
    let next = next_call(&mut model_calls).await;
    let result = next.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|row| row["role"] == "tool" && row["tool_call_id"] == "account-image")
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(result.contains("gpt-image-2"), "{result}");
    assert!(result.contains("sha256:"), "{result}");
    assert!(!next.payload.to_string().contains("chatgpt-image-private"));
    assert!(!next
        .payload
        .to_string()
        .contains("private-entitlement-error"));
    next.answer("The account image is saved.").await;
    timeout(WAIT, async {
        loop {
            let events = history_events(
                &rpc(
                    &origin,
                    "session.history",
                    "chatgpt-image-history",
                    json!({"sessionId":session}),
                )
                .await,
            );
            if events.iter().any(|event| event["type"] == "turn/end") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    image_server.await.unwrap();
    stop(child).await;
    let no_http = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    no_http.set_nonblocking(true).unwrap();
    settings["llm-account-auth"]["providers"]["chatgpt"]["endpoint"] =
        json!(format!("http://{}", no_http.local_addr().unwrap()));
    settings["agent-default-model"] = json!({"provider":"chatgpt","model":"gpt-image-1.5"});
    private_document(&profile.path().join("settings.yaml"), &settings.to_string());
    let mut command = headless(profile.path(), work.path(), "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    let output = finish(
        command
            .arg("An image model cannot become a conversation transport.")
            .spawn()
            .unwrap(),
    )
    .await;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unavailable"));
    assert_eq!(
        no_http.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn namespace<'a>(described: &'a Value) -> &'a Value {
    described["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "llm-pi-ai")
        .unwrap()
}

#[tokio::test]
async fn native_media_preferences_roundtrip_google_metadata_and_reject_absent_owned_models() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    fs::write(
        frontend.path().join("index.html"),
        "<title>Media model fixture</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let preferences = json!({"providers":{
        "fixture":{"api":"openai-completions","baseURL":endpoint,"models":[{"id":MODEL_ID,"input":["text","image"]},{"id":"gpt-image-fixture"}]},
        "google-media":{"api":"google-generative-ai","baseURL":endpoint,"apiKeyEnv":"UNAVAILABLE_MEDIA_MODEL_FIXTURE_KEY","models":[{"id":"future-image"},{"id":"future-video"},{"id":"ordinary-google-chat"}]}},
        "imageModel":{"provider":"google-media","model":"future-image"},"videoModel":{"provider":"google-media","model":"future-video"}});
    private_document(&profile.path().join("settings.yaml"),&json!({"llm-pi-ai":preferences,"agent-default-model":{"provider":"fixture","model":MODEL_ID}}).to_string());
    let (child, origin) =
        start_command(host_command(profile.path(), frontend.path(), &endpoint)).await;
    let described = rpc(&origin, "settings.describe", "media-describe", json!({})).await;
    let section = namespace(&described);
    assert_eq!(section["value"]["imageModel"], preferences["imageModel"]);
    assert_eq!(section["user"]["videoModel"], preferences["videoModel"]);
    let catalog = rpc(&origin, "llm.models", "media-models", json!({})).await;
    let groups = catalog["value"]["groups"].as_array().unwrap();
    let google = groups
        .iter()
        .find(|row| row["id"] == "google-media")
        .unwrap();
    assert_eq!(
        google["models"],
        json!([
        {"id":"future-image","name":"future-image","endpoints":["images/generations"]},
        {"id":"future-video","name":"future-video","endpoints":["videos"]}])
    );
    let native = groups.iter().find(|row| row["id"] == "fixture").unwrap()["models"]
        .as_array()
        .unwrap();
    assert_eq!(
        native.iter().find(|row| row["id"] == MODEL_ID).unwrap()["endpoints"],
        json!(["chat/completions"])
    );
    assert_eq!(
        native
            .iter()
            .find(|row| row["id"] == "gpt-image-fixture")
            .unwrap()["endpoints"],
        json!(["images/generations", "images/edits"])
    );
    let before = fs::read(profile.path().join("settings.yaml")).unwrap();
    let rejected=rpc(&origin,"settings.mutate","media-absent",json!({"ns":"llm-pi-ai","expectedRevision":section["revision"],"ops":[{"op":"set","path":["imageModel"],"value":{"provider":"google-media","model":"absent"}}]})).await;
    assert_eq!(rejected["error"]["code"], "settings-rejected", "{rejected}");
    assert_eq!(
        fs::read(profile.path().join("settings.yaml")).unwrap(),
        before
    );
    let external = json!({"provider":"another-account-adapter","model":"same-id"});
    let updated=rpc(&origin,"settings.mutate","media-external",json!({"ns":"llm-pi-ai","expectedRevision":section["revision"],"ops":[{"op":"set","path":["imageModel"],"value":external}]})).await;
    assert_eq!(updated["ok"], true, "{updated}");
    let after = rpc(&origin, "settings.describe", "media-after", json!({})).await;
    assert_eq!(namespace(&after)["value"]["imageModel"], external);
    assert_eq!(
        namespace(&after)["value"]["videoModel"],
        preferences["videoModel"]
    );
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn native_generation_only_and_google_models_refuse_chat_before_credentials_or_http() {
    for (api, model) in [
        ("openai-completions", "gpt-image-fixture"),
        ("google-generative-ai", "gemini-3.1-flash-image"),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        private_document(&profile.path().join("settings.yaml"),&json!({"llm-pi-ai":{"providers":{"fixture":{"api":api,"baseURL":endpoint,"apiKeyEnv":"UNAVAILABLE_MEDIA_MODEL_FIXTURE_KEY","models":[{"id":model}]}},"imageModel":{"provider":"fixture","model":model}},"agent-default-model":{"provider":"fixture","model":model}}).to_string());
        let mut command = headless(profile.path(), project.path(), "unused");
        command
            .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
            .env_remove("HYDRA_RUST_CHAT_MODEL");
        let output = finish(
            command
                .arg("this must not become a conversation request")
                .spawn()
                .unwrap(),
        )
        .await;
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("unavailable"), "{error}");
        assert!(!error.contains("credential"), "{error}");
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[tokio::test]
async fn native_gemini_web_account_catalog_preserves_media_roles_without_credential_or_http_access()
{
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    fs::write(
        frontend.path().join("index.html"),
        "<title>Gemini media catalog fixture</title>",
    )
    .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    let mut settings = json!({"llm-account-auth":{"providers":{"gemini-web":{}},"geminiWeb":{"endpoint":endpoint,"uploadEndpoint":endpoint}},
        "llm-pi-ai":{"imageModel":{"provider":"gemini-web","model":"gemini-web-image"},"videoModel":{"provider":"gemini-web","model":"gemini-web-video"}}});
    private_document(&profile.path().join("settings.yaml"), &settings.to_string());
    let (child, origin) =
        start_command(host_command(profile.path(), frontend.path(), &endpoint)).await;
    let catalog = rpc(&origin, "llm.models", "gemini-media-models", json!({})).await;
    assert_eq!(catalog["value"]["failures"], json!([]), "{catalog}");
    let group = catalog["value"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["id"] == "gemini-web")
        .unwrap();
    assert_eq!(
        group["models"],
        json!([
        {"id":"gemini-web-image","name":"Gemini Web Image","endpoints":["images/generations"]},
        {"id":"gemini-web-video","name":"Gemini Web Video","endpoints":["videos"]}])
    );
    let providers = rpc(&origin, "llm.providers", "gemini-media-provider", json!({})).await;
    let provider = providers["value"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["provider"] == "gemini-web")
        .unwrap();
    assert_eq!(provider["active"], true);
    assert_eq!(provider["settingsNs"], "llm-account-auth");
    assert_eq!(provider["settingsPath"], json!(["providers", "gemini-web"]));
    let described = rpc(
        &origin,
        "settings.describe",
        "gemini-media-settings",
        json!({}),
    )
    .await;
    assert_eq!(
        namespace(&described)["value"]["imageModel"],
        settings["llm-pi-ai"]["imageModel"]
    );
    assert_eq!(
        namespace(&described)["value"]["videoModel"],
        settings["llm-pi-ai"]["videoModel"]
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(!profile.path().join(".credentials.yaml").exists());
    stop(child).await;

    settings["agent-default-model"] = json!({"provider":"gemini-web","model":"gemini-web-image"});
    private_document(&profile.path().join("settings.yaml"), &settings.to_string());
    let mut command = headless(profile.path(), frontend.path(), "unused");
    command
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    let output = finish(
        command
            .arg("media aliases must not become conversation models")
            .spawn()
            .unwrap(),
    )
    .await;
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("unavailable"), "{error}");
    assert!(!error.contains("credential"), "{error}");
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(!profile.path().join(".credentials.yaml").exists());
}
