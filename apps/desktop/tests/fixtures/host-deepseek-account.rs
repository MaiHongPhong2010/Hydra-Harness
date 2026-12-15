//! Replay account PKCE, catalog authentication, and inference without external services.

use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};

const FLOW: &str = "deepseek-account-platform/default";
const ACCOUNT: &str = "deepseek-account";
const FLASH: &str = "deepseek-v4-flash";
const TOKEN: &str = "native-fixture-account-token";
const API_KEY: &str = "HYDRA_ACCOUNT_ISOLATION_KEY";

struct Captured {
    method: String,
    path: String,
    headers: hyper::HeaderMap,
    body: Value,
}

fn envelope(value: Value) -> Value {
    json!({"code":0,"data":{"biz_code":0,"biz_data":value}})
}

fn messages_answer() -> String {
    [
        json!({"type":"message_start","message":{"id":"account-message","type":"message","role":"assistant",
            "content":[],"stop_reason":null,"usage":{"input_tokens":7,"output_tokens":0}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Account inference OK."}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
        json!({"type":"message_stop"}),
    ].into_iter().map(|event|format!("event: {}\ndata: {event}\n\n",event["type"].as_str().unwrap())).collect()
}

async fn platform() -> (String, mpsc::Receiver<Captured>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let origin = base.clone();
    let (submitted, calls) = mpsc::channel(32);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let submitted = submitted.clone();
            let origin = origin.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let submitted = submitted.clone();
                    let origin = origin.clone();
                    async move {
                        let path = request.uri().path().to_owned();
                        let method = request.method().to_string();
                        let headers = request.headers().clone();
                        let bytes = request.into_body().collect().await.unwrap().to_bytes();
                        let body = if bytes.is_empty() {
                            json!({})
                        } else {
                            serde_json::from_slice(&bytes).unwrap()
                        };
                        submitted
                            .send(Captured {
                                method,
                                path: path.clone(),
                                headers,
                                body,
                            })
                            .await
                            .unwrap();
                        let (status, content_type, body) = match path.as_str() {
                            "/auth-api/v0/dsh/auth_init" => (200,"application/json",envelope(json!({
                                "authorize_id":"fixture-authorization","expires_in":60,
                                "authorize_url":format!("{origin}/dsh/authorize?request=fixture") })).to_string()),
                            "/auth-api/v0/dsh/auth_exchange" => (200,"application/json",envelope(json!({
                                "token":TOKEN,"authorized_url":format!("{origin}/dsh/authorized") })).to_string()),
                            "/auth-api/v0/users/logout" => (200,"application/json",envelope(json!({})).to_string()),
                            "/models" => (200,"application/json",json!({"data":[{
                                "id":FLASH,"name":"Fixture Account Flash","input_modalities":["text"],
                                "output_modalities":["text"],"context_window":128000,"max_output_tokens":4096,
                                "api_capabilities":{"anthropic_messages":{}}}]}).to_string()),
                            "/anthropic/v1/messages" => (200,"text/event-stream",messages_answer()),
                            _ => (404,"application/json",json!({"error":"unexpected fixture path"}).to_string()),
                        };
                        Ok::<_, Infallible>(
                            Response::builder()
                                .status(status)
                                .header("content-type", content_type)
                                .body(http_body_util::Full::new(Bytes::from(body)))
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

async fn next(calls: &mut mpsc::Receiver<Captured>, path: &str) -> Captured {
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(call.path, path);
    call
}

fn account_header(call: &Captured) {
    assert_eq!(call.headers["x-dsh-auth-token"], TOKEN);
    assert!(!call.headers.contains_key("authorization"));
    assert!(!call.headers.contains_key("x-api-key"));
}

async fn account_entry(origin: &str) -> Value {
    let result = rpc(origin, "authorization.list", "account-list", json!({})).await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["key"] == FLOW)
        .unwrap()
        .clone()
}

async fn phase(origin: &str, attempt: &str, expected: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let result = rpc(
                origin,
                "authorization.state",
                "account-state",
                json!({"attemptId":attempt}),
            )
            .await;
            assert_eq!(result["ok"], true, "{result}");
            let state = &result["value"]["attempt"];
            if state["status"] == expected || state["notice"]["phase"] == expected {
                return state.clone();
            }
            assert_ne!(state["status"], "failed", "{state}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn complete(origin: &str, session: &str, after: u64) -> Vec<Value> {
    timeout(WAIT, async {
        loop {
            let result = rpc(
                origin,
                "session.history",
                "account-history",
                json!({"sessionId":session}),
            )
            .await;
            assert_eq!(result["ok"], true, "{result}");
            let events = history_events(&result);
            if events.last().is_some_and(|event| {
                event["type"] == "turn/end" && event["seq"].as_u64().unwrap() > after
            }) {
                return events;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

async fn select(origin: &str, session: &str, provider: &str) {
    let result = rpc(
        origin,
        "session.selectModel",
        &format!("select-{provider}"),
        json!({"sessionId":session,"provider":provider,"model":FLASH}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(
        result["value"]["selected"],
        json!({"provider":provider,"model":FLASH})
    );
}

async fn submit(origin: &str, session: &str, id: &str) {
    let result = rpc(
        origin,
        "session.prompt",
        id,
        json!({"sessionId":session,"mode":"queue","content":[{"type":"text","text":id}]}),
    )
    .await;
    assert_eq!(result["ok"], true, "{result}");
}

fn no_secrets(value: &Value, verifier: &str) {
    let text = value.to_string();
    for secret in [TOKEN, verifier, "fixture-api-key"] {
        assert!(!text.contains(secret), "private auth fact escaped");
    }
}

fn seed(profile: &Path, frontend: &Path, platform: &str, api: &str) {
    fs::write(
        frontend.join("index.html"),
        "<title>DeepSeek account fixture</title>",
    )
    .unwrap();
    private_document(
        &profile.join(".env"),
        &format!("{API_KEY}=fixture-api-key\n"),
    );
    private_document(&profile.join("settings.yaml"),&json!({
        "deepseek-account":{"platformOrigin":platform,"inferenceOrigin":platform,"harnessOrigin":platform,
            "allowLoopbackHttp":true,"attemptTimeoutMs":10000,"requestTimeoutMs":2000,"logoutMaxRetries":0},
        "llm-deepseek-account":{"baseURL":format!("{platform}/anthropic"),"retryPolicy":{"mode":"normal","maxRetries":0}},
        "llm-deepseek":{"baseURL":api.strip_suffix("/chat/completions").unwrap(),"apiKeyEnv":API_KEY,
            "models":[{"id":FLASH}],"retryPolicy":{"mode":"normal","maxRetries":0}},
        "agent-default-model":{"provider":"deepseek-official","model":FLASH},"compaction-basic":{"auto":false}
    }).to_string());
    fixture_title_composition(profile);
}

async fn web(profile: &Path, frontend: &Path) -> (Child, String) {
    let mut command = host_command(profile, frontend, "unused");
    command
        .current_dir(frontend)
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
    for name in [
        "HYDRA_RUST_CHAT_ENDPOINT",
        "HYDRA_RUST_CHAT_MODEL",
        "DEEPSEEK_API_KEY",
        "DEEPSEEK_BASE_URL",
        API_KEY,
    ] {
        command.env_remove(name);
    }
    start_command(command).await
}

async fn base_url(origin: &str, value: &str) {
    let described = rpc(origin, "settings.describe", "account-settings", json!({})).await;
    assert_eq!(described["ok"], true, "{described}");
    let namespace = described["value"]["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["ns"] == "llm-deepseek-account")
        .unwrap();
    let changed = rpc(
        origin,
        "settings.mutate",
        "account-route",
        json!({"ns":"llm-deepseek-account","expectedRevision":namespace["revision"],
        "ops":[{"op":"set","path":["baseURL"],"value":value}]}),
    )
    .await;
    assert_eq!(changed["ok"], true, "{changed}");
}

fn no_account_models(response: &Value) {
    assert_eq!(response["ok"], true, "{response}");
    assert!(response["value"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|group| group["id"] == ACCOUNT)
        .is_none_or(|group| group["models"].as_array().unwrap().is_empty()));
}

fn dialogue(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter_map(|event| match event["type"].as_str() {
            Some("user/message") if event["data"]["source"]["kind"] == "user" => {
                Some(json!({"role":"user","content":event["data"]["content"]}))
            }
            Some("assistant/message") => {
                let message = &event["data"]["message"];
                Some(json!({"role":"assistant","content":message["content"]}))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn platform_pkce_grant_catalog_and_model_route_stay_isolated_from_api_keys() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (platform, mut calls) = platform().await;
    let (foreign, mut foreign_calls) = self::platform().await;
    let (api, mut key_calls) = start_model_with_ids(&[FLASH]).await;
    seed(profile.path(), frontend.path(), &platform, &api);
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let empty = account_entry(&origin).await;
    assert_eq!(
        empty["methods"],
        json!([{"id":"browser","label":"DeepSeek"}])
    );
    assert_eq!(empty["accounts"], json!([]));
    let before = rpc(&origin, "llm.models", "account-before", json!({})).await;
    no_account_models(&before);
    assert!(calls.try_recv().is_err());
    let client = json!({"version":"0.0.1","locale":"zh-TW","timezoneOffsetSeconds":25200});
    let begin = rpc(
        &origin,
        "authorization.begin",
        "account-begin",
        json!({"key":FLOW,"method":"browser","client":client,"loginSource":"web"}),
    )
    .await;
    assert_eq!(begin["ok"], true, "{begin}");
    let attempt = begin["value"]["attemptId"].as_str().unwrap();
    let init = next(&mut calls, "/auth-api/v0/dsh/auth_init").await;
    assert_eq!(init.method, "POST");
    assert_eq!(init.body["code_challenge_method"], "S256");
    assert_eq!(init.body["locale"], "zh_CN");
    assert_eq!(init.body["login_source"], "web");
    assert_eq!(init.headers["x-client-locale"], "zh_CN");
    assert_eq!(init.headers["x-client-timezone-offset"], "25200");
    assert!(!init.headers.contains_key("x-dsh-auth-token"));
    assert!(!init.headers.contains_key("authorization"));
    let state = init.body["state"].as_str().unwrap();
    let redirect = init.body["redirect_uri"].as_str().unwrap();
    let callback = reqwest::Url::parse(redirect).unwrap();
    assert_eq!(callback.scheme(), "http");
    assert_eq!(callback.host_str(), Some("127.0.0.1"));
    assert_eq!(callback.path(), "/oauth/callback");
    assert_eq!(URL_SAFE_NO_PAD.decode(state).unwrap().len(), 32);
    let waiting = phase(&origin, attempt, "waiting-browser").await;
    assert_eq!(
        waiting["notice"]["url"],
        format!("{platform}/dsh/authorize?request=fixture")
    );
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    for query in [
        "code=fixture-code&state=wrong".to_owned(),
        format!("code=fixture-code&state={state}&state={state}"),
    ] {
        let rejected = http
            .get(format!("{redirect}?{query}"))
            .send()
            .await
            .unwrap();
        assert_eq!(rejected.status(), 400);
    }
    assert!(calls.try_recv().is_err());
    let callback = http
        .get(format!("{redirect}?code=fixture-code&state={state}"))
        .send()
        .await
        .unwrap();
    assert_eq!(callback.status(), 302);
    assert_eq!(
        callback.headers()["location"],
        format!("{platform}/dsh/authorized?login_source=web")
    );
    let exchange = next(&mut calls, "/auth-api/v0/dsh/auth_exchange").await;
    assert_eq!(exchange.method, "POST");
    assert_eq!(exchange.body["code"], "fixture-code");
    assert_eq!(exchange.body["redirect_uri"], redirect);
    let verifier = exchange.body["code_verifier"].as_str().unwrap();
    assert_eq!(URL_SAFE_NO_PAD.decode(verifier).unwrap().len(), 32);
    assert_eq!(
        init.body["code_challenge"],
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
    );
    let device = exchange.body["device_id"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(device).is_ok());
    assert!(exchange.body["device_model"]
        .as_str()
        .is_some_and(|value| !value.is_empty()));
    assert!(exchange.body["os_version"]
        .as_str()
        .is_some_and(|value| !value.is_empty()));
    let authorized = phase(&origin, attempt, "authorized").await;
    no_secrets(&authorized, verifier);
    let entry = account_entry(&origin).await;
    assert_eq!(entry["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(entry["accounts"][0]["label"], "DeepSeek");
    no_secrets(&entry, verifier);
    let documents = yaml_rust2::YamlLoader::load_from_str(
        &fs::read_to_string(profile.path().join(".credentials.yaml")).unwrap(),
    )
    .unwrap();
    let stored = &documents[0];
    let grant = &stored["records"][FLOW];
    assert_eq!(grant["kind"].as_str(), Some("grant"));
    assert_eq!(grant["payload"].as_hash().unwrap().len(), 3);
    assert_eq!(grant["payload"]["version"].as_i64(), Some(1));
    assert_eq!(grant["payload"]["token"].as_str(), Some(TOKEN));
    assert_eq!(grant["payload"]["issuer"].as_str(), Some(platform.as_str()));
    assert_eq!(
        stored["records"]["deepseek-account-platform/device"]["payload"]["id"].as_str(),
        Some(device)
    );
    let discovered = rpc(
        &origin,
        "llm.discoverModels",
        "account-discovery",
        json!({"settingsNs":"llm-deepseek-account","provider":ACCOUNT}),
    )
    .await;
    assert_eq!(discovered["ok"], true, "{discovered}");
    let catalog = next(&mut calls, "/models").await;
    assert_eq!(catalog.method, "GET");
    account_header(&catalog);
    let listed = rpc(&origin, "llm.models", "account-models", json!({})).await;
    no_secrets(&listed, verifier);
    let offered = model_group(&listed, ACCOUNT)["models"].as_array().unwrap();
    assert_eq!(offered.len(), 1, "{listed}");
    assert_eq!(offered[0]["id"], FLASH);
    assert_eq!(offered[0]["name"], "Fixture Account Flash");
    assert_eq!(offered[0]["inputModalities"], json!(["text"]));
    assert_eq!(offered[0]["contextWindow"], 128000);
    assert_eq!(offered[0]["maxTokens"], 4096);
    let session = "deepseek-account-fixture";
    let refused_session = "deepseek-account-foreign";
    for id in [session, refused_session] {
        let created = rpc(
            &origin,
            "session.create",
            id,
            json!({"sessionId":id,"agentPreset":"standard"}),
        )
        .await;
        assert_eq!(created["ok"], true, "{created}");
        select(&origin, id, ACCOUNT).await;
    }
    submit(&origin, session, "account-first-turn").await;
    let request = next(&mut calls, "/anthropic/v1/messages").await;
    account_header(&request);
    assert_eq!(request.headers["anthropic-version"], "2023-06-01");
    assert_eq!(request.body["model"], FLASH);
    assert_eq!(request.body["stream"], true);
    assert_eq!(request.body["max_tokens"], 4096);
    no_secrets(&request.body, verifier);
    let first = complete(&origin, session, 0).await;
    assert_eq!(first.last().unwrap()["data"]["reason"]["kind"], "completed");
    no_secrets(&json!(first), verifier);
    let foreign_before = history_events(
        &rpc(
            &origin,
            "session.history",
            "foreign-before",
            json!({"sessionId":refused_session}),
        )
        .await,
    );
    base_url(&origin, &format!("{foreign}/anthropic")).await;
    let refused=rpc(&origin,"session.prompt","account-foreign-turn",json!({"sessionId":refused_session,"mode":"queue","content":[{"type":"text","text":"Foreign request must not be admitted."}]})).await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(refused["error"]["code"], "model-unavailable");
    assert_eq!(
        refused["error"]["details"]["reason"],
        "ACCOUNT_SIGN_IN_REQUIRED"
    );
    assert_eq!(
        history_events(
            &rpc(
                &origin,
                "session.history",
                "foreign-after",
                json!({"sessionId":refused_session})
            )
            .await
        ),
        foreign_before
    );
    assert!(
        foreign_calls.try_recv().is_err(),
        "a foreign origin received an account request"
    );
    assert_eq!(account_entry(&origin).await["accounts"], entry["accounts"]);
    base_url(&origin, &format!("{platform}/anthropic")).await;
    stop(child).await;
    let (child, origin) = web(profile.path(), frontend.path()).await;
    assert_eq!(account_entry(&origin).await["accounts"], entry["accounts"]);
    let replay = rpc(
        &origin,
        "session.history",
        "account-replay",
        json!({"sessionId":session}),
    )
    .await;
    assert_eq!(history_events(&replay), first);
    submit(&origin, session, "account-restarted-turn").await;
    let cached = next(&mut calls, "/models").await;
    account_header(&cached);
    let resumed = next(&mut calls, "/anthropic/v1/messages").await;
    account_header(&resumed);
    assert!(resumed.body["messages"]
        .to_string()
        .contains("Account inference OK."));
    let second = complete(
        &origin,
        session,
        first.last().unwrap()["seq"].as_u64().unwrap(),
    )
    .await;
    no_secrets(&json!(second), verifier);
    let logout = rpc(
        &origin,
        "authorization.logout",
        "account-signout",
        json!({"key":FLOW,"accountId":entry["accounts"][0]["id"],"client":client}),
    )
    .await;
    assert_eq!(logout["ok"], true, "{logout}");
    assert_eq!(account_entry(&origin).await["accounts"], json!([]));
    let revoked = next(&mut calls, "/auth-api/v0/users/logout").await;
    account_header(&revoked);
    assert_eq!(revoked.method, "POST");
    let signed_out=rpc(&origin,"session.prompt","account-signed-out-turn",json!({"sessionId":session,"mode":"queue","content":[{"type":"text","text":"Signed-out request must not be admitted."}]})).await;
    assert_eq!(signed_out["ok"], false, "{signed_out}");
    assert_eq!(signed_out["error"]["code"], "model-unavailable");
    assert_eq!(
        signed_out["error"]["details"]["reason"],
        "ACCOUNT_SIGN_IN_REQUIRED"
    );
    assert_eq!(
        history_events(
            &rpc(
                &origin,
                "session.history",
                "signed-out-after",
                json!({"sessionId":session})
            )
            .await
        ),
        second
    );
    assert!(calls.try_recv().is_err());
    let after = rpc(&origin, "llm.models", "account-models-after", json!({})).await;
    no_account_models(&after);
    let directory = rpc(&origin, "llm.providers", "account-directory", json!({})).await;
    assert!(directory["value"]["providers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["provider"] == ACCOUNT));
    let key_session = "deepseek-api-key-isolated";
    let created = rpc(
        &origin,
        "session.create",
        key_session,
        json!({"sessionId":key_session,"agentPreset":"standard"}),
    )
    .await;
    assert_eq!(created["ok"], true, "{created}");
    select(&origin, key_session, "deepseek-official").await;
    submit(&origin, key_session, "api-key-after-account-signout").await;
    let key = timeout(WAIT, key_calls.recv()).await.unwrap().unwrap();
    assert_eq!(key.authorization.as_deref(), Some("Bearer fixture-api-key"));
    assert!(!key.headers.contains_key("x-dsh-auth-token"));
    key.answer("API key remains independent.").await;
    let key_events = complete(&origin, key_session, 0).await;
    assert_eq!(
        key_events.last().unwrap()["data"]["reason"]["kind"],
        "completed"
    );
    no_secrets(&json!(key_events), verifier);
    let final_documents = yaml_rust2::YamlLoader::load_from_str(
        &fs::read_to_string(profile.path().join(".credentials.yaml")).unwrap(),
    )
    .unwrap();
    let final_credentials = &final_documents[0];
    assert!(final_credentials["records"][FLOW].is_badvalue());
    assert_eq!(
        final_credentials["records"]["deepseek-account-platform/device"]["payload"]["id"].as_str(),
        Some(device)
    );
    let observed = json!({"authorization":{"method":"browser","pkce":"S256","locale":"zh_CN","loginSource":"web","invalidCallbackStatuses":[400,400],"completionStatus":302,"persistedGrantAfterRestart":true},
        "catalog":{"provider":ACCOUNT,"models":[{"id":FLASH,"name":"Fixture Account Flash","inputModalities":["text"],"contextWindow":128000,"maxTokens":4096}],"header":"x-dsh-auth-token"},
        "inference":{"path":"/anthropic/v1/messages","protocol":"anthropic-messages","replayedAssistant":"Account inference OK.","foreignOriginFailure":refused["error"]["details"]["reason"],"signedOutFailure":signed_out["error"]["details"]["reason"]},
        "apiKeyRoute":{"provider":"deepseek-official","header":"authorization","completedAfterAccountSignout":true},"privateValuesAbsentFromPublicAndDurableData":true,"deviceIdentityRetainedAfterSignout":true});
    let mut observed = observed;
    observed["accountConversation"] = json!(dialogue(&second));
    observed["apiKeyConversation"] = json!(dialogue(&key_events));
    assert_eq!(
        observed,
        serde_json::from_str::<Value>(include_str!("../snapshots/native-deepseek-account.json"))
            .unwrap()
    );
    stop(child).await;
}
#[path = "host-deepseek-account-catalog.rs"]
mod catalog;
#[path = "host-deepseek-account-details.rs"]
mod details;
#[path = "host-deepseek-account-removal.rs"]
mod removal;
