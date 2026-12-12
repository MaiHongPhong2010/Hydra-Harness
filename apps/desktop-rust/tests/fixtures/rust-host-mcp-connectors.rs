//! Exercise named hosted MCP connectors through the shared native runtime.

use super::*;
use std::collections::BTreeSet;

const LINEAR_TOOL: &str = "mcp__linear__lookup";
const NOTION_TOOL: &str = "mcp__notion__lookup";
const NOTION_LOADER: &str = "mcp__notion__load_tools";
const PRIVATE: &str = "fixture-mcp-private";

async fn call(origin: &str, method: &str, payload: Value) -> Value {
    rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await
}

async fn value(origin: &str, method: &str, payload: Value) -> Value {
    let result = call(origin, method, payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    assert!(!result.to_string().contains(PRIVATE));
    result["value"].clone()
}

async fn accounts(origin: &str) -> Value {
    value(origin, "connectorAccounts/list", json!({})).await["accounts"].clone()
}

fn account<'a>(rows: &'a Value, name: &str) -> &'a Value {
    let id = format!("mcp:{name}");
    let matches: Vec<_> = rows
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["id"] == id)
        .collect();
    assert_eq!(matches.len(), 1, "{rows}");
    assert_eq!(matches[0]["packageName"], "hydra-native:mcp");
    matches[0]
}

