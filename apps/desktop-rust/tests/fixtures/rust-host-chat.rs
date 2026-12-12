//! Run the native chat RPCs, WebSockets, and persisted restart against a local model.

#[path = "rust-host-action-cards.rs"]
mod action_cards;

#[path = "rust-host-acp.rs"]
mod acp;
#[path = "rust-host-agent-presets.rs"]
mod agent_presets;
#[path = "rust-host-chat-preset.rs"]
mod chat_preset;
#[path = "rust-host-agent-team.rs"]
mod agent_team;
#[path = "rust-host-code-inspect.rs"]
mod code_inspect;
#[path = "rust-host-cordis.rs"]
mod cordis;
#[path = "rust-host-creation-client.rs"]
mod creation_client;
#[path = "rust-host-creator-card.rs"]
mod creator_card;
#[path = "rust-host-session-control.rs"]
mod session_control;
#[path = "rust-host-deepseek-account.rs"]
mod deepseek_account;
#[path = "rust-host-deepseek-messages.rs"]
mod deepseek_messages;
#[path = "rust-host-stream-framing.rs"]
mod stream_framing;
#[path = "rust-host-pi-ai-image-budget.rs"]
mod pi_ai_image_budget;
#[path = "rust-host-pi-ai-tool-images.rs"]
mod pi_ai_tool_images;
#[path = "rust-host-text-only-image-history.rs"]
mod text_only_image_history;
#[path = "rust-host-compaction-images.rs"]
mod compaction_images;
#[path = "rust-host-route-compaction.rs"]
mod route_compaction;
#[path = "rust-host-model-switch-compaction.rs"]
mod model_switch_compaction;
#[path = "rust-host-file-uploads.rs"]
mod file_uploads;
#[path = "rust-host-image-uploads.rs"]
mod image_uploads;
#[path = "rust-host-image-normalization.rs"]
mod image_normalization;
#[path = "rust-host-mapped-images.rs"]
mod mapped_images;
#[path = "rust-host-minimal.rs"]
mod minimal;
#[path = "rust-host-read-image.rs"]
mod read_image;
#[path = "rust-host-authored-agent-presets.rs"]
mod authored_agent_presets;
#[path = "rust-host-browser.rs"]
mod browser;
#[path = "rust-host-browser-cef.rs"]
mod browser_cef;
#[path = "rust-host-code.rs"]
mod code;
#[cfg(windows)]
#[path = "rust-host-external.rs"]
mod external;
#[path = "rust-host-gemini-web-media.rs"]
mod gemini_web_media;
#[path = "rust-host-git-review.rs"]
mod git_review;
#[path = "rust-host-goal-rounds.rs"]
mod goal_rounds;
#[path = "rust-host-goals.rs"]
mod goals;
#[path = "rust-host-persona.rs"]
mod persona;
#[path = "rust-host-preset-commands.rs"]
mod preset_commands;
#[path = "rust-host-feedback.rs"]
mod feedback;
#[path = "rust-host-session-telemetry.rs"]
mod session_telemetry;
#[path = "rust-host-plan.rs"]
mod plan;
#[path = "rust-host-headless.rs"]
mod headless;
#[path = "rust-host-host-actions.rs"]
mod host_actions;
#[path = "rust-host-image-offload.rs"]
mod image_offload;
#[path = "rust-host-imported.rs"]
mod imported;
#[path = "rust-host-imported-content.rs"]
mod imported_content;
#[path = "rust-host-inspection.rs"]
mod inspection;
#[path = "rust-host-instruction-access.rs"]
mod instruction_access;
#[path = "rust-host-instruction-compaction.rs"]
mod instruction_compaction;
#[path = "rust-host-instruction-shell.rs"]
mod instruction_shell;
#[path = "rust-host-jsonrpc.rs"]
mod jsonrpc;
#[path = "rust-host-knowledge.rs"]
mod knowledge;
#[path = "rust-host-long-loop.rs"]
mod long_loop;
#[path = "rust-host-loop-finish.rs"]
mod loop_finish;
#[path = "rust-host-mcp.rs"]
mod mcp;
#[path = "rust-host-mcp-connectors.rs"]
mod mcp_connectors;
#[path = "rust-host-mcp-oauth.rs"]
mod mcp_oauth;
#[path = "rust-host-mcp-resources.rs"]
mod mcp_resources;
#[path = "rust-host-workflow.rs"]
mod workflow;
#[path = "rust-host-lsp.rs"]
mod lsp;
#[path = "rust-host-ralph.rs"]
mod ralph;
#[path = "rust-host-research.rs"]
mod research;
#[path = "rust-host-mcp-results.rs"]
mod mcp_results;
#[path = "rust-host-mcp-workspace.rs"]
mod mcp_workspace;
#[path = "rust-host-questions.rs"]
mod questions;
#[path = "rust-host-timed-questions.rs"]
mod timed_questions;
#[path = "rust-host-session-export.rs"]
mod session_export;
#[path = "rust-host-media.rs"]
mod media;
#[path = "rust-host-native-plugins.rs"]
mod native_plugins;
#[path = "rust-host-plugin-graph.rs"]
mod plugin_graph;
#[path = "rust-host-web-auth.rs"]
mod web_auth;
#[path = "rust-host-web-tls.rs"]
mod web_tls;
#[path = "rust-host-present.rs"]
mod present;
#[path = "rust-host-schedule.rs"]
mod schedule;
#[path = "rust-host-time-context.rs"]
mod time_context;
#[path = "rust-host-permission-settings.rs"]
mod permission_settings;
#[path = "rust-host-personalization.rs"]
mod personalization;
#[path = "rust-host-private-authority.rs"]
mod private_authority;
#[path = "rust-host-repeat-guard.rs"]
mod repeat_guard;
#[path = "rust-host-review.rs"]
mod review;
#[path = "rust-host-scoped-composition.rs"]
mod scoped_composition;
#[path = "rust-host-scoped-external.rs"]
mod scoped_external;
#[path = "rust-host-session-management.rs"]
mod session_management;
#[path = "rust-host-session-versions.rs"]
mod session_versions;
#[path = "rust-host-settings-document.rs"]
mod settings_document;
#[path = "rust-host-shell.rs"]
mod shell;
#[path = "rust-host-skills.rs"]
mod skills;
#[path = "rust-host-subagents.rs"]
mod subagents;
#[path = "rust-host-subagent-routing.rs"]
mod subagent_routing;
#[path = "rust-host-subagent-wait.rs"]
mod subagent_wait;
#[path = "rust-host-suggestions.rs"]
mod suggestions;
#[path = "rust-host-title-llm.rs"]
mod title_llm;
#[path = "rust-host-titles.rs"]
mod titles;
#[path = "rust-host-todo.rs"]
mod todo;
#[path = "rust-host-version-tools.rs"]
mod version_tools;
#[path = "rust-host-wasm.rs"]
mod wasm;
#[path = "rust-host-web.rs"]
mod web;
#[path = "rust-host-workspace-files.rs"]
mod workspace_files;
#[path = "rust-host-workspace-dependencies.rs"]
mod workspace_dependencies;
#[path = "rust-host-office.rs"]
mod office;
#[path = "rust-host-workspace-file-resources.rs"]
mod workspace_file_resources;
#[path = "rust-host-workspace-file-content.rs"]
mod workspace_file_content;
#[path = "rust-host-working-directory.rs"]
mod working_directory;
#[path = "rust-host-device-hub.rs"]
mod device_hub;
#[path = "rust-host-deepseek-import.rs"]
mod deepseek_import;
#[path = "rust-host-cli-accounts.rs"]
mod cli_accounts;
#[path = "rust-host-connector-watch.rs"]
mod connector_watch;
#[path = "rust-host-wecom.rs"]
mod wecom;
#[path = "rust-host-feishu.rs"]
mod feishu;
#[path = "rust-host-workspace-registry.rs"]
mod workspace_registry;

use futures_util::StreamExt;
use http_body_util::{BodyExt, StreamBody};
use hyper::{
    body::{Bytes, Frame, Incoming},
    server::conn::http1,
    service::service_fn,
    Request, Response,
};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    sync::mpsc,
    time::timeout,
};
use tokio_tungstenite::{client_async, tungstenite::client::IntoClientRequest, WebSocketStream};

const WAIT: Duration = Duration::from_secs(10);
const MODEL_ID: &str = "fixture-text";
const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const NORMALIZED_PNG_WEBP: &str = "UklGRiQAAABXRUJQVlA4IBgAAAAwAQCdASoBAAEAAQAcJaQAA3AA/v4G0AA=";

fn model_group<'a>(catalog: &'a Value, provider: &str) -> &'a Value {
    catalog["value"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["id"] == provider)
        .expect("configured provider group")
}

struct ModelCall {
    headers: hyper::HeaderMap,
    payload: Value,
    authorization: Option<String>,
    api_key: Option<String>,
    api_version: Option<String>,
    response: mpsc::Sender<Result<Frame<Bytes>, Infallible>>,
}

impl ModelCall {
    async fn send(&self, sse: &'static str) {
        self.response
            .send(Ok(Frame::data(Bytes::from_static(sse.as_bytes()))))
            .await
            .unwrap();
    }

    async fn finish(self) {
        self.send("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\r\n\r\ndata: [DONE]\r\n\r\n").await;
    }

