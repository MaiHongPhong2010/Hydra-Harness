//! Exercise account-owned Platform details and Harness notifications over separate loopback origins.

use super::*;
use tokio::sync::oneshot;

const NEXT_TOKEN: &str = "native-fixture-account-token-replacement";
const FINAL_TOKEN: &str = "native-fixture-account-token-final";
const DEPLOYMENT_SECRET: &str = "fixture-platform-deployment-private";
const DETAIL_SECRET: &str = "fixture-account-deployment-private";
const NOTICE: &str = "notice /?&=一";

struct ApiCall {
    request: Captured,
    uri: String,
    response: oneshot::Sender<(u16, Value)>,
}

impl ApiCall {
    fn raw(self, status: u16, value: Value) {
        self.response.send((status, value)).ok();
    }

    fn answer(self, value: Value) {
        self.raw(200, envelope(value));
    }
}

async fn api_server() -> (String, mpsc::Receiver<ApiCall>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = mpsc::channel(32);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let send = send.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let send = send.clone();
                    async move {
                        let path = request.uri().path().to_owned();
                        let uri = request.uri().to_string();
                        let method = request.method().to_string();
                        let headers = request.headers().clone();
                        let bytes = request.into_body().collect().await.unwrap().to_bytes();
                        let body = if bytes.is_empty() {
                            json!({})
                        } else {
                            serde_json::from_slice(&bytes).unwrap()
                        };
                        let (response, result) = oneshot::channel();
                        send.send(ApiCall {
                            request: Captured {
                                path,
                                method,
                                headers,
                                body,
                            },
                            uri,
                            response,
                        })
                        .await
                        .ok();
                        let (status, value) = result
                            .await
                            .unwrap_or((503, json!({"error":"fixture response dropped"})));
                        Ok::<_, Infallible>(
                            Response::builder()
                                .status(status)
                                .header("content-type", "application/json")
                                .body(http_body_util::Full::new(Bytes::from(value.to_string())))
                                .unwrap(),
                        )
                    }
                });
                http1::Builder::new()
                    .serve_connection(TokioIo::new(socket), service)
                    .await
                    .ok();
            });
        }
    });
    (origin, receive)
}

async fn next_api(calls: &mut mpsc::Receiver<ApiCall>, path: &str) -> ApiCall {
    let call = timeout(WAIT, calls.recv()).await.unwrap().unwrap();
    assert_eq!(call.request.path, path);
    call
}

fn client(locale: &str) -> Value {
    json!({"version":"9.8.7","locale":locale,"timezoneOffsetSeconds":-18000})
}

fn api(
    origin: &str,
    method: &str,
    account: &Value,
    extra: Value,
) -> tokio::task::JoinHandle<Value> {
    let origin = origin.to_owned();
    let method = method.to_owned();
    let mut args = json!({"accountId":account,"client":client("zh-Hant-TW")});
    args.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    tokio::spawn(
        async move { rpc(&origin, &method, &uuid::Uuid::new_v4().to_string(), args).await },
    )
}

async fn result(call: tokio::task::JoinHandle<Value>) -> Value {
    let value = timeout(WAIT, call).await.unwrap().unwrap();
    safe(&value);
    assert_eq!(value["ok"], true, "{value}");
    value["value"].clone()
}

async fn rejected(call: tokio::task::JoinHandle<Value>) {
    let value = timeout(WAIT, call).await.unwrap().unwrap();
    safe(&value);
    assert_eq!(value["ok"], false, "{value}");
}

fn safe(value: &Value) {
    no_secrets(value, "fixture-hidden-code-verifier");
    for secret in [
        NEXT_TOKEN,
        DEPLOYMENT_SECRET,
        DETAIL_SECRET,
        "unexpected-response-secret",
    ] {
        assert!(
            !value.to_string().contains(secret),
            "private account response escaped"
        );
    }
}

