//! Exercise the Settings transport and workspace-scoped MCP connections through the actual Host.

use super::*;

const LIST: &str = "pluginInventory/listMcpServers";
const DEFINE: &str = "pluginInventory/defineMcpServer";
const ENABLE: &str = "pluginInventory/setMcpServerEnabled";
const REMOVE: &str = "pluginInventory/removeMcpServer";

async fn control(origin: &str, method: &str, args: Value) -> Value {
    rpc(
        origin,
        method,
        "mcp-settings",
        json!({"args":{"request":args}}),
    )
    .await
}

async fn workspace(origin: &str, path: &Path) -> Value {
    let response = rpc(
        origin,
        "workspace.create",
        "workspace",
        json!({"path":path}),
    )
    .await;
    assert_eq!(response["ok"], true, "{response}");
    response["value"]["workspace"]["workspaceId"].clone()
}

async fn trust(origin: &str, workspace: &Value, trusted: bool) {
    let response = rpc(
        origin,
        "settings.setWorkspaceTrust",
        "trust",
        json!({"workspaceId":workspace,"trusted":trusted}),
    )
    .await;
    assert_eq!(response["value"]["trusted"], trusted, "{response}");
}

fn definition(url: &str) -> Value {
    json!({"name":"fixture","enabled":true,"transport":"streamable-http","url":url,
        "headers":{"Authorization":"Bearer fixture-private-mcp"}})
}

fn doc(url: &str) -> String {
    json!({"mcp-servers":{"servers":[definition(url)]}}).to_string()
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

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn request(
    origin: &str,
    mux: &mut WebSocketStream<TcpStream>,
    calls: &mut mpsc::Receiver<ModelCall>,
    session: &Value,
    phase: &str,
) -> Value {
    let id = session.as_str().unwrap();
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            phase,
            prompt(id, "Use weather MCP")
        )
        .await["ok"],
        true
    );
    let first = next(calls).await;
    mcp::tool_call(
        &first,
        "search",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let found = next(calls).await;
    let result = found.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(result.contains(mcp::TOOL), "{result}");
    mcp::tool_call(
        &found,
        "load",
        "capability_load",
        json!({"names":[mcp::TOOL]}),
    )
    .await;
    let loaded = next(calls).await;
    assert!(loaded.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == mcp::TOOL));
    mcp::tool_call(&loaded, phase, mcp::TOOL, json!({"city":"Hue"})).await;
    let approval = mcp::pending(mux).await;
    assert_eq!(approval["payload"]["sessionId"], *session);
    approval
}

async fn allow(
    origin: &str,
    mux: &mut WebSocketStream<TcpStream>,
    calls: &mut mpsc::Receiver<ModelCall>,
    session: &Value,
    approval: &Value,
    expected: &str,
) -> String {
    assert_eq!(
        mcp::approval(origin, approval, "allowed-once", session).await,
        json!({"accepted":true})
    );
    complete(mux, calls, session, expected).await
}

async fn complete(
    mux: &mut WebSocketStream<TcpStream>,
    calls: &mut mpsc::Receiver<ModelCall>,
    session: &Value,
    expected: &str,
) -> String {
    let completed = next(calls).await;
    let text = completed.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(text.contains(expected), "{text}");
    let text = text.to_owned();
    completed.finish().await;
    timeout(WAIT, async {
        loop {
            let event = next_envelope(mux).await["payload"].clone();
            if event["sessionId"] == *session && event["event"]["type"] == "turn/end" {
                break;
            }
        }
    })
    .await
    .unwrap();
    text
}