    async fn answer(self, text: &str) {
        self.event(json!({"choices":[{"delta":{"content":text}}]}))
            .await;
        self.finish().await;
    }

    async fn event(&self, value: Value) {
        self.response
            .send(Ok(Frame::data(Bytes::from(format!("data: {value}\n\n")))))
            .await
            .unwrap();
    }
}

async fn start_model() -> (String, mpsc::Receiver<ModelCall>) {
    start_model_with_ids(&[MODEL_ID]).await
}

async fn start_listing() -> (String, mpsc::Receiver<(String, Option<String>)>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (submitted, calls) = mpsc::channel(16);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let submitted = submitted.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let submitted = submitted.clone();
                    async move {
                        assert_eq!(request.method(), "GET");
                        let path = request.uri().path().to_owned();
                        let authorization = request
                            .headers()
                            .get("authorization")
                            .map(|value| value.to_str().unwrap().to_owned());
                        submitted
                            .send((path.clone(), authorization.clone()))
                            .await
                            .unwrap();
                        let (status, body) = if path == "/nested/v1/models"
                            && authorization.as_deref() == Some("Bearer fixture-old-auth")
                        {
                            (401, "rejected key")
                        } else if path == "/bad/models" {
                            (
                                200,
                                r#"{"data":[{"id":"bad","endpoints":["https://outside.invalid"]}]}"#,
                            )
                        } else {
                            (
                                200,
                                r#"{"data":[{"id":"alpha","display_name":"Live Alpha","context_length":8192,"supported_endpoints":["/v1/chat-completions"]},{"id":"beta","name":"Live Beta","max_output_tokens":256},{"id":"beta","name":"duplicate"},{"name":"no id"}]}"#,
                            )
                        };
                        Ok::<_, Infallible>(
                            Response::builder()
                                .status(status)
                                .header("content-type", "application/json")
                                .body(http_body_util::Full::new(Bytes::from_static(
                                    body.as_bytes(),
                                )))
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

async fn start_model_with_ids(ids: &'static [&'static str]) -> (String, mpsc::Receiver<ModelCall>) {
    start_model_at(ids, "/v1/chat/completions").await
}

async fn start_model_at(
    ids: &'static [&'static str],
    path: &'static str,
) -> (String, mpsc::Receiver<ModelCall>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}{path}", listener.local_addr().unwrap());
    let (calls, receive) = mpsc::channel(4);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let calls = calls.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let calls = calls.clone();
                    async move {
                        assert_eq!(request.uri().path(), path);
                        assert_eq!(
                            request.headers().get("user-agent").unwrap(),
                            concat!(
                                "hydra-harness/",
                                env!("CARGO_PKG_VERSION"),
                                " (+https://github.com/MaiHongPhong1902/Hydra-Harness)"
                            )
                        );
                        let api_key = request
                            .headers()
                            .get("x-api-key")
                            .map(|value| value.to_str().unwrap().to_owned());
                        let api_version = request
                            .headers()
                            .get("anthropic-version")
                            .map(|value| value.to_str().unwrap().to_owned());
                        let authorization = request
                            .headers()
                            .get("authorization")
                            .map(|value| value.to_str().unwrap().to_owned());
                        let headers = request.headers().clone();
                        let incoming = request.into_body().collect().await.unwrap().to_bytes();
                        let payload: Value = serde_json::from_slice(&incoming).unwrap();
                        assert!(
                            ids.contains(&payload["model"].as_str().unwrap()),
                            "{payload}"
                        );
                        assert_eq!(payload["stream"], true);
                        let (response, fragments) = mpsc::channel(16);
                        calls
                            .send(ModelCall {
                                headers,
                                payload,
                                authorization,
                                api_key,
                                api_version,
                                response,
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
                                .header("content-type", "text/event-stream")
                                .body(body)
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
    (endpoint, receive)
}

fn host_command(profile: &Path, web: &Path, endpoint: &str) -> Command {
    fixture_title_composition(profile);
    let mut command = raw_host_command(profile, web, endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    command
}

fn raw_host_command(profile: &Path, web: &Path, endpoint: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .arg(web)
        .env("HYDRA_HOME", profile)
        .env("HYDRA_AGENTS_HOME", profile.join("empty-agents"))
        .env_remove("HYDRA_BUNDLED_SKILL_DIR")
        .env_remove("HYDRA_PRIMARY_RUNTIME")
        .env_remove("HYDRA_PRIMARY_RUNTIME_INSTALL")
        .env_remove("HYDRA_OFFICE_ENGINE_ROOT")
        .env_remove("HYDRA_OFFICE_PDFINFO")
        .env_remove("HYDRA_OFFICE_PDFTOPPM")
        .env("HYDRA_RUST_CHAT_ENDPOINT", endpoint)
        .env("HYDRA_RUST_CHAT_MODEL", MODEL_ID)
        .env("HYDRA_TELEMETRY_DISABLED", "1")
        .env_remove("HYDRA_TELEMETRY_MODE")
        .env_remove("HYDRA_TELEMETRY_OTLP_URL")
        .env_remove("HYDRA_PRODUCT_ANALYTICS_OTLP_URL")
        .env_remove("HYDRA_PRODUCT_ANALYTICS_MAX_QUEUE_SIZE")
        .env_remove("HYDRA_PRODUCT_ANALYTICS_MAX_EXPORT_BATCH_SIZE")
        .env_remove("HYDRA_PRODUCT_ANALYTICS_SCHEDULED_DELAY_MS")
        .env_remove("HYDRA_PRODUCT_ANALYTICS_TIMEOUT_MS")
        .env_remove("HYDRA_PRODUCT_ANALYTICS_EXPORT_TIMEOUT_MS")
        .env_remove("HYDRA_PRODUCT_ANALYTICS_SHUTDOWN_TIMEOUT_MS")
        .env_remove("HYDRA_PRODUCT_ANALYTICS_MAX_REQUEST_BYTES")
        .env_remove("HYDRA_PERMISSION_MODE")
        .env("HYDRA_RUST_DESKTOP_INSTANCE", super::INSTANCE)
        .env_remove("HYDRA_RUST_CHAT_API_KEY")
        .env("PATH", profile.join("empty-path"))
        .env("HYDRA_DESKTOP_NODE", profile.join("unavailable-node"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn start_host(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    start_command(host_command(profile, web, endpoint)).await
}

async fn start_command(mut command: Command) -> (Child, String) {
    let mut child = command.spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();
    let line = timeout(WAIT, lines.next_line()).await.unwrap().unwrap();
    let Some(line) = line else {
        let output = child.wait_with_output().await.unwrap();
        panic!(
            "Host failed to open: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    (child, line.strip_prefix("hydra web: ").unwrap().to_owned())
}

async fn stop(mut child: Child) {
    drop(child.stdin.take().unwrap());
    let output = timeout(WAIT, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn crash(mut child: Child) {
    child.start_kill().unwrap();
    let output = timeout(WAIT, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        !output.status.success(),
        "forced Host termination must fail"
    );
}

async fn rpc(origin: &str, method: &str, id: &str, payload: Value) -> Value {
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap()
        .post(format!("{origin}/api/{method}"))
        .header("origin", origin)
        .json(&json!({"type":"client-request","method":method,"rpcId":id,"payload":payload}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(response["rpcId"], id);
    response["result"].clone()
}

async fn socket(origin: &str, path: &str) -> WebSocketStream<TcpStream> {
    let authority = origin.strip_prefix("http://").unwrap();
    let mut request = format!("ws://{authority}/api/{path}")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", origin.parse().unwrap());
    let stream = TcpStream::connect(authority).await.unwrap();
    let (stream, _) = timeout(WAIT, client_async(request, stream))
        .await
        .unwrap()
        .unwrap();
    stream
}

async fn next_frame(socket: &mut WebSocketStream<TcpStream>) -> Value {
    next_envelope(socket).await["payload"].clone()
}

async fn next_envelope(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let message = timeout(WAIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
    assert_eq!(value["type"], "server-request");
    assert_eq!(value["method"], value["payload"]["type"]);
    value
}

async fn next_event(socket: &mut WebSocketStream<TcpStream>) -> Value {
    loop {
        let frame = next_frame(socket).await;
        if frame["type"] == "session/event" {
            return frame["event"].clone();
        }
    }
}

fn prompt(session: &str, text: &str) -> Value {
    json!({"sessionId":session,"mode":"queue","content":[{"type":"text","text":text}],"clientTimeZone":"Asia/Saigon"})
}

async fn queue_action(origin: &str, session: &str, item: &Value, action: Value) -> Value {
    rpc(
        origin,
        "session.updateQueue",
        "queue-action",
        json!({"sessionId":session,"itemId":item["id"],"action":action}),
    )
    .await
}

async fn next_queue(socket: &mut WebSocketStream<TcpStream>, count: usize) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let frame = next_frame(socket).await;
            if frame["type"] == "session/queue" {
                let items = frame["items"].as_array().unwrap();
                if items.len() == count {
                    return items.clone();
                }
            }
        }
    })
    .await
    .unwrap()
}

use self::headless::responses;

fn working_directory_context(cwd: &Path) -> String {
    let canonical = fs::canonicalize(cwd)
        .unwrap()
        .into_os_string()
        .into_string()
        .unwrap();
    #[cfg(windows)]
    let canonical = if let Some(unc) = canonical.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        canonical
            .strip_prefix(r"\\?\")
            .unwrap_or(&canonical)
            .to_owned()
    };
    format!("Current runtime context. This snapshot supersedes earlier runtime-context snapshots.\n\nCurrent working directory: {}.", json!(canonical))
}

fn model_inputs(call: &ModelCall) -> Vec<&str> {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user" && !responses::is_time_context_message(message))
        .map(|message| message["content"].as_str().unwrap())
        .collect()
}

fn history_events(response: &Value) -> Vec<Value> {
    response["value"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["event"].clone())
        .collect()
}

fn transcript_path(profile: &Path, session: &str) -> PathBuf {
    fs::read_dir(profile.join("sessions"))
        .unwrap()
        .map(|dir| dir.unwrap().path().join(session).join("session.jsonl.zstd"))
        .find(|path| path.is_file())
        .unwrap()
}

fn checksummed_frame(event: Value) -> Vec<u8> {
    let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 0).unwrap();
    encoder.include_checksum(true).unwrap();
    writeln!(encoder, "{event}").unwrap();
    encoder.finish().unwrap()
}

fn normalized_fixture_image(profile: &Path, digest: &str) -> PathBuf {
    profile.join("attachments").join("v1").join("objects").join(&digest[..2]).join(digest)
}

fn allow_fixture_image_mutation(path: &Path) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(permissions.mode() | 0o200);
    }
    #[cfg(not(unix))]
    permissions.set_readonly(false);
    fs::set_permissions(path, permissions).unwrap();
}

fn private_document(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    }
}

/// Keyless fixtures select the fallback-only composition unless they declare a model title provider.
fn fixture_title_composition(profile: &Path) {
    use yaml_edit::Document;
    use yaml_rust2::{Yaml, YamlLoader};
    if !profile.is_dir() {
        return;
    }
    let path = profile.join("settings.yaml");
    let text = fs::read_to_string(&path).unwrap_or_default();
    let input = if text
        .lines()
        .all(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
    {
        format!("{text}\n{{}}\n")
    } else {
        text
    };
    let Ok(documents) = YamlLoader::load_from_str(&input) else {
        return;
    };
    let [Yaml::Hash(root)] = documents.as_slice() else {
        return;
    };
    if let Some(plugins) = root.get(&Yaml::String("plugins".into())) {
        let Yaml::Hash(plugins) = plugins else { return };
        if let Some(enabled) = plugins.get(&Yaml::String("enabled".into())) {
            let Yaml::Hash(enabled) = enabled else { return };
            if [
                "hydra-native:session-title-first-prompt-llm",
                "hydra-native:session-title-all-prompts-llm",
            ]
            .into_iter()
            .any(|name| enabled.contains_key(&Yaml::String(name.into())))
            {
                return;
            }
        }
    }
    if let Ok(mut value) = serde_json::from_str::<Value>(&input) {
        if value.get("plugins").is_none() {
            value["plugins"] = json!({});
        }
        if value["plugins"].get("enabled").is_none() {
            value["plugins"]["enabled"] = json!({});
        }
        value["plugins"]["enabled"]["hydra-native:session-title-first-prompt-llm"] = json!(false);
        value["plugins"]["enabled"]["hydra-native:session-title-all-prompts-llm"] = json!(false);
        private_document(&path, &format!("{value}\n"));
        return;
    }
    let document = input.parse::<Document>().expect("fixture YAML is editable");
    let root = document.as_mapping().unwrap();
    let empty = "{}".parse::<Document>().unwrap();
    if root.get_mapping("plugins").is_none() {
        root.set("plugins", empty.as_mapping().unwrap());
    }
    let plugins = root.get_mapping("plugins").unwrap();
    if plugins.get_mapping("enabled").is_none() {
        plugins.set("enabled", empty.as_mapping().unwrap());
    }
    let enabled = plugins.get_mapping("enabled").unwrap();
    enabled.set("hydra-native:session-title-first-prompt-llm", false);
    enabled.set("hydra-native:session-title-all-prompts-llm", false);
    private_document(&path, &document.to_string());
}

#[tokio::test]
async fn managed_credentials_and_model_discovery_feed_the_saved_provider_catalog() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native provider settings</title>",
    )
    .unwrap();
    fs::write(
        web.path().join(".env"),
        "export HYDRA_FIXTURE_CREDENTIAL='fixture-project#key'\n",
    )
    .unwrap();
    fs::write(
        profile.path().join(".env"),
        "HYDRA_FIXTURE_CREDENTIAL=fixture-user\nHYDRA_FIXTURE_USER_ONLY=fixture-user-only\n",
    )
    .unwrap();
    let secrets = profile.path().join(".credentials.yaml");
    let records = "records:\n  provider/fixture:\n    kind: grant\n    payload: {token: fixture-private-record} # owner record\n";
    private_document(&secrets, &format!("version: 1\nrefs:\n  HYDRA_FIXTURE_CREDENTIAL: fixture-old-auth\n  HYDRA_FIXTURE_FALLBACK: fixture-fallback-auth # keep comment\n{records}"));
    let settings_file = profile.path().join("settings.yaml");
    let unsupported = "    other:\n      api: anthropic-messages\n      baseURL: https://fixture.invalid\n      headers: {Authorization: fixture-private-header} # preserve route\n      models: [{id: hidden}]\n";
    fs::write(
        &settings_file,
        format!("# keep settings comment\nllm-pi-ai:\n  providers:\n{unsupported}"),
    )
    .unwrap();
    let (base, mut calls) = start_listing().await;
    let (draft_base, mut draft_calls) = start_listing().await;
    let target = format!("{base}/nested/v1/");
    let boot = || {
        let mut command = host_command(profile.path(), web.path(), "unused");
        command
            .current_dir(web.path())
            .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
            .env_remove("HYDRA_RUST_CHAT_MODEL")
            .env_remove("HYDRA_FIXTURE_CREDENTIAL")
            .env_remove("HYDRA_FIXTURE_FALLBACK")
            .env_remove("HYDRA_FIXTURE_USER_ONLY")
            .env("HYDRA_FIXTURE_INHERITED", "fixture-env-secret")
            .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
        start_command(command)
    };
    let (child, origin) = boot().await;
    let mut host_events = socket(&origin, "events.host").await;
    let description = rpc(&origin, "credentials.describe", "inspect", json!({"refs":["HYDRA_FIXTURE_CREDENTIAL","HYDRA_FIXTURE_USER_ONLY","HYDRA_FIXTURE_INHERITED"]})).await;
    assert_eq!(
        description["value"]["credentials"],
        json!({"HYDRA_FIXTURE_CREDENTIAL":{"configured":true,"source":"file","writable":true},
        "HYDRA_FIXTURE_USER_ONLY":{"configured":true,"source":"user-env","writable":true},"HYDRA_FIXTURE_INHERITED":{"configured":true,"source":"env","writable":false}})
    );
    assert!(!description.to_string().contains("fixture-old-auth"));
    assert_eq!(
        rpc(
            &origin,
            "credentials.set",
            "shadowed",
            json!({"ref":"HYDRA_FIXTURE_INHERITED","value":"new-value"})
        )
        .await["error"]["code"],
        "credential-rejected"
    );

    let result = rpc(&origin, "settings.describe", "settings", json!({})).await;
    let namespace = result["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "llm-pi-ai")
        .unwrap();
    assert!(namespace["value"]["providers"]
        .as_object()
        .unwrap()
        .is_empty());
    assert!(!result.to_string().contains("fixture-private-header"));
    let edit = rpc(&origin, "settings.mutate", "new-route", json!({"ns":"llm-pi-ai","expectedRevision":namespace["revision"],"ops":[
        {"op":"set","path":["providers","fixture"],"value":{"api":"openai-completions","baseURL":target,
            "apiKeyEnv":"HYDRA_FIXTURE_CREDENTIAL","apiKeyFallbackEnvs":["HYDRA_FIXTURE_FALLBACK"],"models":[{"id":"old"}]}}]})).await;
    assert_eq!(edit["ok"], true, "{edit}");
    assert_eq!(
        next_frame(&mut host_events).await,
        json!({"type":"host/remote-event","event":"settings/document-updated","args":["llm-pi-ai",edit["value"]["revision"]]})
    );
    assert!(fs::read_to_string(&settings_file)
        .unwrap()
        .contains(unsupported));
    let revision = &edit["value"]["revision"];
    let saved = fs::read_to_string(&settings_file).unwrap();
    let discovery = rpc(
        &origin,
        "llm.discoverModels",
        "stored-key",
        json!({"settingsNs":"llm-pi-ai","provider":"fixture"}),
    )
    .await;
    assert_eq!(discovery["ok"], true, "{discovery}");
    let models = &discovery["value"]["models"];
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-provider-discovery.json")).unwrap();
    assert_eq!(*models, expected);
    for key in ["fixture-old-auth", "fixture-fallback-auth"] {
        assert_eq!(
            timeout(WAIT, calls.recv()).await.unwrap().unwrap(),
            ("/nested/v1/models".into(), Some(format!("Bearer {key}")))
        );
    }
    assert_eq!(fs::read_to_string(&settings_file).unwrap(), saved);

    let draft = json!({"settingsNs":"llm-pi-ai","provider":"fixture","baseURL":format!("{draft_base}/draft")});
    assert_eq!(
        rpc(
            &origin,
            "llm.discoverModels",
            "changed-target",
            draft.clone()
        )
        .await["ok"],
        true
    );
    assert_eq!(
        timeout(WAIT, draft_calls.recv()).await.unwrap().unwrap(),
        ("/draft/models".into(), None)
    );
    let mut draft_with_key = draft;
    draft_with_key["apiKey"] = json!("fixture-one-shot");
    assert_eq!(
        rpc(&origin, "llm.discoverModels", "one-shot", draft_with_key).await["ok"],
        true
    );
    assert_eq!(
        timeout(WAIT, draft_calls.recv()).await.unwrap().unwrap(),
        (
            "/draft/models".into(),
            Some("Bearer fixture-one-shot".into())
        )
    );
    let invalid = rpc(
        &origin,
        "llm.discoverModels",
        "bad-endpoints",
        json!({"settingsNs":"llm-pi-ai","baseURL":format!("{draft_base}/bad")}),
    )
    .await;
    assert_eq!(invalid["error"]["code"], "model-discovery-failed");
    let applied = rpc(&origin, "settings.mutate", "use-listing", json!({"ns":"llm-pi-ai","expectedRevision":revision,"ops":[{"op":"set","path":["providers","fixture","models"],"value":models}]})).await;
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(
        next_frame(&mut host_events).await,
        json!({"type":"host/remote-event","event":"settings/document-updated","args":["llm-pi-ai",applied["value"]["revision"]]})
    );
    let catalog = rpc(&origin, "llm.models", "updated-catalog", json!({})).await;
    assert_eq!(model_group(&catalog, "fixture")["models"][0]["id"], "alpha");
    assert_eq!(model_group(&catalog, "fixture")["models"][1]["id"], "beta");
    assert!(fs::read_to_string(&settings_file)
        .unwrap()
        .contains(unsupported));

    let stored = rpc(
        &origin,
        "credentials.set",
        "rotate",
        json!({"ref":"HYDRA_FIXTURE_CREDENTIAL","value":"123456"}),
    )
    .await;
    assert_eq!(stored["ok"], true, "{stored}");
    assert_eq!(
        next_frame(&mut host_events).await,
        json!({"type":"host/remote-event","event":"credentials/reference-updated","args":["HYDRA_FIXTURE_CREDENTIAL"]})
    );
    assert_eq!(
        rpc(
            &origin,
            "llm.discoverModels",
            "rotated-key",
            json!({"settingsNs":"llm-pi-ai","provider":"fixture"})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        timeout(WAIT, calls.recv()).await.unwrap().unwrap(),
        ("/nested/v1/models".into(), Some("Bearer 123456".into()))
    );
    assert!(fs::read_to_string(&secrets).unwrap().contains(records));
    assert!(!fs::read_to_string(&secrets)
        .unwrap()
        .contains("fixture-one-shot"));
    let stored = rpc(
        &origin,
        "credentials.set",
        "multiline",
        json!({"ref":"HYDRA_FIXTURE_MISC","value":"first\nsecond # still a value\n"}),
    )
    .await;
    assert_eq!(stored["ok"], true, "{stored}");
    assert_eq!(
        rpc(
            &origin,
            "credentials.unset",
            "remove-managed",
            json!({"ref":"HYDRA_FIXTURE_CREDENTIAL"})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "credentials.describe",
            "revealed",
            json!({"refs":["HYDRA_FIXTURE_CREDENTIAL"]})
        )
        .await["value"]["credentials"]["HYDRA_FIXTURE_CREDENTIAL"]["source"],
        "project-env"
    );
    stop(child).await;

    let (child, origin) = boot().await;
    let listing = rpc(
        &origin,
        "llm.discoverModels",
        "persisted",
        json!({"settingsNs":"llm-pi-ai","provider":"fixture"}),
    )
    .await;
    assert_eq!(listing["value"]["models"], expected);
    assert_eq!(
        timeout(WAIT, calls.recv()).await.unwrap().unwrap(),
        (
            "/nested/v1/models".into(),
            Some("Bearer fixture-project#key".into())
        )
    );
    let old_text = fs::read_to_string(&secrets).unwrap();
    private_document(
        &secrets,
        "version: 1\nrefs:\n  HYDRA_FIXTURE_MISC: [fixture-invalid-secret",
    );
    let next = rpc(
        &origin,
        "credentials.set",
        "broken-file",
        json!({"ref":"HYDRA_FIXTURE_MISC","value":"fixture-attempted-write"}),
    )
    .await;
    assert_eq!(next["error"]["code"], "credential-rejected");
    assert!(!next.to_string().contains("fixture-invalid-secret"));
    assert!(!next.to_string().contains("fixture-attempted-write"));
    assert_eq!(
        rpc(
            &origin,
            "credentials.describe",
            "last-good-file",
            json!({"refs":["HYDRA_FIXTURE_MISC"]})
        )
        .await["value"]["credentials"]["HYDRA_FIXTURE_MISC"]["source"],
        "file"
    );
    assert!(fs::read_to_string(&secrets)
        .unwrap()
        .contains("fixture-invalid-secret"));
    private_document(&secrets, &old_text);
    stop(child).await;
}

#[tokio::test]
async fn native_profile_edits_defaults_and_records_model_switch_at_the_next_step() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native profile</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model_with_ids(&["alpha", "beta"]).await;
    let base = endpoint.strip_suffix("/chat/completions").unwrap();
    let config = format!("# Profile comment\nother-plugin:\n  marker: 'preserve me' # unrelated\nllm-pi-ai:\n  providers:\n    studio:\n      api: openai-completions\n      baseURL: {base}\n      apiKeyEnv: HYDRA_TEST_NO_PROFILE_KEY\n      apiKeyFallbackEnvs: [HYDRA_TEST_NATIVE_PROFILE_KEY]\n      models:\n        - id: alpha\n          maxTokens: 128\n        - id: beta\n          input: [text, image]\n    other-provider:\n      api: anthropic-messages\n      baseURL: {base}\n      models: [{{id: other, maxTokens: 0}}]\nagent-default-model:\n  provider: studio # provider comment\n  model: alpha # model comment\n");
    let file = profile.path().join("settings.yaml");
    fs::write(&file, &config).unwrap();
    fixture_title_composition(profile.path());
    let config = fs::read_to_string(&file).unwrap();
    let start = || {
        let mut command = host_command(profile.path(), web.path(), &endpoint);
        command
            .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
            .env_remove("HYDRA_RUST_CHAT_MODEL")
            .env_remove("HYDRA_TEST_NO_PROFILE_KEY")
            .env("HYDRA_TEST_NATIVE_PROFILE_KEY", "fixture-bearer")
            .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
        start_command(command)
    };
    let (child, origin) = start().await;
    let mut mux = socket(&origin, "events.mux").await;
    let settings = rpc(&origin, "settings.describe", "describe", json!({})).await;
    let revision = &settings["value"]["namespaces"][0]["revision"];
    assert_eq!(
        settings["value"]["namespaces"][0]["value"],
        json!({"provider":"studio","model":"alpha"})
    );
    let catalog = rpc(&origin, "llm.models", "catalog", json!({})).await;
    assert_eq!(model_group(&catalog, "studio")["models"][1]["id"], "beta");
    assert_eq!(catalog["value"]["failures"][0]["id"], "other-provider");
    let providers = rpc(&origin, "llm.providers", "providers", json!({})).await;
    assert!(providers["value"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|provider| provider["provider"] == "studio" && provider["active"] == true));
    for result in [settings.clone(), catalog, providers] {
        assert!(!result.to_string().contains("fixture-bearer"));
    }

    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    let session = created["value"]["sessionId"].as_str().unwrap();
    let select = |model| json!({"sessionId":session,"provider":"studio","model":model});
    let current = || json!({"sessionId":session});
    assert_eq!(
        rpc(&origin, "session.models", "initial-model", current()).await["value"]["current"]
            ["model"],
        "alpha"
    );
    assert_eq!(
        rpc(
            &origin,
            "session.selectModel",
            "missing-model",
            select("missing")
        )
        .await["error"]["code"],
        "model-unavailable"
    );
    let image = json!({"type":"image","data":PNG,"mediaType":"image/png"});
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "refused-image",
            json!({"sessionId":session,"mode":"queue","content":[image]})
        )
        .await["error"]["details"]["reason"],
        "MODEL_DOES_NOT_SUPPORT_IMAGES"
    );
    assert!(!profile.path().join("attachments").exists());
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "first",
            prompt(session, "first model")
        )
        .await["ok"],
        true
    );
    let alpha = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(alpha.payload["model"], "alpha");
    assert_eq!(alpha.payload["max_tokens"], 128);
    assert_eq!(
        alpha.authorization.as_deref(),
        Some("Bearer fixture-bearer")
    );
    assert_eq!(
        rpc(
            &origin,
            "session.selectModel",
            "choose-beta",
            select("beta")
        )
        .await["value"]["selected"]["model"],
        "beta"
    );
    let changed = fs::read_to_string(&file).unwrap();
    assert_eq!(changed, config.replace("model: alpha #", "model: beta #"));
    assert_eq!(rpc(&origin, "settings.update", "stale", json!({"ns":"agent-default-model","expectedRevision":revision,"patch":{"model":"alpha"}})).await["error"]["code"], "settings-conflict");
    assert_eq!(fs::read_to_string(&file).unwrap(), changed);

    let mut steer = prompt(session, "next model");
    steer["mode"] = json!("steer");
    steer["content"].as_array_mut().unwrap().push(image);
    assert_eq!(
        rpc(&origin, "session.prompt", "steer", steer).await["ok"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "session.selectModel",
            "choose-alpha-with-pending-image",
            select("alpha")
        )
        .await["value"]["selected"]["model"],
        "alpha"
    );
    assert_eq!(
        rpc(&origin, "session.selectModel", "return-to-beta", select("beta")).await["value"]["selected"]["model"],
        "beta"
    );
    alpha.answer("Alpha completed.").await;
    let beta = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(beta.payload["model"], "beta");
    assert!(beta.payload.get("max_tokens").is_none());
    beta.answer("Beta completed.").await;
    while next_event(&mut mux).await["type"] != "turn/end" {}
    let history = history_events(&rpc(&origin, "session.history", "history", current()).await);
    let headers: Vec<_> = history.iter().filter(|event| event["type"] == "request/header").map(|event| json!({"reason":event["data"]["reason"],"config":event["data"]["header"]["config"]})).collect();
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-model-switch.json")).unwrap();
    assert_eq!(json!(headers), expected);

    let settings = rpc(&origin, "settings.describe", "describe-beta", json!({})).await;
    let revision = &settings["value"]["namespaces"][0]["revision"];
    let update = rpc(&origin, "settings.mutate", "future-alpha", json!({"ns":"agent-default-model","expectedRevision":revision,"ops":[{"op":"set","path":["model"],"value":"alpha"}]})).await;
    assert_eq!(update["value"]["value"]["model"], "alpha");
    assert_eq!(fs::read_to_string(&file).unwrap(), config);
    assert_eq!(
        rpc(
            &origin,
            "settings.replace",
            "bad-value",
            json!({"ns":"agent-default-model","section":{"model":99}})
        )
        .await["error"]["code"],
        "settings-rejected"
    );
    stop(child).await;

    let (child, origin) = start().await;
    assert_eq!(
        rpc(&origin, "session.models", "saved-session", current()).await["value"]["current"]
            ["model"],
        "beta"
    );
    let new = rpc(
        &origin,
        "session.create",
        "fresh-session",
        json!({"cwd":web.path()}),
    )
    .await;
    assert_eq!(
        rpc(
            &origin,
            "session.models",
            "new-default",
            json!({"sessionId":new["value"]["sessionId"]})
        )
        .await["value"]["current"]["model"],
        "alpha"
    );
    let fresh = fs::read_to_string(&file).unwrap();
    fs::write(&file, "agent-default-model: [").unwrap();
    assert_eq!(
        rpc(&origin, "settings.describe", "last-good", json!({})).await["value"]["namespaces"][0]
            ["value"]["model"],
        "alpha"
    );
    assert_eq!(
        rpc(
            &origin,
            "settings.replace",
            "invalid-source",
            json!({"ns":"agent-default-model","section":{"model":"beta"}})
        )
        .await["error"]["code"],
        "settings-rejected"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "agent-default-model: [");
    fs::write(&file, fresh.replace("model: alpha #", "model: beta #")).unwrap();
    assert_eq!(
        rpc(&origin, "settings.describe", "external-write", json!({})).await["value"]["namespaces"]
            [0]["value"]["model"],
        "beta"
    );
    assert_eq!(
        rpc(
            &origin,
            "session.models",
            "same-blank",
            json!({"sessionId":new["value"]["sessionId"]})
        )
        .await["value"]["current"]["model"],
        "beta"
    );
    stop(child).await;
}

#[tokio::test]
async fn native_settings_write_creates_a_missing_document() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Empty settings</title>",
    )
    .unwrap();
    let (endpoint, _) = start_model().await;
    let (child, origin) =
        start_command(raw_host_command(profile.path(), web.path(), &endpoint)).await;
    let override_value = json!({"provider":"rust-chat-completions","model":MODEL_ID});
    let written = rpc(
        &origin,
        "settings.replace",
        "create-settings",
        json!({"ns":"agent-default-model","expectedRevision":0,"section":override_value}),
    )
    .await;
    assert_eq!(written["ok"], true, "{written}");
    assert_eq!(written["value"]["user"], override_value);
    assert!(profile.path().join("settings.yaml").is_file());
    assert!(!profile.path().join("settings.yaml.lock").exists());
    let acknowledged = rpc(&origin, "settings.mutate", "acknowledge-notice", json!({"ns":"ui-onboarding","expectedRevision":0,"ops":[{"op":"set","path":["welcomeNoticeVersion"],"value":"fixture-notice"}]})).await;
    assert_eq!(
        acknowledged["value"]["value"],
        json!({"welcomeNoticeVersion":"fixture-notice","deepseekOfficialDeclined":true})
    );
    let snapshot = rpc(&origin, "settings.describe", "joined", json!({})).await;
    assert_eq!(
        snapshot["value"]["namespaces"][0]["revision"],
        written["value"]["revision"]
    );
    assert_eq!(snapshot["value"]["namespaces"][1]["revision"], 1);
    stop(child).await;
}

