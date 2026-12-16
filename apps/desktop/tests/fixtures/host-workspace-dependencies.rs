//! Query bundled interpreters through the native direct and Code Mode tool surfaces.

use super::*;

const TOOL: &str = "load_workspace_dependencies";
const PLUGIN: &str = "hydra-native:workspace-dependencies";

fn web_entry(web: &Path) {
    fs::write(
        web.join("index.html"),
        "<title>Workspace dependencies</title>",
    )
    .unwrap();
}

fn entries(root: &Path, full: bool) {
    let python = if cfg!(windows) {
        "dependencies/python/python.exe"
    } else {
        "dependencies/python/bin/python3"
    };
    let packages = if cfg!(windows) {
        "dependencies/python/Lib/site-packages"
    } else {
        "dependencies/python/lib/python3.12/site-packages"
    };
    fs::create_dir_all(root.join(python).parent().unwrap()).unwrap();
    fs::write(root.join(python), b"fixture interpreter, never executed").unwrap();
    fs::create_dir_all(root.join(packages)).unwrap();
    if full {
        for path in [
            if cfg!(windows) {
                "dependencies/node/bin/node.exe"
            } else {
                "dependencies/node/bin/node"
            },
            "dependencies/pnpm/bin/pnpm.mjs",
        ] {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), b"fixture entry, never executed").unwrap();
        }
        fs::create_dir_all(root.join("dependencies/node/node_modules")).unwrap();
    }
}

fn manifest(full: bool) -> Value {
    let mut value = json!({
        "desktopVersion":"fixture-1",
        "platform":if cfg!(windows) { "win32" } else if cfg!(target_os = "macos") { "darwin" } else { "linux" },
        "arch":if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" },
        "python":"3.12.9",
        "pythonPackages":{"numpy":"2.2.1","python-docx":"1.1.2"}
    });
    if full {
        value["node"] = json!("22.19.0");
        value["pnpm"] = json!("10.17.1");
    }
    value
}

fn payload(root: &Path, full: bool) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("runtime.json"), manifest(full).to_string()).unwrap();
    entries(root, full);
}

async fn apply(origin: &str, method: &str, value: Value) -> Value {
    let response = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), value).await;
    assert_eq!(response["ok"], true, "{method}: {response}");
    response["value"].clone()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn end(call: ModelCall, mux: &mut WebSocketStream<TcpStream>) {
    call.answer("Bundled environment recorded.").await;
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

fn names(call: &ModelCall) -> Vec<&str> {
    call.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|schema| schema["function"]["name"].as_str().unwrap())
        .collect()
}

fn result<'a>(call: &'a ModelCall, id: &str) -> &'a str {
    let message = call.payload["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap();
    message["content"].as_str().unwrap()
}

async fn query(call: &ModelCall, code: bool, id: &str) {
    if code {
        mcp::tool_call(
            call,
            id,
            "run_code",
            json!({
                "code":"return await tools.load_workspace_dependencies({});",
                "description":"Locate the bundled script environment"
            }),
        )
        .await;
    } else {
        mcp::tool_call(call, id, TOOL, json!({})).await;
    }
}

