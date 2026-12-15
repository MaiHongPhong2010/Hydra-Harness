//! Keep configuration and account RPCs local even when Web serves a trusted remote authority.

use super::*;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
    sync::Arc,
};
use tokio::{sync::oneshot, task::JoinSet};

async fn listing() -> (
    String,
    Arc<AtomicUsize>,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    let (stop, mut stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                biased;
                _ = &mut stopped => break,
                Some(result) = connections.join_next(), if !connections.is_empty() => { result.unwrap(); },
                accepted = listener.accept() => {
                    let (socket, _) = accepted.unwrap();
                    let count = Arc::clone(&count);
                    connections.spawn(async move {
                        let service = service_fn(move |request: Request<Incoming>| {
                            count.fetch_add(1, Ordering::SeqCst);
                            assert_eq!(request.method(), "GET");
                            assert_eq!(request.uri().path(), "/models");
                            async {
                                Ok::<_, Infallible>(Response::builder()
                                    .header("content-type", "application/json")
                                    .body(http_body_util::Full::new(Bytes::from_static(
                                        br#"{"data":[{"id":"authority-model"}]}"#,
                                    )))
                                    .unwrap())
                            }
                        });
                        http1::Builder::new().serve_connection(TokioIo::new(socket), service).await.unwrap();
                    });
                }
            }
        }
        connections.shutdown().await;
    });
    (endpoint, calls, stop, task)
}

#[derive(Debug, Eq, PartialEq)]
enum SavedFile {
    Bytes(Vec<u8>),
    OwnerLease {
        length: u64,
        created: Option<std::time::SystemTime>,
        modified: std::time::SystemTime,
        readonly: bool,
    },
}

fn files(root: &Path, owner_lock: Option<&Path>) -> BTreeMap<PathBuf, SavedFile> {
    fn collect(
        root: &Path,
        folder: &Path,
        owner_lock: Option<&Path>,
        out: &mut BTreeMap<PathBuf, SavedFile>,
    ) {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            assert!(!kind.is_symlink(), "fixture must own ordinary files");
            if kind.is_dir() {
                collect(root, &entry.path(), owner_lock, out);
            } else {
                assert!(kind.is_file());
                let path = entry.path();
                let relative = path.strip_prefix(root).unwrap();
                let saved = if owner_lock == Some(path.as_path()) {
                    assert_eq!(relative, Path::new(".hydra-rust-chat/writer.lock"));
                    let metadata = entry.metadata().unwrap();
                    assert_eq!(
                        metadata.len(),
                        0,
                        "the Host lease contains no payload bytes"
                    );
                    // Windows prevents reading the byte range locked by the live Host.
                    SavedFile::OwnerLease {
                        length: metadata.len(),
                        created: metadata.created().ok(),
                        modified: metadata.modified().unwrap(),
                        readonly: metadata.permissions().readonly(),
                    }
                } else {
                    SavedFile::Bytes(fs::read(&path).unwrap())
                };
                out.insert(relative.to_owned(), saved);
            }
        }
    }
    let mut out = BTreeMap::new();
    collect(root, root, owner_lock, &mut out);
    out
}

async fn request(
    client: &reqwest::Client,
    origin: &str,
    authority: &str,
    browser_origin: Option<&str>,
    method: &str,
    payload: &Value,
) -> reqwest::Response {
    let mut request = client
        .post(format!("{origin}/api/{method}"))
        .header("host", authority)
        .json(
            &json!({"type":"client-request","method":method,"rpcId":"authority","payload":payload}),
        );
    if let Some(origin) = browser_origin {
        request = request.header("origin", origin);
    }
    request.send().await.unwrap()
}

