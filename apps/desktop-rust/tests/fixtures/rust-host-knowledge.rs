//! Exercise canonical knowledge tools, vault identity and real approval through the assembled Host.

use super::*;
use http_body_util::Full;
use std::sync::{Arc, Mutex};

const ROOT: &str = "Hydra Website Knowledge";
const MARKER: &str = "Hydra Website Knowledge/Hydra MCP Vault Identity.md";
const FEATURE: &str = "Hydra Website Knowledge/Features/Login";
const CASE: &str = "Hydra Website Knowledge/Test Cases/Login";
const SOURCE: &str = "Hydra Website Knowledge/Supporting Notes/Source";
const SOURCE_BODY: &str = "# Source\nApproved browser evidence.\n";
const CASE_BODY: &str = "type: uat-test-case\n# Login\nContext: signed-out user. Action: sign in. Expected: dashboard.\n";

struct Vault {
    root: tempfile::TempDir,
    endpoint: String,
    calls: Arc<Mutex<Vec<(String, String)>>>,
    profile: Arc<Mutex<Option<PathBuf>>>,
    listener: tokio::task::JoinHandle<()>,
}
impl Drop for Vault {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

fn vault_path(root: &Path, path: &str) -> Option<PathBuf> {
    let relative = Path::new(path);
    (path.starts_with(&format!("{ROOT}/"))
        && path.ends_with(".md")
        && relative
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_))))
    .then(|| root.join(relative))
}

