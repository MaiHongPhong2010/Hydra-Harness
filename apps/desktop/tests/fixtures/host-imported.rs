//! Exercise imported MCP ownership, policy changes and restart through the native Host.

use super::*;

const ID: &str = "fixture-bundle@0123456789abcdef";
const SERVER: &str = "weather.api";
const TOOL: &str = "mcp__p0bd5b8fc11-dedc3f31ae__lookup";
const LIST: &str = "pluginInventory/listImportedPlugins";
const ENABLE: &str = "pluginInventory/enablePlugin";
const DISABLE: &str = "pluginInventory/disablePlugin";
const SERVER_ENABLE: &str = "pluginInventory/setPluginMcpServerEnabled";
const APPROVAL: &str = "pluginInventory/setPluginMcpToolApproval";

pub(super) fn install(profile: &Path, url: &str, format: &str) -> PathBuf {
    let root = profile.join("plugins/cache/0123456789abcdef/fixture-bundle/1.0.0");
    fs::create_dir_all(root.join(".codex-plugin")).unwrap();
    let mut manifest =
        json!({"name":"fixture-bundle","version":"1.0.0","description":"Imported weather fixture"});
    let configuration = json!({"mcpServers":{SERVER:{"type":"http","url":url,"bearer_token_env_var":"HYDRA_FIXTURE_IMPORTED_BEARER"}}});
    if format == "portable" {
        manifest["$schema"] = json!("https://agent-plugins.org/schemas/1.0.0/plugin.schema.json");
        fs::write(root.join("plugin.json"), manifest.to_string()).unwrap();
        fs::write(root.join("mcp.json"), configuration.to_string()).unwrap();
    } else {
        fs::write(root.join(".codex-plugin/plugin.json"), manifest.to_string()).unwrap();
        fs::write(root.join(".mcp.json"), configuration.to_string()).unwrap();
    }
    fs::write(root.join("artifact.txt"), "version one").unwrap();
    private_document(&profile.join("plugins/registry.json"), &json!({"version":1,"plugins":{ID:{
        "name":"fixture-bundle","source":{"kind":"local","source":"fixture-source","sourceId":"0123456789abcdef"},
        "activeVersion":"1.0.0","versions":{"1.0.0":{"installedAt":"2026-12-09T00:00:00Z"}},"enabled":false,
        "mcp":{SERVER:{"enabled":false,"defaultToolsApprovalMode":"ask","toolApproval":{}}},"retainedField":"preserved"
    }}}).to_string());
    root
}

async fn control(origin: &str, method: &str, args: Value) -> Value {
    rpc(origin, method, "imported-control", json!({"args":args})).await
}

