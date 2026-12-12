//! Exercise opt-in browser and API authentication through the native standalone Web CLI.

use super::*;
use futures_util::SinkExt;
use tokio_tungstenite::tungstenite::{Error as SocketError, Message};

struct Running {
    child: Child,
    origin: String,
    login_url: String,
}

fn command(profile: &Path, web: &Path, endpoint: &str) -> Command {
    fixture_title_composition(profile);
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-host-rust"));
    command
        .args([
            "web",
            "--authenticate",
            "--no-open",
            "--port",
            "0",
            "--trusted-host",
            "localhost",
            "--frontend-dist",
        ])
        .arg(web)
        .env("HYDRA_HOME", profile)
        .env("HYDRA_AGENTS_HOME", profile.join("empty-agents"))
        .env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1")
        .env("HYDRA_RUST_CHAT_ENDPOINT", endpoint)
        .env("HYDRA_RUST_CHAT_MODEL", MODEL_ID)
        .env("HYDRA_TELEMETRY_DISABLED", "1")
        .env("PATH", profile.join("empty-path"))
        .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
        .env_remove("HYDRA_FRONTEND_DIST")
        .env_remove("HYDRA_RUST_CHAT_API_KEY")
        .env_remove("HYDRA_PERMISSION_MODE")
        .env_remove("HYDRA_PRIMARY_RUNTIME")
        .env_remove("HYDRA_PRIMARY_RUNTIME_INSTALL")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command
}

