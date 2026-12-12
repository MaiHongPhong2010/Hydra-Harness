//! Assemble native device authorization, account management and refresh against a local issuer.

use super::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use tokio::sync::oneshot;

#[path = "rust-host-chatgpt.rs"]
mod chatgpt;

const KEY: &str = "llm-account-auth/chatgpt";

#[tokio::test]
async fn credential_reads_continue_during_refresh_and_a_waiting_reference_write_keeps_the_new_grant(
) {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    setup(profile.path(), frontend.path(), &base, 5000);
    expired(profile.path(), &base);
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let target = origin.clone();
    let usage = tokio::spawn(async move {
        rpc(
            &target,
            "authorization.usage",
            "refresh",
            json!({"key":KEY,"accountId":"workspace:alice"}),
        )
        .await
    });
    let refresh = call(&mut calls).await;
    let probe = rpc(
        &origin,
        "credentials.describe",
        "independent-read",
        json!({"refs":["SIBLING_KEY"]}),
    )
    .await;
    assert_eq!(
        probe["value"]["credentials"]["SIBLING_KEY"]["configured"],
        true
    );
    assert!(
        profile.path().join(".credentials.yaml.lock").exists(),
        "the read must finish while refresh still owns the file lock"
    );
    let target = origin.clone();
    let write = tokio::spawn(async move {
        rpc(
            &target,
            "credentials.set",
            "queued-write",
            json!({"ref":"ADDED_KEY","value":"independent-new-reference"}),
        )
        .await
    });
    refresh.respond(200,json!({"access_token":token("alice","new@fixture.invalid"),"refresh_token":"fresh-account-refresh","expires_in":3600}));
    let report = call(&mut calls).await;
    assert_eq!(report.path, "/wham/usage");
    report.respond(200,json!({"plan_type":"plus","rate_limit":null,"rate_limit_reset_credits":{"available_count":0}}));
    assert_eq!(usage.await.unwrap()["ok"], true);
    assert_eq!(write.await.unwrap()["ok"], true);
    let saved = fs::read_to_string(profile.path().join(".credentials.yaml")).unwrap();
    assert!(saved.contains("independent-new-reference"));
    assert!(saved.contains("fresh-account-refresh"));
    assert!(!profile.path().join(".credentials.yaml.lock").exists());
    stop(child).await;
}

