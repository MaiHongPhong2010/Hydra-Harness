//! Exercise managed MCP authorization and durable grants through the native Host.

use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use http_body_util::Full;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

const ACCOUNT: &str = "mcp:native-oauth";
const KEY: &str = "mcp-client/native-oauth";
const TOOL: &str = "mcp__native-oauth__lookup";
const PRIVATE: &str = "fixture-mcp-private";

#[derive(Default)]
struct Observed {
    registrations: usize,
    codes: BTreeMap<String, BTreeMap<String, String>>,
    exchanges: usize,
    refreshes: usize,
    reject_bearer: Option<String>,
    rejected_tokens: usize,
    deny_scope_once: bool,
    require_write_scope: bool,
    undergrant_next: bool,
    denied_scopes: usize,
    authorization_scopes: Vec<BTreeSet<String>>,
    token_scopes: BTreeMap<String, BTreeSet<String>>,
    refresh_scopes: BTreeMap<String, BTreeSet<String>>,
    tool_lists: usize,
    initializations: Vec<String>,
    calls: Vec<String>,
}

pub(super) struct AuthorizationServer {
    origin: String,
    observed: Arc<Mutex<Observed>>,
    short_lived_next: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for AuthorizationServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl AuthorizationServer {
    pub(super) async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let observed = Arc::new(Mutex::new(Observed::default()));
        let server_origin = origin.clone();
        let server_observed = observed.clone();
        let short_lived_next = Arc::new(AtomicBool::new(false));
        let server_short_lived_next = short_lived_next.clone();
        let task = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let origin = server_origin.clone();
                let observed = server_observed.clone();
                let short_lived_next = server_short_lived_next.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request| {
                        serve(
                            request,
                            origin.clone(),
                            observed.clone(),
                            short_lived_next.clone(),
                        )
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(socket), service)
                        .await;
                });
            }
        });
        Self {
            origin,
            observed,
            short_lived_next,
            task,
        }
    }

    pub(super) fn resource(&self) -> String {
        format!("{}/mcp", self.origin)
    }

    pub(super) fn counts(&self) -> (usize, usize, usize, usize) {
        let observed = self.observed.lock().unwrap();
        (
            observed.registrations,
            observed.exchanges,
            observed.initializations.len(),
            observed.calls.len(),
        )
    }
}

fn document(status: u16, value: Value) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(value.to_string())))
        .unwrap()
}

fn empty(status: u16) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .body(Full::default())
        .unwrap()
}

fn pairs(query: &str) -> BTreeMap<String, String> {
    reqwest::Url::parse(&format!("http://127.0.0.1/?{query}"))
        .unwrap()
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect()
}