#[tokio::test]
async fn workspace_mcp_uses_its_own_server_instance_and_revalidates_trust_after_approval() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Workspace MCP</title>",
    )
    .unwrap();
    let (global_url, mut global) = mcp::mcp_server_answer("Global result").await;
    let (alpha_url, mut alpha) = mcp::mcp_server_answer("Alpha result").await;
    let (beta_url, mut beta) = mcp::mcp_server_answer("Beta result").await;
    private_document(&profile.path().join("settings.yaml"), &doc(&global_url));
    fs::create_dir(first.path().join(".hydra")).unwrap();
    fs::create_dir(second.path().join(".hydra")).unwrap();
    private_document(&first.path().join(".hydra/settings.yaml"), &doc(&beta_url));
    private_document(
        &first.path().join(".hydra/settings.local.yaml"),
        &doc(&alpha_url),
    );
    private_document(&second.path().join(".hydra/settings.yaml"), &doc(&beta_url));
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let a = workspace(&origin, first.path()).await;
    let b = workspace(&origin, second.path()).await;
    let s1 = rpc(&origin, "session.create", "first", json!({"workspaceId":a})).await["value"]
        ["sessionId"]
        .clone();
    let s2 = rpc(
        &origin,
        "session.create",
        "second",
        json!({"workspaceId":b}),
    )
    .await["value"]["sessionId"]
        .clone();
    let mut mux = socket(&origin, "events.mux").await;
    let before_trust = request(&origin, &mut mux, &mut calls, &s1, "before-trust").await;
    let global_result = allow(
        &origin,
        &mut mux,
        &mut calls,
        &s1,
        &before_trust,
        "Global result",
    )
    .await;
    assert_eq!(requests(&mut global, "tools/call"), 1);
    assert!(alpha.try_recv().is_err() && beta.try_recv().is_err());

    trust(&origin, &a, true).await;
    trust(&origin, &b, true).await;
    let first_pending = request(&origin, &mut mux, &mut calls, &s1, "alpha").await;
    let second_pending = request(&origin, &mut mux, &mut calls, &s2, "beta").await;
    assert_eq!(requests(&mut alpha, "tools/call"), 0);
    assert_eq!(requests(&mut beta, "tools/call"), 0);
    let beta_result = allow(
        &origin,
        &mut mux,
        &mut calls,
        &s2,
        &second_pending,
        "Beta result",
    )
    .await;
    let alpha_result = allow(
        &origin,
        &mut mux,
        &mut calls,
        &s1,
        &first_pending,
        "Alpha result",
    )
    .await;
    assert_eq!(requests(&mut alpha, "tools/call"), 1);
    assert_eq!(requests(&mut beta, "tools/call"), 1);

    let revoked_pending = request(&origin, &mut mux, &mut calls, &s1, "revoked").await;
    trust(&origin, &a, false).await;
    let revoked_result = complete(&mut mux, &mut calls, &s1, "MCP server settings changed").await;
    assert_eq!(
        mcp::approval(&origin, &revoked_pending, "allowed-once", &s1).await,
        json!({"accepted":false,"reason":"not-pending"})
    );
    assert_eq!(requests(&mut alpha, "tools/call"), 0);
    assert_eq!(requests(&mut global, "tools/call"), 0);
    let other = control(&origin, LIST, json!({"workspaceId":b,"layer":"shared"})).await;
    assert_eq!(other["value"]["servers"][0]["status"], "started");
    assert!(other["value"]["servers"][0]["tools"]
        .as_array()
        .unwrap()
        .contains(&json!(mcp::TOOL)));
    assert_eq!(
        json!([global_result, alpha_result, beta_result, revoked_result]),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-workspace-mcp.json"))
            .unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn mcp_settings_edit_the_selected_layer_without_returning_stored_credentials() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    fs::write(web.path().join("index.html"), "<title>MCP settings</title>").unwrap();
    let (endpoint, _) = start_model().await;
    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let id = workspace(&origin, project.path()).await;
    let source = project.path().join(".hydra").join("settings.yaml");
    fs::create_dir(source.parent().unwrap()).unwrap();
    fs::write(
        &source,
        "# project comment\npermission:\n  defaultPreset: read-only\n",
    )
    .unwrap();
    let url = "https://example.invalid/mcp?secret=fixture-query";
    let input = json!({"workspaceId":id,"layer":"shared","mode":"create","name":"remote","transport":"streamable-http","url":url,
        "headers":{"Authorization":"Bearer fixture-header"},"env":{"API_TOKEN":"fixture-env"}});
    let created = control(&origin, DEFINE, input.clone()).await;
    assert_eq!(created["ok"], true, "{created}");
    let exposed = &created["value"]["servers"][0];
    assert_eq!(exposed["url"], "https://example.invalid/mcp");
    assert_eq!(exposed["headerNames"], json!(["Authorization"]));
    assert_eq!(exposed["envNames"], json!(["API_TOKEN"]));
    assert!(!created.to_string().contains("fixture-"));
    assert_eq!(
        control(&origin, DEFINE, input).await["error"]["code"],
        "settings-rejected"
    );
    let replaced = control(&origin, DEFINE, json!({"workspaceId":id,"layer":"shared","mode":"replace","name":"remote","transport":"streamable-http","toolCallTimeoutMs":1000})).await;
    assert_eq!(replaced["ok"], true, "{replaced}");
    let stored = fs::read_to_string(&source).unwrap();
    for text in [
        "fixture-header",
        "fixture-env",
        "fixture-query",
        "# project comment",
        "defaultPreset: read-only",
    ] {
        assert!(stored.contains(text), "{text}");
    }
    let scope = json!({"workspaceId":id,"layer":"shared"});
    let enabled = control(
        &origin,
        ENABLE,
        json!({"workspaceId":id,"layer":"shared","name":"remote","enabled":true}),
    )
    .await;
    assert_eq!(enabled["value"]["servers"][0]["enabled"], true);
    assert_eq!(enabled["value"]["servers"][0]["status"], "stopped");
    assert_eq!(
        control(&origin, LIST, json!({})).await["value"]["servers"],
        json!([])
    );
    assert_eq!(
        control(&origin, LIST, json!({"workspaceId":id,"layer":"local"})).await["value"]["servers"],
        json!([])
    );
    let response = reqwest::Client::new().post(format!("{origin}/api/{LIST}"))
        .json(&json!({"type":"client-request","rpcId":"no-origin","method":LIST,"payload":{"args":{"request":scope}}}))
        .send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::FORBIDDEN);
    stop(child).await;

    let (child, origin) = start_host(profile.path(), web.path(), &endpoint).await;
    let persisted = control(&origin, LIST, scope).await;
    assert_eq!(persisted["value"]["servers"][0]["enabled"], true);
    assert_eq!(persisted["value"]["servers"][0]["toolCallTimeoutMs"], 1000);
    assert!(!persisted.to_string().contains("fixture-"));
    let removed = control(
        &origin,
        REMOVE,
        json!({"workspaceId":id,"layer":"shared","name":"remote"}),
    )
    .await;
    assert_eq!(removed["value"]["servers"], json!([]));
    let stored = fs::read_to_string(&source).unwrap();
    assert!(!stored.contains("fixture-"));
    assert!(stored.contains("# project comment") && stored.contains("defaultPreset: read-only"));
    stop(child).await;
}