async fn vault(mismatch_marker: bool) -> Vault {
    let root = tempfile::tempdir().unwrap();
    for (path,body) in [
        (MARKER,"# Intended fixture vault\n"),
        ("Hydra Website Knowledge/Features/Login.md","type: uat-feature\n# Login\nLogin provides the sign-in page.\n[[Test Cases/Login|Case]] [[Supporting Notes/Source|Source]]\n"),
        ("Hydra Website Knowledge/Test Cases/Login.md",CASE_BODY),
        ("Hydra Website Knowledge/Supporting Notes/Source.md",SOURCE_BODY),
    ] {
        let path=root.path().join(path);fs::create_dir_all(path.parent().unwrap()).unwrap();fs::write(path,body).unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/mcp/", listener.local_addr().unwrap());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let profile = Arc::new(Mutex::new(None::<PathBuf>));
    let receipt_profile = Arc::clone(&profile);
    let observed = Arc::clone(&calls);
    let directory = root.path().to_owned();
    let task = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let observed = Arc::clone(&observed);
            let directory = directory.clone();
            let receipt_profile = Arc::clone(&receipt_profile);
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let observed = Arc::clone(&observed);
                    let directory = directory.clone();
                    let receipt_profile = Arc::clone(&receipt_profile);
                    async move {
                        let response = |status, value: Value| {
                            Ok::<_, Infallible>(
                                Response::builder()
                                    .status(status)
                                    .header("content-type", "application/json")
                                    .body(Full::new(Bytes::from(value.to_string())))
                                    .unwrap(),
                            )
                        };
                        assert_eq!(request.uri().path(), "/mcp/");
                        assert_eq!(
                            request.headers()["authorization"],
                            "Bearer knowledge-fixture-key"
                        );
                        if request.method() != "POST" {
                            return response(405, Value::Null);
                        }
                        let data: Value = serde_json::from_slice(
                            &request.into_body().collect().await.unwrap().to_bytes(),
                        )
                        .unwrap();
                        let method = data["method"].as_str().unwrap();
                        let result = match method {
                            "initialize" => {
                                json!({"protocolVersion":"2025-11-25","serverInfo":{"name":"knowledge-vault-fixture","version":"1"},"capabilities":{"tools":{}}})
                            }
                            "notifications/initialized" => return response(202, Value::Null),
                            "tools/call" => {
                                let name = data["params"]["name"].as_str().unwrap();
                                let args = &data["params"]["arguments"];
                                observed.lock().unwrap().push((
                                    name.into(),
                                    args["path"].as_str().unwrap_or_default().into(),
                                ));
                                let payload = match name {
                                    "vault_read" => {
                                        let path = args["path"].as_str().unwrap();
                                        let Some(target) = vault_path(&directory, path) else {
                                            panic!("knowledge requested an unconfined fixture path")
                                        };
                                        match fs::read_to_string(target) {
                                            Ok(content) => {
                                                json!({"path":if mismatch_marker&&path==MARKER{"wrong-marker.md"}else{path},"content":content})
                                            }
                                            Err(_) => {
                                                return response(
                                                    200,
                                                    json!({"jsonrpc":"2.0","id":data["id"],"result":{"isError":true,"content":[{"type":"text","text":"File not found"}]}}),
                                                )
                                            }
                                        }
                                    }
                                    "search_simple" => {
                                        assert_eq!(args["contextLength"], 180);
                                        let query = args["query"].as_str().unwrap().to_lowercase();
                                        let mut results = Vec::new();
                                        let mut pending = vec![directory.join(ROOT)];
                                        while let Some(parent) = pending.pop() {
                                            for child in fs::read_dir(parent).unwrap() {
                                                let child = child.unwrap();
                                                if child.file_type().unwrap().is_dir() {
                                                    pending.push(child.path());
                                                } else if child
                                                    .path()
                                                    .extension()
                                                    .is_some_and(|ext| ext == "md")
                                                {
                                                    let filename = child
                                                        .path()
                                                        .strip_prefix(&directory)
                                                        .unwrap()
                                                        .to_string_lossy()
                                                        .replace('\\', "/");
                                                    let body =
                                                        fs::read_to_string(child.path()).unwrap();
                                                    if format!("{filename}\n{body}")
                                                        .to_lowercase()
                                                        .contains(&query)
                                                    {
                                                        results.push(json!({"filename":filename,"matches":[{"context":body}]}));
                                                    }
                                                }
                                            }
                                        }
                                        Value::Array(results)
                                    }
                                    "vault_write" => {
                                        let profile = receipt_profile
                                            .lock()
                                            .unwrap()
                                            .clone()
                                            .expect("fixture owns a native session profile");
                                        let bytes = zstd::stream::decode_all(
                                            fs::File::open(transcript_path(
                                                &profile,
                                                "knowledge-fixture",
                                            ))
                                            .unwrap(),
                                        )
                                        .unwrap();
                                        let events: Vec<Value> = String::from_utf8(bytes)
                                            .unwrap()
                                            .lines()
                                            .map(|line| serde_json::from_str(line).unwrap())
                                            .collect();
                                        let asked = events
                                            .iter()
                                            .position(|event| {
                                                event["type"] == "approval/asked"
                                                    && event["data"]["callId"] == "approved"
                                            })
                                            .expect(
                                                "exact save call has a durable approval request",
                                            );
                                        let decided=events.iter().position(|event|event["type"]=="approval/decided"&&event["data"]["id"]==events[asked]["data"]["id"]&&event["data"]["outcome"]=="allowed-once").expect("actual approval decision is durable before the vault write");
                                        assert!(asked < decided);
                                        let path = args["path"].as_str().unwrap();
                                        assert!(path.starts_with(&format!(
                                            "{ROOT}/Approved Knowledge/approved-"
                                        )));
                                        let target = vault_path(&directory, path).unwrap();
                                        let files =
                                            hydra_desktop_rust::files::WorkspaceFiles::open(
                                                directory.clone(),
                                            )
                                            .unwrap();
                                        let relative = target
                                            .parent()
                                            .unwrap()
                                            .strip_prefix(&directory)
                                            .unwrap();
                                        let mut parent = directory.clone();
                                        for component in relative.components() {
                                            parent.push(component);
                                            files.open_private_directory(&parent, true).unwrap();
                                        }
                                        let before = files.snapshot(&target, 65536).unwrap();
                                        files
                                            .restore(
                                                &target,
                                                before.as_ref().map(|saved| saved.version.as_str()),
                                                Some(args["content"].as_str().unwrap().as_bytes()),
                                            )
                                            .unwrap();
                                        json!({"message":"OK"})
                                    }
                                    _ => panic!("raw unapproved knowledge operation"),
                                };
                                json!({"content":[{"type":"text","text":payload.to_string()}]})
                            }
                            _ => {
                                return response(
                                    200,
                                    json!({"jsonrpc":"2.0","id":data["id"],"error":{"code":-32601,"message":"Method not found"}}),
                                )
                            }
                        };
                        response(
                            200,
                            json!({"jsonrpc":"2.0","id":data["id"],"result":result}),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await;
            });
        }
    });
    Vault {
        root,
        endpoint,
        calls,
        profile,
        listener: task,
    }
}