async fn serve(
    request: Request<Incoming>,
    origin: String,
    observed: Arc<Mutex<Observed>>,
    short_lived_next: Arc<AtomicBool>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = request.uri().path().to_owned();
    let method = request.method().as_str().to_owned();
    let resource = format!("{origin}/mcp");
    let response = match path.as_str() {
        "/.well-known/oauth-protected-resource/mcp" | "/.well-known/oauth-protected-resource" => {
            assert_eq!(method, "GET");
            document(
                200,
                json!({"resource":resource,"authorization_servers":[origin],
                    "scopes_supported":["weather.read","weather.write"],"bearer_methods_supported":["header"]}),
            )
        }
        "/.well-known/oauth-authorization-server" => {
            assert_eq!(method, "GET");
            document(
                200,
                json!({"issuer":origin,"authorization_endpoint":format!("{origin}/authorize"),
                    "token_endpoint":format!("{origin}/token"),
                    "registration_endpoint":format!("{origin}/register"),
                    "response_types_supported":["code"],
                    "grant_types_supported":["authorization_code","refresh_token"],
                    "token_endpoint_auth_methods_supported":["none"],
                    "code_challenge_methods_supported":["S256"],
                    "authorization_response_iss_parameter_supported":true,
                    "scopes_supported":["weather.read"]}),
            )
        }
        "/register" => {
            assert_eq!(method, "POST");
            assert!(request.headers().get("authorization").is_none());
            let registration: Value =
                serde_json::from_slice(&request.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            let redirect = registration["redirect_uris"][0].as_str().unwrap();
            let redirect = reqwest::Url::parse(redirect).unwrap();
            assert_eq!(redirect.scheme(), "http");
            assert_eq!(redirect.host_str(), Some("127.0.0.1"));
            assert!(redirect.path().starts_with("/mcp/oauth/callback/"));
            observed.lock().unwrap().registrations += 1;
            document(
                201,
                json!({"client_id":"native-public-client","redirect_uris":registration["redirect_uris"],
                    "token_endpoint_auth_method":"none",
                    "grant_types":["authorization_code","refresh_token"],"response_types":["code"]}),
            )
        }
        "/authorize" => {
            assert_eq!(method, "GET");
            let query = pairs(request.uri().query().unwrap());
            assert_eq!(query["response_type"], "code");
            assert_eq!(query["client_id"], "native-public-client");
            assert_eq!(query["code_challenge_method"], "S256");
            assert_eq!(query["resource"], resource);
            let scopes: BTreeSet<_> = query["scope"].split(' ').map(str::to_owned).collect();
            assert!(scopes.contains("weather.read"));
            assert!(scopes
                .iter()
                .all(|scope| matches!(scope.as_str(), "weather.read" | "weather.write")));
            assert!(URL_SAFE_NO_PAD.decode(&query["state"]).unwrap().len() >= 16);
            assert!(!query["code_challenge"].is_empty());
            let mut observed = observed.lock().unwrap();
            observed.authorization_scopes.push(scopes);
            let code = format!("fixture-code-{}", observed.codes.len() + 1);
            let mut callback = reqwest::Url::parse(&query["redirect_uri"]).unwrap();
            callback
                .query_pairs_mut()
                .append_pair("state", &query["state"])
                .append_pair("code", &code)
                .append_pair("iss", &origin);
            observed.codes.insert(code, query);
            Response::builder()
                .status(302)
                .header("location", callback.to_string())
                .body(Full::default())
                .unwrap()
        }
        "/token" => {
            assert_eq!(method, "POST");
            assert!(request.headers().get("authorization").is_none());
            let bytes = request.into_body().collect().await.unwrap().to_bytes();
            let form = pairs(std::str::from_utf8(&bytes).unwrap());
            assert_eq!(form["client_id"], "native-public-client");
            assert_eq!(form["resource"], resource);
            let mut observed = observed.lock().unwrap();
            let mut scopes = match form["grant_type"].as_str() {
                "authorization_code" => {
                    let query = observed.codes.remove(&form["code"]).unwrap();
                    assert_eq!(form["redirect_uri"], query["redirect_uri"]);
                    assert_eq!(
                        URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes())),
                        query["code_challenge"]
                    );
                    observed.exchanges += 1;
                    query["scope"]
                        .split(' ')
                        .map(str::to_owned)
                        .collect::<BTreeSet<_>>()
                }
                "refresh_token" => {
                    assert!(form["refresh_token"].starts_with(PRIVATE));
                    observed.refreshes += 1;
                    observed.refresh_scopes[&form["refresh_token"]].clone()
                }
                _ => panic!("unexpected token grant"),
            };
            if form["grant_type"] == "authorization_code" && observed.undergrant_next {
                observed.undergrant_next = false;
                scopes.remove("weather.write");
            }
            let generation = observed.exchanges + observed.refreshes;
            let access_token = format!("{PRIVATE}-access-{generation}");
            let refresh_token = format!("{PRIVATE}-refresh-{generation}");
            observed
                .token_scopes
                .insert(access_token.clone(), scopes.clone());
            observed
                .refresh_scopes
                .insert(refresh_token.clone(), scopes.clone());
            let lifetime = if form["grant_type"] == "authorization_code"
                && short_lived_next.swap(false, Ordering::Relaxed)
            {
                1
            } else {
                3600
            };
            document(
                200,
                json!({"access_token":access_token,
                    "refresh_token":refresh_token,
                    "token_type":"Bearer","scope":scopes.into_iter().collect::<Vec<_>>().join(" "),"expires_in":lifetime}),
            )
        }
        "/mcp" => {
            let bearer = request
                .headers()
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let Some(bearer) = bearer else {
                return Ok(Response::builder()
                    .status(401)
                    .header(
                        "www-authenticate",
                        format!("Bearer resource_metadata=\"{origin}/.well-known/oauth-protected-resource/mcp\", scope=\"weather.read\""),
                    )
                    .body(Full::default())
                    .unwrap());
            };
            assert!(bearer.starts_with(&format!("Bearer {PRIVATE}-access-")));
            if method == "POST" {
                let mut observed = observed.lock().unwrap();
                if observed.reject_bearer.as_ref() == Some(&bearer) {
                    observed.reject_bearer = None;
                    observed.rejected_tokens += 1;
                    return Ok(Response::builder()
                        .status(401)
                        .header("www-authenticate", "Bearer error=\"invalid_token\"")
                        .body(Full::default())
                        .unwrap());
                }
            }
            if method != "POST" {
                return Ok(empty(405));
            }
            let data: Value =
                serde_json::from_slice(&request.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            if matches!(data["method"].as_str(), Some("tools/list" | "tools/call")) {
                let mut observed = observed.lock().unwrap();
                if data["method"] == "tools/list" {
                    observed.tool_lists += 1;
                    if observed.deny_scope_once {
                        observed.deny_scope_once = false;
                        observed.require_write_scope = true;
                    }
                }
                if observed.require_write_scope
                    && !observed.token_scopes[bearer.strip_prefix("Bearer ").unwrap()]
                        .contains("weather.write")
                {
                    observed.denied_scopes += 1;
                    return Ok(Response::builder()
                        .status(403)
                        .header(
                            "www-authenticate",
                            "Bearer error=\"insufficient_scope\", scope=\"weather.write\"",
                        )
                        .body(Full::default())
                        .unwrap());
                }
            }
            let result = match data["method"].as_str().unwrap() {
                "initialize" => {
                    observed.lock().unwrap().initializations.push(bearer);
                    json!({"protocolVersion":"2025-11-25", "serverInfo":{"name":"native-oauth","version":"1"},
                        "capabilities":{"tools":{}}})
                }
                "notifications/initialized" => return Ok(empty(202)),
                "tools/list" => {
                    json!({"tools":[{"name":"lookup","description":"Weather after OAuth authorization",
                    "inputSchema":{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}}]})
                }
                "tools/call" => {
                    assert_eq!(data["params"]["name"], "lookup");
                    assert_eq!(data["params"]["arguments"], json!({"city":"Hue"}));
                    observed.lock().unwrap().calls.push(bearer);
                    json!({"content":[{"type":"text","text":"Authorized weather in Hue"}],"isError":false})
                }
                _ => {
                    return Ok(document(
                        200,
                        json!({"jsonrpc":"2.0","id":data["id"],"error":{"code":-32601,"message":"Method not found"}}),
                    ));
                }
            };
            document(
                200,
                json!({"jsonrpc":"2.0","id":data["id"],"result":result}),
            )
        }
        _ => empty(404),
    };
    Ok(response)
}