#[tokio::test]
async fn oversized_and_invalid_account_pools_fail_without_truncation_or_partial_credential_writes()
{
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    setup(profile.path(), frontend.path(), &base, 5000);
    let rows=(0..257).map(|index|json!({"id":format!("fixture-{index}"),"label":format!("Account {index}"),
        "credential":{"type":"oauth","access":"private-old-token","refresh":"private-old-refresh","expires":0}})).collect::<Vec<_>>();
    let document = json!({"version":1,"refs":{},"records":{KEY:{"kind":"grant","payload":{"version":1,"accounts":rows}}}});
    let file = profile.path().join(".credentials.yaml");
    private_document(&file, &document.to_string());
    let original = fs::read(&file).unwrap();
    let (child, origin) = web(profile.path(), frontend.path()).await;
    assert_eq!(
        rpc(&origin, "authorization.list", "oversized", json!({})).await["ok"],
        false
    );
    assert_eq!(fs::read(&file).unwrap(), original);
    assert_eq!(
        rpc(
            &origin,
            "authorization.logout",
            "recover",
            json!({"key":KEY,"accountId":"fixture-0"})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        entry(&origin).await["accounts"].as_array().unwrap().len(),
        256
    );
    let full = fs::read(&file).unwrap();
    let id = begin(&origin).await;
    call(&mut calls).await.respond(
        200,
        json!({"device_auth_id":"private-full-device","user_code":"FULL","interval":0}),
    );
    call(&mut calls).await.respond(
        200,
        json!({"authorization_code":"code","code_verifier":"verifier"}),
    );
    let exchange = call(&mut calls).await;
    assert_eq!(exchange.path, "/oauth/token");
    exchange.respond(200,json!({"access_token":token("new-user","new@fixture.invalid"),"refresh_token":"private-new-refresh","expires_in":3600}));
    assert_eq!(terminal(&origin, &id).await["status"], "failed");
    assert_eq!(fs::read(&file).unwrap(), full);
    assert_eq!(
        rpc(
            &origin,
            "authorization.logout",
            "room",
            json!({"key":KEY,"accountId":"fixture-1"})
        )
        .await["ok"],
        true
    );
    login(&origin, &mut calls, "new-user", "new@fixture.invalid").await;
    assert_eq!(
        entry(&origin).await["accounts"].as_array().unwrap().len(),
        256
    );
    stop(child).await;
    let mut invalid = document;
    invalid["records"][KEY]["payload"]["accounts"] = json!([
        invalid["records"][KEY]["payload"]["accounts"][0],
        invalid["records"][KEY]["payload"]["accounts"][0]
    ]);
    private_document(&file, &invalid.to_string());
    let malformed = fs::read(&file).unwrap();
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let failure = rpc(&origin, "authorization.list", "duplicate", json!({})).await;
    assert_eq!(failure["ok"], false);
    assert_eq!(
        rpc(
            &origin,
            "authorization.begin",
            "invalid-pool",
            json!({"key":KEY,"method":"oauth"})
        )
        .await["ok"],
        false
    );
    assert!(calls.try_recv().is_err());
    assert!(!failure.to_string().contains("private-old-token"));
    assert_eq!(fs::read(&file).unwrap(), malformed);
    stop(child).await;
}

fn expired(profile: &Path, base: &str) -> Vec<u8> {
    let credential = json!({"type":"oauth","access":token("alice","alice@fixture.invalid"),
        "refresh":"alice-private-refresh","expires":0,"accountId":"workspace",
        "hydraNativeAuth":{"issuerURL":base,"usageURL":format!("{base}/wham"),"clientId":"app_EMoamEEZ73f0CkXaXp7hrann"}});
    let record = json!({"version":1,"refs":{"SIBLING_KEY":"retained"},"records":{KEY:{"kind":"grant","payload":{"version":1,
        "accounts":[{"id":"workspace:alice","label":"Alice","credential":credential}]}}}});
    private_document(&profile.join(".credentials.yaml"), &record.to_string());
    fs::read(profile.join(".credentials.yaml")).unwrap()
}

#[tokio::test]
async fn invalid_refresh_responses_keep_the_selected_record_and_never_switch_identity() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    setup(profile.path(), frontend.path(), &base, 5000);
    let original = expired(profile.path(), &base);
    let (child, origin) = web(profile.path(), frontend.path()).await;
    for (status, body) in [
        (
            200,
            json!({"access_token":token("bob","bob@fixture.invalid"),"refresh_token":"wrong-user-refresh","expires_in":3600}),
        ),
        (
            200,
            json!({"access_token":token("alice","a@fixture.invalid"),"expires_in":3600}),
        ),
        (500, json!({"error":"private-remote-error"})),
    ] {
        let target = origin.clone();
        let request = tokio::spawn(async move {
            rpc(
                &target,
                "authorization.usage",
                "refresh",
                json!({"key":KEY,"accountId":"workspace:alice"}),
            )
            .await
        });
        let refresh = call(&mut calls).await;
        assert_eq!(refresh.body["refresh_token"], "alice-private-refresh");
        refresh.respond(status, body);
        let result = request.await.unwrap();
        assert_eq!(result["ok"], false);
        assert!(!result.to_string().contains("private-remote-error"));
        assert_eq!(
            fs::read(profile.path().join(".credentials.yaml")).unwrap(),
            original
        );
        assert!(calls.try_recv().is_err());
    }
    stop(child).await;
}

#[tokio::test]
async fn shutdown_cancels_a_pending_refresh_before_releasing_its_record_lock() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    setup(profile.path(), frontend.path(), &base, 5000);
    let original = expired(profile.path(), &base);
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let target = origin.clone();
    let request = tokio::spawn(async move {
        rpc(
            &target,
            "authorization.usage",
            "pending",
            json!({"key":KEY,"accountId":"workspace:alice"}),
        )
        .await
    });
    let refresh = call(&mut calls).await;
    assert!(profile.path().join(".credentials.yaml.lock").exists());
    request.abort();
    let _ = request.await;
    stop(child).await;
    refresh.respond(200,json!({"access_token":token("alice","late@fixture.invalid"),"refresh_token":"late-private-refresh","expires_in":3600}));
    assert!(!profile.path().join(".credentials.yaml.lock").exists());
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        original
    );
    let (child, origin) = web(profile.path(), frontend.path()).await;
    assert_eq!(
        entry(&origin).await["accounts"],
        json!([{"id":"workspace:alice","label":"Alice"}])
    );
    stop(child).await;
}