#[tokio::test]
async fn image_prompt_persists_a_reference_and_replays_verified_bytes() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Native media</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let opened = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    let session = opened["value"]["sessionId"].as_str().unwrap();
    let image =
        json!({"type":"image","mediaType":"image/png","data":PNG,"name":r"C:\fixture\pixel.png"});
    let mut malformed = image.clone();
    malformed["mediaType"] = json!("image/jpeg");
    let mut mixed = prompt(session, "describe it");
    mixed["content"]
        .as_array_mut()
        .unwrap()
        .extend([image.clone(), malformed]);
    assert_eq!(
        rpc(&origin, "session.prompt", "invalid-mime", mixed).await["error"]["details"]["reason"],
        "IMAGE_TYPE_MISMATCH"
    );
    assert!(!profile.path().join("attachments").exists());
    assert!(calls.try_recv().is_err());
    let mut invalid = image.clone();
    invalid["data"] = json!(PNG.trim_end_matches('='));
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "invalid-base64",
            json!({"sessionId":session,"mode":"queue","content":[invalid]})
        )
        .await["error"]["details"]["reason"],
        "INVALID_IMAGE_BASE64"
    );

    let mut payload = prompt(session, "describe it");
    payload["content"].as_array_mut().unwrap().push(image);
    assert_eq!(
        rpc(&origin, "session.prompt", "with-image", payload.clone()).await["ok"],
        true
    );
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let expected = json!({"role":"user","content":[{"type":"text","text":"describe it"},{"type":"image_url","image_url":{"url":format!("data:image/webp;base64,{NORMALIZED_PNG_WEBP}")}}]});
    let recorded = history_events(
        &rpc(
            &origin,
            "session.history",
            "image-header",
            json!({"sessionId":session}),
        )
        .await,
    );
    let system = recorded
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"]["system"]
        .clone();
    assert!(system.as_str().is_some_and(|text| !text.is_empty()));
    assert_eq!(
        json!(responses::without_time_context(&call.payload["messages"])),
        json!([{"role":"system","content":system},expected,{"role":"user","content":working_directory_context(web.path())}])
    );
    let mut message = loop {
        let event = next_event(&mut mux).await;
        if event["type"] == "user/message" {
            break event["data"].clone();
        }
    };
    let reference = message["content"][1]["attachment"].clone();
    let attachment_id = reference["attachmentId"].as_str().unwrap();
    let media_request = json!({"sessionId":session,"attachmentId":attachment_id});
    let attachment = rpc(
        &origin,
        "session.attachment",
        "fetch",
        media_request.clone(),
    )
    .await;
    assert_eq!(
        attachment["value"],
        json!({"attachment":reference,"data":NORMALIZED_PNG_WEBP})
    );
    let other = rpc(
        &origin,
        "session.create",
        "other",
        json!({"cwd":web.path()}),
    )
    .await;
    let other_id = &other["value"]["sessionId"];
    assert_eq!(
        rpc(
            &origin,
            "session.attachment",
            "forbidden",
            json!({"sessionId":other_id,"attachmentId":attachment_id})
        )
        .await["error"]["details"]["reason"],
        "ATTACHMENT_NOT_REFERENCED"
    );
    let media = message["content"].take();
    assert_eq!(
        media,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-image-prompt.json"))
            .unwrap()
    );
    call.finish().await;
    while next_event(&mut mux).await["type"] != "turn/end" {}
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.create",
            "reopen",
            json!({"sessionId":session})
        )
        .await["ok"],
        true
    );
    let history = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(
        history["value"]["projections"]["values"]["imageLimits"]["mediaTypes"],
        json!(["image/png", "image/jpeg", "image/webp", "image/gif"])
    );
    let history_wire = history.to_string();
    assert!(!history_wire.contains(PNG) && !history_wire.contains(NORMALIZED_PNG_WEBP));
    assert_eq!(
        rpc(&origin, "session.prompt", "with-image", payload).await["ok"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "session.attachment",
            "fetch",
            media_request.clone()
        )
        .await,
        attachment
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "followup",
            prompt(session, "another question")
        )
        .await["ok"],
        true
    );
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let recorded = history_events(
        &rpc(
            &origin,
            "session.history",
            "image-replay-header",
            json!({"sessionId":session}),
        )
        .await,
    );
    let system = recorded
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"]["system"]
        .clone();
    assert!(system.as_str().is_some_and(|text| !text.is_empty()));
    assert_eq!(
        json!(responses::without_time_context(&call.payload["messages"])),
        json!([{"role":"system","content":system},expected,{"role":"user","content":working_directory_context(web.path())},{"role":"user","content":"another question"}])
    );
    call.finish().await;
    while next_event(&mut mux).await["type"] != "turn/end" {}

    let hash = attachment_id.strip_prefix("sha256:").unwrap();
    let object = profile
        .path()
        .join("attachments/v1/objects")
        .join(&hash[..2])
        .join(hash);
    let mut bytes = fs::read(&object).unwrap();
    bytes[0] ^= 1;
    allow_fixture_image_mutation(&object);
    fs::write(&object, bytes).unwrap();
    assert_eq!(
        rpc(&origin, "session.attachment", "corrupt", media_request).await["error"]["details"]
            ["reason"],
        "ATTACHMENT_CORRUPT"
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "needs-image",
            prompt(session, "again")
        )
        .await["ok"],
        true
    );
    loop {
        let event = next_event(&mut mux).await;
        if event["type"] == "turn/end" {
            assert_eq!(event["data"]["reason"]["kind"], "error");
            break;
        }
    }
    assert!(calls.try_recv().is_err());
    stop(child).await;
}

