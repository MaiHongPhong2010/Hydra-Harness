//! Claude and Codex imports share native MCP authorization with separate plugin ownership.

use super::*;

const SERVER: &str = "weather.api";
const PRIVATE: &str = "fixture-mcp-private";

async fn value(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    assert!(!result.to_string().contains(PRIVATE));
    result["value"].clone()
}

async fn inventory(origin: &str, method: &str, args: Value) -> Value {
    value(
        origin,
        &format!("pluginInventory/{method}"),
        json!({"args":args}),
    )
    .await
}

async fn plugin(origin: &str, name: &str) -> Value {
    inventory(origin, "infoPlugin", json!({"identityOrName":name})).await
}

fn fixture(root: &Path, name: &str, claude: bool, endpoint: &str) {
    let manifest = if claude {
        ".claude-plugin"
    } else {
        ".codex-plugin"
    };
    let catalog = if claude {
        ".claude-plugin/marketplace.json"
    } else {
        ".agents/plugins/marketplace.json"
    };
    let bundle = root.join("plugins").join(name);
    fs::create_dir_all(bundle.join(manifest)).unwrap();
    fs::write(
        bundle.join(manifest).join("plugin.json"),
        json!({"name":name,"version":"1.0.0"}).to_string(),
    )
    .unwrap();
    let definition = if claude {
        json!({"mcpServers":{SERVER:{"type":"http","url":endpoint,"oauth":{"scopes":["weather.read"]}}}})
    } else {
        json!({"mcp_servers":{SERVER:{"type":"streamable_http","url":endpoint,"oauth_resource":endpoint,"oauth":{"scope":"weather.read"}}}})
    };
    fs::write(bundle.join(".mcp.json"), definition.to_string()).unwrap();
    fs::create_dir_all(root.join(catalog).parent().unwrap()).unwrap();
    fs::write(
        root.join(catalog),
        json!({"plugins":[{"name":name,"source":format!("./plugins/{name}")}]}).to_string(),
    )
    .unwrap();
}

async fn accounts(origin: &str) -> Value {
    value(origin, "connectorAccounts/list", json!({})).await["accounts"].clone()
}

fn account<'a>(accounts: &'a Value, id: &str) -> &'a Value {
    let rows: Vec<_> = accounts
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["id"] == id)
        .collect();
    assert_eq!(rows.len(), 1, "{accounts}");
    rows[0]
}