async fn launch(
    profile: &Path,
    web: &Path,
    vault: &Vault,
) -> (Child, String, mpsc::Receiver<ModelCall>) {
    *vault.profile.lock().unwrap() = Some(profile.to_owned());
    fs::write(web.join("index.html"), "<title>Knowledge fixture</title>").unwrap();
    private_document(
        &profile.join("settings.yaml"),
        &format!("obsidian-knowledge:\n  mcpUrl: {}\n", vault.endpoint),
    );
    private_document(
        &profile.join(".env"),
        "OBSIDIAN_API_KEY=knowledge-fixture-key\n",
    );
    let (endpoint, calls) = start_model().await;
    let (child, origin) = start_host(profile, web, &endpoint).await;
    (child, origin, calls)
}
async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}
fn result(call: &ModelCall, id: &str) -> String {
    call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .into()
}
async fn begin(origin: &str, preset: Option<&str>) -> Value {
    let mut payload = json!({"sessionId":"knowledge-fixture"});
    if let Some(preset) = preset {
        payload["agentPreset"] = json!(preset);
    }
    let created = rpc(origin, "session.create", "create", payload).await;
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            "prompt",
            prompt(
                "knowledge-fixture",
                "Recall and read the Login evidence, then propose approved knowledge."
            )
        )
        .await["ok"],
        true
    );
    created["value"]["sessionId"].clone()
}
async fn ended(origin: &str, session: &Value) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let history = rpc(
                origin,
                "session.history",
                "history",
                json!({"sessionId":session,"limit":512}),
            )
            .await;
            let events = history_events(&history);
            if events.iter().any(|event| event["type"] == "turn/end") {
                return events;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn knowledge_is_omitted_without_credentials_or_when_disabled() {
    for disabled in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let web = tempfile::tempdir().unwrap();
        fs::write(web.path().join("index.html"), "<title>Knowledge fixture</title>").unwrap();
        if disabled {
            private_document(
                &profile.path().join("settings.yaml"),
                "plugins:\n  enabled:\n    'hydra-native:obsidian-knowledge': false\n",
            );
            private_document(
                &profile.path().join(".env"),
                "OBSIDIAN_API_KEY=knowledge-fixture-key\n",
            );
        }
        let (endpoint, mut calls) = start_model().await;
        let mut command = host_command(profile.path(), web.path(), &endpoint);
        command
            .current_dir(profile.path())
            .env_remove("OBSIDIAN_API_KEY");
        let (child, origin) = start_command(command).await;
        let session = begin(&origin, None).await;
        let request = next(&mut calls).await;
        let serialized = request.payload.to_string();
        assert!(!serialized.contains("obsidian_knowledge_"));
        assert!(serialized.contains("web_search"));
        request.finish().await;
        ended(&origin, &session).await;
        stop(child).await;
    }
}