#[tokio::test]
async fn queued_raster_formats_load_before_claim_and_reach_the_model_in_order() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
    use std::io::Cursor;

    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Queued media</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    let session = created["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "active",
            prompt(session, "active")
        )
        .await["ok"],
        true
    );
    let held = timeout(WAIT, calls.recv()).await.unwrap().unwrap();

    while next_event(&mut mux).await["type"] != "user/message" {}
    let raster = DynamicImage::ImageRgb8(RgbImage::from_pixel(2, 3, Rgb([21, 44, 172])));
    let mut uploads = Vec::new();
    for (format, media_type) in [
        (ImageFormat::Png, "image/png"),
        (ImageFormat::Jpeg, "image/jpeg"),
        (ImageFormat::WebP, "image/webp"),
        (ImageFormat::Gif, "image/gif"),
    ] {
        let mut buffer = Cursor::new(Vec::new());
        raster.write_to(&mut buffer, format).unwrap();
        let data = STANDARD.encode(buffer.into_inner());
        uploads.push(json!({"type":"image","mediaType":media_type,"data":data}));
    }
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "images",
            json!({"sessionId":session,"mode":"queue","content":uploads})
        )
        .await["ok"],
        true
    );
    let queue = next_queue(&mut mux, 1).await;
    let content = queue[0]["message"]["content"].as_array().unwrap();
    assert_eq!(content.len(), 4);
    let mut expected = Vec::new();
    for (part, upload) in content.iter().zip(&uploads) {
        let reference = &part["attachment"];
        assert_eq!(reference["width"], 2);
        assert_eq!(reference["height"], 3);
        let normalized_gif = upload["mediaType"] == "image/gif";
        let media_type = if normalized_gif {
            "image/webp"
        } else {
            upload["mediaType"].as_str().unwrap()
        };
        assert_eq!(reference["mediaType"], media_type);
        let fetch = rpc(
            &origin,
            "session.attachment",
            "fetch",
            json!({"sessionId":session,"attachmentId":reference["attachmentId"]}),
        )
        .await;
        let data = fetch["value"]["data"].as_str().unwrap();
        if normalized_gif {
            assert_ne!(data, upload["data"].as_str().unwrap());
            let decoded = image::load_from_memory(&STANDARD.decode(data).unwrap()).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (2, 3));
            assert!(decoded.to_rgb8().pixels().all(|pixel| pixel
                .0
                .iter()
                .zip([21u8, 44, 172])
                .all(|(actual, expected)| actual.abs_diff(expected) <= 16)));
        } else {
            assert_eq!(data, upload["data"].as_str().unwrap());
        }
        expected.push(json!({"type":"image_url","image_url":{"url":format!("data:{media_type};base64,{data}")}}));
    }
    assert!(calls.try_recv().is_err());
    held.answer("Ready for queued images.").await;
    let queued = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        queued.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"],
        json!(expected)
    );
    queued.answer("Images processed.").await;
    while next_event(&mut mux).await["type"] != "turn/end" {}
    while next_event(&mut mux).await["type"] != "turn/end" {}
    stop(child).await;
}