#[tokio::test]
async fn usage_reports_optional_credits_and_rejects_malformed_limits_without_partial_output() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    setup(profile.path(), frontend.path(), &base, 5000);
    let (child, origin) = web(profile.path(), frontend.path()).await;
    login(&origin, &mut calls, "alice", "alice@fixture.invalid").await;
    let before = fs::read(profile.path().join(".credentials.yaml")).unwrap();
    let target = origin.clone();
    let request = tokio::spawn(async move {
        rpc(
            &target,
            "authorization.usage",
            "optional",
            json!({"key":KEY,"accountId":"workspace:alice"}),
        )
        .await
    });
    call(&mut calls).await.respond(200,json!({"plan_type":"plus","rate_limit":null,"additional_rate_limits":[{"limit_name":"Feature","rate_limit":{"secondary_window":{"used_percent":12.5,"reset_at":"2027-01-15T00:00:00Z"}}}]}));
    let credits = call(&mut calls).await;
    assert_eq!(credits.path, "/wham/rate-limit-reset-credits");
    credits.respond(200, json!({"credits":[{},{}]}));
    let result = request.await.unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["value"]["usage"]["bankedResetCount"], 2);
    assert_eq!(result["value"]["usage"]["limits"][0]["name"], "Feature");
    let target = origin.clone();
    let malformed = tokio::spawn(async move {
        rpc(
            &target,
            "authorization.usage",
            "invalid",
            json!({"key":KEY,"accountId":"workspace:alice"}),
        )
        .await
    });
    call(&mut calls).await.respond(
        200,
        json!({"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":101}}}),
    );
    assert_eq!(malformed.await.unwrap()["ok"], false);
    assert!(calls.try_recv().is_err());
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        before
    );
    stop(child).await;
}

struct Call {
    path: String,
    query: Option<String>,
    body: Value,
    authorization: Option<String>,
    account: Option<String>,
    reply: oneshot::Sender<(u16, Value)>,
}

impl Call {
    fn respond(self, status: u16, body: Value) {
        let _ = self.reply.send((status, body));
    }
}