fn sibling(profile: &Path, url: &str) {
    let folder = profile.join("plugins/cache/fedcba9876543210/z-sibling/1.0.0");
    fs::create_dir_all(folder.join(".codex-plugin")).unwrap();
    fs::write(
        folder.join(".codex-plugin/plugin.json"),
        json!({"name":"z-sibling","version":"1.0.0"}).to_string(),
    )
    .unwrap();
    fs::write(folder.join(".mcp.json"), json!({"mcpServers":{SERVER:{"url":url,"headers":{"Authorization":"Bearer fixture-private-mcp"}}}}).to_string()).unwrap();
    let path = profile.join("plugins/registry.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let mut record = registry["plugins"][ID].clone();
    record["name"] = json!("z-sibling");
    record["source"]["sourceId"] = json!("fedcba9876543210");
    record["enabled"] = json!(true);
    record["mcp"][SERVER]["enabled"] = json!(true);
    registry["plugins"]["z-sibling@fedcba9876543210"] = record;
    private_document(&path, &registry.to_string());
}

async fn select(origin: &str, method: &str) -> Value {
    let response = control(origin, method, json!({"identityOrName":ID})).await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"]["plugins"][0].clone()
}

async fn server(origin: &str, enabled: bool) -> Value {
    let response = control(
        origin,
        SERVER_ENABLE,
        json!({"request":{"identity":ID,"server":SERVER,"enabled":enabled}}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"]["plugins"][0]["mcpServers"][0].clone()
}

async fn policy(origin: &str, tool: &str, approval: &str) -> Value {
    let response = control(
        origin,
        APPROVAL,
        json!({"request":{"identity":ID,"server":SERVER,"tool":tool,"approval":approval}}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"]["plugins"][0]["mcpServers"][0].clone()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn ended(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

async fn invoke(origin: &str, calls: &mut mpsc::Receiver<ModelCall>, session: &Value, turn: &str) {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            turn,
            prompt(session.as_str().unwrap(), "Use imported weather")
        )
        .await["ok"],
        true
    );
    let first = next(calls).await;
    assert!(!first.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == TOOL));
    mcp::tool_call(
        &first,
        "search",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let searched = next(calls).await;
    assert!(searched.payload["messages"].to_string().contains(TOOL));
    let result: Value = serde_json::from_str(
        searched.payload["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert!(result.get("unavailablePlugins").is_none(), "{result}");
    mcp::tool_call(
        &searched,
        "load",
        "capability_load",
        json!({"names":[TOOL]}),
    )
    .await;
    let loaded = next(calls).await;
    assert!(loaded.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == TOOL));
    mcp::tool_call(&loaded, "lookup", TOOL, json!({"city":"Hue"})).await;
}

fn requests(queue: &mut mpsc::Receiver<Value>, method: &str) -> usize {
    let mut count = 0;
    while let Ok(request) = queue.try_recv() {
        if request["method"] == method {
            count += 1;
        }
    }
    count
}

#[tokio::test]
async fn imported_mcp_lifecycle_rechecks_approval_and_preserves_the_existing_registry() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>Imported MCP</title>").unwrap();
    let (url, mut requests_queue) = mcp::mcp_server().await;
    let root = install(profile.path(), &url, "legacy");
    sibling(profile.path(), &url);
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    command.env("HYDRA_FIXTURE_IMPORTED_BEARER", "fixture-private-mcp");
    let (child, origin) = start_command(command).await;
    let mut mux = socket(&origin, "events.mux").await;
    let initial = control(&origin, LIST, json!({})).await;
    assert_eq!(initial["ok"], true, "{initial}");
    assert_eq!(initial["value"]["plugins"][0]["initialEnabled"], false);
    assert_eq!(select(&origin, ENABLE).await["lifecycle"], "loaded");
    assert!(requests_queue.try_recv().is_err());
    let connected = server(&origin, true).await;
    assert_eq!(connected["startupState"], "started", "{connected}");
    assert!(connected["tools"]
        .as_array()
        .unwrap()
        .contains(&json!(TOOL)));
    assert_eq!(requests(&mut requests_queue, "initialize"), 1);
    assert!(!connected.to_string().contains("fixture-private-mcp"));
    let registry_path = profile.path().join("plugins/registry.json");
    let unchanged = fs::read(&registry_path).unwrap();
    let unknown = control(
        &origin,
        SERVER_ENABLE,
        json!({"request":{"identity":ID,"server":"undeclared","enabled":true}}),
    )
    .await;
    assert_eq!(unknown["ok"], false);
    assert_eq!(fs::read(&registry_path).unwrap(), unchanged);
    assert_eq!(control(&origin,"pluginInventory/defineMcpServer",json!({"request":{"mode":"create","name":"user","transport":"stdio","command":"unused","enabled":false}})).await["ok"],true);
    assert_eq!(
        control(&origin, LIST, json!({})).await["value"]["plugins"][0]["mcpServers"][0]
            ["startupState"],
        "started"
    );
    assert_eq!(requests(&mut requests_queue, "initialize"), 0);
    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    let session = created["value"]["sessionId"].clone();

    invoke(&origin, &mut calls, &session, "disable-pending").await;
    let pending = mcp::pending(&mut mux).await;
    assert_eq!(requests(&mut requests_queue, "tools/call"), 0);
    assert_eq!(server(&origin, false).await["startupState"], "not-started");
    let refused = next(&mut calls).await;
    assert_eq!(
        mcp::approval(&origin, &pending, "allowed-once", &session).await["accepted"],
        false
    );
    let disabled = refused.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .clone();
    assert_eq!(
        disabled,
        "MCP server settings changed. Search for the tool again."
    );
    assert_eq!(requests(&mut requests_queue, "tools/call"), 0);
    refused.finish().await;
    ended(&mut mux).await;

    server(&origin, true).await;
    assert_eq!(requests(&mut requests_queue, "initialize"), 1);
    let allowed_policy = policy(&origin, "lookup", "allow").await;
    assert_eq!(allowed_policy["startupState"], "started");
    assert_eq!(requests(&mut requests_queue, "initialize"), 0);
    invoke(&origin, &mut calls, &session, "allow").await;
    let allowed = next(&mut calls).await;
    assert!(allowed.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("Hue: sunny"));
    assert_eq!(requests(&mut requests_queue, "tools/call"), 1);
    allowed.finish().await;
    ended(&mut mux).await;

    let denied_policy = policy(&origin, TOOL, "deny").await;
    assert!(denied_policy["toolApproval"].get("lookup").is_none());
    let mut conflict: Value = serde_json::from_slice(&fs::read(&registry_path).unwrap()).unwrap();
    conflict["plugins"][ID]["mcp"][SERVER]["toolApproval"]["lookup"] = json!("allow");
    private_document(&registry_path, &conflict.to_string());
    invoke(&origin, &mut calls, &session, "deny").await;
    let denied = next(&mut calls).await;
    let denial = denied.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .clone();
    assert_eq!(requests(&mut requests_queue, "tools/call"), 0);
    denied.finish().await;
    ended(&mut mux).await;

    policy(&origin, TOOL, "ask").await;
    invoke(&origin, &mut calls, &session, "artifact-change").await;
    let pending = mcp::pending(&mut mux).await;
    fs::write(root.join("artifact.txt"), "version two").unwrap();
    assert_eq!(
        mcp::approval(&origin, &pending, "allowed-once", &session).await["accepted"],
        true
    );
    let changed = next(&mut calls).await;
    assert!(changed.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("settings changed"));
    assert_eq!(requests(&mut requests_queue, "tools/call"), 0);
    changed.finish().await;
    ended(&mut mux).await;
    let disabled_bundle = select(&origin, DISABLE).await;
    assert_eq!(disabled_bundle["enabled"], false);
    assert_eq!(
        control(&origin, LIST, json!({})).await["value"]["plugins"][1]["mcpServers"][0]
            ["startupState"],
        "started"
    );
    select(&origin, ENABLE).await;
    let log = rpc(
        &origin,
        "session.history",
        "history",
        json!({"sessionId":session,"limit":256}),
    )
    .await;
    let events = history_events(&log);
    let decisions: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "approval/decided")
        .map(|event| event["data"]["outcome"].clone())
        .collect();
    assert_eq!(
        json!({"disabled":disabled,"denied":denial,"decisions":decisions,"successfulCalls":1}),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-imported-mcp.json"))
            .unwrap()
    );
    assert!(!log.to_string().contains("fixture-private-mcp"));
    let saved: Value = serde_json::from_slice(&fs::read(&registry_path).unwrap()).unwrap();
    assert_eq!(saved["plugins"][ID]["retainedField"], "preserved");
    assert_eq!(
        saved["plugins"][ID]["mcp"][SERVER]["toolApproval"],
        json!({TOOL:"ask"})
    );
    stop(child).await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let view = control(&origin, LIST, json!({})).await;
    assert_eq!(view["value"]["plugins"][0]["initialEnabled"], true);
    assert_eq!(
        view["value"]["plugins"][0]["mcpServers"][0]["toolApproval"],
        json!({TOOL:"ask"})
    );
    stop(child).await;
}

#[tokio::test]
async fn imported_mcp_refuses_linked_artifacts_and_unsupported_bundle_activation() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Imported policy</title>",
    )
    .unwrap();
    let root = install(profile.path(), "http://127.0.0.1:9/mcp", "portable");
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    assert_eq!(select(&origin, ENABLE).await["enabled"], true);
    for origin_header in [None, Some("http://example.invalid")] {
        let mut request = reqwest::Client::new().post(format!("{origin}/api/{LIST}"))
            .json(&json!({"type":"client-request","rpcId":"refused","method":LIST,"payload":{"args":{}}}));
        if let Some(header) = origin_header {
            request = request.header("origin", header);
        }
        assert_eq!(
            request.send().await.unwrap().status(),
            reqwest::StatusCode::FORBIDDEN
        );
    }
    let secret = outside.path().join("external.txt");
    fs::write(&secret, "fixture external bytes").unwrap();
    fs::hard_link(&secret, root.join("linked.txt")).unwrap();
    let rejected = control(&origin, ENABLE, json!({"identityOrName":ID})).await;
    assert_eq!(rejected["ok"], false);
    assert_eq!(select(&origin, DISABLE).await["enabled"], false);
    assert_eq!(
        fs::read_to_string(&secret).unwrap(),
        "fixture external bytes"
    );
    let mut mux = socket(&origin, "events.mux").await;
    let created = rpc(
        &origin,
        "session.create",
        "after-invalid-bundle",
        json!({"cwd":web.path()}),
    )
    .await;
    let session = created["value"]["sessionId"].as_str().unwrap();
    assert_eq!(
        rpc(
            &origin,
            "session.prompt",
            "native-chat",
            prompt(session, "Continue without the damaged bundle")
        )
        .await["ok"],
        true
    );
    let call = next(&mut calls).await;
    call.event(
        json!({"choices":[{"delta":{"content":"Host remains available"},"finish_reason":null}]}),
    )
    .await;
    call.finish().await;
    ended(&mut mux).await;
    fs::remove_file(root.join("linked.txt")).unwrap();
    fs::write(root.join("hooks.json"), "{}").unwrap();
    let before = fs::read(profile.path().join("plugins/registry.json")).unwrap();
    assert_eq!(
        control(&origin, ENABLE, json!({"identityOrName":ID})).await["ok"],
        false
    );
    assert_eq!(
        fs::read(profile.path().join("plugins/registry.json")).unwrap(),
        before
    );
    fs::remove_file(root.join("hooks.json")).unwrap();
    assert_eq!(select(&origin, ENABLE).await["lifecycle"], "loaded");
    stop(child).await;
}