async fn inventory(origin: &str) -> Vec<String> {
    let inventory = apply(
        origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    let names: Vec<_> = inventory["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["entryId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(names.len(), 63);
    assert_eq!(
        names
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        names.len()
    );
    for module in ["hydra-native:ralph", "hydra-native:lsp", "hydra-native:browser-decisions", "hydra-native:research-policy"] {
        assert_eq!(names.iter().filter(|name| name.as_str() == module).count(), 1);
    }
    assert_eq!(
        names.iter().filter(|name| name.as_str() == PLUGIN).count(),
        1
    );
    names
}

fn dependencies(call: &ModelCall, id: &str, root: &Path, full: bool) -> Value {
    let actual: Value = serde_json::from_str(result(call, id)).unwrap();
    let mut expected = json!({
        "python":root.join(if cfg!(windows) { "dependencies/python/python.exe" } else { "dependencies/python/bin/python3" }),
        "pythonPackages":root.join(if cfg!(windows) { "dependencies/python/Lib/site-packages" } else { "dependencies/python/lib/python3.12/site-packages" }),
        "pythonDistributions":manifest(full)["pythonPackages"]
    });
    if full {
        expected["node"] = json!(root.join(if cfg!(windows) {
            "dependencies/node/bin/node.exe"
        } else {
            "dependencies/node/bin/node"
        }));
        expected["nodePackages"] = json!(root.join("dependencies/node/node_modules"));
        expected["pnpm"] = json!(root.join("dependencies/pnpm/bin/pnpm.mjs"));
    }
    assert_eq!(
        actual.as_object().unwrap().len(),
        expected.as_object().unwrap().len()
    );
    assert_eq!(
        actual["pythonDistributions"],
        expected["pythonDistributions"]
    );
    let mut normalized = actual;
    for field in ["python", "pythonPackages", "node", "nodePackages", "pnpm"] {
        if let Some(want) = expected.get(field) {
            let path = normalized.get_mut(field).unwrap();
            let actual_path = Path::new(path.as_str().unwrap());
            assert!(actual_path.is_absolute());
            assert_eq!(actual_path, Path::new(want.as_str().unwrap()), "{field}");
            *path = json!(format!("<runtime>/{field}"));
        }
    }
    normalized
}

fn snapshot(section: &str, actual: Value) {
    let expected: Value = serde_json::from_str(include_str!(
        "../snapshots/native-workspace-dependencies.json"
    ))
    .unwrap();
    assert_eq!(
        actual, expected[section],
        "Workspace dependencies {section}: {actual:#}"
    );
}

#[tokio::test]
async fn unconfigured_runtime_keeps_the_query_out_of_the_model_catalog() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    web_entry(web.path());
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let registry = inventory(&origin).await;
    let mut mux = socket(&origin, "events.mux").await;
    apply(
        &origin,
        "session.create",
        json!({"sessionId":"runtime-absent","cwd":web.path()}),
    )
    .await;
    apply(
        &origin,
        "session.prompt",
        prompt("runtime-absent", "Locate the bundled environment"),
    )
    .await;
    let initial = next(&mut calls).await;
    assert!(!names(&initial).contains(&TOOL));
    query(&initial, false, "unavailable-runtime").await;
    let rejected = next(&mut calls).await;
    snapshot(
        "unconfigured",
        json!({"offered":false,"result":result(&rejected, "unavailable-runtime")}),
    );
    end(rejected, &mut mux).await;
    assert_eq!(inventory(&origin).await, registry);
    stop(child).await;
}

#[tokio::test]
async fn configured_python_payload_is_shared_by_every_builtin_preset_and_memoized_after_success() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    web_entry(web.path());
    payload(source.path(), false);
    private_document(
        &profile.path().join("settings.yaml"),
        "permission:\n  defaultPreset: read-only\n",
    );
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_PRIMARY_RUNTIME", source.path());
    let (child, origin) = start_command(command).await;
    let registry = inventory(&origin).await;
    let mut mux = socket(&origin, "events.mux").await;
    let mut outcomes = Vec::new();
    for preset in ["standard", "code", "minimal", "cordis"] {
        let id = format!("runtime-{preset}");
        apply(
            &origin,
            "session.create",
            json!({"sessionId":id,"cwd":web.path(),"agentPreset":preset}),
        )
        .await;
        apply(
            &origin,
            "session.prompt",
            prompt(&id, "Locate the bundled environment"),
        )
        .await;
        let initial = next(&mut calls).await;
        let code = preset == "code";
        if code {
            assert_eq!(names(&initial), ["ask_user_question", "run_code"]);
            let system = initial.payload["messages"][0]["content"].as_str().unwrap();
            assert_eq!(
                system
                    .matches("\"name\":\"load_workspace_dependencies\"")
                    .count(),
                1,
                "{system}"
            );
        } else {
            assert_eq!(
                names(&initial).iter().filter(|name| **name == TOOL).count(),
                1
            );
        }
        query(&initial, code, "runtime-query").await;
        let loaded = next(&mut calls).await;
        let value = dependencies(&loaded, "runtime-query", source.path(), false);
        if preset == "standard" {
            fs::write(
                source.path().join("runtime.json"),
                "invalid after successful preparation",
            )
            .unwrap();
            query(&loaded, false, "runtime-memoized").await;
            let repeated = next(&mut calls).await;
            assert_eq!(
                dependencies(&repeated, "runtime-memoized", source.path(), false),
                value
            );
            end(repeated, &mut mux).await;
        } else {
            end(loaded, &mut mux).await;
        }
        outcomes.push(
            json!({"preset":preset,"surface":if code { "nested" } else { "direct" },"value":value}),
        );
        assert_eq!(inventory(&origin).await, registry);
    }
    apply(
        &origin,
        "agentPreset.copy",
        json!({"from":"standard","agentPreset":"runtime-authored"}),
    )
    .await;
    let composition = "- name: '@hydraharness/harness-agent-tool-presentation'\n  config: {mode: native}\n- name: '@deepseek-ai/dsh-tool-workspace-dependencies'\n  config: {}\n";
    let path = profile
        .path()
        .join(".agent-presets/runtime-authored/agent.cordis.yml");
    private_document(&path, composition);
    apply(
        &origin,
        "session.create",
        json!({"sessionId":"runtime-authored","cwd":web.path(),"agentPreset":"runtime-authored"}),
    )
    .await;
    apply(
        &origin,
        "session.prompt",
        prompt(
            "runtime-authored",
            "Use the explicitly selected runtime tool",
        ),
    )
    .await;
    let authored = next(&mut calls).await;
    assert_eq!(names(&authored), [TOOL]);
    query(&authored, false, "authored-runtime").await;
    let loaded = next(&mut calls).await;
    outcomes.push(json!({"preset":"authored","surface":"direct","value":dependencies(&loaded, "authored-runtime", source.path(), false)}));
    end(loaded, &mut mux).await;
    assert_eq!(inventory(&origin).await, registry);
    private_document(
        &path,
        &format!("{composition}- name: '{PLUGIN}'\n  config: {{tools: [{TOOL}]}}\n"),
    );
    let duplicate = rpc(
        &origin,
        "session.create",
        "runtime-duplicate",
        json!({"sessionId":"runtime-duplicate","cwd":web.path(),"agentPreset":"runtime-authored"}),
    )
    .await;
    assert_eq!(duplicate["ok"], false, "{duplicate}");
    assert_eq!(duplicate["error"]["code"], "agent-preset-invalid");
    assert_eq!(
        duplicate["error"]["details"]["reason"],
        "duplicate-tool-name"
    );
    assert_eq!(inventory(&origin).await, registry);
    snapshot("pythonOnly", json!(outcomes));
    stop(child).await;
}