async fn issuer() -> (String, mpsc::Receiver<Call>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (calls, receive) = mpsc::channel::<Call>(8);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let calls = calls.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let calls = calls.clone();
                    async move {
                        let path = request.uri().path().to_owned();
                        let query = request.uri().query().map(str::to_owned);
                        let authorization = request
                            .headers()
                            .get("authorization")
                            .map(|value| value.to_str().unwrap().to_owned());
                        let account = request
                            .headers()
                            .get("chatgpt-account-id")
                            .map(|value| value.to_str().unwrap().to_owned());
                        let form = request
                            .headers()
                            .get("content-type")
                            .is_some_and(|value| value == "application/x-www-form-urlencoded");
                        let bytes = request.into_body().collect().await.unwrap().to_bytes();
                        let body = if form {
                            let url = reqwest::Url::parse(&format!(
                                "http://localhost/?{}",
                                String::from_utf8(bytes.to_vec()).unwrap()
                            ))
                            .unwrap();
                            json!(url
                                .query_pairs()
                                .map(|(key, value)| (key.into_owned(), json!(value)))
                                .collect::<serde_json::Map<_, _>>())
                        } else if bytes.is_empty() {
                            json!({})
                        } else {
                            serde_json::from_slice(&bytes).unwrap()
                        };
                        let (reply, result) = oneshot::channel();
                        let _ = calls
                            .send(Call {
                                path,
                                query,
                                body,
                                authorization,
                                account,
                                reply,
                            })
                            .await;
                        let (status, body) = result.await.unwrap_or((503, json!({})));
                        Ok::<_, Infallible>(
                            Response::builder()
                                .status(status)
                                .header("content-type", "application/json")
                                .body(http_body_util::Full::new(Bytes::from(if body.is_null() {
                                    String::new()
                                } else {
                                    body.to_string()
                                })))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    (base, receive)
}

async fn call(calls: &mut mpsc::Receiver<Call>) -> Call {
    timeout(WAIT, calls.recv()).await.unwrap().unwrap()
}

fn token(user: &str, email: &str) -> String {
    format!(
        "e30.{}.fixture",
        URL_SAFE_NO_PAD.encode(
            json!({"sub":user,"email":email,
        "https://api.openai.com/auth":{"chatgpt_account_id":"workspace","chatgpt_user_id":user}})
            .to_string()
        )
    )
}

fn setup(profile: &Path, frontend: &Path, base: &str, deadline: u64) {
    fs::write(
        frontend.join("index.html"),
        "<title>Native OAuth fixture</title>",
    )
    .unwrap();
    private_document(&profile.join("settings.yaml"),&json!({"authorization":{"chatgpt":{
        "issuerURL":base,"usageURL":format!("{base}/wham"),"loginTimeoutMs":deadline,"requestTimeoutMs":2000}}}).to_string());
    fixture_title_composition(profile);
}

async fn web(profile: &Path, frontend: &Path) -> (Child, String) {
    let mut command = host_command(profile, frontend, "unused");
    command
        .current_dir(frontend)
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1")
        .env_remove("HYDRA_RUST_CHAT_ENDPOINT")
        .env_remove("HYDRA_RUST_CHAT_MODEL");
    command.env_remove("SIBLING_KEY").env_remove("ADDED_KEY");
    start_command(command).await
}

async fn begin(origin: &str) -> String {
    let reply = rpc(
        origin,
        "authorization.begin",
        "begin",
        json!({"key":KEY,"method":"oauth"}),
    )
    .await;
    assert_eq!(reply["ok"], true, "{reply}");
    reply["value"]["attemptId"].as_str().unwrap().to_owned()
}

async fn state(origin: &str, id: &str) -> Value {
    rpc(
        origin,
        "authorization.state",
        "state",
        json!({"attemptId":id}),
    )
    .await["value"]["attempt"]
        .clone()
}

async fn terminal(origin: &str, id: &str) -> Value {
    timeout(WAIT, async {
        loop {
            let value = state(origin, id).await;
            if value["status"] != "running" {
                break value;
            }
            tokio::time::sleep(Duration::from_millis(5)).await
        }
    })
    .await
    .unwrap()
}

async fn entry(origin: &str) -> Value {
    let result = rpc(origin, "authorization.list", "entries", json!({})).await;
    assert_eq!(result["ok"], true, "{result}");
    result["value"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["key"] == KEY)
        .unwrap()
        .clone()
}

async fn login(origin: &str, calls: &mut mpsc::Receiver<Call>, user: &str, email: &str) -> Value {
    let id = begin(origin).await;
    let start = call(calls).await;
    assert_eq!(start.path, "/api/accounts/deviceauth/usercode");
    assert_eq!(
        start.body,
        json!({"client_id":"app_EMoamEEZ73f0CkXaXp7hrann"})
    );
    start.respond(
        200,
        json!({"device_auth_id":"fixture-private-device","user_code":"ABCD-EFGH","interval":"0"}),
    );
    let poll = call(calls).await;
    assert_eq!(poll.path, "/api/accounts/deviceauth/token");
    assert_eq!(
        poll.body,
        json!({"device_auth_id":"fixture-private-device","user_code":"ABCD-EFGH"})
    );
    let pending = state(origin, &id).await;
    assert_eq!(pending["notice"]["code"], "ABCD-EFGH");
    assert!(pending.get("prompt").is_none());
    assert!(!pending.to_string().contains("fixture-private-device"));
    assert_eq!(
        rpc(
            origin,
            "authorization.answer",
            "injected",
            json!({"attemptId":id,"value":"injected-key"})
        )
        .await["ok"],
        false
    );
    poll.respond(200,json!({"authorization_code":"fixture-private-code","code_verifier":"fixture-private-verifier"}));
    let exchange = call(calls).await;
    assert_eq!(exchange.path, "/oauth/token");
    assert_eq!(exchange.body["grant_type"], "authorization_code");
    assert_eq!(exchange.body["code"], "fixture-private-code");
    assert_eq!(exchange.body["code_verifier"], "fixture-private-verifier");
    assert!(exchange.body["redirect_uri"]
        .as_str()
        .unwrap()
        .ends_with("/deviceauth/callback"));
    exchange.respond(200,json!({"access_token":token(user,email),"refresh_token":format!("fixture-refresh-{user}"),"expires_in":3600}));
    let result = terminal(origin, &id).await;
    assert_eq!(result["status"], "authorized", "{result}");
    result
}

#[tokio::test]
async fn native_device_login_upserts_workspace_user_identities_and_restarts_without_tokens_in_views(
) {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    setup(profile.path(), frontend.path(), &base, 5000);
    let credentials = profile.path().join(".credentials.yaml");
    private_document(&credentials,"version: 1\nrefs: {SIBLING_KEY: fixture-sibling} # keep reference\nrecords: {other/fixture: {kind: grant, payload: {value: keep}}} # keep record\n");
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let mut events = socket(&origin, "events.host").await;
    assert_eq!(entry(&origin).await["accounts"], json!([]));
    let first = login(&origin, &mut calls, "alice", "alice@fixture.invalid").await;
    let record = next_frame(&mut events).await;
    let settled = next_frame(&mut events).await;
    assert_eq!(record["event"], "credentials/record-updated");
    assert_eq!(settled["args"], json!([KEY, "authorized"]));
    login(&origin, &mut calls, "bob", "bob@fixture.invalid").await;
    login(&origin, &mut calls, "alice", "alice-new@fixture.invalid").await;
    let listed = entry(&origin).await;
    assert_eq!(
        listed["accounts"],
        json!([{"id":"workspace:alice","label":"alice-new@fixture.invalid"},{"id":"workspace:bob","label":"bob@fixture.invalid"}])
    );
    for secret in [
        "fixture-private-device",
        "fixture-private-code",
        "fixture-private-verifier",
        "fixture-refresh-alice",
        &token("alice", "alice@fixture.invalid"),
    ] {
        for view in [&first, &record, &settled, &listed] {
            assert!(!view.to_string().contains(secret))
        }
    }
    stop(child).await;
    let (child, origin) = web(profile.path(), frontend.path()).await;
    assert_eq!(entry(&origin).await, listed);
    assert_eq!(
        rpc(
            &origin,
            "authorization.logout",
            "one",
            json!({"key":KEY,"accountId":"workspace:alice"})
        )
        .await["ok"],
        true
    );
    let remaining = entry(&origin).await;
    assert_eq!(
        remaining["accounts"],
        json!([{"id":"workspace:bob","label":"bob@fixture.invalid"}])
    );
    assert_eq!(
        rpc(
            &origin,
            "authorization.logout",
            "missing",
            json!({"key":KEY,"accountId":"workspace:alice"})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        rpc(&origin, "authorization.logout", "all", json!({"key":KEY})).await["ok"],
        true
    );
    let saved = fs::read_to_string(&credentials).unwrap();
    for kept in ["fixture-sibling", "keep reference", "keep record"] {
        assert!(saved.contains(kept))
    }
    assert!(!saved.contains("fixture-refresh"));
    assert_eq!(
        json!({"status":first["status"],"code":first["notice"]["code"],"accounts":listed["accounts"],"remaining":remaining["accounts"],"events":[record["event"],settled["event"]]}),
        serde_json::from_str::<Value>(include_str!("../snapshots/native-account-oauth.json"))
            .unwrap()
    );
    stop(child).await;
}

#[tokio::test]
async fn device_cancel_expiry_and_remote_errors_never_publish_a_credential() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    setup(profile.path(), frontend.path(), &base, 1000);
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let id = begin(&origin).await;
    let start = call(&mut calls).await;
    assert_eq!(
        rpc(
            &origin,
            "authorization.begin",
            "duplicate",
            json!({"key":KEY})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        rpc(&origin, "authorization.logout", "busy", json!({"key":KEY})).await["ok"],
        false
    );
    assert_eq!(
        rpc(
            &origin,
            "authorization.cancel",
            "cancel",
            json!({"attemptId":id})
        )
        .await["ok"],
        true
    );
    start.respond(
        200,
        json!({"device_auth_id":"late-private-id","user_code":"LATE","interval":0}),
    );
    assert_eq!(terminal(&origin, &id).await["status"], "cancelled");
    let expired = begin(&origin).await;
    let held = call(&mut calls).await;
    assert_eq!(terminal(&origin, &expired).await["status"], "failed");
    drop(held);
    let failed = begin(&origin).await;
    call(&mut calls)
        .await
        .respond(500, json!({"error":"fixture-private-error-token"}));
    let result = terminal(&origin, &failed).await;
    assert_eq!(result["status"], "failed");
    assert_eq!(result["error"], "authorization failed");
    assert!(!result.to_string().contains("fixture-private-error-token"));
    assert!(!profile.path().join(".credentials.yaml").exists());
    stop(child).await;
}

#[tokio::test]
async fn concurrent_usage_refreshes_only_the_selected_account_and_keeps_its_pool_identity() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    setup(profile.path(), frontend.path(), &base, 5000);
    let mut original = json!({"version":1,"refs":{"SIBLING_KEY":"retained"},"records":{KEY:{"kind":"grant","payload":{"version":1,"accounts":[
        {"id":"workspace:alice","label":"Alice","credential":{"type":"oauth","access":token("alice","a@fixture.invalid"),"refresh":"alice-private-refresh","expires":0,"accountId":"workspace"}},
        {"id":"workspace:bob","label":"Bob","credential":{"type":"oauth","access":token("bob","b@fixture.invalid"),"refresh":"bob-private-refresh","expires":0,"accountId":"workspace","custom":"retained"}}]}}}});
    for row in original["records"][KEY]["payload"]["accounts"]
        .as_array_mut()
        .unwrap()
    {
        row["credential"]["hydraNativeAuth"] = json!({"issuerURL":base,"usageURL":format!("{base}/wham"),"clientId":"app_EMoamEEZ73f0CkXaXp7hrann"});
    }
    let credentials = profile.path().join(".credentials.yaml");
    private_document(&credentials, &original.to_string());
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let mut events = socket(&origin, "events.host").await;
    let request = |id: &str| {
        let origin = origin.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            rpc(
                &origin,
                "authorization.usage",
                &id,
                json!({"key":KEY,"accountId":"workspace:bob"}),
            )
            .await
        })
    };
    let first = request("first");
    let refresh = call(&mut calls).await;
    assert_eq!(refresh.path, "/oauth/token");
    assert_eq!(refresh.body["refresh_token"], "bob-private-refresh");
    let second = request("second");
    refresh.respond(200,json!({"access_token":token("bob","new@fixture.invalid"),"refresh_token":"bob-rotated-private-refresh","expires_in":3600}));
    for _ in 0..2 {
        let usage = call(&mut calls).await;
        assert_eq!(usage.path, "/wham/usage");
        assert_eq!(
            usage.authorization,
            Some(format!("Bearer {}", token("bob", "new@fixture.invalid")))
        );
        assert_eq!(usage.account.as_deref(), Some("workspace"));
        usage.respond(200,json!({"plan_type":"plus","rate_limit":{"primary_window":{"used_percent":25,"limit_window_seconds":18000,"reset_at":1800000000}},"rate_limit_reset_credits":{"available_count":2}}));
    }
    for result in [first.await.unwrap(), second.await.unwrap()] {
        assert_eq!(result["ok"], true, "{result}");
        assert_eq!(result["value"]["usage"]["limits"][0]["usedPercent"], 25.0);
        assert_eq!(result["value"]["usage"]["bankedResetCount"], 2);
        assert!(!result.to_string().contains("private-refresh"));
    }
    assert_eq!(next_frame(&mut events).await["args"], json!([KEY]));
    let saved = fs::read_to_string(&credentials).unwrap();
    assert!(saved.contains("alice-private-refresh"));
    assert!(saved.contains("bob-rotated-private-refresh"));
    assert!(saved.contains("retained"));
    assert_eq!(
        entry(&origin).await["accounts"],
        json!([{"id":"workspace:alice","label":"Alice"},{"id":"workspace:bob","label":"Bob"}])
    );
    stop(child).await;
}