fn headers(call: &ApiCall, token: &str, locale: &str) {
    let request = &call.request;
    assert_eq!(request.headers["x-dsh-auth-token"], token);
    assert!(!request.headers.contains_key("authorization"));
    assert!(!request.headers.contains_key("x-api-key"));
    assert_eq!(request.headers["x-fixture-platform"], DEPLOYMENT_SECRET);
    assert_eq!(request.headers["x-fixture-account"], DETAIL_SECRET);
    assert_eq!(request.headers["x-fixture-precedence"], DETAIL_SECRET);
    assert_eq!(request.headers["x-client-locale"], locale);
    assert_eq!(request.headers["x-client-version"], "9.8.7");
    assert_eq!(request.headers["x-client-timezone-offset"], "-18000");
    assert_eq!(request.headers["x-client-platform"], "web");
    assert_eq!(request.headers["x-client-bundle-id"], "");
}

async fn login(
    origin: &str,
    platform: &str,
    calls: &mut mpsc::Receiver<ApiCall>,
    token: &str,
) -> (Value, String) {
    let begin = rpc(
        origin,
        "authorization.begin",
        "details-login",
        json!({"key":FLOW,"method":"browser","client":client("en-GB"),"loginSource":"web"}),
    )
    .await;
    assert_eq!(begin["ok"], true, "{begin}");
    let attempt = begin["value"]["attemptId"].as_str().unwrap();
    let init = next_api(calls, "/auth-api/v0/dsh/auth_init").await;
    assert_eq!(
        init.request.headers["x-fixture-platform"],
        DEPLOYMENT_SECRET
    );
    assert!(!init.request.headers.contains_key("x-fixture-account"));
    assert_eq!(
        init.request.headers["x-fixture-precedence"],
        DEPLOYMENT_SECRET
    );
    assert!(!init.request.headers.contains_key("x-dsh-auth-token"));
    let redirect = init.request.body["redirect_uri"]
        .as_str()
        .unwrap()
        .to_owned();
    let state = init.request.body["state"].as_str().unwrap().to_owned();
    init.answer(json!({"authorize_id":"details-authorization","expires_in":60,"authorize_url":format!("{platform}/dsh/authorize?request=details")}));
    phase(origin, attempt, "waiting-browser").await;
    let callback = tokio::spawn(async move {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
            .get(format!("{redirect}?code=details-code&state={state}"))
            .send()
            .await
            .unwrap()
            .status()
    });
    let exchange = next_api(calls, "/auth-api/v0/dsh/auth_exchange").await;
    assert_eq!(
        exchange.request.headers["x-fixture-platform"],
        DEPLOYMENT_SECRET
    );
    assert_eq!(
        exchange.request.headers["x-fixture-precedence"],
        DEPLOYMENT_SECRET
    );
    assert!(!exchange.request.headers.contains_key("x-fixture-account"));
    let device = exchange.request.body["device_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(uuid::Uuid::parse_str(&device).is_ok());
    let verifier = exchange.request.body["code_verifier"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut exchanged =
        json!({"token":token,"authorized_url":format!("{platform}/dsh/authorized")});
    if token == NEXT_TOKEN {
        exchanged["user"] = json!({"id":"replacement-user","email":"n***@example.invalid","id_profile":{"name":"Replacement user","picture":null},"token":"unexpected-response-secret"});
    }
    exchange.answer(exchanged);
    assert_eq!(timeout(WAIT, callback).await.unwrap().unwrap(), 302);
    let authorized = phase(origin, attempt, "authorized").await;
    no_secrets(&authorized, &verifier);
    let entry = account_entry(origin).await;
    safe(&entry);
    assert_eq!(entry["accounts"].as_array().unwrap().len(), 1);
    assert_eq!(
        entry["platformLinks"],
        json!({"usageUrl":format!("{platform}/usage"),"topUpUrl":format!("{platform}/top_up")})
    );
    (entry["accounts"][0]["id"].clone(), device)
}

fn wire_notice(id: &str) -> Value {
    json!({"id":id,"created_at":"2026-12-11T08:00:00Z","display_until":null,"title":"Platform news","body":"A new account feature is available.",
        "actions":[{"label":"Account","style":"primary","target":{"type":"app_route","name":"account","url":"https://evil.invalid/ignored"}},{"label":"Dismiss","style":"secondary","target":{"type":"dismiss"}}],
        "data":{"revision":3},"token":"unexpected-response-secret","url":"javascript:ignored"})
}

async fn no_access(origin: &str, id: &Value) -> Vec<Value> {
    let mut values = Vec::new();
    for (method, extra) in [
        ("deepseekAccount.profile", json!({})),
        ("deepseekAccount.balance", json!({})),
        ("deepseekAccount.notifications", json!({})),
        ("deepseekAccount.notificationContent", json!({"id":NOTICE})),
        (
            "deepseekAccount.notificationEvent",
            json!({"id":NOTICE,"event":"displayed"}),
        ),
    ] {
        let value = result(api(origin, method, id, extra)).await;
        assert_eq!(
            value,
            if method.ends_with("Event") {
                json!(false)
            } else {
                Value::Null
            }
        );
        values.push(value);
    }
    values
}

#[tokio::test]
async fn platform_details_and_notifications_are_owned_independent_and_credential_scoped() {
    let profile = tempfile::tempdir().unwrap();
    assert!(fs::read_dir(profile.path()).unwrap().next().is_none());
    let frontend = tempfile::tempdir().unwrap();
    let (platform, mut calls) = api_server().await;
    let (harness, mut notices) = api_server().await;
    let (key_api, mut key_calls) = start_model_with_ids(&[FLASH]).await;
    seed(profile.path(), frontend.path(), &platform, &key_api);
    let settings = profile.path().join("settings.yaml");
    let mut config: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    config["deepseek-account"]["harnessOrigin"] = json!(harness);
    config["deepseek-account"]["requestHeaders"] =
        json!({"x-fixture-platform":DEPLOYMENT_SECRET,"x-fixture-precedence":DEPLOYMENT_SECRET});
    config["deepseek-account"]["accountRequestHeaders"] =
        json!({"x-fixture-account":DETAIL_SECRET,"x-fixture-precedence":DETAIL_SECRET});
    config["deepseek-account"]["requestTimeoutMs"] = json!(5000);
    config["deepseek-account"]["balanceTimeoutMs"] = json!(5000);
    private_document(&settings, &config.to_string());
    private_document(
        &profile.path().join(".credentials.yaml"),
        &json!({"version":1,"refs":{"UNRELATED_API_KEY":"fixture-api-key"},"records":{}})
            .to_string(),
    );
    let env = fs::read(profile.path().join(".env")).unwrap();
    let (child, origin) = web(profile.path(), frontend.path()).await;
    let signed_out = no_access(&origin, &json!("no-current-account")).await;
    assert!(calls.try_recv().is_err());
    assert!(notices.try_recv().is_err());
    let (account, device) = login(&origin, &platform, &mut calls, TOKEN).await;
    let wrong = no_access(&origin, &json!("another-account")).await;
    assert!(calls.try_recv().is_err());
    assert!(notices.try_recv().is_err());

    let balance_request = api(&origin, "deepseekAccount.balance", &account, json!({}));
    let balance_call = next_api(&mut calls, "/api/v0/users/get_user_summary").await;
    headers(&balance_call, TOKEN, "zh_CN");
    assert_eq!(balance_call.request.method, "GET");
    let profile_request = api(
        &origin,
        "deepseekAccount.profile",
        &account,
        json!({"client":client("fr-FR")}),
    );
    let profile_call = next_api(&mut calls, "/auth-api/v0/users/current").await;
    headers(&profile_call, TOKEN, "en_US");
    profile_call.answer(json!({"id":"platform-user-7","email":"p***@example.invalid","mobile":"+84 *** 123","mobile_number":"ignored-mobile","id_profile":{"name":"Fixture user","picture":"https://platform.example.invalid/avatar.png"},"token":"unexpected-response-secret"}));
    let projected_profile = result(profile_request).await;
    assert!(
        !balance_request.is_finished(),
        "profile does not wait for balance"
    );
    balance_call.answer(json!({"normal_wallets":[{"currency":"USD","balance":"0E-16"},{"currency":"CNY","balance":".125"}],"bonus_wallets":[{"currency":"USD","balance":"1e+3"}],"token":"unexpected-response-secret"}));
    let balance = result(balance_request).await;
    let bad_balance = api(&origin, "deepseekAccount.balance", &account, json!({}));
    next_api(&mut calls, "/api/v0/users/get_user_summary")
        .await
        .answer(json!({"normal_wallets":[{"currency":"USD","balance":"NaN"}],"bonus_wallets":[]}));
    let balance_failed = result(bad_balance).await;
    assert_eq!(balance_failed, json!({"status":"failed"}));
    let bad_profile = api(&origin, "deepseekAccount.profile", &account, json!({}));
    next_api(&mut calls, "/auth-api/v0/users/current")
        .await
        .answer(json!({"email":17,"token":"unexpected-response-secret"}));
    assert_eq!(result(bad_profile).await, projected_profile);

    let list = api(
        &origin,
        "deepseekAccount.notifications",
        &account,
        json!({}),
    );
    let list_call = next_api(&mut notices, "/api/v0/users/notifications/list").await;
    headers(&list_call, TOKEN, "zh_CN");
    assert_eq!(list_call.request.method, "GET");
    let mut malicious = wire_notice("unsupported-action");
    malicious["actions"] = json!([{"label":"External","style":"primary","target":{"type":"url","url":"https://evil.invalid/exfil"}}]);
    list_call.answer(json!({"next_poll_after":0.25,"notifications":[wire_notice(NOTICE),malicious,{"id":"malformed"},wire_notice("second-notice")]}));
    let notifications = result(list).await;
    assert_eq!(notifications["notifications"].as_array().unwrap().len(), 2);
    assert!(!notifications.to_string().contains("evil.invalid"));
    assert!(!notifications.to_string().contains("javascript:"));
    assert!(
        calls.try_recv().is_err(),
        "notifications use only the Harness origin"
    );
    let content_request = api(
        &origin,
        "deepseekAccount.notificationContent",
        &account,
        json!({"id":NOTICE}),
    );
    let content_call = next_api(&mut notices, "/api/v0/users/notifications/content").await;
    headers(&content_call, TOKEN, "zh_CN");
    let url = reqwest::Url::parse(&format!("{harness}{}", content_call.uri)).unwrap();
    assert_eq!(
        url.query_pairs().into_owned().collect::<Vec<_>>(),
        vec![("id".to_owned(), NOTICE.to_owned())]
    );
    content_call.answer(wire_notice(NOTICE));
    let content = result(content_request).await;
    assert_eq!(content, notifications["notifications"][0]);
    let mut events = Vec::new();
    for event in ["displayed", "cta_clicked", "dismissed"] {
        let request = api(
            &origin,
            "deepseekAccount.notificationEvent",
            &account,
            json!({"id":NOTICE,"event":event}),
        );
        let event_call = next_api(&mut notices, "/api/v0/users/notifications/events").await;
        headers(&event_call, TOKEN, "zh_CN");
        assert_eq!(event_call.request.method, "POST");
        assert_eq!(event_call.uri, "/api/v0/users/notifications/events");
        assert_eq!(
            event_call.request.body,
            json!({"notification_id":NOTICE,"type":event})
        );
        event_call.answer(json!({"acked":false}));
        let accepted = result(request).await;
        assert_eq!(accepted, true);
        events.push(accepted);
    }
    let mismatch = api(
        &origin,
        "deepseekAccount.notificationContent",
        &account,
        json!({"id":NOTICE}),
    );
    next_api(&mut notices, "/api/v0/users/notifications/content")
        .await
        .answer(wire_notice("different-id"));
    rejected(mismatch).await;
    let malformed = api(
        &origin,
        "deepseekAccount.notifications",
        &account,
        json!({}),
    );
    next_api(&mut notices, "/api/v0/users/notifications/list")
        .await
        .answer(json!({"next_poll_after":0,"notifications":[]}));
    rejected(malformed).await;

    let pending = api(&origin, "deepseekAccount.profile", &account, json!({}));
    let stale = next_api(&mut calls, "/auth-api/v0/users/current").await;
    let logout = rpc(
        &origin,
        "authorization.logout",
        "details-signout",
        json!({"key":FLOW,"accountId":account,"client":client("en-US")}),
    )
    .await;
    assert_eq!(logout["ok"], true, "{logout}");
    let revoked = next_api(&mut calls, "/auth-api/v0/users/logout").await;
    assert_eq!(revoked.request.headers["x-dsh-auth-token"], TOKEN);
    revoked.answer(json!({}));
    let stale_result = result(pending).await;
    assert!(stale_result.is_null());
    let (replacement, replacement_device) = login(&origin, &platform, &mut calls, NEXT_TOKEN).await;
    assert_eq!(replacement_device, device);
    assert_ne!(replacement, account);
    let exchanged_profile = result(api(
        &origin,
        "deepseekAccount.profile",
        &replacement,
        json!({}),
    ))
    .await;
    assert_eq!(
        exchanged_profile,
        json!({"status":"ready","value":{"id":"replacement-user","name":"Replacement user","contact":"n***@example.invalid","avatarUrl":null}})
    );
    assert!(
        calls.try_recv().is_err(),
        "exchange profile does not issue a Platform GET"
    );
    stale.raw(
        401,
        json!({"code":40003,"token":"unexpected-response-secret"}),
    );
    assert_eq!(
        account_entry(&origin).await["accounts"][0]["id"],
        replacement
    );
    no_access(&origin, &account).await;
    assert!(calls.try_recv().is_err());
    assert!(notices.try_recv().is_err());
    let expired = api(&origin, "deepseekAccount.balance", &replacement, json!({}));
    let expired_call = next_api(&mut calls, "/api/v0/users/get_user_summary").await;
    headers(&expired_call, NEXT_TOKEN, "zh_CN");
    expired_call.raw(
        200,
        json!({"code":40003,"message":"unexpected-response-secret"}),
    );
    assert!(result(expired).await.is_null());
    assert_eq!(account_entry(&origin).await["accounts"], json!([]));
    assert_eq!(no_access(&origin, &replacement).await, signed_out);
    let (final_account, final_device) = login(&origin, &platform, &mut calls, FINAL_TOKEN).await;
    assert_eq!(final_device, device);
    let unauthorized_event = api(
        &origin,
        "deepseekAccount.notificationEvent",
        &final_account,
        json!({"id":NOTICE,"event":"displayed"}),
    );
    let unauthorized_call = next_api(&mut notices, "/api/v0/users/notifications/events").await;
    headers(&unauthorized_call, FINAL_TOKEN, "zh_CN");
    unauthorized_call.raw(401, json!({"token":"unexpected-response-secret"}));
    let unauthorized_event = result(unauthorized_event).await;
    assert_eq!(unauthorized_event, false);
    assert_eq!(account_entry(&origin).await["accounts"], json!([]));
    assert_eq!(no_access(&origin, &final_account).await, signed_out);
    let documents = yaml_rust2::YamlLoader::load_from_str(
        &fs::read_to_string(profile.path().join(".credentials.yaml")).unwrap(),
    )
    .unwrap();
    assert!(documents[0]["records"][FLOW].is_badvalue());
    assert_eq!(
        documents[0]["records"]["deepseek-account-platform/device"]["payload"]["id"].as_str(),
        Some(device.as_str())
    );
    assert_eq!(
        documents[0]["refs"]["UNRELATED_API_KEY"].as_str(),
        Some("fixture-api-key")
    );
    assert_eq!(fs::read(profile.path().join(".env")).unwrap(), env);
    assert!(calls.try_recv().is_err());
    assert!(notices.try_recv().is_err());
    assert!(key_calls.try_recv().is_err());
    let actual = json!({"signedOut":signed_out,"wrongAccount":wrong,"profile":projected_profile,"balance":balance,"balanceFailure":balance_failed,
        "notifications":notifications,"content":content,"events":events,"contentMismatchRejected":true,"invalidBatchRejected":true,
        "profileIndependent":true,"profileFailureReusesSameGrant":true,"staleQuery":stale_result,"newGrantSurvivesStaleRejection":true,
        "expiredGrantRemoved":true,"harness401Event":unauthorized_event,"exchangeProfile":exchanged_profile,"deviceAndApiKeyPreserved":true,"originSeparation":true,"clientHeaders":{"locale":"zh_CN","version":"9.8.7","timezoneOffsetSeconds":-18000,"platform":"web"}});
    let expected: Value = serde_json::from_str(include_str!(
        "../snapshots/native-deepseek-account-details.json"
    ))
    .unwrap();
    assert_eq!(
        actual, expected,
        "Actual Platform details transcript: {actual:#}"
    );
    stop(child).await;
}