async fn connect(origin: &str, id: &str) {
    value(
        origin,
        "connectorAccounts/start",
        json!({"id":id,"operation":"connect"}),
    )
    .await;
    let authorization = timeout(WAIT, async {
        loop {
            let rows = accounts(origin).await;
            if let Some(url) = account(&rows, id)["active"]["authorizationUrl"].as_str() {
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
    let allowed = client.get(authorization).send().await.unwrap();
    assert_eq!(allowed.status(), reqwest::StatusCode::FOUND);
    let returned = client
        .get(allowed.headers()["location"].to_str().unwrap())
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(returned.status(), reqwest::StatusCode::OK);
    timeout(WAIT, async {
        loop {
            let rows = accounts(origin).await;
            let row = account(&rows, id);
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

async fn server_enabled(origin: &str, identity: &Value, enabled: bool) -> Value {
    inventory(
        origin,
        "setPluginMcpServerEnabled",
        json!({"request":{"identity":identity,"server":SERVER,"enabled":enabled}}),
    )
    .await
}

async fn tool_turn(
    origin: &str,
    session: &Value,
    tool: &str,
    calls: &mut mpsc::Receiver<ModelCall>,
    mux: &mut WebSocketStream<TcpStream>,
) {
    value(
        origin,
        "session.prompt",
        prompt(
            session.as_str().unwrap(),
            "Use the authorized imported weather MCP server",
        ),
    )
    .await;
    let first = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    mcp::tool_call(
        &first,
        "search",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let searched = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(
        searched.payload["messages"].to_string().contains(tool),
        "{}",
        searched.payload
    );
    mcp::tool_call(
        &searched,
        "load",
        "capability_load",
        json!({"names":[tool]}),
    )
    .await;
    let loaded = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(loaded.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["function"]["name"] == tool));
    mcp::tool_call(&loaded, "weather", tool, json!({"city":"Hue"})).await;
    let asked = mcp::pending(mux).await;
    assert_eq!(
        mcp::approval(origin, &asked, "allowed-once", session).await,
        json!({"accepted":true})
    );
    let finished = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert!(finished.payload["messages"]
        .to_string()
        .contains("Authorized weather in Hue"));
    assert!(!finished.payload.to_string().contains(PRIVATE));
    finished
        .answer("Imported weather is available in Hue.")
        .await;
    timeout(WAIT, async {
        while next_event(mux).await["type"] != "turn/end" {}
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn imported_mcp_claude_codex_oauth_imports_keep_accounts_separate_and_survive_restart() {
    let claude_server = mcp_oauth::AuthorizationServer::start().await;
    let codex_server = mcp_oauth::AuthorizationServer::start().await;
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let claude = tempfile::tempdir().unwrap();
    let codex = tempfile::tempdir().unwrap();
    fixture(
        claude.path(),
        "claude-weather",
        true,
        &claude_server.resource(),
    );
    fixture(
        codex.path(),
        "codex-weather",
        false,
        &codex_server.resource(),
    );
    fs::write(
        web.path().join("index.html"),
        "<title>Imported MCP authorization</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let mut identities = Vec::new();
    for (source, name) in [
        (claude.path(), "claude-weather"),
        (codex.path(), "codex-weather"),
    ] {
        inventory(
            &origin,
            "addMarketplace",
            json!({"request":{"source":source}}),
        )
        .await;
        inventory(
            &origin,
            "importPlugin",
            json!({"source":{"source":source,"plugin":name}}),
        )
        .await;
        let installed = plugin(&origin, name).await;
        assert_eq!(installed["enabled"], false);
        assert_eq!(installed["mcpServers"][0]["enabled"], false);
        assert!(installed["mcpServers"][0]["tools"]
            .as_array()
            .unwrap()
            .is_empty());
        identities.push(installed["identity"].clone());
    }
    assert!(accounts(&origin).await.as_array().unwrap().is_empty());
    assert_eq!(claude_server.counts(), (0, 0, 0, 0));
    assert_eq!(codex_server.counts(), (0, 0, 0, 0));
    for identity in &identities {
        inventory(&origin, "enablePlugin", json!({"identityOrName":identity})).await;
        server_enabled(&origin, identity, true).await;
    }
    let claude_entry = plugin(&origin, "claude-weather").await;
    let codex_entry = plugin(&origin, "codex-weather").await;
    let first_account = claude_entry["mcpServers"][0]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    let second_account = codex_entry["mcpServers"][0]["accountId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(first_account, second_account);
    assert_eq!(
        claude_entry["mcpServers"][0]["transport"],
        "streamable-http"
    );
    assert_eq!(codex_entry["mcpServers"][0]["transport"], "streamable-http");
    let initial_accounts = accounts(&origin).await;
    assert_eq!(
        account(&initial_accounts, &first_account)["state"],
        "signed-out"
    );
    assert_eq!(
        account(&initial_accounts, &second_account)["state"],
        "signed-out"
    );
    connect(&origin, &first_account).await;
    assert_eq!(
        account(&accounts(&origin).await, &second_account)["state"],
        "signed-out"
    );
    assert_eq!(codex_server.counts(), (0, 0, 0, 0));
    connect(&origin, &second_account).await;
    stop(child).await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let restarted = accounts(&origin).await;
    for id in [&first_account, &second_account] {
        assert_eq!(account(&restarted, id)["state"], "connected");
    }
    assert_eq!(claude_server.counts().1, 1);
    assert_eq!(codex_server.counts().1, 1);
    let session =
        value(&origin, "session.create", json!({"cwd":web.path()})).await["sessionId"].clone();
    let mut mux = socket(&origin, "events.mux").await;
    let first_tool = format!(
        "mcp__{}__lookup",
        first_account.strip_prefix("mcp:").unwrap()
    );
    let second_tool = format!(
        "mcp__{}__lookup",
        second_account.strip_prefix("mcp:").unwrap()
    );
    for tool in [&first_tool, &second_tool] {
        tool_turn(&origin, &session, tool, &mut calls, &mut mux).await;
    }
    assert_eq!(claude_server.counts().3, 1);
    assert_eq!(codex_server.counts().3, 1);
    value(
        &origin,
        "connectorAccounts/start",
        json!({"id":first_account,"operation":"sign-out","confirmed":true}),
    )
    .await;
    assert_eq!(
        account(&accounts(&origin).await, &first_account)["state"],
        "signed-out"
    );
    assert_eq!(
        account(&accounts(&origin).await, &second_account)["state"],
        "connected"
    );
    let after_sign_out = [
        plugin(&origin, "claude-weather").await["mcpServers"][0]["authenticationState"].clone(),
        plugin(&origin, "codex-weather").await["mcpServers"][0]["authenticationState"].clone(),
    ];
    inventory(
        &origin,
        "setMarketplaceEnabled",
        json!({"request":{"source":claude.path(),"enabled":false}}),
    )
    .await;
    let after_disable = accounts(&origin).await;
    assert!(after_disable
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["id"] != first_account));
    assert_eq!(
        account(&accounts(&origin).await, &second_account)["state"],
        "connected"
    );
    inventory(&origin, "removeMarketplace", json!({"source":codex.path()})).await;
    let after_remove = accounts(&origin).await;
    assert!(after_remove.as_array().unwrap().is_empty());
    let history = value(
        &origin,
        "session.history",
        json!({"sessionId":session,"limit":256}),
    )
    .await;
    assert!(!history.to_string().contains(PRIVATE));
    let actual = json!({
        "transport":claude_entry["mcpServers"][0]["transport"],
        "beforeSignIn":[claude_entry["mcpServers"][0]["authenticationState"],codex_entry["mcpServers"][0]["authenticationState"]],
        "accountsIsolated":first_account != second_account,
        "restartGrants":[account(&restarted,&first_account)["state"],account(&restarted,&second_account)["state"]],
        "toolCalls":[claude_server.counts().3,codex_server.counts().3],
        "afterSignOut":after_sign_out,
        "remainingAccounts":[after_disable.as_array().unwrap().len(),after_remove.as_array().unwrap().len()],
        "privateTokenVisible":history.to_string().contains(PRIVATE)
    });
    assert_eq!(
        actual,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-imported-mcp-oauth.json"))
            .unwrap()
    );
    stop(child).await;
}