#[tokio::test]
async fn private_rpcs_reject_trusted_remote_authorities_without_effects_and_keep_local_handlers() {
    let owned = tempfile::tempdir().unwrap();
    let profile = owned.path().join("profile");
    let web = owned.path().join("web");
    let home = owned.path().join("home");
    let project = owned.path().join("project");
    for path in [&profile, &web, &home, &project] {
        fs::create_dir(path).unwrap();
    }
    fs::write(
        web.join("index.html"),
        "<title>Private RPC authority</title>",
    )
    .unwrap();
    fs::write(
        project.join("AGENTS.md"),
        "Authority fixture project instructions.\n",
    )
    .unwrap();
    let (endpoint, calls, server_stop, server) = listing().await;
    private_document(
        &profile.join(".credentials.yaml"),
        "version: 1\nrefs:\n  HYDRA_AUTHORITY_KEY: fixture-authority-key\nrecords: {}\n",
    );
    private_document(&profile.join("settings.yaml"), &json!({
        "llm-pi-ai":{"providers":{"fixture":{"api":"openai-completions","baseURL":endpoint,"apiKeyEnv":"HYDRA_AUTHORITY_KEY","models":[{"id":MODEL_ID}]}}},
        "agent-default-model":{"provider":"fixture","model":MODEL_ID},
        "host-actions":{"kind":"browse"},
        "plugins":{"enabled":{"hydra-native:session-title-first-prompt-llm":false,"hydra-native:session-title-all-prompts-llm":false}}
    }).to_string());
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-harness"));
    command.env_clear().env("TZ", "UTC");
    for name in ["SystemRoot", "WINDIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .args([
            "web",
            "--no-open",
            "--port",
            "0",
            "--trusted-host",
            "fixture.local",
        ])
        .arg("--frontend-dist")
        .arg(&web)
        .env("HYDRA_HOME", &profile)
        .env("HYDRA_AGENTS_HOME", home.join("empty-agents"))
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("APPDATA", home.join("AppData/Roaming"))
        .env("LOCALAPPDATA", home.join("AppData/Local"))
        .env("TEMP", owned.path())
        .env("TMP", owned.path())
        .env("TMPDIR", owned.path())
        .env("PATH", owned.path().join("missing-node"))
        .current_dir(&web)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    let (mut child, origin) = start_command(command).await;
    let local = origin.strip_prefix("http://").unwrap();
    let trusted = format!(
        "fixture.local:{}",
        reqwest::Url::parse(&origin).unwrap().port().unwrap()
    );
    let trusted_origin = format!("http://{trusted}");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .build()
        .unwrap();
    let permitted_remote = request(
        &client,
        &origin,
        &trusted,
        Some(&trusted_origin),
        "host.describe",
        &json!({}),
    )
    .await;
    assert_eq!(permitted_remote.status(), reqwest::StatusCode::OK);
    assert_eq!(
        permitted_remote.json::<Value>().await.unwrap()["result"]["ok"],
        true
    );
    let workspace = rpc(
        &origin,
        "workspace.create",
        "workspace",
        json!({"path":project}),
    )
    .await;
    assert_eq!(workspace["ok"], true, "{workspace}");
    let id = workspace["value"]["workspace"]["workspaceId"].clone();
    let mut cases = vec![
        ("agentPreset.read", json!({"agentPreset":"standard"})),
        (
            "llm.discoverModels",
            json!({"settingsNs":"llm-pi-ai","provider":"fixture","baseURL":endpoint,"apiKey":"fixture-draft-key"}),
        ),
        ("settings.describe", json!({})),
        (
            "settings.update",
            json!({"ns":"memory","patch":{"enabled":true}}),
        ),
        (
            "settings.replace",
            json!({"ns":"memory","section":{"enabled":true}}),
        ),
        (
            "settings.mutate",
            json!({"ns":"memory","ops":[{"op":"set","path":["enabled"],"value":true}]}),
        ),
        ("settings.workspaceStatus", json!({"workspaceId":id})),
        (
            "settings.setWorkspaceTrust",
            json!({"workspaceId":id,"trusted":true}),
        ),
        (
            "credentials.describe",
            json!({"refs":["HYDRA_AUTHORITY_KEY"]}),
        ),
        (
            "credentials.set",
            json!({"ref":"HYDRA_AUTHORITY_KEY","value":"forbidden-replacement"}),
        ),
        ("credentials.unset", json!({"ref":"HYDRA_AUTHORITY_KEY"})),
        ("authorization.list", json!({})),
        (
            "authorization.begin",
            json!({"key":"llm-pi-ai/fixture","method":"api-key"}),
        ),
        ("authorization.state", json!({"attemptId":"missing"})),
        (
            "authorization.answer",
            json!({"attemptId":"missing","promptId":"missing","value":"forbidden-answer"}),
        ),
        ("authorization.cancel", json!({"attemptId":"missing"})),
        ("authorization.logout", json!({"key":"llm-pi-ai/fixture"})),
        ("settings.openDocument", json!({})),
        ("host.pickDirectory", json!({})),
        ("host.openPath", json!({"path":project})),
        ("settings.readInstructions", json!({"workspaceId":id})),
        (
            "settings.writeInstructions",
            json!({"workspaceId":id,"content":"forbidden instructions"}),
        ),
        ("settings.listMemories", json!({})),
        (
            "settings.removeMemory",
            json!({"id":"00000000-0000-4000-8000-000000000001"}),
        ),
    ];
    for method in [
        "pluginInventory/list",
        "pluginInventory/setEnabled",
        "pluginInventory/listMcpServers",
        "pluginInventory/defineMcpServer",
        "pluginInventory/setMcpServerEnabled",
        "pluginInventory/removeMcpServer",
        "pluginInventory/listImportedPlugins",
        "pluginInventory/listMarketplaces",
        "pluginInventory/addMarketplace",
        "pluginInventory/setMarketplaceEnabled",
        "pluginInventory/removeMarketplace",
        "pluginInventory/importPlugin",
        "pluginInventory/removePlugin",
        "pluginInventory/infoPlugin",
        "pluginInventory/enablePlugin",
        "pluginInventory/disablePlugin",
        "pluginInventory/setPluginMcpServerEnabled",
        "pluginInventory/setPluginMcpToolApproval",
        "pluginInventory/trustPlugin",
        "pluginInventory/untrustPlugin",
        "pluginInventory/listHookRecords",
        "pluginInventory/defineHookRecord",
        "pluginInventory/setHookRecordEnabled",
        "pluginInventory/removeHookRecord",
    ] {
        cases.push((method, json!({"args":{"request":{}}})));
    }
    let ownership = profile.join(".hydra-rust-chat");
    assert!(ownership.is_dir());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(ownership.join("descriptor.json")).unwrap())
            .unwrap(),
        json!({"formatVersion":1,"runtime":"hydra-native","state":"ready"})
    );
    let owner_lock = ownership.join("writer.lock");
    assert!(owner_lock.is_file());
    let saved = files(&profile, Some(&owner_lock));
    let saved_project = files(&project, None);
    for (method, payload) in &cases {
        for (authority, browser_origin) in [(&*trusted, Some(&*trusted_origin)), (local, None)] {
            let denied =
                request(&client, &origin, authority, browser_origin, method, payload).await;
            assert_eq!(
                denied.status(),
                reqwest::StatusCode::FORBIDDEN,
                "{method}, Host={authority}, Origin={browser_origin:?}"
            );
        }
    }
    assert_eq!(files(&profile, Some(&owner_lock)), saved);
    assert_eq!(files(&project, None), saved_project);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "refused discovery must not contact the host-selected endpoint"
    );
    for (method, payload) in [
        ("settings.describe", json!({})),
        ("agentPreset.read", json!({"agentPreset":"standard"})),
        (
            "credentials.describe",
            json!({"refs":["HYDRA_AUTHORITY_KEY"]}),
        ),
        ("authorization.list", json!({})),
        ("settings.workspaceStatus", json!({"workspaceId":id})),
        (
            "llm.discoverModels",
            json!({"settingsNs":"llm-pi-ai","provider":"fixture"}),
        ),
    ] {
        let positive = request(&client, &origin, local, Some(&origin), method, &payload).await;
        assert_eq!(positive.status(), reqwest::StatusCode::OK, "{method}");
        let body = positive.json::<Value>().await.unwrap();
        assert_eq!(body["rpcId"], "authority");
        assert_eq!(body["result"]["ok"], true, "{method}: {body}");
        match method {
            "settings.describe" => assert!(body["result"]["value"]["namespaces"].is_array()),
            "credentials.describe" => assert_eq!(
                body["result"]["value"]["credentials"]["HYDRA_AUTHORITY_KEY"]["configured"],
                true
            ),
            "authorization.list" => assert!(body["result"]["value"]["entries"].is_array()),
            "settings.workspaceStatus" => assert_eq!(body["result"]["value"]["trusted"], false),
            "llm.discoverModels" => assert_eq!(
                body["result"]["value"]["models"][0]["id"],
                "authority-model"
            ),
            _ => {}
        }
    }
    let missing = rpc(
        &origin,
        "settings.setWorkspaceTrust",
        "missing",
        json!({"workspaceId":"missing","trusted":true}),
    )
    .await;
    assert_eq!(missing["error"]["code"], "workspace-not-found");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    child.kill().await.unwrap();
    assert!(child.try_wait().unwrap().is_some());
    server_stop.send(()).unwrap();
    timeout(WAIT, server).await.unwrap().unwrap();
}