#[tokio::test]
async fn knowledge_recall_exact_read_and_approved_save_use_the_real_vault_with_durable_approval() {
    let vault = vault(false).await;
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (child, origin, mut calls) = launch(profile.path(), web.path(), &vault).await;
    let mut mux = socket(&origin, "events.mux").await;
    let session = begin(&origin, None).await;
    let first = next(&mut calls).await;
    let names: Vec<_> = first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .filter(|name| name.starts_with("obsidian_knowledge_"))
        .collect();
    assert_eq!(names.len(), 3);
    for name in [
        "obsidian_knowledge_recall",
        "obsidian_knowledge_read",
        "obsidian_knowledge_save_approved",
    ] {
        assert!(names.contains(&name));
    }
    assert!(first
        .payload
        .to_string()
        .contains("Use obsidian_knowledge_recall once per distinct intent."));
    mcp::tool_call(
        &first,
        "recall",
        "obsidian_knowledge_recall",
        json!({"query":"Login"}),
    )
    .await;
    let recall = next(&mut calls).await;
    let recalled = result(&recall, "recall");
    assert!(recalled.contains(CASE) && recalled.contains(FEATURE) && recalled.contains(SOURCE));
    mcp::tool_call(
        &recall,
        "read",
        "obsidian_knowledge_read",
        json!({"paths":[SOURCE,CASE,SOURCE]}),
    )
    .await;
    let read = next(&mut calls).await;
    let read_text = result(&read, "read");
    assert!(read_text.contains(SOURCE_BODY) && read_text.contains(CASE_BODY));
    assert_eq!(read_text.matches("Obsidian knowledge note:").count(), 2);
    let proposal = json!({"approval":"approved-by-user","title":"Login case","content":"Check login opens the dashboard.","evidence":format!("User approved the exact proposal; source: {CASE}")});
    mcp::tool_call(
        &read,
        "denied",
        "obsidian_knowledge_save_approved",
        proposal.clone(),
    )
    .await;
    let denied = mcp::pending(&mut mux).await;
    assert_eq!(
        denied["payload"]["toolName"],
        "obsidian_knowledge_save_approved"
    );
    assert!(!vault
        .root
        .path()
        .join(ROOT)
        .join("Approved Knowledge")
        .exists());
    assert_eq!(
        mcp::approval(&origin, &denied, "rejected", &session).await["accepted"],
        true
    );
    let rejected = next(&mut calls).await;
    assert!(!vault
        .root
        .path()
        .join(ROOT)
        .join("Approved Knowledge")
        .exists());
    mcp::tool_call(
        &rejected,
        "approved",
        "obsidian_knowledge_save_approved",
        proposal,
    )
    .await;
    let approval = mcp::pending(&mut mux).await;
    assert!(!vault
        .root
        .path()
        .join(ROOT)
        .join("Approved Knowledge")
        .exists());
    assert_eq!(
        mcp::approval(&origin, &approval, "allowed-once", &session).await["accepted"],
        true
    );
    let saved = next(&mut calls).await;
    let saved_text = result(&saved, "approved");
    let saved_path = saved_text
        .strip_prefix("Saved approved Obsidian knowledge: ")
        .unwrap();
    let markdown = fs::read_to_string(vault.root.path().join(format!("{saved_path}.md"))).unwrap();
    assert!(
        markdown.contains("provenance: user-approved-agent-proposal")
            && markdown.contains("Check login opens the dashboard.")
    );
    saved.finish().await;
    let events = ended(&origin, &session).await;
    let decisions: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "approval/decided")
        .map(|event| event["data"]["outcome"].clone())
        .collect();
    assert_eq!(
        decisions,
        json!(["rejected", "allowed-once"])
            .as_array()
            .unwrap()
            .clone()
    );
    let requests = vault.calls.lock().unwrap().clone();
    assert_eq!(
        requests
            .iter()
            .filter(|(name, _)| name == "vault_write")
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|(name, path)| name == "vault_read" && path == MARKER)
            .count(),
        4
    );
    assert!(!serde_json::to_string(&events)
        .unwrap()
        .contains("knowledge-fixture-key"));
    let observed = json!({"knowledgeTools":names,"recall":recalled,"read":read_text,"saved":saved_text,"decisions":decisions,"writes":1,"verifiedOperations":4});
    stop(child).await;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/native-knowledge.json");
    let expected=fs::read_to_string(path).unwrap_or_else(|error|panic!("Knowledge golden unavailable: {error}\nACTUAL native-knowledge.json\n{}\nEND ACTUAL native-knowledge.json",serde_json::to_string_pretty(&observed).unwrap()));
    assert_eq!(
        observed,
        serde_json::from_str::<Value>(&expected).unwrap(),
        "ACTUAL native-knowledge.json\n{}\nEND ACTUAL native-knowledge.json",
        serde_json::to_string_pretty(&observed).unwrap()
    );
}