#[tokio::test]
async fn device_polling_honors_pending_and_slow_down_without_exposing_device_secrets() {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    setup(profile.path(), frontend.path(), &base, 12000);
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let id = begin(&origin).await;
    call(&mut calls).await.respond(
        200,
        json!({"device_auth_id":"private-device","user_code":"PACE","interval":0}),
    );
    let poll = call(&mut calls).await;
    let pending = tokio::time::Instant::now();
    poll.respond(403, Value::Null);
    let poll = call(&mut calls).await;
    assert!(pending.elapsed() >= Duration::from_millis(950));
    poll.respond(400, json!({"error":"authorization_pending"}));
    let poll = call(&mut calls).await;
    let slowed = tokio::time::Instant::now();
    poll.respond(400, json!({"error":"slow_down"}));
    let poll = call(&mut calls).await;
    assert!(slowed.elapsed() >= Duration::from_millis(5950));
    poll.respond(
        200,
        json!({"authorization_code":"code","code_verifier":"verifier"}),
    );
    call(&mut calls).await.respond(200,json!({"access_token":token("alice","a@fixture.invalid"),"refresh_token":"private-refresh","expires_in":3600}));
    assert_eq!(terminal(&origin, &id).await["status"], "authorized");
    let stored = fs::read(profile.path().join(".credentials.yaml")).unwrap();
    let denied = begin(&origin).await;
    call(&mut calls).await.respond(
        200,
        json!({"device_auth_id":"private-denied","user_code":"DENIED","interval":0}),
    );
    call(&mut calls).await.respond(
        400,
        json!({"error":"access_denied","description":"private-error-detail"}),
    );
    assert_eq!(terminal(&origin, &denied).await["status"], "failed");
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        stored
    );
    let cancelled = begin(&origin).await;
    let held = call(&mut calls).await;
    stop(child).await;
    held.respond(
        200,
        json!({"device_auth_id":"late-device","user_code":"LATE","interval":0}),
    );
    let (child, origin) = web(profile.path(), frontend.path()).await;
    assert_eq!(
        rpc(
            &origin,
            "authorization.state",
            "old",
            json!({"attemptId":cancelled})
        )
        .await["ok"],
        false
    );
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        stored
    );
    stop(child).await;
}