async fn account_rpc(origin: &str, method: &str, payload: Value) -> Value {
    let result = rpc(origin, method, &uuid::Uuid::new_v4().to_string(), payload).await;
    assert_eq!(result["ok"], true, "{method}: {result}");
    assert!(!result.to_string().contains(PRIVATE));
    result["value"].clone()
}

async fn roster(origin: &str) -> Value {
    account_rpc(origin, "connectorAccounts/list", json!({})).await
}

fn account(snapshot: &Value) -> &Value {
    let accounts = snapshot["accounts"].as_array().unwrap();
    assert_eq!(accounts.len(), 1, "{snapshot}");
    assert_eq!(accounts[0]["id"], ACCOUNT);
    assert_eq!(accounts[0]["packageName"], "hydra-native:mcp");
    assert!(!snapshot.to_string().contains(PRIVATE));
    &accounts[0]
}

fn stored_oauth_grant(path: &Path) -> yaml_rust2::Yaml {
    let text = fs::read_to_string(path).unwrap();
    let documents = yaml_rust2::YamlLoader::load_from_str(&text).unwrap();
    let grant = &documents[0]["records"][KEY];
    assert_eq!(grant["kind"].as_str(), Some("grant"));
    grant.clone()
}

async fn begin(origin: &str, operation: &str) -> Value {
    account_rpc(
        origin,
        "connectorAccounts/start",
        json!({"id":ACCOUNT,"operation":operation}),
    )
    .await
}