#[tokio::test]
async fn native_queue_edits_and_steering_preserve_turn_order() {
    let root = tempfile::tempdir().unwrap();
    let web = root.path().join("web");
    let profile = root.path().join("profile");
    fs::create_dir(&web).unwrap();
    fs::create_dir(&profile).unwrap();
    fs::write(web.join("index.html"), "<title>Native queue</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(&profile, &web, &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let created = rpc(&origin, "session.create", "create", json!({"cwd":web})).await;
    let session = created["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "initial",
            prompt(session, "first")
        )
        .await["ok"],
        true
    );
    let first = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let directory = working_directory_context(&web);
    assert_eq!(model_inputs(&first), ["first", directory.as_str()]);
    first
        .event(json!({"choices":[{"delta":{"content":"partial"}}]}))
        .await;
    while next_event(&mut mux).await["data"]["chunk"]["type"] != "text-delta" {}

    for text in ["edit me", "remove me", "promote me", "leave queued"] {
        assert_eq!(
            rpc(&origin, "session.prompt", text, prompt(session, text)).await["ok"],
            true
        );
    }
    let items = next_queue(&mut mux, 4).await;
    assert!(items.iter().all(|item| item["placement"] == "queued"));
    assert_eq!(
        queue_action(
            &origin,
            session,
            &items[0],
            json!({"kind":"edit","content":[{"type":"text","text":"edited"}]})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "edit me",
            prompt(session, "edit me")
        )
        .await["ok"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "edit me",
            prompt(session, "edited")
        )
        .await["error"]["code"],
        "bad-request"
    );
    assert_eq!(
        queue_action(&origin, session, &items[1], json!({"kind":"remove"})).await["ok"],
        true
    );
    assert_eq!(
        queue_action(&origin, session, &items[1], json!({"kind":"remove"})).await["error"]["code"],
        "queue-item-not-found"
    );
    let mut direct = prompt(session, "direct steering");
    direct["mode"] = json!("steer");
    assert_eq!(
        rpc(&origin, "session.prompt", "steer", direct).await["ok"],
        true
    );
    assert_eq!(
        queue_action(&origin, session, &items[2], json!({"kind":"steer"})).await["ok"],
        true
    );

    let mut reconnect = socket(&origin, "events.mux").await;
    let pending = next_queue(&mut reconnect, 4).await;
    assert_eq!(pending[0]["id"], items[0]["id"]);
    assert_eq!(pending[0]["message"]["content"][0]["text"], "edited");
    assert_eq!(pending[1]["id"], items[3]["id"]);
    assert_eq!(
        pending[2]["message"]["content"][0]["text"],
        "direct steering"
    );
    assert_eq!(pending[3]["id"], items[2]["id"]);
    assert_eq!(pending[3]["placement"], "steering");
    assert!(calls.try_recv().is_err());

    first.answer("First completed.").await;
    let steered = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        model_inputs(&steered),
        ["first", directory.as_str(), "direct steering", "promote me"]
    );
    steered.answer("Steering completed.").await;
    let edited = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        model_inputs(&edited),
        ["first", directory.as_str(), "direct steering", "promote me", "edited"]
    );
    edited.answer("Edited completed.").await;
    let last = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        model_inputs(&last),
        [
            "first",
            directory.as_str(),
            "direct steering",
            "promote me",
            "edited",
            "leave queued"
        ]
    );
    last.answer("Queue completed.").await;
    timeout(WAIT, async {
        loop {
            let event = next_event(&mut mux).await;
            if event["type"] == "turn/end" && event["data"]["turn"] == 3 {
                break;
            }
        }
    })
    .await
    .unwrap();
    let history = history_events(
        &rpc(
            &origin,
            "session.history",
            "history",
            json!({"sessionId":session}),
        )
        .await,
    );
    let transcript = history
        .iter()
        .filter_map(|event| {
            let event_type = event["type"].as_str().unwrap();
            let data = &event["data"];
            let entry = match event_type {
                "agent/inbox/spliced" => {
                    let mut splice = data.clone();
                    splice["inserted"] = json!(data["inserted"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|message| &message["content"][0]["text"])
                        .collect::<Vec<_>>());
                    splice
                }
                "user/message" if data["source"]["kind"] != "time-context" => {
                    let text = &data["content"][0]["text"];
                    if text.as_str() == Some(directory.as_str()) {
                        assert_eq!(data["source"]["plugin"], "@hydraharness/harness-system-prompt");
                        assert_eq!(data["source"]["sections"][0]["name"], "working-directory:current");
                        json!("$WORKING_DIRECTORY_CONTEXT")
                    } else {
                        text.clone()
                    }
                },
                "turn/start" | "turn/end" | "step/start" | "step/end" => data.clone(),
                _ => return None,
            };
            Some(format!("{event_type} {entry}\n"))
        })
        .collect::<String>();
    assert_eq!(
        transcript,
        include_str!("../snapshots/native-chat-queue.txt")
    );
    stop(child).await;
}