#[tokio::test]
async fn installed_full_payload_retries_failed_preparation_and_keeps_the_carrier_independent() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let destination = profile.path().join("primary-runtime");
    web_entry(web.path());
    fs::write(
        source.path().join("runtime.json"),
        manifest(true).to_string(),
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command
        .env("HYDRA_PRIMARY_RUNTIME", source.path())
        .env("HYDRA_PRIMARY_RUNTIME_INSTALL", &destination);
    let (child, origin) = start_command(command).await;
    let registry = inventory(&origin).await;
    let mut mux = socket(&origin, "events.mux").await;
    apply(
        &origin,
        "session.create",
        json!({"sessionId":"runtime-installed","cwd":web.path()}),
    )
    .await;
    apply(
        &origin,
        "session.prompt",
        prompt("runtime-installed", "Locate the bundled environment"),
    )
    .await;
    let initial = next(&mut calls).await;
    assert_eq!(
        names(&initial).iter().filter(|name| **name == TOOL).count(),
        1
    );
    query(&initial, false, "runtime-incomplete").await;
    let failed = next(&mut calls).await;
    assert_eq!(
        result(&failed, "runtime-incomplete"),
        "The configured script runtime is missing or incomplete"
    );
    let history = rpc(
        &origin,
        "session.history",
        "runtime-failed-history",
        json!({"sessionId":"runtime-installed"}),
    )
    .await;
    let events = history_events(&history);
    let error = events
        .iter()
        .find(|event| {
            event["type"] == "tool/result"
                && event["data"]["message"]["source"]["callId"] == "runtime-incomplete"
        })
        .unwrap()["data"]["error"]
        .clone();
    assert_eq!(
        error,
        json!({"name":"WorkspaceDependencyError","code":"WORKSPACE_DEPENDENCY_INVALID_PAYLOAD"})
    );
    assert!(!destination.exists());
    entries(source.path(), true);
    query(&failed, false, "runtime-repaired").await;
    let installed = next(&mut calls).await;
    let value = dependencies(&installed, "runtime-repaired", &destination, true);
    assert_eq!(
        fs::read(destination.join("runtime.json")).unwrap(),
        fs::read(source.path().join("runtime.json")).unwrap()
    );
    fs::write(
        source.path().join("runtime.json"),
        "carrier changed after install",
    )
    .unwrap();
    query(&installed, false, "runtime-reused").await;
    let repeated = next(&mut calls).await;
    let repeated_value = dependencies(&repeated, "runtime-reused", &destination, true);
    assert_eq!(repeated_value, value);
    snapshot(
        "installed",
        json!({"firstFailure":error,"value":value,"repeatedValue":repeated_value}),
    );
    end(repeated, &mut mux).await;
    assert_eq!(inventory(&origin).await, registry);
    stop(child).await;
}
