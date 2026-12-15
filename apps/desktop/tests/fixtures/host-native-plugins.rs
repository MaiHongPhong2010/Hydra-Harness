//! Exercise native provider composition through the shared Host and its existing Settings RPCs.

use super::*;
use sha2::{Digest, Sha256};

const LIST: &str = "pluginInventory/list";
const ENABLE: &str = "pluginInventory/setEnabled";

async fn control(origin: &str, method: &str, request: Value) -> Value {
    rpc(
        origin,
        method,
        "native-plugin",
        json!({"args":{"request":request}}),
    )
    .await
}

async fn start(profile: &Path, web: &Path, endpoint: &str) -> (Child, String) {
    let mut command = host_command(profile, web, endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    command.env_remove("HYDRA_LSP_COMMAND");
    start_command(command).await
}

fn names(call: &ModelCall) -> Vec<&str> {
    call.payload["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect()
}

fn capabilities(call: &ModelCall) -> Value {
    let names = names(call);
    json!({"todo":names.contains(&"todo_write"),"files":names.contains(&"read"),
        "skills":names.iter().any(|name| name.starts_with("skill_")),"discovery":names.contains(&"capability_search"),
        "ralph":names.contains(&"ralph"),"lsp":names.contains(&"lsp")})
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn finish(call: ModelCall, mux: &mut WebSocketStream<TcpStream>) {
    call.send(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Native plugin fixture completed\"}}]}\n\n",
    )
    .await;
    call.finish().await;
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

fn install_wasm(profile: &Path) {
    let folder = profile.join("plugins/fixture-native");
    fs::create_dir_all(&folder).unwrap();
    let artifact = wat::parse_str(include_str!("wasm-echo.wat")).unwrap();
    let digest: String = Sha256::digest(&artifact)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    fs::write(folder.join("tool.wasm"), artifact).unwrap();
    private_document(
        &folder.join("plugin.toml"),
        &format!(
            r#"
[plugin]
id = "fixture-native"
version = "1.0.0"
api_version = "1"
runtime = "wasm"
enabled = true
artifact = "tool.wasm"
sha256 = "{digest}"
[capabilities]
tools = true
[permissions]
filesystem = "none"
network = []
credentials = []
process = false
[limits]
memory_mb = 1
timeout_ms = 5000
fuel = 100000
[[tools]]
name = "echo"
description = "Execute a fixture tool"
input_schema = {{ type = "object" }}
"#
        ),
    );
}

#[tokio::test]
async fn native_plugin_inventory_persists_the_next_start_and_gates_real_tool_dispatch() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native plugin fixture</title>",
    )
    .unwrap();
    let settings = profile.path().join("settings.yaml");
    let (endpoint, mut calls) = start_model().await;
    let (mcp_url, mut requests) = mcp::mcp_server().await;
    private_document(&settings, &format!("# retained configuration\nplugins:\n  ownerField: retained\n  enabled:\n    legacy-module: false\nmcp-servers:\n  servers:\n    - name: fixture\n      transport: streamable-http\n      enabled: true\n      url: {mcp_url}\n      headers:\n        Authorization: Bearer fixture-private-mcp\n"));
    let skill = profile.path().join("skills/native-fixture");
    fs::create_dir_all(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "---\nname: native-fixture\ndescription: Native fixture instructions\n---\nNATIVE_SKILL_MARKER\n").unwrap();
    install_wasm(profile.path());
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let initial = control(&origin, LIST, json!({})).await;
    assert_eq!(initial["ok"], true, "{initial}");
    let rows = initial["value"]["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 63);
    assert_eq!(
        rows[20..]
            .iter()
            .map(|row| row["entryId"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "hydra-native:repeat-tool-reminder",
            "hydra-native:goal",
            "hydra-native:goal-round-driver",
            "hydra-native:tool-goal",
            "hydra-native:web",
            "hydra-native:tool-web",
            "hydra-native:web-search-deepseek",
            "hydra-native:web-search-http",
            "hydra-native:web-fetch-http",
            "hydra-native:web-search-exa",
            "hydra-native:web-search-perplexity",
            "hydra-native:personalization",
            "hydra-native:agent-instructions",
            "hydra-native:subagents",
            "hydra-native:suggested-prompts",
            "hydra-native:tool-skills",
            "hydra-native:session-version-tools",
            "hydra-native:obsidian-knowledge",
            "hydra-native:tool-media",
            "hydra-native:user-questions",
            "hydra-native:session-control",
            "hydra-native:plan-mode",
            "hydra-native:session-export",
            "hydra-native:feedback",
            "hydra-native:action-cards",
            "hydra-native:mcp-resources",
            "hydra-native:workflow",
            "hydra-native:ralph",
            "hydra-native:lsp",
            "hydra-native:research-policy",
            "hydra-native:schedule",
            "hydra-native:time-context",
            "hydra-native:latest-reminder",
            "hydra-native:working-directory-context",
            "hydra-native:device-hub",
            "hydra-native:deepseek-chat-import",
            "hydra-native:cli-accounts",
            "hydra-native:agent-team",
            "hydra-native:cordis-inspect",
            "hydra-native:deliverables",
            "hydra-native:compaction-image-offload",
            "hydra-native:workspace-dependencies",
            "hydra-native:office-kit",
        ]
    );
    for module in [
        "hydra-native:shell",
        "hydra-native:browser-decisions",
        "hydra-native:jobs",
        "hydra-native:deepseek-account",
        "hydra-native:action-cards",
        "hydra-native:goal",
        "hydra-native:goal-round-driver",
        "hydra-native:tool-goal",
        "hydra-native:web",
        "hydra-native:tool-web",
        "hydra-native:web-search-deepseek",
        "hydra-native:web-search-http",
        "hydra-native:web-fetch-http",
        "hydra-native:personalization",
        "hydra-native:agent-instructions",
        "hydra-native:subagents",
        "hydra-native:mutations",
        "hydra-native:ralph",
        "hydra-native:research-policy",
        "hydra-native:suggested-prompts",
    ] {
        assert!(rows
            .iter()
            .any(|row| row["entryId"] == module && row["enabled"] == true));
    }
    assert!(rows.iter().all(|row| {
        if [
            "hydra-native:session-title-first-prompt-llm",
            "hydra-native:session-title-all-prompts-llm",
            "hydra-native:web-search-exa",
            "hydra-native:web-search-perplexity",
            "hydra-native:session-control",
            "hydra-native:workspace-dependencies",
            "hydra-native:lsp",
        ]
        .iter()
        .any(|id| row["entryId"] == *id)
        {
            row["enabled"] == false && row["fiberPhase"].is_null()
        } else {
            row["enabled"] == true && row["fiberPhase"] == "active"
        }
    }));
    assert_eq!(rows[0]["toggleable"], false);
    assert_eq!(rows[0]["required"], true);
    let research = rows.iter().find(|row| row["entryId"] == "hydra-native:research-policy").unwrap();
    assert_eq!(research["toggleable"], true);
    assert_eq!(research["required"], false);

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for method in [LIST, ENABLE] {
        for origin_header in [None, Some("http://localhost:1")] {
            let mut request = client.post(format!("{origin}/api/{method}"));
            if let Some(value) = origin_header {
                request = request.header("Origin", value);
            }
            assert_eq!(request.json(&json!({"type":"client-request","rpcId":"cross-origin","method":method,"payload":{"args":{}}})).send().await.unwrap().status(), 403);
        }
    }
    let original = fs::read(&settings).unwrap();
    assert_eq!(
        control(
            &origin,
            ENABLE,
            json!({"entryId":"hydra-native:todo","enabled":true})
        )
        .await["value"]["restartRequired"],
        false
    );
    assert_eq!(fs::read(&settings).unwrap(), original);
    for request in [
        json!({"entryId":"missing","enabled":false}),
        json!({"entryId":"hydra-native:runtime","enabled":false}),
        json!({"entryId":"hydra-native:todo","enabled":"false"}),
        json!({"entryId":"hydra-native:todo","enabled":false,"layer":"shared"}),
        json!({"entryId":"hydra-native:otel","enabled":true}),
        json!({"entryId":"hydra-native:otel","enabled":false}),
        json!({"entryId":"hydra-native:session-telemetry-otel","enabled":true}),
        json!({"entryId":"hydra-native:session-telemetry-otel","enabled":false}),
        json!({"entryId":"hydra-native:desktop-product-telemetry","enabled":true}),
        json!({"entryId":"hydra-native:desktop-product-telemetry","enabled":false}),
        json!({"entryId":"hydra-native:product-analytics","enabled":true}),
        json!({"entryId":"hydra-native:product-analytics","enabled":false}),
        json!({"entryId":"hydra-native:plugin-package-inventory-deepseek","enabled":true}),
        json!({"entryId":"hydra-native:plugin-package-inventory-deepseek","enabled":false}),
    ] {
        assert_eq!(control(&origin, ENABLE, request).await["ok"], false);
        assert_eq!(fs::read(&settings).unwrap(), original);
    }
    assert_eq!(
        rpc(
            &origin,
            LIST,
            "wrong-arguments",
            json!({"args":{"unexpected":{}}})
        )
        .await["ok"],
        false
    );
    let workspace = rpc(
        &origin,
        "workspace.create",
        "workspace",
        json!({"path":web.path()}),
    )
    .await["value"]["workspace"]["workspaceId"]
        .clone();
    let scoped = control(&origin, LIST, json!({"workspaceId":workspace})).await;
    assert_eq!(
        scoped["value"],
        json!({"entries":[],"workspaceId":workspace,"layer":"local"})
    );
    assert_eq!(
        control(&origin, LIST, json!({"workspaceId":"missing"})).await["error"]["code"],
        "workspace-not-found"
    );
    assert_eq!(
        control(
            &origin,
            ENABLE,
            json!({"workspaceId":workspace,"entryId":"hydra-native:todo","enabled":false})
        )
        .await["ok"],
        false
    );
    assert_eq!(fs::read(&settings).unwrap(), original);

    let enabled = rows.iter().skip(1).filter(|row| row["enabled"] == true);
    // Disable consumers before their required domain providers.
    let consumers = enabled.clone().filter(|row| {
        !matches!(
            row["entryId"].as_str(),
            Some("hydra-native:goal" | "hydra-native:web" | "hydra-native:workflow" | "hydra-native:subagents")
        )
    });
    let domain = enabled.filter(|row| {
        matches!(
            row["entryId"].as_str(),
            Some("hydra-native:goal" | "hydra-native:web" | "hydra-native:workflow" | "hydra-native:subagents")
        )
    });
    for row in consumers.chain(domain) {
        let changed = control(
            &origin,
            ENABLE,
            json!({"entryId":row["entryId"],"enabled":false}),
        )
        .await;
        let live = matches!(
            row["entryId"].as_str(),
            Some(
                "hydra-native:llm-retry"
                    | "hydra-native:model-call-log"
                    | "hydra-native:repeat-tool-reminder"
                    | "hydra-native:feedback"
                    | "hydra-native:session-export"
                    | "hydra-native:suggested-prompts"
                    | "hydra-native:deepseek-chat-import"
            )
        );
        assert_eq!(changed["value"]["restartRequired"], !live, "{changed}");
        let saved = changed["value"]["snapshot"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|candidate| candidate["entryId"] == row["entryId"])
            .unwrap();
        assert_eq!(saved["enabled"], !live);
        if live {
            assert!(saved.get("pendingEnabled").is_none());
        } else {
            assert_eq!(saved["pendingEnabled"], false);
        }
        assert_eq!(saved["changedSinceStart"], true);
    }
    let saved_bytes = fs::read(&settings).unwrap();
    assert!(String::from_utf8_lossy(&saved_bytes).contains("# retained configuration"));
    let saved =
        yaml_rust2::YamlLoader::load_from_str(std::str::from_utf8(&saved_bytes).unwrap()).unwrap();
    assert_eq!(saved[0]["plugins"]["ownerField"].as_str(), Some("retained"));
    assert_eq!(
        saved[0]["plugins"]["enabled"]["legacy-module"].as_bool(),
        Some(false)
    );
    control(
        &origin,
        ENABLE,
        json!({"entryId":"hydra-native:todo","enabled":false}),
    )
    .await;
    assert_eq!(fs::read(&settings).unwrap(), saved_bytes);

    let id = "native-plugins-fixture";
    assert_eq!(
        rpc(
            &origin,
            "session.create",
            "create",
            json!({"sessionId":id,"workspaceId":workspace})
        )
        .await["ok"],
        true
    );
    let mut mux = socket(&origin, "events.mux").await;
    rpc(
        &origin,
        "session.prompt",
        "before-restart",
        prompt(id, "Track the native task"),
    )
    .await;
    let before = next(&mut calls).await;
    let before_capabilities = capabilities(&before);
    assert!(names(&before).contains(&"todo_write"));
    assert!(names(&before).contains(&"read"));
    assert!(names(&before).contains(&"capability_search"));
    assert_eq!(names(&before).iter().filter(|name| **name == "ralph").count(), 1);
    assert!(!names(&before).contains(&"lsp"));
    mcp::tool_call(
        &before,
        "before-restart",
        "todo_write",
        json!({"todos":[{"content":"Retained task","status":"completed"}]}),
    )
    .await;
    let result = next(&mut calls).await;
    assert!(result.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("Updated todo list"));
    finish(result, &mut mux).await;
    stop(child).await;

    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    let current = control(&origin, LIST, json!({})).await;
    for row in current["value"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
    {
        assert_eq!(row["enabled"], false);
        assert_eq!(row["initialEnabled"], false);
        assert_eq!(row["restartRequired"], false);
        assert_eq!(row["fiberPhase"], Value::Null);
    }
    rpc(&origin, "session.create", "reopen", json!({"sessionId":id})).await;
    assert_eq!(
        rpc(&origin, "skill.list", "skills", json!({"sessionId":id})).await["value"]["skills"],
        json!([])
    );
    let mut mux = socket(&origin, "events.mux").await;
    rpc(
        &origin,
        "session.prompt",
        "disabled",
        prompt(id, "/native-fixture track a task"),
    )
    .await;
    let after = next(&mut calls).await;
    let after_capabilities = capabilities(&after);
    assert!(names(&after).is_empty());
    assert!(!after.payload["messages"]
        .to_string()
        .contains("NATIVE_SKILL_MARKER"));
    mcp::tool_call(&after, "disabled-todo", "todo_write", json!({"todos":[]})).await;
    let refused = next(&mut calls).await;
    let refusal = refused.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .clone();
    assert_eq!(refusal, "Unknown tool");
    finish(refused, &mut mux).await;
    assert!(
        requests.try_recv().is_err(),
        "disabled MCP must not initialize a connection"
    );

    let code_id = "disabled-native-code";
    rpc(
        &origin,
        "session.create",
        "code",
        json!({"sessionId":code_id,"cwd":web.path(),"agentPreset":"code"}),
    )
    .await;
    rpc(
        &origin,
        "session.prompt",
        "code",
        prompt(code_id, "Try the disabled tool"),
    )
    .await;
    let program = next(&mut calls).await;
    assert_eq!(names(&program), ["run_code"]);
    mcp::tool_call(&program, "disabled-nested", "run_code", json!({"code":"return await tools.todo_write({todos: []});","description":"Try a disabled native tool"})).await;
    let failed = next(&mut calls).await;
    assert!(!failed.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("Updated todo list"));
    finish(failed, &mut mux).await;

    let enabled = control(
        &origin,
        ENABLE,
        json!({"entryId":"hydra-native:todo","enabled":true}),
    )
    .await;
    assert_eq!(enabled["value"]["restartRequired"], true);
    let snapshot = json!({"beforeRestart":before_capabilities,"afterRestart":after_capabilities,"refused":refusal});
    assert_eq!(
        snapshot,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-plugin-inventory.json"))
            .unwrap()
    );
    stop(child).await;
    let (child, origin) = start(profile.path(), web.path(), &endpoint).await;
    rpc(&origin, "session.create", "reopen", json!({"sessionId":id})).await;
    let mut mux = socket(&origin, "events.mux").await;
    rpc(
        &origin,
        "session.prompt",
        "reenabled",
        prompt(id, "Check restored tools"),
    )
    .await;
    let restored = next(&mut calls).await;
    assert_eq!(names(&restored), ["todo_write"]);
    finish(restored, &mut mux).await;
    stop(child).await;
}

#[tokio::test]
async fn native_plugin_startup_rejects_invalid_or_required_plugin_disablements() {
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Rejected native settings</title>",
    )
    .unwrap();
    for contents in [
        "plugins: {enabled: false}",
        "plugins: {enabled: {hydra-native:todo: [false]}}",
        "plugins: {enabled: {hydra-native:runtime: false}}",
        "plugins: {enabled: {hydra-native:unknown: false}}",
    ] {
        let profile = tempfile::tempdir().unwrap();
        private_document(&profile.path().join("settings.yaml"), contents);
        let mut command = raw_host_command(profile.path(), web.path(), "http://127.0.0.1:9");
        command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
        let output = timeout(WAIT, command.output()).await.unwrap().unwrap();
        assert!(
            !output.status.success(),
            "invalid enablement must fail at startup"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("hydra web:"));
        assert_eq!(
            fs::read_to_string(profile.path().join("settings.yaml")).unwrap(),
            contents
        );
    }
}

#[tokio::test]
async fn disabled_native_mcp_keeps_imported_controls_without_starting_servers() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Native MCP bridge</title>",
    )
    .unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        "plugins:\n  enabled:\n    hydra-native:mcp: false\n",
    );
    let (url, mut requests) = mcp::mcp_server().await;
    imported::install(profile.path(), &url, "portable");
    let (endpoint, _) = start_model().await;
    let launch = || {
        let mut command = host_command(profile.path(), web.path(), &endpoint);
        command
            .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1")
            .env("HYDRA_FIXTURE_IMPORTED_BEARER", "fixture-private-mcp");
        command
    };
    let (child, origin) = start_command(launch()).await;
    let enabled = rpc(
        &origin,
        "pluginInventory/enablePlugin",
        "enable-imported",
        json!({"args":{"identityOrName":"fixture-bundle"}}),
    )
    .await;
    assert_eq!(enabled["ok"], true, "{enabled}");
    let bundle = &enabled["value"]["plugins"][0];
    assert_eq!(bundle["enabled"], true);
    assert_eq!(bundle["lifecycle"], "enabled");
    let identity = bundle["identity"].clone();
    let server = bundle["mcpServers"][0]["name"].clone();
    let enable_server = |origin: String, identity: Value, server: Value| async move {
        rpc(
            &origin,
            "pluginInventory/setPluginMcpServerEnabled",
            "enable-server",
            json!({"args":{"request":{"identity":identity,"server":server,"enabled":true}}}),
        )
        .await
    };
    let edited = enable_server(origin.clone(), identity.clone(), server.clone()).await;
    assert_eq!(edited["ok"], true, "{edited}");
    assert_eq!(
        edited["value"]["plugins"][0]["mcpServers"][0]["startupState"],
        "not-started"
    );
    assert!(
        requests.try_recv().is_err(),
        "a disabled native bridge must not warm imported connections"
    );
    assert_eq!(
        control(
            &origin,
            ENABLE,
            json!({"entryId":"hydra-native:mcp","enabled":true})
        )
        .await["value"]["restartRequired"],
        true
    );
    let pending = enable_server(origin.clone(), identity.clone(), server.clone()).await;
    assert_eq!(pending["value"]["plugins"][0]["lifecycle"], "enabled");
    assert!(requests.try_recv().is_err());
    stop(child).await;
    let (child, origin) = start_command(launch()).await;
    let ready = enable_server(origin.clone(), identity, server).await;
    assert_eq!(ready["ok"], true, "{ready}");
    let bundle = &ready["value"]["plugins"][0];
    assert_eq!(bundle["lifecycle"], "loaded");
    assert_eq!(bundle["mcpServers"][0]["startupState"], "started");
    assert!(
        requests.try_recv().is_ok(),
        "the enabled bridge must initialize the imported server"
    );
    stop(child).await;
}