async fn connect(origin: &str, name: &str) {
    value(
        origin,
        "connectorAccounts/start",
        json!({"id":format!("mcp:{name}"),"operation":"connect"}),
    )
    .await;
    let url = timeout(WAIT, async {
        loop {
            let rows = accounts(origin).await;
            if let Some(url) = account(&rows, name)["active"]["authorizationUrl"].as_str() {
                break url.to_owned();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WAIT)
        .build()
        .unwrap();
    let approved = client.get(url).send().await.unwrap();
    assert_eq!(approved.status(), reqwest::StatusCode::FOUND);
    let returned = client
        .get(approved.headers()["location"].to_str().unwrap())
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(returned.status(), reqwest::StatusCode::OK);
    timeout(WAIT, async {
        loop {
            let rows = accounts(origin).await;
            let row = account(&rows, name);
            if row["active"].is_null() && row["state"] == "connected" {
                break;
            }
            assert_ne!(row["lastOutcome"]["status"], "failed", "{row}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

async fn inventory(origin: &str) -> Vec<String> {
    value(
        origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["moduleName"].as_str().unwrap().to_owned())
        .collect()
}

fn names(model: &ModelCall) -> Vec<String> {
    model.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
        .collect()
}

async fn next(calls: &mut mpsc::Receiver<ModelCall>) -> ModelCall {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

async fn complete(mux: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        loop {
            let event = next_event(mux).await;
            if event["type"] == "turn/end" {
                assert_eq!(event["data"]["reason"]["kind"], "completed", "{event}");
                break;
            }
        }
    })
    .await
    .unwrap();
}

async fn allow(
    origin: &str,
    session: &Value,
    mux: &mut WebSocketStream<TcpStream>,
    model: &ModelCall,
    tool: &str,
) {
    mcp::tool_call(model, tool, tool, json!({"city":"Hue"})).await;
    let approval = mcp::pending(mux).await;
    assert_eq!(approval["payload"]["toolName"], tool);
    assert_eq!(
        mcp::approval(origin, &approval, "allowed-once", session).await,
        json!({"accepted":true})
    );
}

fn settings(linear: &str, notion: Option<&str>) -> Value {
    let mut value = json!({"mcp-connectors":{"linear":{"url":linear,"toolLoading":"eager"}}});
    if let Some(notion) = notion {
        value["mcp-connectors"]["notion"] = json!({"url":notion,"toolLoading":"on-demand"});
    }
    value
}

#[tokio::test]
async fn named_mcp_connectors_share_accounts_and_load_tools_across_authored_presets() {
    let linear = mcp_oauth::AuthorizationServer::start().await;
    let notion = mcp_oauth::AuthorizationServer::start().await;
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Hosted MCP connectors</title>",
    )
    .unwrap();
    let settings_file = profile.path().join("settings.yaml");
    private_document(
        &settings_file,
        &settings(&linear.resource(), Some(&notion.resource())).to_string(),
    );
    fs::create_dir(workspace.path().join(".hydra")).unwrap();
    private_document(
        &workspace.path().join(".hydra/settings.yaml"),
        &json!({"mcp-servers":{"servers":[]}}).to_string(),
    );
    let (endpoint, mut calls) = start_model().await;
    let (child, origin) = start_command(host_command(profile.path(), web.path(), &endpoint)).await;
    let initial = accounts(&origin).await;
    assert_eq!(initial.as_array().unwrap().len(), 2);
    for (name, title, operation) in [
        ("linear", "Linear account", "Connect Linear"),
        ("notion", "Notion account", "Connect Notion"),
    ] {
        let row = account(&initial, name);
        assert_eq!(row["title"], title);
        assert_eq!(row["state"], "signed-out");
        assert!(row["operations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "connect" && entry["label"] == operation));
    }
    for definition in [
        json!({"name":"linear","transport":"streamable-http","url":linear.resource()}),
        json!({"name":"other","transport":"streamable-http","url":notion.resource(),
            "oauth":{"credentialKey":"mcp-client/notion"}}),
    ] {
        let mut definition = definition;
        definition["mode"] = json!("create");
        let refused = call(
            &origin,
            "pluginInventory/defineMcpServer",
            json!({"args":{"request":definition}}),
        )
        .await;
        assert_eq!(refused["ok"], false, "{refused}");
    }
    connect(&origin, "linear").await;
    connect(&origin, "notion").await;
    let registered = value(
        &origin,
        "workspace.create",
        json!({"path":workspace.path()}),
    )
    .await["workspace"]["workspaceId"]
        .clone();
    value(
        &origin,
        "settings.setWorkspaceTrust",
        json!({"workspaceId":registered,"trusted":true}),
    )
    .await;
    let session = value(&origin, "session.create", json!({"workspaceId":registered})).await
        ["sessionId"]
        .clone();
    value(
        &origin,
        "agentPreset.copy",
        json!({"from":"standard","agentPreset":"connector-authored","name":"Hosted connectors"}),
    )
    .await;
    let modules = inventory(&origin).await;
    assert_eq!(modules.len(), modules.iter().collect::<BTreeSet<_>>().len());
    for preset in [
        "minimal",
        "code",
        "chat",
        "cordis",
        "standard",
        "connector-authored",
    ] {
        value(
            &origin,
            "agentPreset.select",
            json!({"sessionId":session,"agentPreset":preset}),
        )
        .await;
        assert_eq!(inventory(&origin).await, modules);
        let rows = accounts(&origin).await;
        assert_eq!(rows.as_array().unwrap().len(), 2);
        for name in ["linear", "notion"] {
            assert_eq!(account(&rows, name)["state"], "connected");
        }
    }
    let mut mux = socket(&origin, "events.mux").await;
    assert_eq!(
        value(
            &origin,
            "session.prompt",
            prompt(
                session.as_str().unwrap(),
                "Use the Linear and Notion plugins"
            ),
        )
        .await["accepted"],
        true
    );
    let first = next(&mut calls).await;
    let offered = names(&first);
    assert!(offered.iter().any(|name| name == LINEAR_TOOL));
    assert!(offered.iter().any(|name| name == NOTION_LOADER));
    assert!(!offered.iter().any(|name| name == "mcp__linear__load_tools"));
    assert!(!offered.iter().any(|name| name == NOTION_TOOL));
    assert_eq!(offered.len(), offered.iter().collect::<BTreeSet<_>>().len());
    assert!(first.payload.to_string().contains("Linear plugin"));
    assert!(first.payload.to_string().contains("Notion plugin"));
    allow(&origin, &session, &mut mux, &first, LINEAR_TOOL).await;
    let searched = next(&mut calls).await;
    assert!(searched
        .payload
        .to_string()
        .contains("Authorized weather in Hue"));
    mcp::tool_call(
        &searched,
        "search-notion",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let found = next(&mut calls).await;
    assert!(found.payload.to_string().contains(NOTION_TOOL));
    assert!(!names(&found).iter().any(|name| name == NOTION_TOOL));
    mcp::tool_call(
        &found,
        "load-notion",
        NOTION_LOADER,
        json!({"tools":["lookup"]}),
    )
    .await;
    let loaded = next(&mut calls).await;
    assert!(names(&loaded).iter().any(|name| name == NOTION_TOOL));
    allow(&origin, &session, &mut mux, &loaded, NOTION_TOOL).await;
    let finished = next(&mut calls).await;
    assert!(finished
        .payload
        .to_string()
        .contains("Authorized weather in Hue"));
    assert!(!finished.payload.to_string().contains(PRIVATE));
    finished
        .answer("Both connected plugins returned the requested result.")
        .await;
    complete(&mut mux).await;
    for server in [&linear, &notion] {
        let (registrations, exchanges, initializations, calls) = server.counts();
        assert_eq!(registrations, 1);
        assert_eq!(exchanges, 1);
        assert!(initializations >= 1);
        assert_eq!(calls, 1);
    }
    drop(mux);
    stop(child).await;
    let credentials = fs::read(profile.path().join(".credentials.yaml")).unwrap();
    private_document(
        &settings_file,
        &settings(&linear.resource(), None).to_string(),
    );
    let (child, origin) = start_command(host_command(profile.path(), web.path(), &endpoint)).await;
    let reduced = accounts(&origin).await;
    assert_eq!(reduced.as_array().unwrap().len(), 1);
    assert_eq!(account(&reduced, "linear")["state"], "connected");
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        credentials
    );
    stop(child).await;
    private_document(
        &settings_file,
        &settings(&linear.resource(), Some(&notion.resource())).to_string(),
    );
    let (child, origin) = start_command(host_command(profile.path(), web.path(), &endpoint)).await;
    let restored = accounts(&origin).await;
    for name in ["linear", "notion"] {
        assert_eq!(account(&restored, name)["state"], "connected");
    }
    assert_eq!(linear.counts().0, 1);
    assert_eq!(notion.counts().0, 1);
    assert!(calls.try_recv().is_err());
    let snapshot = json!({
        "accounts":[{"id":"mcp:linear","title":"Linear account","credentialKey":"mcp-client/linear"},
            {"id":"mcp:notion","title":"Notion account","credentialKey":"mcp-client/notion"}],
        "sharedOwner":"hydra-native:mcp","duplicateNamesAndKeysRefused":true,
        "presetRegistryShared":["minimal","code","chat","cordis","standard","connector-authored"],
        "emptyWorkspaceServerLayerKeepsConnectors":true,
        "linear":{"toolLoading":"eager","firstRequestTool":LINEAR_TOOL,"approvedCalls":1},
        "notion":{"toolLoading":"on-demand","loader":NOTION_LOADER,"loadedTool":NOTION_TOOL,"approvedCalls":1},
        "registrationPerConnector":1,"disableWithdrawsAccountAndPreservesGrant":true,
        "reenableRestoresSameGrant":true,"privateTokensInPublicResponses":false,
    });
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-mcp-connectors.json")).unwrap();
    assert_eq!(
        snapshot,
        expected,
        "ACTUAL native-mcp-connectors.json\n{}\nEND ACTUAL native-mcp-connectors.json",
        serde_json::to_string_pretty(&snapshot).unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn configured_mcp_connectors_reject_static_server_names_and_credential_key_collisions() {
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Connector collisions</title>",
    )
    .unwrap();
    for row in [
        json!({"name":"linear","enabled":false,"transport":"streamable-http","url":"http://127.0.0.1:9/mcp"}),
        json!({"name":"other","enabled":true,"transport":"streamable-http","url":"http://127.0.0.1:9/mcp",
            "oauth":{"credentialKey":"mcp-client/linear"}}),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let mut settings = settings("http://127.0.0.1:9/mcp", None);
        settings["mcp-servers"] = json!({"servers":[row]});
        let text = settings.to_string();
        private_document(&profile.path().join("settings.yaml"), &text);
        let mut command = raw_host_command(profile.path(), web.path(), "http://127.0.0.1:9");
        command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
        let output = timeout(WAIT, command.output()).await.unwrap().unwrap();
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stdout).contains("hydra web:"));
        assert_eq!(
            fs::read_to_string(profile.path().join("settings.yaml")).unwrap(),
            text
        );
    }
}