impl Running {
    async fn start(profile: &Path, web: &Path, endpoint: &str) -> Self {
        let mut child = command(profile, web, endpoint).spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let readiness = timeout(WAIT, lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("authenticated Web readiness");
        let login_url = readiness
            .strip_prefix("hydra web: ")
            .expect("Web readiness prefix")
            .to_owned();
        let parsed = reqwest::Url::parse(&login_url).expect("private startup URL parses");
        assert_eq!(parsed.scheme(), "http");
        assert_eq!(parsed.host_str(), Some("127.0.0.1"));
        assert!(parsed
            .query_pairs()
            .any(|(key, value)| key == "token" && !value.is_empty()));
        Self {
            child,
            origin: parsed.origin().ascii_serialization(),
            login_url,
        }
    }

    async fn stop(mut self) {
        self.child.start_kill().unwrap();
        timeout(WAIT, self.child.wait()).await.unwrap().unwrap();
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WAIT)
        .build()
        .unwrap()
}

fn cookie(response: &reqwest::Response) -> String {
    let values: Vec<_> = response.headers().get_all("set-cookie").iter().collect();
    assert_eq!(values.len(), 1, "one host credential is minted");
    let header = values[0].to_str().expect("credential header is valid text");
    let lower = header.to_ascii_lowercase();
    assert!(lower.contains("httponly"));
    assert!(lower.contains("samesite=strict"));
    assert!(lower.contains("max-age=2592000"));
    assert!(!lower.contains("domain="));
    header.split(';').next().unwrap().to_owned()
}

async fn authenticated_rpc(origin: &str, credential: &str, method: &str, payload: Value) -> Value {
    let rpc_id = uuid::Uuid::new_v4().to_string();
    let response = client()
        .post(format!("{origin}/api/{method}"))
        .header("Origin", origin)
        .header("Cookie", credential)
        .json(&json!({"type":"client-request","method":method,"rpcId":rpc_id,"payload":payload}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "authenticated {method} transport");
    let envelope: Value = response.json().await.unwrap();
    assert_eq!(envelope["rpcId"], rpc_id);
    assert_eq!(
        envelope["result"]["ok"], true,
        "authenticated {method} result"
    );
    envelope["result"]["value"].clone()
}

async fn socket(
    origin: &str,
    endpoint: &str,
    credential: Option<&str>,
    browser_origin: bool,
) -> Result<WebSocketStream<TcpStream>, SocketError> {
    let authority = origin.strip_prefix("http://").unwrap();
    let mut request = format!("ws://{authority}{endpoint}").into_client_request()?;
    if browser_origin {
        request
            .headers_mut()
            .insert("origin", origin.parse().unwrap());
    }
    if let Some(credential) = credential {
        request
            .headers_mut()
            .insert("cookie", credential.parse().unwrap());
    }
    let stream = TcpStream::connect(authority).await.unwrap();
    timeout(WAIT, client_async(request, stream))
        .await
        .unwrap()
        .map(|(socket, _)| socket)
}

fn refused(result: Result<WebSocketStream<TcpStream>, SocketError>, status: u16) {
    match result {
        Err(SocketError::Http(response)) => assert_eq!(response.status().as_u16(), status),
        _ => panic!("socket admission did not refuse the request"),
    }
}

async fn socket_closed(socket: &mut WebSocketStream<TcpStream>) {
    timeout(WAIT, async {
        loop {
            match socket.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            }
        }
    })
    .await
    .unwrap();
}

fn snapshot(section: &str, actual: Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-web-auth.json")).unwrap();
    assert_eq!(actual, expected[section], "{section}: {actual:#}");
}

#[tokio::test]
async fn web_auth_browser_cookie_is_authority_bound_renews_and_logout_closes_owned_transports() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Authenticated Web</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start(profile.path(), web.path(), &endpoint).await;
    let origin = &running.origin;
    assert_eq!(client().get(origin).send().await.unwrap().status(), 401);
    assert_eq!(
        client()
            .get(format!("{origin}/plugins/events"))
            .header("Origin", origin)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(client().post(format!("{origin}/api/host.describe")).header("Origin", origin)
        .json(&json!({"type":"client-request","method":"host.describe","rpcId":"anonymous","payload":{}})).send().await.unwrap().status(), 401);
    refused(socket(origin, "/api/events.host", None, true).await, 401);
    let mut index_login = reqwest::Url::parse(&running.login_url).unwrap();
    index_login.set_path("/index.html");
    let rejected_index = client()
        .get(index_login)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private index login transport failed"));
    assert_eq!(rejected_index.status(), 401);
    assert!(rejected_index
        .headers()
        .get_all("set-cookie")
        .iter()
        .next()
        .is_none());
    let admitted = client()
        .get(&running.login_url)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private login transport failed"));
    assert_eq!(admitted.status(), 303);
    assert!(admitted.headers()["location"] == "./");
    let original = cookie(&admitted);
    assert_eq!(
        client()
            .get(origin)
            .header("Cookie", &original)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let renewed = client()
        .get(&running.login_url)
        .header("Cookie", &original)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private renewal transport failed"));
    assert_eq!(renewed.status(), 303);
    let current = cookie(&renewed);
    for credential in [&original, &current] {
        assert_eq!(
            client()
                .get(origin)
                .header("Cookie", credential)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert!(
            authenticated_rpc(origin, credential, "host.describe", json!({})).await["version"]
                .is_string()
        );
    }
    let alias = format!(
        "localhost:{}",
        reqwest::Url::parse(origin).unwrap().port().unwrap()
    );
    assert_eq!(
        client()
            .get(origin)
            .header("Host", alias)
            .header("Cookie", &current)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client()
            .get(origin)
            .header("Cookie", &current)
            .header("Cookie", &current)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let session = authenticated_rpc(
        origin,
        &current,
        "session.create",
        json!({"cwd":web.path()}),
    )
    .await["sessionId"]
        .clone();
    let history = authenticated_rpc(
        origin,
        &current,
        "session.history",
        json!({"sessionId":session,"limit":64}),
    )
    .await;
    assert!(history["events"].is_array());
    let mut browser_socket = socket(origin, "/api/events.host", Some(&current), true)
        .await
        .unwrap();
    let mut account_stream = client()
        .post(format!("{origin}/api/connectorAccounts/watch"))
        .header("Origin", origin)
        .header("Cookie", &current)
        .send()
        .await
        .unwrap();
    assert_eq!(account_stream.status(), 200);
    assert!(!account_stream.chunk().await.unwrap().unwrap().is_empty());
    for offered_origin in [None, Some("https://foreign.invalid")] {
        let mut request = client()
            .post(format!("{origin}/api/authentication/logout"))
            .header("Cookie", &current);
        if let Some(offered_origin) = offered_origin {
            request = request.header("Origin", offered_origin);
        }
        assert_eq!(request.send().await.unwrap().status(), 403);
    }
    assert_eq!(
        client()
            .post(format!("{origin}/api/authentication/logout"))
            .header("Origin", origin)
            .header("Cookie", &current)
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    socket_closed(&mut browser_socket).await;
    timeout(WAIT, async {
        while let Ok(Some(_)) = account_stream.chunk().await {}
    })
    .await
    .unwrap();
    for credential in [&original, &current] {
        assert_eq!(
            client()
                .get(origin)
                .header("Cookie", credential)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    assert!(calls.try_recv().is_err());
    snapshot(
        "browser",
        json!({"anonymousRoot":401,"anonymousApi":401,"anonymousSocket":401,
        "anonymousPluginEvents":401,"indexTokenCannotMintCookie":true,"loginRedirect":303,"cleanLocation":"./","httpOnly":true,"sameSite":"Strict","hostOnly":true,
        "maxAgeSeconds":2592000,"originalAndRenewedCookiesWork":true,"trustedAliasCannotReuseCredential":true,
        "duplicateCookieRejected":true,"sessionHistoryReadable":true,"foreignLogout":403,"missingOriginLogout":403,
        "logout":204,"browserSocketClosed":true,"httpStreamClosed":true,"renewalSharesRevocation":true}),
    );
    drop(browser_socket);
    drop(account_stream);
    running.stop().await;
}

#[tokio::test]
async fn web_auth_api_cookie_owns_one_mux_and_is_revoked_when_the_socket_closes() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Authenticated API</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start(profile.path(), web.path(), &endpoint).await;
    let origin = &running.origin;
    let login = reqwest::Url::parse(&running.login_url).unwrap();
    let token = login
        .query_pairs()
        .find_map(|(key, value)| (key == "token").then(|| value.into_owned()))
        .unwrap();
    let mut connect = reqwest::Url::parse(&format!("{origin}/connect")).unwrap();
    connect
        .query_pairs_mut()
        .append_pair("token", &token)
        .append_pair("interactions", "none");
    let admitted = client()
        .get(connect)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private API connection transport failed"));
    assert_eq!(admitted.status(), 302);
    assert!(admitted.headers()["location"] == "./api/remote.mux");
    let credential = cookie(&admitted);
    assert_eq!(
        client()
            .get(origin)
            .header("Cookie", &credential)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let mut mux = socket(origin, "/api/remote.mux", Some(&credential), false)
        .await
        .unwrap();
    refused(
        socket(origin, "/api/remote.mux", Some(&credential), false).await,
        409,
    );
    assert!(
        authenticated_rpc(origin, &credential, "host.describe", json!({})).await["version"]
            .is_string()
    );
    let session = authenticated_rpc(
        origin,
        &credential,
        "session.create",
        json!({"cwd":web.path()}),
    )
    .await["sessionId"]
        .clone();
    assert!(authenticated_rpc(
        origin,
        &credential,
        "session.history",
        json!({"sessionId":session,"limit":64})
    )
    .await["events"]
        .is_array());
    let mut owner_access = Value::Null;
    for pass in 0..2 {
        if pass > 0 {
            mux.send(Message::Text(
                json!({"type":"cancel","streamId":"access"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        }
        mux.send(Message::Text(
            json!({"type":"open","streamId":"access","endpoint":"remoteAccess/follow","payload":{"args":{}}})
                .to_string().into(),
        ))
        .await
        .unwrap();
        let message = timeout(WAIT, mux.next()).await.unwrap().unwrap().unwrap();
        let frame: Value = serde_json::from_str(&message.into_text().unwrap()).unwrap();
        assert_eq!(
            frame,
            json!({"type":"item","streamId":"access","value":{"type":"baseline","owner":true}})
        );
        owner_access = frame["value"].clone();
    }
    mux.send(Message::Text(json!({"type":"open","streamId":"accounts","endpoint":"connectorAccounts/watch","payload":{"args":{}}}).to_string().into())).await.unwrap();
    let accounts = timeout(WAIT, async {
        loop {
            let message = mux.next().await.unwrap().unwrap();
            if let Message::Text(text) = message {
                let value: Value = serde_json::from_str(&text).unwrap();
                if value["streamId"] == "accounts" {
                    break value;
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(accounts["type"], "item");
    assert_eq!(accounts["value"], json!({"accounts":[]}));
    mux.send(Message::Text(
        json!({"type":"open","streamId":"events","endpoint":"$events","payload":{"args":{}}})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let forbidden = timeout(WAIT, async {
        loop {
            let message = mux.next().await.unwrap().unwrap();
            if let Message::Text(text) = message {
                let value: Value = serde_json::from_str(&text).unwrap();
                if value["streamId"] == "events" {
                    break value;
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(forbidden["type"], "error");
    assert_eq!(forbidden["error"]["code"], "gateway/interactions-forbidden");
    mux.send(Message::Text(
        json!({"type":"cancel","streamId":"accounts"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    mux.send(Message::Text(
        json!({"type":"open","streamId":"accounts","endpoint":"connectorAccounts/watch","payload":{"args":{}}}).to_string().into(),
    )).await.unwrap();
    let reopened = timeout(WAIT, async {
        loop {
            let message = mux.next().await.unwrap().unwrap();
            if let Message::Text(text) = message {
                let value: Value = serde_json::from_str(&text).unwrap();
                if value["streamId"] == "accounts" {
                    break value;
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(reopened["type"], "item");
    assert_eq!(reopened["value"], json!({"accounts":[]}));
    mux.close(None).await.unwrap();
    drop(mux);
    timeout(WAIT, async {
        loop {
            let response = client().post(format!("{origin}/api/host.describe")).header("Origin", origin)
                .header("Cookie", &credential).json(&json!({"type":"client-request","method":"host.describe","rpcId":uuid::Uuid::new_v4(),"payload":{}})).send().await.unwrap();
            if response.status() == 401 { break; }
            assert_eq!(response.status(), 200);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    refused(
        socket(origin, "/api/remote.mux", Some(&credential), false).await,
        401,
    );
    assert!(calls.try_recv().is_err());
    snapshot(
        "api",
        json!({"connectRedirect":302,"cleanLocation":"./api/remote.mux","browserRoot":401,
        "originlessMux":true,"duplicateMux":409,"authenticatedUnaryAndHistory":true,
        "accountStream":{"type":"item","accounts":[]},"ownerAccessBaseline":owner_access,"interactionStreamError":"gateway/interactions-forbidden",
        "cancelSupported":true,"cancelAllowsStreamIdReuse":true,"httpAfterSocketClose":401,"socketAfterClose":401}),
    );
    running.stop().await;
}

#[tokio::test]
async fn web_auth_cli_rejects_non_loopback_binding_before_publishing_credentials() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Loopback authentication</title>",
    )
    .unwrap();
    let output = timeout(
        WAIT,
        command(
            profile.path(),
            web.path(),
            "http://127.0.0.1:1/v1/chat/completions",
        )
        .args(["--host", "192.0.2.1"])
        .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("loopback"));
    snapshot(
        "cli",
        json!({"authenticationOptIn":true,"nonLoopbackBindingRejected":true,"credentialsPublished":false}),
    );
}