#[tokio::test]
async fn canceled_queue_reopens_without_spending_until_a_new_prompt() {
    let root = tempfile::tempdir().unwrap();
    let web = root.path().join("web");
    let profile = root.path().join("profile");
    fs::create_dir(&web).unwrap();
    fs::create_dir(&profile).unwrap();
    fs::write(
        web.join("index.html"),
        "<title>Restart pending queue</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(&profile, &web, &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let created = rpc(&origin, "session.create", "create", json!({"cwd":web})).await;
    let session = created["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "active",
            prompt(session, "active")
        )
        .await["ok"],
        true
    );
    let held = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    for (id, text) in [("saved", "saved input"), ("discard", "discard input")] {
        assert_eq!(
            rpc(&origin, "session.prompt", id, prompt(session, text)).await["ok"],
            true
        );
    }
    let pending = next_queue(&mut mux, 2).await;
    assert_eq!(
        rpc(
            &origin,
            "session.cancel",
            "cancel",
            json!({"sessionId":session})
        )
        .await["ok"],
        true
    );
    timeout(WAIT, async {
        loop {
            let event = next_event(&mut mux).await;
            if event["type"] == "turn/end" {
                assert_eq!(event["data"]["reason"]["kind"], "aborted");
                break;
            }
        }
    })
    .await
    .unwrap();
    drop(held);
    stop(child).await;

    let (restarted, origin) = start_host(&profile, &web, &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.create",
            "reopen",
            json!({"sessionId":session})
        )
        .await["value"]["sessionId"],
        session
    );
    assert_eq!(next_queue(&mut mux, 2).await, pending);
    assert_eq!(
        queue_action(&origin, session, &pending[0], json!({"kind":"steer"})).await["error"]["code"],
        "steer-unavailable"
    );
    assert_eq!(
        queue_action(
            &origin,
            session,
            &pending[0],
            json!({"kind":"edit","content":[{"type":"text","text":"saved edited"}]})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        queue_action(&origin, session, &pending[1], json!({"kind":"remove"})).await["ok"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "discard",
            prompt(session, "discard input")
        )
        .await["ok"],
        true
    );
    assert!(timeout(Duration::from_millis(200), calls.recv())
        .await
        .is_err());
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "wake",
            prompt(session, "fresh input")
        )
        .await["ok"],
        true
    );
    let saved = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let directory = working_directory_context(&web);
    assert_eq!(model_inputs(&saved), ["active", directory.as_str(), "saved edited"]);
    saved.answer("Saved input completed.").await;
    let fresh = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(
        model_inputs(&fresh),
        ["active", directory.as_str(), "saved edited", "fresh input"]
    );
    fresh.answer("Fresh input completed.").await;
    timeout(WAIT, async {
        loop {
            let event = next_event(&mut mux).await;
            if event["type"] == "turn/end" && event["data"]["turn"] == 3 {
                break;
            }
        }
    })
    .await
    .unwrap();
    stop(restarted).await;
}