#[tokio::test]
async fn authorization_settings_reject_invalid_changes_and_a_changed_issuer_cannot_use_saved_tokens(
) {
    let profile = tempfile::tempdir().unwrap();
    let frontend = tempfile::tempdir().unwrap();
    let (base, mut calls) = issuer().await;
    setup(profile.path(), frontend.path(), &base, 5000);
    let settings = profile.path().join("settings.yaml");
    let original = fs::read(&settings).unwrap();
    let (child, origin) = web(profile.path(), frontend.path()).await;
    for (field, value) in [
        ("issuerURL", json!("http://remote.invalid")),
        ("issuerURL", json!("https://user:secret@fixture.invalid")),
        ("usageURL", json!("https://fixture.invalid?secret=bad")),
        ("clientId", json!(" ")),
        ("loginTimeoutMs", json!(0)),
        ("requestTimeoutMs", json!(30001)),
        ("usageTimeoutMs", json!(-1)),
        ("unknown", json!(true)),
    ] {
        let response = rpc(
            &origin,
            "settings.mutate",
            "invalid",
            json!({"ns":"authorization","expectedRevision":0,
            "ops":[{"op":"set","path":["chatgpt",field],"value":value}]}),
        )
        .await;
        assert_eq!(response["error"]["code"], "settings-rejected", "{response}");
        assert_eq!(fs::read(&settings).unwrap(), original);
    }
    login(&origin, &mut calls, "alice", "alice@fixture.invalid").await;
    let before = fs::read(profile.path().join(".credentials.yaml")).unwrap();
    assert_eq!(
        rpc(
            &origin,
            "settings.mutate",
            "change",
            json!({"ns":"authorization","expectedRevision":0,
        "ops":[{"op":"set","path":["chatgpt","clientId"],"value":"different-client"}]})
        )
        .await["ok"],
        true
    );
    assert_eq!(
        rpc(
            &origin,
            "authorization.usage",
            "scope",
            json!({"key":KEY,"accountId":"workspace:alice"})
        )
        .await["ok"],
        false
    );
    assert!(calls.try_recv().is_err());
    assert_eq!(
        fs::read(profile.path().join(".credentials.yaml")).unwrap(),
        before
    );
    stop(child).await;
}