async fn offered(origin: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let snapshot = roster(origin).await;
            if account(&snapshot)["active"]["authorizationUrl"].is_string() {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn settled(origin: &str, operation: &str, outcome: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let snapshot = roster(origin).await;
            let row = account(&snapshot);
            if row["active"].is_null()
                && row["lastOutcome"]["operation"] == operation
                && row["lastOutcome"]["status"] == outcome
            {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn browser_callback(offered: &Value) -> reqwest::Url {
    let url = account(offered)["active"]["authorizationUrl"]
        .as_str()
        .unwrap();
    let result = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WAIT)
        .build()
        .unwrap()
        .get(url)
        .send()
        .await
        .unwrap();
    assert_eq!(result.status(), reqwest::StatusCode::FOUND);
    reqwest::Url::parse(result.headers()["location"].to_str().unwrap()).unwrap()
}

async fn callback(url: reqwest::Url) -> reqwest::Response {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WAIT)
        .build()
        .unwrap()
        .get(url)
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap()
}

async fn next(
    calls: &mut mpsc::Receiver<ModelCall>,
    origin: &str,
    session: &Value,
    stage: &str,
) -> ModelCall {
    if let Ok(Some(call)) = timeout(WAIT, calls.recv()).await {
        return call;
    }
    let history = rpc(
        origin,
        "session.history",
        "oauth-timeout-history",
        json!({"sessionId":session,"limit":256}),
    )
    .await;
    let events = history_events(&history);
    let last_turn: Vec<_> = events
        .iter()
        .rev()
        .take(12)
        .map(|event| {
            json!({"event":event["type"],"reason":event["data"]["reason"]["kind"],
            "error":event["data"]["reason"]["error"]["code"]})
        })
        .collect();
    panic!("Model request did not arrive at {stage}. Recent session events: {last_turn:?}");
}

async fn turn_ended(mux: &mut WebSocketStream<TcpStream>) {
    let end = timeout(WAIT, async {
        loop {
            let event = next_event(mux).await;
            if event["type"] == "turn/end" {
                break event;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(end["data"]["reason"]["kind"], "completed", "{end}");
}

async fn weather(
    origin: &str,
    session: &Value,
    rpc_id: &str,
    calls: &mut mpsc::Receiver<ModelCall>,
    mux: &mut WebSocketStream<TcpStream>,
) -> Value {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            rpc_id,
            prompt(session.as_str().unwrap(), "Use authorized weather MCP")
        )
        .await["value"]["accepted"],
        true
    );
    let first = next(calls, origin, session, "weather prompt").await;
    mcp::tool_call(
        &first,
        "search",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let found = next(calls, origin, session, "weather tool search").await;
    assert!(found.payload.to_string().contains(TOOL));
    mcp::tool_call(&found, "load", "capability_load", json!({"names":[TOOL]})).await;
    let loaded = next(calls, origin, session, "weather tool load").await;
    assert!(loaded.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == TOOL));
    mcp::tool_call(&loaded, "lookup", TOOL, json!({"city":"Hue"})).await;
    let approval = mcp::pending(mux).await;
    assert_eq!(
        mcp::approval(origin, &approval, "allowed-once", session).await,
        json!({"accepted":true})
    );
    let completed = next(calls, origin, session, "weather tool execution").await;
    assert!(completed
        .payload
        .to_string()
        .contains("Authorized weather in Hue"));
    assert!(!completed.payload.to_string().contains(PRIVATE));
    completed.answer("Authorized weather in Hue.").await;
    turn_ended(mux).await;
    let history = rpc(
        origin,
        "session.history",
        "history",
        json!({"sessionId":session,"limit":256}),
    )
    .await;
    assert!(!history.to_string().contains(PRIVATE));
    let events = history_events(&history);
    json!({"tool":TOOL,"result":"Authorized weather in Hue", "loggedToolResult":events.iter().any(|event|
        event["type"] == "tool/result" && event.to_string().contains("Authorized weather in Hue")),
        "privateTokenVisible":false})
}

async fn scope_rejected(
    origin: &str,
    session: &Value,
    calls: &mut mpsc::Receiver<ModelCall>,
    mux: &mut WebSocketStream<TcpStream>,
) -> Value {
    assert_eq!(
        rpc(
            origin,
            "session.prompt",
            &uuid::Uuid::new_v4().to_string(),
            prompt(session.as_str().unwrap(), "Find weather MCP")
        )
        .await["value"]["accepted"],
        true
    );
    let first = next(calls, origin, session, "scope prompt").await;
    mcp::tool_call(
        &first,
        "scope-search",
        "capability_search",
        json!({"query":"weather"}),
    )
    .await;
    let searched = next(calls, origin, session, "scope tool search").await;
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
    assert_eq!(result, json!({"tools":[],"unavailableServers":1}));
    assert!(!searched.payload.to_string().contains(PRIVATE));
    assert!(!searched.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == TOOL));
    mcp::tool_call(
        &searched,
        "scope-load",
        "capability_load",
        json!({"names":[TOOL]}),
    )
    .await;
    let refused = next(calls, origin, session, "scope tool load refusal").await;
    assert!(!refused.payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == TOOL));
    assert!(refused.payload["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("Search for the tool in a previous step before loading it"));
    refused
        .answer("The weather tool needs additional authorization.")
        .await;
    turn_ended(mux).await;
    result
}

#[tokio::test]
async fn managed_mcp_oauth_retains_grants_reconnects_and_shares_accounts_across_presets() {
    let server = AuthorizationServer::start().await;
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    private_document(
        &profile.path().join("settings.yaml"),
        &json!({"mcp-servers":{"servers":[{"name":"native-oauth","enabled":true,
            "transport":"streamable-http","url":server.resource(),
            "oauth":{"credentialKey":KEY,"scope":"weather.read"}}]}})
        .to_string(),
    );
    fs::write(web.path().join("index.html"), "<title>MCP OAuth</title>").unwrap();
    let (endpoint, mut calls) = start_model().await;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    let initial = roster(&origin).await;
    assert_eq!(account(&initial)["state"], "signed-out");
    begin(&origin, "connect").await;
    let pending = offered(&origin).await;
    let operation = account(&pending)["active"]["id"].clone();
    begin(&origin, "connect").await;
    assert_eq!(account(&roster(&origin).await)["active"]["id"], operation);
    let callback_url = browser_callback(&pending).await;
    assert_eq!(callback_url.origin().ascii_serialization(), origin);
    assert_eq!(
        callback_url.path(),
        format!(
            "/mcp/oauth/callback/{}",
            Sha256::digest(KEY.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        )
    );
    let mut duplicate_state = callback_url.clone();
    duplicate_state
        .query_pairs_mut()
        .append_pair("state", "duplicate");
    assert!(!callback(duplicate_state).await.status().is_success());
    let mut wrong_issuer = callback_url.clone();
    let query: Vec<_> = wrong_issuer
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    wrong_issuer.set_query(None);
    for (key, value) in query {
        wrong_issuer.query_pairs_mut().append_pair(
            &key,
            if key == "iss" {
                "https://wrong-issuer.example.test"
            } else {
                &value
            },
        );
    }
    assert!(!callback(wrong_issuer).await.status().is_success());
    assert_eq!(account(&roster(&origin).await)["active"]["id"], operation);
    let result = callback(callback_url.clone()).await;
    assert_eq!(result.status(), reqwest::StatusCode::OK);
    assert_eq!(result.headers()["cache-control"], "no-store");
    let html = result.text().await.unwrap();
    assert!(!html.contains(PRIVATE));
    assert!(!html.contains("fixture-code"));
    let connected = settled(&origin, "connect", "succeeded").await;
    assert_eq!(account(&connected)["state"], "connected");
    assert!(fs::read_to_string(profile.path().join(".credentials.yaml"))
        .unwrap()
        .contains(PRIVATE));
    assert!(!callback(callback_url).await.status().is_success());

    let created = rpc(
        &origin,
        "session.create",
        "create",
        json!({"cwd":web.path()}),
    )
    .await;
    assert_eq!(created["ok"], true);
    let session = &created["value"]["sessionId"];
    let inventory = account_rpc(
        &origin,
        "pluginInventory/list",
        json!({"args":{"request":{}}}),
    )
    .await;
    let modules: Vec<_> = inventory["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["moduleName"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(modules.len(), modules.iter().collect::<BTreeSet<_>>().len());
    account_rpc(
        &origin,
        "agentPreset.copy",
        json!({"from":"standard","agentPreset":"oauth-authored","name":"Authored OAuth preset"}),
    )
    .await;
    for preset in [
        "minimal",
        "code",
        "chat",
        "cordis",
        "standard",
        "oauth-authored",
    ] {
        assert_eq!(
            rpc(
                &origin,
                "agentPreset.select",
                "preset",
                json!({"sessionId":session,"agentPreset":preset}),
            )
            .await["ok"],
            true
        );
        assert_eq!(account(&roster(&origin).await)["state"], "connected");
        let current = account_rpc(
            &origin,
            "pluginInventory/list",
            json!({"args":{"request":{}}}),
        )
        .await;
        let current_modules: Vec<_> = current["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["moduleName"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(current_modules, modules);
    }
    let mut mux = socket(&origin, "events.mux").await;
    let first_turn = weather(&origin, session, "weather-initial", &mut calls, &mut mux).await;

    begin(&origin, "connect").await;
    let reauthorizing = offered(&origin).await;
    assert_eq!(account(&reauthorizing)["state"], "connected");
    let cancelled_id = account(&reauthorizing)["active"]["id"].clone();
    let stale = rpc(
        &origin,
        "connectorAccounts/cancel",
        "stale",
        json!({"id":ACCOUNT,"operationId":operation}),
    )
    .await;
    assert_eq!(stale["ok"], false);
    assert_eq!(
        account(&roster(&origin).await)["active"]["id"],
        cancelled_id
    );
    account_rpc(
        &origin,
        "connectorAccounts/cancel",
        json!({"id":ACCOUNT,"operationId":cancelled_id}),
    )
    .await;
    assert_eq!(
        account(&settled(&origin, "connect", "cancelled").await)["state"],
        "connected"
    );
    let cancelled_turn = weather(&origin, session, "weather-cancelled", &mut calls, &mut mux).await;

    server.short_lived_next.store(true, Ordering::Relaxed);
    begin(&origin, "connect").await;
    let renewed = offered(&origin).await;
    let callback_url = browser_callback(&renewed).await;
    assert_eq!(
        callback(callback_url).await.status(),
        reqwest::StatusCode::OK
    );
    assert_eq!(
        account(&settled(&origin, "connect", "succeeded").await)["state"],
        "connected"
    );
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let renewed_turn = weather(&origin, session, "weather-renewed", &mut calls, &mut mux).await;
    {
        let observed = server.observed.lock().unwrap();
        assert_eq!(observed.registrations, 1);
        assert_eq!(observed.exchanges, 2);
        assert_eq!(observed.refreshes, 1);
        assert_eq!(observed.calls.len(), 3);
        assert_eq!(observed.calls[0], observed.calls[1]);
        assert_ne!(observed.calls[1], observed.calls[2]);
        assert!(observed.initializations.contains(&observed.calls[0]));
        assert!(observed.initializations.contains(&observed.calls[2]));
    }
    drop(mux);
    stop(child).await;

    {
        let mut observed = server.observed.lock().unwrap();
        observed.reject_bearer = Some(observed.calls.last().unwrap().clone());
    }

    let prior_origin = origin;
    let mut command = host_command(profile.path(), web.path(), &endpoint);
    command.env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    let (child, origin) = start_command(command).await;
    assert_eq!(account(&roster(&origin).await)["state"], "connected");
    let mut mux = socket(&origin, "events.mux").await;
    let restarted_turn = weather(&origin, session, "weather-restarted", &mut calls, &mut mux).await;
    let tool_lists = {
        let mut observed = server.observed.lock().unwrap();
        assert_eq!(observed.rejected_tokens, 1);
        assert_eq!(observed.refreshes, 2);
        assert_eq!(observed.exchanges, 2);
        assert_eq!(observed.registrations, 1);
        assert_eq!(observed.calls.len(), 4);
        assert_ne!(observed.calls[2], observed.calls[3]);
        observed.deny_scope_once = true;
        observed.tool_lists
    };
    let credential_file = profile.path().join(".credentials.yaml");
    let prior_scope_credentials = fs::read(&credential_file).unwrap();
    let prior_scope_grant = stored_oauth_grant(&credential_file);
    let authorization_count = server.observed.lock().unwrap().authorization_scopes.len();
    let scope_result = scope_rejected(&origin, session, &mut calls, &mut mux).await;
    {
        let observed = server.observed.lock().unwrap();
        assert_eq!(observed.denied_scopes, 1);
        assert_eq!(observed.tool_lists, tool_lists + 1);
        assert_eq!(observed.refreshes, 2);
        assert_eq!(observed.exchanges, 2);
        assert_eq!(observed.registrations, 1);
        assert_eq!(observed.authorization_scopes.len(), authorization_count);
    }
    let scope_account = roster(&origin).await;
    assert_eq!(account(&scope_account)["state"], "disconnected");
    assert_eq!(account(&scope_account)["reauthorizationReason"], "scope");
    assert!(account(&scope_account)["active"].is_null());
    assert!(fs::read(&credential_file).unwrap() == prior_scope_credentials);
    let blocked_result = scope_rejected(&origin, session, &mut calls, &mut mux).await;
    assert_eq!(blocked_result, scope_result);
    {
        let observed = server.observed.lock().unwrap();
        assert_eq!(observed.tool_lists, tool_lists + 1);
        assert_eq!(observed.denied_scopes, 1);
        assert_eq!(observed.refreshes, 2);
        assert_eq!(observed.authorization_scopes.len(), authorization_count);
    }
    let fresh = account_rpc(&origin, "session.create", json!({"cwd":web.path()})).await;
    for preset in ["standard", "oauth-authored"] {
        account_rpc(
            &origin,
            "agentPreset.select",
            json!({"sessionId":fresh["sessionId"],"agentPreset":preset}),
        )
        .await;
        assert_eq!(
            account(&roster(&origin).await)["reauthorizationReason"],
            "scope"
        );
    }
    let authored_blocked = scope_rejected(&origin, &fresh["sessionId"], &mut calls, &mut mux).await;
    assert_eq!(authored_blocked, scope_result);
    begin(&origin, "connect").await;
    let scope_cancel_offer = offered(&origin).await;
    let scope_query = pairs(
        reqwest::Url::parse(
            account(&scope_cancel_offer)["active"]["authorizationUrl"]
                .as_str()
                .unwrap(),
        )
        .unwrap()
        .query()
        .unwrap(),
    );
    let requested_scopes: BTreeSet<_> =
        scope_query["scope"].split(' ').map(str::to_owned).collect();
    assert_eq!(
        requested_scopes,
        BTreeSet::from(["weather.read".to_owned(), "weather.write".to_owned()])
    );
    account_rpc(
        &origin,
        "connectorAccounts/cancel",
        json!({"id":ACCOUNT,"operationId":account(&scope_cancel_offer)["active"]["id"]}),
    )
    .await;
    let scope_cancelled = settled(&origin, "connect", "cancelled").await;
    assert_eq!(account(&scope_cancelled)["state"], "disconnected");
    assert_eq!(account(&scope_cancelled)["reauthorizationReason"], "scope");
    assert!(stored_oauth_grant(&credential_file) == prior_scope_grant);
    let registrations = 1 + usize::from(prior_origin != origin);
    assert_eq!(server.observed.lock().unwrap().registrations, registrations);
    server.observed.lock().unwrap().undergrant_next = true;
    begin(&origin, "connect").await;
    let downgraded_offer = offered(&origin).await;
    let callback_url = browser_callback(&downgraded_offer).await;
    assert_eq!(
        callback(callback_url).await.status(),
        reqwest::StatusCode::OK
    );
    let downgraded = settled(&origin, "connect", "failed").await;
    assert_eq!(account(&downgraded)["state"], "disconnected");
    assert_eq!(account(&downgraded)["reauthorizationReason"], "scope");
    assert!(account(&downgraded)["lastOutcome"]["error"]["code"].is_string());
    assert!(stored_oauth_grant(&credential_file) == prior_scope_grant);
    begin(&origin, "connect").await;
    let scope_reauthorize = offered(&origin).await;
    let callback_url = browser_callback(&scope_reauthorize).await;
    assert_eq!(
        callback(callback_url).await.status(),
        reqwest::StatusCode::OK
    );
    let scope_connected = settled(&origin, "connect", "succeeded").await;
    assert_eq!(account(&scope_connected)["state"], "connected");
    assert!(account(&scope_connected)["reauthorizationReason"].is_null());
    assert!(stored_oauth_grant(&credential_file) != prior_scope_grant);
    let recovered_turn = weather(
        &origin,
        session,
        "weather-scope-upgraded",
        &mut calls,
        &mut mux,
    )
    .await;
    {
        let observed = server.observed.lock().unwrap();
        assert_eq!(observed.refreshes, 2);
        assert_eq!(observed.exchanges, 4);
        assert_eq!(observed.registrations, registrations);
        assert_eq!(
            observed.authorization_scopes.last().unwrap(),
            &requested_scopes
        );
        assert_eq!(observed.calls.len(), 5);
        let token = observed
            .calls
            .last()
            .unwrap()
            .strip_prefix("Bearer ")
            .unwrap();
        assert_eq!(observed.token_scopes[token], requested_scopes);
    }
    let signout = rpc(
        &origin,
        "connectorAccounts/start",
        "unconfirmed-signout",
        json!({"id":ACCOUNT,"operation":"sign-out"}),
    )
    .await;
    assert_eq!(signout["ok"], false);
    account_rpc(
        &origin,
        "connectorAccounts/start",
        json!({"id":ACCOUNT,"operation":"sign-out","confirmed":true}),
    )
    .await;
    assert_eq!(
        account(&settled(&origin, "sign-out", "succeeded").await)["state"],
        "signed-out"
    );
    let signed_out_credentials =
        fs::read_to_string(profile.path().join(".credentials.yaml")).unwrap();
    assert!(!signed_out_credentials.contains(&format!("{PRIVATE}-access-")));
    assert!(signed_out_credentials.contains("mcp-oauth-client"));
    assert!(calls.try_recv().is_err());
    let snapshot = json!({"account":ACCOUNT,"credentialKey":KEY,"authorization":{
        "pkce":"S256","resourceBound":true,"scope":"weather.read","callbackSingleUse":true,
        "duplicateStateRefused":true,"wrongIssuerRefused":true},
        "sameAccountAcrossPresets":["minimal","code","chat","cordis","standard","oauth-authored"],
        "samePluginRegistryAcrossPresets":true,
        "pluginIdsUnique":true,"cancelPreservesGrant":true,"staleCancelRefused":true,"dynamicRegistrationReused":true,
        "reauthorizationReplacesConnection":true,"expiredTokenRefreshed":true,"connectedAfterRestart":true,
        "rejectedTokenRefreshedOnce":true,"scopeFailureRetried":false,"scopeFailureStartedAuthorization":false,"scopeResult":scope_result,
        "scopeUpgrade":{"blockedState":account(&scope_account)["state"],"reason":account(&scope_account)["reauthorizationReason"],
            "repeatedSearch":blocked_result,"staleToolLoadRefused":true,"grantRetainedBeforeConsent":true,
            "requestedScopes":requested_scopes,"cancelledState":account(&scope_cancelled)["state"],
            "cancelledReason":account(&scope_cancelled)["reauthorizationReason"],"cancelRetainsGrant":true,
            "downgradedState":account(&downgraded)["state"],"downgradedReason":account(&downgraded)["reauthorizationReason"],
            "downgradedOutcome":account(&downgraded)["lastOutcome"]["status"],"downgradeRetainsGrant":true,
            "recoveredState":account(&scope_connected)["state"],"recoveredReason":account(&scope_connected)["reauthorizationReason"],
            "presets":["standard","oauth-authored"]},
        "signOutRequiresConfirmation":true,"grantRemovedAfterSignOut":true,"clientRegistrationRetainedAfterSignOut":true,
        "turns":[first_turn,cancelled_turn,renewed_turn,restarted_turn,recovered_turn]});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-mcp-oauth.json")).unwrap();
    assert_eq!(
        snapshot,
        expected,
        "ACTUAL native-mcp-oauth.json\n{}\nEND ACTUAL native-mcp-oauth.json",
        serde_json::to_string_pretty(&snapshot).unwrap()
    );
    drop(mux);
    stop(child).await;
}