#[tokio::test]
async fn knowledge_refuses_wrong_or_empty_vault_identity_before_read_or_save() {
    for mismatch in [false, true] {
        let vault = vault(mismatch).await;
        if !mismatch {
            fs::write(vault.root.path().join(MARKER), " \n").unwrap();
        }
        let profile = tempfile::tempdir().unwrap();
        let web = tempfile::tempdir().unwrap();
        let (child, origin, mut calls) = launch(profile.path(), web.path(), &vault).await;
        begin(&origin, None).await;
        let call = next(&mut calls).await;
        mcp::tool_call(
            &call,
            "identity",
            "obsidian_knowledge_read",
            json!({"paths":[CASE]}),
        )
        .await;
        let failed = next(&mut calls).await;
        assert!(!result(&failed, "identity").contains(CASE_BODY));
        failed.finish().await;
        ended(&origin, &json!("knowledge-fixture")).await;
        let calls = vault.calls.lock().unwrap().clone();
        assert_eq!(calls, vec![("vault_read".into(), MARKER.into())]);
        assert!(!vault
            .root
            .path()
            .join(ROOT)
            .join("Approved Knowledge")
            .exists());
        stop(child).await;
    }
}

#[tokio::test]
async fn knowledge_exact_read_rejects_partial_oversized_and_unconfined_batches() {
    let vault = vault(false).await;
    fs::write(
        vault.root.path().join(ROOT).join("Large.md"),
        "x".repeat(65537),
    )
    .unwrap();
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (child, origin, mut calls) = launch(profile.path(), web.path(), &vault).await;
    begin(&origin, None).await;
    let first = next(&mut calls).await;
    mcp::tool_call(
        &first,
        "partial",
        "obsidian_knowledge_read",
        json!({"paths":[SOURCE,format!("{ROOT}/Large")]}),
    )
    .await;
    let failed = next(&mut calls).await;
    assert!(!result(&failed, "partial").contains(SOURCE_BODY));
    let before = vault.calls.lock().unwrap().len();
    mcp::tool_call(
        &failed,
        "escape",
        "obsidian_knowledge_read",
        json!({"paths":["Hydra Website Knowledge/../private"]}),
    )
    .await;
    let escape = next(&mut calls).await;
    assert_eq!(vault.calls.lock().unwrap().len(), before);
    assert!(!result(&escape, "escape").contains(SOURCE_BODY));
    escape.finish().await;
    let events = ended(&origin, &json!("knowledge-fixture")).await;
    let errors = events
        .iter()
        .filter(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["content"][0]["isError"] == true
        })
        .count();
    assert_eq!(errors, 2);
    stop(child).await;
}

#[tokio::test]
async fn authored_todo_only_agent_cannot_inherit_or_invoke_knowledge_tools() {
    let vault = vault(false).await;
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let (child, origin, mut calls) = launch(profile.path(), web.path(), &vault).await;
    let preset = profile.path().join(".agent-presets/todo-only");
    fs::create_dir_all(&preset).unwrap();
    private_document(
        &preset.join("agent.cordis.yml"),
        "- name: '@hydraharness/harness-tool-todo'\n  config: {allowParallelInProgress: false}\n",
    );
    let session = begin(&origin, Some("todo-only")).await;
    let first = next(&mut calls).await;
    let names: Vec<_> = first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["todo_write"]);
    assert!(!first
        .payload
        .to_string()
        .contains("Use obsidian_knowledge_recall once per distinct intent."));
    mcp::tool_call(
        &first,
        "unselected",
        "obsidian_knowledge_read",
        json!({"paths":[CASE]}),
    )
    .await;
    let refused = next(&mut calls).await;
    assert!(!result(&refused, "unselected").contains(CASE_BODY));
    assert!(vault.calls.lock().unwrap().is_empty());
    refused.finish().await;
    let events = ended(&origin, &session).await;
    assert!(events.iter().any(|event| event["type"] == "tool/result"
        && event["data"]["message"]["source"]["callId"] == "unselected"
        && event["data"]["message"]["content"][0]["isError"] == true));
    stop(child).await;
}