#[tokio::test]
async fn native_model_streams_durable_turns_and_replays_after_restart() {
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Native chat</title>").unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let mut host = socket(&origin, "events.host").await;
    let result = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    let session = result["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        next_frame(&mut mux).await,
        json!({"type":"session/subscribed","sessionId":session,"lastSeq":-1})
    );
    assert_eq!(next_frame(&mut host).await["type"], "host/session-added");
    assert_eq!(
        rpc(
            &origin,
            "session.models",
            "model",
            json!({"sessionId":session})
        )
        .await["value"]["current"]["model"],
        MODEL_ID
    );
    let first = prompt(session, "Xin chào");
    assert_eq!(
        rpc(&origin, "session.prompt", "first", first.clone()).await["value"]["accepted"],
        true
    );
    assert_eq!(next_frame(&mut host).await["running"], true);
    assert_eq!(
        rpc(&origin, "session.prompt", "first", first.clone()).await["value"]["accepted"],
        true
    );
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let recorded = history_events(
        &rpc(
            &origin,
            "session.history",
            "stream-header",
            json!({"sessionId":session}),
        )
        .await,
    );
    let system = recorded
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"]["system"]
        .clone();
    assert!(system.as_str().is_some_and(|text| !text.is_empty()));
    let clock = recorded.iter().find(|event| event["type"] == "user/message" && event["data"]["source"]["kind"] == "time-context").unwrap();
    let clock = json!({"role":"user","content":clock["data"]["content"][0]["text"]});
    let directory = json!({"role":"user","content":working_directory_context(web.path())});
    assert_eq!(
        call.payload["messages"],
        json!([{"role":"system","content":system},{"role":"user","content":"Xin chào"},directory,clock])
    );
    call.send("data: {\"choices\":[{\"delta\":{\"content\":\"Chào")
        .await;
    call.send(" bạn\"}}]}\n\n").await;
    let mut streamed = Vec::new();
    loop {
        let event = next_event(&mut mux).await;
        let delta = event["data"]["chunk"]["type"] == "text-delta";
        streamed.push(event);
        if delta {
            break;
        }
    }
    let during = rpc(
        &origin,
        "session.history",
        "during",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(history_events(&during), streamed);
    call.finish().await;
    loop {
        let event = next_event(&mut mux).await;
        let done = event["type"] == "turn/end";
        streamed.push(event);
        if done {
            break;
        }
    }
    assert_eq!(next_frame(&mut host).await["running"], false);
    assert_eq!(
        streamed.last().unwrap()["data"]["reason"]["kind"],
        "completed"
    );
    stop(child).await;

    let transcript = transcript_path(profile.path(), session);
    let committed = fs::read(&transcript).unwrap();
    let mut tail = checksummed_frame(json!({"type":"session/title","seq":streamed.len(),
        "time":0,"data":{"title":"Uncommitted tail"}}));
    tail.truncate(tail.len() - 2);
    let interrupted_bytes = [committed.as_slice(), &tail].concat();
    fs::write(&transcript, &interrupted_bytes).unwrap();

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let history = rpc(
        &origin,
        "session.history",
        "reopen",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(history_events(&history), streamed);
    assert_eq!(fs::read(&transcript).unwrap(), interrupted_bytes);
    assert_eq!(
        rpc(&origin, "session.prompt", "first", first).await["value"]["accepted"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "first",
            prompt(session, "changed")
        )
        .await["error"]["code"],
        "bad-request"
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "second",
            prompt(session, "Tiếp tục")
        )
        .await["value"]["accepted"],
        true
    );
    let interrupted = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(fs::read(&transcript).unwrap().starts_with(&committed));
    let recorded = history_events(
        &rpc(
            &origin,
            "session.history",
            "stream-replay-header",
            json!({"sessionId":session}),
        )
        .await,
    );
    let system = recorded
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"]["system"]
        .clone();
    assert!(system.as_str().is_some_and(|text| !text.is_empty()));
    assert_eq!(
        interrupted.payload["messages"],
        json!([
            {"role":"system","content":system},{"role":"user","content":"Xin chào"},directory,clock,{"role":"assistant","content":"Chào bạn"},{"role":"user","content":"Tiếp tục"}
        ])
    );
    crash(child).await;
    drop(interrupted);

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "third",
            prompt(session, "Gửi tiếp")
        )
        .await["value"]["accepted"],
        true
    );
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let history = rpc(
        &origin,
        "session.history",
        "repair",
        json!({"sessionId":session}),
    )
    .await;
    let recorded = history_events(&history);
    let system = recorded
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"]["system"]
        .clone();
    assert!(system.as_str().is_some_and(|text| !text.is_empty()));
    assert_eq!(
        call.payload["messages"],
        json!([
            {"role":"system","content":system},{"role":"user","content":"Xin chào"},directory,clock,{"role":"assistant","content":"Chào bạn"},
            {"role":"user","content":"Tiếp tục"},{"role":"user","content":"Gửi tiếp"}
        ])
    );
    assert!(history_events(&history)
        .iter()
        .any(|event| event["type"] == "turn/end"
            && event["data"]["turn"] == 2
            && event["data"]["reason"]["kind"] == "interrupted"));
    call.event(json!({"choices":[{"delta":{"content":"Đang trả lời"}}]}))
        .await;
    while next_event(&mut mux).await["data"]["chunk"]["type"] != "text-delta" {}
    assert_eq!(
        rpc(
            &origin,
            "session.cancel",
            "cancel",
            json!({"sessionId":session})
        )
        .await["value"]["accepted"],
        true
    );
    let aborted = timeout(WAIT, async {
        loop {
            let event = next_event(&mut mux).await;
            if event["type"] == "turn/end" {
                return event;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        aborted["data"]["reason"],
        json!({"kind":"aborted","reason":{"kind":"user"}})
    );
    let cancelled = history_events(
        &rpc(
            &origin,
            "session.history",
            "cancelled",
            json!({"sessionId":session}),
        )
        .await,
    );
    assert!(cancelled
        .iter()
        .any(|event| event["type"] == "assistant/message" && event["data"]["interrupted"] == true));
    stop(child).await;

    let mut corrupt = checksummed_frame(json!({"type":"session/title","seq":cancelled.len(),
        "time":0,"data":{"title":"Corrupt full frame"}}));
    *corrupt.last_mut().unwrap() ^= 0xff;
    let corrupted_bytes = [fs::read(&transcript).unwrap(), corrupt].concat();
    fs::write(&transcript, &corrupted_bytes).unwrap();
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    assert_eq!(
        rpc(
            &origin,
            "session.history",
            "corrupt-read",
            json!({"sessionId":session})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "corrupt-write",
            prompt(session, "do not rewrite")
        )
        .await["ok"],
        false
    );
    assert_eq!(fs::read(&transcript).unwrap(), corrupted_bytes);
    stop(child).await;
}

#[tokio::test]
async fn native_chat_rejects_an_existing_profile_without_a_writer_marker() {
    let profile = tempfile::tempdir().unwrap();
    fs::write(profile.path().join("index.html"), "existing data").unwrap();
    let result = timeout(
        WAIT,
        raw_host_command(
            profile.path(),
            profile.path(),
            "http://127.0.0.1:9/v1/chat/completions",
        )
        .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("dedicated profile"));
    assert!(!profile.path().join("sessions").exists());
}

#[tokio::test]
async fn native_workspace_registry_reopens_a_project_chat_and_hides_expired_blank_sessions() {
    let web = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let project = web.path().join("Dự án thử");
    fs::create_dir(&project).unwrap();
    fs::write(web.path().join("index.html"), "<title>Workspace</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let mut host = socket(&origin, "events.host").await;
    let empty = rpc(&origin, "workspace.list", "empty", json!({})).await;
    assert_eq!(empty["value"]["items"], json!([]));

    let created = rpc(
        &origin,
        "workspace.create",
        "project",
        json!({"path":project}),
    )
    .await;
    assert_eq!(created["value"]["created"], true, "{created}");
    let workspace = &created["value"]["workspace"];
    let id = workspace["workspaceId"].as_str().unwrap();
    assert_eq!(next_frame(&mut host).await["workspace"], *workspace);
    assert_eq!(next_frame(&mut host).await["workspaceIds"], json!([id]));
    let repeated = rpc(
        &origin,
        "workspace.create",
        "same-path",
        json!({"path":project.join(".")}),
    )
    .await;
    assert_eq!(
        repeated["value"],
        json!({"workspace":workspace,"created":false})
    );
    let failed = rpc(
        &origin,
        "session.create",
        "missing",
        json!({"workspaceId":"missing"}),
    )
    .await;
    assert_eq!(failed["error"]["code"], "workspace-not-found");

    let chat = rpc(&origin, "session.create", "chat", json!({"workspaceId":id})).await;
    let session = chat["value"]["sessionId"].as_str().unwrap();
    assert_eq!(next_frame(&mut host).await["sessionId"], session);
    assert_eq!(
        next_frame(&mut host).await["workspace"]["sessionIds"],
        json!([session])
    );
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "send",
            prompt(session, "Remember the workspace")
        )
        .await["value"]["accepted"],
        true
    );
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    call.event(json!({"choices":[{"delta":{"content":"Saved"}}]}))
        .await;
    call.finish().await;
    timeout(WAIT, async {
        while next_event(&mut mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();

    let standalone = rpc(
        &origin,
        "session.create",
        "standalone",
        json!({"projectless":true}),
    )
    .await;
    let standalone = standalone["value"]["sessionId"].as_str().unwrap();
    let before = rpc(&origin, "workspace.list", "before", json!({})).await;
    let rows = before["value"]["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["kind"], "task");
    assert_eq!(rows[0]["sessionIds"], json!([standalone]));
    let task_path = Path::new(rows[0]["path"].as_str().unwrap());
    assert!(task_path.is_dir());
    assert_eq!(
        task_path.canonicalize().unwrap().parent(),
        Some(
            profile
                .path()
                .join("tasks")
                .canonicalize()
                .unwrap()
                .as_path()
        )
    );
    assert_eq!(rows[1]["sessionIds"], json!([session]));
    while next_frame(&mut host).await["type"] != "host/workspace-order-changed" {}
    let archive = |value: &str| json!({"sessionId":value});
    let unknown = rpc(
        &origin,
        "workspace.archiveSession",
        "missing",
        archive("missing"),
    )
    .await;
    assert_eq!(unknown["error"]["code"], "session-not-found");
    let result = rpc(
        &origin,
        "workspace.archiveSession",
        "archive",
        archive(session),
    )
    .await;
    assert_eq!(result["value"]["archivedSessionIds"], json!([session]));
    assert_eq!(
        next_frame(&mut host).await,
        json!({
            "type":"host/archived-sessions-changed","archivedSessionIds":[session]
        })
    );
    let registry = profile.path().join("storages").join("workspace.json");
    let committed = fs::read(&registry).unwrap();
    assert_eq!(
        rpc(
            &origin,
            "workspace.archiveSession",
            "archive-again",
            archive(session)
        )
        .await,
        result
    );
    assert_eq!(fs::read(&registry).unwrap(), committed);
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let result = rpc(&origin, "workspace.list", "after", json!({})).await;
    let rows = result["value"]["items"].as_array().unwrap();
    assert_eq!(rows[0]["sessionIds"], json!([]));
    assert_eq!(rows[1]["sessionIds"], json!([session]));
    assert_eq!(result["value"]["archivedSessionIds"], json!([session]));
    let mut host = socket(&origin, "events.host").await;
    let unarchived = rpc(
        &origin,
        "workspace.unarchiveSession",
        "restore",
        archive(session),
    )
    .await;
    assert_eq!(unarchived["value"]["archivedSessionIds"], json!([]));
    assert_eq!(
        next_frame(&mut host).await,
        json!({
            "type":"host/archived-sessions-changed","archivedSessionIds":[]
        })
    );
    let reopened = rpc(
        &origin,
        "session.create",
        "reopen",
        json!({"sessionId":session,"workspaceId":id}),
    )
    .await;
    assert_eq!(reopened["value"]["sessionId"], session);
    stop(child).await;
}

#[tokio::test]
async fn native_todo_tool_persists_the_result_and_continues_the_model() {
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Native tools</title>").unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let mut mux = socket(&origin, "events.mux").await;
    let item = json!({"content":"Verify the migration","status":"in_progress"});
    let result = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    let session = result["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "tool",
            prompt(session, "Track the work")
        )
        .await["value"]["accepted"],
        true
    );
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(call.payload["tools"][0]["function"]["name"], "todo_write");
    let recorded = history_events(
        &rpc(
            &origin,
            "session.history",
            "todo-header",
            json!({"sessionId":session}),
        )
        .await,
    );
    let system = recorded
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"]["system"]
        .clone();
    assert!(system.as_str().is_some_and(|text| !text.is_empty()));
    assert_eq!(
        json!(responses::without_time_context(&call.payload["messages"])),
        json!([{"role":"system","content":system},{"role":"user","content":"Track the work"},{"role":"user","content":working_directory_context(web.path())}])
    );
    call.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_fixture","function":{"name":"todo_write","arguments":"{\"todos\":["}}]}}]})).await;
    call.event(json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":format!("{item}]}}")}}]},"finish_reason":"tool_calls"}]})).await;
    call.send("data: [DONE]\n\n").await;

    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    let recorded = history_events(
        &rpc(
            &origin,
            "session.history",
            "todo-result-header",
            json!({"sessionId":session}),
        )
        .await,
    );
    let system = recorded
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .unwrap()["data"]["header"]["system"]
        .clone();
    assert!(system.as_str().is_some_and(|text| !text.is_empty()));
    assert_eq!(
        json!(responses::without_time_context(&call.payload["messages"])),
        json!([
            {"role":"system","content":system},{"role":"user","content":"Track the work"},{"role":"user","content":working_directory_context(web.path())},
            {"role":"assistant","content":null,"tool_calls":[{"id":"call_fixture","type":"function","function":{"name":"todo_write","arguments":format!("{{\"todos\":[{item}]}}")}}]},
            {"role":"tool","tool_call_id":"call_fixture","content":"Updated todo list: 0 pending, 1 in progress, 0 completed."}
        ])
    );
    call.event(json!({"choices":[{"delta":{"content":"Đã cập nhật."}}]}))
        .await;
    call.finish().await;
    let projection = timeout(WAIT, async {
        let mut seen = Value::Null;
        loop {
            let frame = next_frame(&mut mux).await;
            if frame["type"] == "session/projection"
                && frame["key"] == "todos"
                && !frame["value"].is_null()
            {
                seen = frame["value"].clone();
            }
            if frame["event"]["type"] == "turn/end" {
                return seen;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(projection, json!([item]));
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let history = rpc(
        &origin,
        "session.history",
        "reopen-tool",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(
        history["value"]["projections"]["values"]["todos"],
        projection
    );
    assert!(history_events(&history)
        .iter()
        .any(|event| event["type"] == "tool/result"
            && event["data"]["message"]["content"][0]["isError"] == false));
    stop(child).await;
}
