//! Verify trusted HTTPS and WSS through the native TLS Web CLI using ephemeral certificates.

use super::*;
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use futures_util::SinkExt;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use ring::rand::SecureRandom;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use time::{Duration as CertificateDuration, OffsetDateTime};
use tokio_tungstenite::{
    client_async_tls_with_config, tungstenite::Message, Connector, MaybeTlsStream,
};

#[path = "host-web-remote-access.rs"]
mod remote_access;

struct Certificates {
    certificate: PathBuf,
    key: PathBuf,
    root: String,
}

impl Certificates {
    fn generate(directory: &Path) -> Self {
        Self::generate_at(directory, OffsetDateTime::now_utc())
    }

    fn generate_at(directory: &Path, issued_at: OffsetDateTime) -> Self {
        // macOS native TLS also bounds a fixture-signed server certificate's lifetime.
        let not_before = issued_at - CertificateDuration::minutes(5);
        let not_after = issued_at + CertificateDuration::days(1);
        let root_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let mut root_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        root_params
            .distinguished_name
            .push(DnType::CommonName, "Hydra ephemeral fixture CA");
        root_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        root_params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        root_params.not_before = not_before;
        root_params.not_after = not_after;
        let root = root_params.self_signed(&root_key).unwrap().pem();
        let issuer = Issuer::new(root_params, root_key);
        let leaf_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let mut leaf_params =
            CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()]).unwrap();
        leaf_params
            .distinguished_name
            .push(DnType::CommonName, "localhost");
        leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        leaf_params.not_before = not_before;
        leaf_params.not_after = not_after;
        let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();
        let certificate = directory.join("ephemeral-localhost-chain.pem");
        let key = directory.join("ephemeral-localhost-key.pem");
        private_document(&certificate, &format!("{}{root}", leaf.pem()));
        private_document(&key, &leaf_key.serialize_pem());
        Self {
            certificate,
            key,
            root,
        }
    }
}

fn command(profile: &Path, web: &Path, endpoint: &str) -> Command {
    command_on_port(profile, web, endpoint, 0)
}

fn command_on_port(profile: &Path, web: &Path, endpoint: &str, port: u16) -> Command {
    fixture_title_composition(profile);
    let mut command = Command::new(env!("CARGO_BIN_EXE_hydra-harness"));
    command
        .args(["web", "--no-open", "--port"])
        .arg(port.to_string())
        .args(["--public-host", "localhost", "--frontend-dist"])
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

struct Running {
    child: Child,
    origin: String,
    login_url: String,
    address: SocketAddr,
}

impl Running {
    async fn start(
        profile: &Path,
        web: &Path,
        endpoint: &str,
        certificates: &Certificates,
    ) -> Self {
        Self::start_with_invite_lifetime(profile, web, endpoint, certificates, None).await
    }

    async fn start_with_invite_lifetime(
        profile: &Path,
        web: &Path,
        endpoint: &str,
        certificates: &Certificates,
        lifetime_ms: Option<u64>,
    ) -> Self {
        let mut launch = command(profile, web, endpoint);
        launch
            .arg("--tls-cert")
            .arg(&certificates.certificate)
            .arg("--tls-key")
            .arg(&certificates.key);
        if let Some(lifetime_ms) = lifetime_ms {
            launch
                .arg("--invite-lifetime-ms")
                .arg(lifetime_ms.to_string());
        }
        Self::launch(launch).await
    }

    async fn start_with_pairing(
        profile: &Path,
        web: &Path,
        endpoint: &str,
        certificates: &Certificates,
        lifetime_ms: u64,
        creation_interval_ms: u64,
    ) -> Self {
        let mut launch = command(profile, web, endpoint);
        launch
            .arg("--tls-cert")
            .arg(&certificates.certificate)
            .arg("--tls-key")
            .arg(&certificates.key)
            .arg("--pairing-lifetime-ms")
            .arg(lifetime_ms.to_string())
            .arg("--pairing-creation-interval-ms")
            .arg(creation_interval_ms.to_string())
            .args(["--pairing-poll-interval-ms", "100"]);
        Self::launch(launch).await
    }

    async fn start_on_port(
        profile: &Path,
        web: &Path,
        endpoint: &str,
        certificates: &Certificates,
        port: u16,
    ) -> Self {
        let mut launch = command_on_port(profile, web, endpoint, port);
        launch
            .arg("--tls-cert")
            .arg(&certificates.certificate)
            .arg("--tls-key")
            .arg(&certificates.key);
        Self::launch(launch).await
    }

    async fn launch(mut launch: Command) -> Self {
        let mut child = launch.spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready = timeout(WAIT, lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("TLS Web readiness");
        let login_url = ready
            .strip_prefix("hydra web: ")
            .expect("TLS readiness prefix")
            .to_owned();
        let parsed = reqwest::Url::parse(&login_url).unwrap();
        assert_eq!(parsed.scheme(), "https");
        assert_eq!(parsed.host_str(), Some("localhost"));
        assert!(parsed
            .query_pairs()
            .any(|(key, value)| key == "token" && !value.is_empty()));
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), parsed.port().unwrap());
        Self {
            child,
            origin: parsed.origin().ascii_serialization(),
            login_url,
            address,
        }
    }

    async fn stop(mut self) {
        self.child.start_kill().unwrap();
        timeout(WAIT, self.child.wait()).await.unwrap().unwrap();
    }
}

fn client(certificates: &Certificates, address: SocketAddr) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WAIT)
        .add_root_certificate(reqwest::Certificate::from_pem(certificates.root.as_bytes()).unwrap())
        .resolve("localhost", address)
        .build()
        .unwrap()
}

fn secure_cookie(response: &reqwest::Response) -> String {
    let fields: Vec<_> = response.headers().get_all("set-cookie").iter().collect();
    assert_eq!(fields.len(), 1);
    let header = fields[0].to_str().unwrap();
    let lower = header.to_ascii_lowercase();
    assert!(lower.split(';').any(|field| field.trim() == "secure"));
    assert!(lower.split(';').any(|field| field.trim() == "httponly"));
    assert!(lower.contains("samesite=strict"));
    assert!(!lower.contains("domain="));
    header.split(';').next().unwrap().to_owned()
}

async fn rpc(
    client: &reqwest::Client,
    origin: &str,
    cookie: &str,
    method: &str,
    payload: Value,
) -> Value {
    let rpc_id = uuid::Uuid::new_v4().to_string();
    let response = client
        .post(format!("{origin}/api/{method}"))
        .header("Origin", origin)
        .header("Cookie", cookie)
        .json(&json!({"type":"client-request","method":method,"rpcId":rpc_id,"payload":payload}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let envelope: Value = response.json().await.unwrap();
    assert_eq!(envelope["rpcId"], rpc_id);
    assert_eq!(envelope["result"]["ok"], true);
    envelope["result"]["value"].clone()
}

type SecureSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn socket(
    running: &Running,
    certificates: &Certificates,
    endpoint: &str,
    cookie: &str,
    with_origin: bool,
) -> SecureSocket {
    let authority = running.origin.strip_prefix("https://").unwrap();
    let mut request = format!("wss://{authority}{endpoint}")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("cookie", cookie.parse().unwrap());
    if with_origin {
        request
            .headers_mut()
            .insert("origin", running.origin.parse().unwrap());
    }
    let mut tls = native_tls::TlsConnector::builder();
    tls.add_root_certificate(
        native_tls::Certificate::from_pem(certificates.root.as_bytes()).unwrap(),
    );
    let connector = Connector::NativeTls(tls.build().unwrap());
    let transport = TcpStream::connect(running.address).await.unwrap();
    timeout(
        WAIT,
        client_async_tls_with_config(request, transport, None, Some(connector)),
    )
    .await
    .unwrap()
    .unwrap()
    .0
}

async fn closed(socket: &mut SecureSocket) {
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
        serde_json::from_str(include_str!("../snapshots/native-web-tls.json")).unwrap();
    assert_eq!(actual, expected[section], "{section}: {actual:#}");
}

#[tokio::test]
async fn web_tls_fixture_trusts_current_certificates_and_rejects_expired_certificates() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    fs::write(
        web.path().join("index.html"),
        "<title>Certificate validity</title>",
    )
    .unwrap();
    let (endpoint, _calls) = start_model().await;
    let now = OffsetDateTime::now_utc();
    for (issued_at, valid) in [(now, true), (now - CertificateDuration::days(2), false)] {
        let certificates = Certificates::generate_at(keys.path(), issued_at);
        let running = Running::start(profile.path(), web.path(), &endpoint, &certificates).await;
        let response = client(&certificates, running.address)
            .get(&running.origin)
            .send()
            .await;
        if valid {
            assert_eq!(response.unwrap().status(), 401);
        } else {
            let error = response.expect_err("expired fixture certificate must fail TLS validation");
            assert!(error.is_connect(), "{}", error.without_url());
        }
        running.stop().await;
    }
}

#[tokio::test]
async fn web_tls_validates_certificates_and_serves_owner_rpc_and_remote_mux_over_https_and_wss() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Trusted native HTTPS</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start(profile.path(), web.path(), &endpoint, &certificates).await;
    let client = client(&certificates, running.address);
    let origin = &running.origin;
    assert_eq!(client.get(origin).send().await.unwrap().status(), 401);
    let untrusted = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .resolve("localhost", running.address)
        .build()
        .unwrap();
    assert!(untrusted.get(origin).send().await.is_err());
    let wrong_hostname = reqwest::Client::builder()
        .no_proxy()
        .timeout(WAIT)
        .add_root_certificate(reqwest::Certificate::from_pem(certificates.root.as_bytes()).unwrap())
        .resolve("wrong.invalid", running.address)
        .build()
        .unwrap();
    assert!(wrong_hostname
        .get(format!("https://wrong.invalid:{}/", running.address.port()))
        .send()
        .await
        .is_err());
    let admitted = client
        .get(&running.login_url)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private TLS login transport failed"));
    assert_eq!(admitted.status(), 303);
    assert!(admitted.headers()["location"] == "./");
    let browser_cookie = secure_cookie(&admitted);
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &browser_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert!(
        rpc(&client, origin, &browser_cookie, "host.describe", json!({})).await["version"]
            .is_string()
    );
    let session = rpc(
        &client,
        origin,
        &browser_cookie,
        "session.create",
        json!({"cwd":web.path()}),
    )
    .await["sessionId"]
        .clone();
    assert!(rpc(
        &client,
        origin,
        &browser_cookie,
        "session.history",
        json!({"sessionId":session,"limit":64})
    )
    .await["events"]
        .is_array());
    let http_origin = origin.replacen("https:", "http:", 1);
    assert_eq!(client.post(format!("{origin}/api/host.describe")).header("Origin", &http_origin).header("Cookie", &browser_cookie)
        .json(&json!({"type":"client-request","method":"host.describe","rpcId":uuid::Uuid::new_v4(),"payload":{}})).send().await.unwrap().status(), 403);
    let mut browser_socket = socket(
        &running,
        &certificates,
        "/api/events.host",
        &browser_cookie,
        true,
    )
    .await;

    let startup = reqwest::Url::parse(&running.login_url).unwrap();
    let token = startup
        .query_pairs()
        .find_map(|(key, value)| (key == "token").then(|| value.into_owned()))
        .unwrap();
    let mut connect = reqwest::Url::parse(&format!("{origin}/connect")).unwrap();
    connect
        .query_pairs_mut()
        .append_pair("token", &token)
        .append_pair("interactions", "none");
    let admitted = client
        .get(connect)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private TLS API admission failed"));
    assert_eq!(admitted.status(), 302);
    assert!(admitted.headers()["location"] == "./api/remote.mux");
    let api_cookie = secure_cookie(&admitted);
    let mut api_socket = socket(
        &running,
        &certificates,
        "/api/remote.mux",
        &api_cookie,
        false,
    )
    .await;
    assert!(
        rpc(&client, origin, &api_cookie, "host.describe", json!({})).await["version"].is_string()
    );
    api_socket.send(Message::Text(json!({"type":"open","streamId":"tls-accounts","endpoint":"connectorAccounts/watch","payload":{"args":{}}}).to_string().into())).await.unwrap();
    let item = timeout(WAIT, async {
        loop {
            if let Message::Text(text) = api_socket.next().await.unwrap().unwrap() {
                let frame: Value = serde_json::from_str(&text).unwrap();
                if frame["streamId"] == "tls-accounts" {
                    break frame;
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(item["type"], "item");
    assert_eq!(item["value"], json!({"accounts":[]}));
    api_socket.close(None).await.unwrap();
    drop(api_socket);
    timeout(WAIT, async { loop {
        let response = client.post(format!("{origin}/api/host.describe")).header("Origin", origin).header("Cookie", &api_cookie)
            .json(&json!({"type":"client-request","method":"host.describe","rpcId":uuid::Uuid::new_v4(),"payload":{}})).send().await.unwrap();
        if response.status() == 401 { break; }
        assert_eq!(response.status(), 200);
        tokio::time::sleep(Duration::from_millis(10)).await;
    } }).await.unwrap();
    assert_eq!(
        client
            .post(format!("{origin}/api/authentication/logout"))
            .header("Origin", &http_origin)
            .header("Cookie", &browser_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .post(format!("{origin}/api/authentication/logout"))
            .header("Origin", origin)
            .header("Cookie", &browser_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    closed(&mut browser_socket).await;
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &browser_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert!(calls.try_recv().is_err());
    snapshot(
        "transport",
        json!({"scheme":"https","publicHost":"localhost","anonymousRoot":401,
        "fixtureCaTrusted":true,"untrustedCaRejected":true,"wrongHostnameRejected":true,
        "browserLogin":303,"browserCookieSecure":true,"browserCookieHttpOnly":true,"browserCookieSameSite":"Strict",
        "sameOriginRpcAndHistory":true,"crossSchemeRpc":403,"apiConnect":302,"apiCookieSecure":true,
        "wssAccountStream":{"type":"item","accounts":[]},"apiAfterWssClose":401,
        "crossSchemeLogout":403,"logout":204,"browserWssClosed":true,"browserAfterLogout":401}),
    );
    drop(browser_socket);
    running.stop().await;
}

#[tokio::test]
async fn web_tls_rejects_partial_certificate_configuration_before_publishing_a_secret() {
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Incomplete TLS configuration</title>",
    )
    .unwrap();
    for (flag, file) in [
        ("--tls-cert", &certificates.certificate),
        ("--tls-key", &certificates.key),
    ] {
        let profile = tempfile::tempdir().unwrap();
        let output = timeout(
            WAIT,
            command(
                profile.path(),
                web.path(),
                "http://127.0.0.1:1/v1/chat/completions",
            )
            .arg(flag)
            .arg(file)
            .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("tls"));
        assert!(!error.contains("BEGIN PRIVATE KEY"));
        assert!(!error.contains("BEGIN CERTIFICATE"));
    }
    snapshot(
        "configuration",
        json!({"certificateWithoutKey":"rejected","keyWithoutCertificate":"rejected","secretPublished":false,
        "certificatesGeneratedAtRuntime":true,"externalCertificateToolsRequired":false}),
    );
}

struct Invitation {
    id: String,
    page: reqwest::Url,
    token: String,
    lifetime_ms: u64,
}

async fn invitation(client: &reqwest::Client, origin: &str, owner: &str) -> Invitation {
    let response = client
        .post(format!("{origin}/api/remoteConnection/createLogin"))
        .header("Origin", origin)
        .header("Cookie", owner)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let value: Value = response.json().await.unwrap();
    let id = value["id"].as_str().unwrap().to_owned();
    assert!(!id.is_empty());
    let mut page = reqwest::Url::parse(value["url"].as_str().unwrap()).unwrap();
    assert_eq!(page.origin().ascii_serialization(), origin);
    assert_eq!(page.path(), "/");
    assert!(page.query() == Some("login=qr"));
    let token = page.fragment().unwrap().to_owned();
    assert!(
        token.len() == 43
            && token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    );
    page.set_fragment(None);
    let png = STANDARD.decode(value["qrPng"].as_str().unwrap()).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let lifetime_ms = value["lifetimeMs"].as_u64().unwrap();
    assert!(lifetime_ms >= 100);
    Invitation {
        id,
        page,
        token,
        lifetime_ms,
    }
}

async fn invitation_state(
    client: &reqwest::Client,
    origin: &str,
    owner: &str,
    invitation: &Invitation,
) -> String {
    let mut url =
        reqwest::Url::parse(&format!("{origin}/api/remoteConnection/loginState")).unwrap();
    url.query_pairs_mut().append_pair("id", &invitation.id);
    let response = client
        .get(url)
        .header("Cookie", owner)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let value: Value = response.json().await.unwrap();
    assert_eq!(value.as_object().unwrap().len(), 1);
    value["state"].as_str().unwrap().to_owned()
}

async fn cancel_invitation(
    client: &reqwest::Client,
    origin: &str,
    owner: &str,
    invitation: &Invitation,
) {
    let mut url =
        reqwest::Url::parse(&format!("{origin}/api/remoteConnection/cancelLogin")).unwrap();
    url.query_pairs_mut().append_pair("id", &invitation.id);
    let response = client
        .post(url)
        .header("Origin", origin)
        .header("Cookie", owner)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
}

async fn redeem_invitation(
    client: &reqwest::Client,
    origin: &str,
    invitation: &Invitation,
) -> reqwest::Response {
    client
        .post(invitation.page.clone())
        .header("Origin", origin)
        .header("Content-Type", "text/plain")
        .body(invitation.token.clone())
        .send()
        .await
        .unwrap()
}

async fn owner_cookie(client: &reqwest::Client, running: &Running) -> String {
    let admitted = client
        .get(&running.login_url)
        .send()
        .await
        .unwrap_or_else(|error| panic!("private owner login failed: {:?}", error.without_url()));
    assert_eq!(admitted.status(), 303);
    secure_cookie(&admitted)
}

/// Check the exact inline blocks the browser receives, including HTML newline normalization.
async fn remote_document(response: reqwest::Response) -> String {
    let policy = response.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_owned();
    let html = response.text().await.unwrap().replace("\r\n", "\n");
    for kind in ["style", "script"] {
        let (_, tail) = html.split_once(&format!("<{kind}>")).unwrap();
        let (source, _) = tail.split_once(&format!("</{kind}>")).unwrap();
        let hash = ring::digest::digest(&ring::digest::SHA256, source.as_bytes());
        let required = format!("{kind}-src 'sha256-{}'", STANDARD.encode(hash));
        assert!(
            policy.split(';').any(|rule| rule.trim() == required),
            "remote page needs {required}"
        );
    }
    html
}

fn invite_snapshot(section: &str, actual: Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-remote-invite.json")).unwrap();
    assert_eq!(actual, expected[section], "{section}: {actual:#}");
}

#[tokio::test]
async fn remote_invites_are_fragment_only_single_use_and_issue_independent_tls_browser_credentials()
{
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Native remote invitation</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start(profile.path(), web.path(), &endpoint, &certificates).await;
    let client = client(&certificates, running.address);
    let origin = &running.origin;
    assert_eq!(
        client
            .get(format!("{origin}/remote-access"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let owner = owner_cookie(&client, &running).await;
    let manager = client
        .get(format!("{origin}/remote-access"))
        .header("Cookie", &owner)
        .send()
        .await
        .unwrap();
    assert_eq!(manager.status(), 200);
    assert!(remote_document(manager)
        .await
        .contains(r#"<body data-session-sharing="disabled">"#));
    let first = invitation(&client, origin, &owner).await;
    assert_eq!(first.lifetime_ms, 120000);
    assert_eq!(
        invitation_state(&client, origin, &owner, &first).await,
        "pending"
    );
    let second = invitation(&client, origin, &owner).await;
    assert_eq!(
        invitation_state(&client, origin, &owner, &first).await,
        "replaced"
    );
    assert_eq!(
        redeem_invitation(&client, origin, &first).await.status(),
        410
    );
    cancel_invitation(&client, origin, &owner, &first).await;
    assert_eq!(
        invitation_state(&client, origin, &owner, &second).await,
        "pending"
    );
    cancel_invitation(&client, origin, &owner, &second).await;
    assert_eq!(
        invitation_state(&client, origin, &owner, &second).await,
        "cancelled"
    );
    assert_eq!(
        redeem_invitation(&client, origin, &second).await.status(),
        410
    );

    let accepted = invitation(&client, origin, &owner).await;
    let scanned = client.get(accepted.page.clone()).send().await.unwrap();
    assert_eq!(scanned.status(), 200);
    assert!(scanned
        .headers()
        .get_all("set-cookie")
        .iter()
        .next()
        .is_none());
    let page = remote_document(scanned).await;
    assert!(!page.contains(&accepted.token));
    assert_eq!(
        invitation_state(&client, origin, &owner, &accepted).await,
        "pending"
    );
    let foreign = client
        .post(accepted.page.clone())
        .header("Origin", "https://foreign.invalid")
        .header("Content-Type", "text/plain")
        .body(accepted.token.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
    assert!(foreign
        .headers()
        .get_all("set-cookie")
        .iter()
        .next()
        .is_none());
    let mut mixed_url = accepted.page.clone();
    mixed_url
        .query_pairs_mut()
        .append_pair("token", &accepted.token);
    let mixed = client
        .post(mixed_url)
        .header("Origin", origin)
        .header("Content-Type", "text/plain")
        .body(accepted.token.clone())
        .send()
        .await
        .unwrap_or_else(|_| panic!("private mixed query transport failed"));
    assert_eq!(mixed.status(), 400);
    assert!(mixed
        .headers()
        .get_all("set-cookie")
        .iter()
        .next()
        .is_none());
    assert_eq!(
        invitation_state(&client, origin, &owner, &accepted).await,
        "pending"
    );
    let admitted = redeem_invitation(&client, origin, &accepted).await;
    assert_eq!(admitted.status(), 204);
    let guest = secure_cookie(&admitted);
    assert!(guest != owner);
    assert_eq!(
        invitation_state(&client, origin, &owner, &accepted).await,
        "used"
    );
    let replay = redeem_invitation(&client, origin, &accepted).await;
    assert_eq!(replay.status(), 410);
    assert!(replay
        .headers()
        .get_all("set-cookie")
        .iter()
        .next()
        .is_none());
    let session = rpc(
        &client,
        origin,
        &owner,
        "session.create",
        json!({"cwd":web.path()}),
    )
    .await["sessionId"]
        .clone();
    assert!(rpc(&client, origin, &guest, "host.describe", json!({})).await["version"].is_string());
    assert!(rpc(
        &client,
        origin,
        &guest,
        "session.history",
        json!({"sessionId":session,"limit":64})
    )
    .await["events"]
        .is_array());
    assert_eq!(
        client
            .post(format!("{origin}/api/authentication/logout"))
            .header("Origin", origin)
            .header("Cookie", &guest)
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &guest)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &owner)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert!(calls.try_recv().is_err());
    invite_snapshot(
        "redemption",
        json!({"anonymousManage":401,"ownerManage":200,"lifetimeMs":first.lifetime_ms,
        "linkQuery":"login=qr","fragmentTokenCharacters":43,"qrPngValid":true,
        "states":["pending","replaced","cancelled","used"],"cancelStaleIdKeepsActive":true,
        "scanGet":200,"scanGetCreatesCookie":false,"scanGetKeepsPending":true,"foreignRedeem":403,
        "mixedTokenQuery":400,"redeem":204,"replay":410,"cancelledRedeem":410,"replacedRedeem":410,
        "guestCookieSecure":true,"guestCookieHttpOnly":true,"guestCookieSameSite":"Strict","independentBrowserCredential":true,
        "guestRpcAndHistoryReadable":true,"guestAfterLogout":401,"ownerAfterGuestLogout":200}),
    );
    running.stop().await;
}

#[tokio::test]
async fn remote_invites_expire_without_minting_a_browser_cookie() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Expiring remote invitation</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start_with_invite_lifetime(
        profile.path(),
        web.path(),
        &endpoint,
        &certificates,
        Some(100),
    )
    .await;
    let client = client(&certificates, running.address);
    let origin = &running.origin;
    let owner = owner_cookie(&client, &running).await;
    let invitation = invitation(&client, origin, &owner).await;
    assert_eq!(invitation.lifetime_ms, 100);
    tokio::time::sleep(Duration::from_millis(180)).await;
    assert_eq!(
        invitation_state(&client, origin, &owner, &invitation).await,
        "expired"
    );
    let expired = redeem_invitation(&client, origin, &invitation).await;
    assert_eq!(expired.status(), 410);
    assert!(expired
        .headers()
        .get_all("set-cookie")
        .iter()
        .next()
        .is_none());
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &owner)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert!(calls.try_recv().is_err());
    invite_snapshot(
        "expiry",
        json!({"lifetimeMs":100,"state":"expired","redeem":410,"cookieMinted":false,"ownerStillAuthenticated":true}),
    );
    running.stop().await;
}

struct Applicant {
    id: String,
    secret: String,
}

impl Applicant {
    fn new() -> Self {
        let mut bytes = [0u8; 32];
        ring::rand::SystemRandom::new().fill(&mut bytes).unwrap();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            secret: URL_SAFE_NO_PAD.encode(bytes),
        }
    }

    fn payload(&self) -> Value {
        json!({"id":self.id,"secret":self.secret})
    }
}

async fn pairing(
    client: &reqwest::Client,
    origin: &str,
    operation: &str,
    applicant: &Applicant,
) -> reqwest::Response {
    client
        .post(format!("{origin}/pairing/{operation}"))
        .header("Origin", origin)
        .json(&applicant.payload())
        .send()
        .await
        .unwrap()
}

async fn pairing_value(response: reqwest::Response) -> Value {
    assert_eq!(response.status(), 200);
    let value: Value = response.json().await.unwrap();
    assert!(value.as_object().unwrap().keys().all(|key| matches!(
        key.as_str(),
        "state" | "code" | "remainingMs" | "pollIntervalMs"
    )));
    value
}

async fn pairing_poll(
    client: &reqwest::Client,
    origin: &str,
    applicant: &Applicant,
) -> reqwest::Response {
    tokio::time::sleep(Duration::from_millis(110)).await;
    pairing(client, origin, "status", applicant).await
}

async fn pairing_roster(client: &reqwest::Client, origin: &str, owner: &str) -> Value {
    let response = client
        .get(format!("{origin}/api/remoteConnection/pairingRequests"))
        .header("Cookie", owner)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let value: Value = response.json().await.unwrap();
    assert_eq!(value["pollIntervalMs"], 100);
    assert!(value["requests"].is_array());
    assert!(value["requests"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row.get("secret").is_none()));
    value
}

async fn pairing_decide(
    client: &reqwest::Client,
    origin: &str,
    owner: &str,
    owner_request_id: &str,
    decision: &str,
) -> Value {
    let response = client
        .post(format!("{origin}/api/remoteConnection/decidePairing"))
        .header("Origin", origin)
        .header("Cookie", owner)
        .json(&json!({"id":owner_request_id,"decision":decision}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    response.json().await.unwrap()
}

async fn pairing_owner_id(
    client: &reqwest::Client,
    origin: &str,
    owner: &str,
    applicant: &Applicant,
    code: &Value,
) -> String {
    let roster = pairing_roster(client, origin, owner).await;
    let row = roster["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["code"] == *code)
        .unwrap();
    let id = row["id"].as_str().unwrap().to_owned();
    assert!(id != applicant.id);
    let parsed = uuid::Uuid::parse_str(&id).unwrap();
    assert_eq!(parsed.get_version_num(), 4);
    assert!(parsed.to_string() == id);
    id
}

fn pairing_snapshot(section: &str, actual: Value) {
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-remote-pairing.json")).unwrap();
    assert_eq!(actual, expected[section], "{section}: {actual:#}");
}

#[tokio::test]
async fn remote_pairing_approval_collects_one_independent_tls_cookie_and_preserves_qr_invites() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Approved native pairing</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start_with_pairing(
        profile.path(),
        web.path(),
        &endpoint,
        &certificates,
        4000,
        1000,
    )
    .await;
    let client = client(&certificates, running.address);
    let origin = &running.origin;
    let landing = client.get(origin).send().await.unwrap();
    assert_eq!(landing.status(), 401);
    assert!(landing.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/html"));
    let document = remote_document(landing).await;
    assert!(document.contains("<h2>Pair this device</h2>"));
    assert!(document.contains("/pairing/"));
    let head = client.head(origin).send().await.unwrap();
    assert_eq!(head.status(), 401);
    assert!(head.bytes().await.unwrap().is_empty());
    assert_eq!(
        client
            .get(format!("{origin}/api/remoteConnection/pairingRequests"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let owner = owner_cookie(&client, &running).await;
    let qr = invitation(&client, origin, &owner).await;
    let startup = reqwest::Url::parse(&running.login_url).unwrap();
    let token = startup
        .query_pairs()
        .find_map(|(key, value)| (key == "token").then(|| value.into_owned()))
        .unwrap();
    let mut connect = reqwest::Url::parse(&format!("{origin}/connect")).unwrap();
    connect
        .query_pairs_mut()
        .append_pair("token", &token)
        .append_pair("interactions", "none");
    let connected = client
        .get(connect)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private pairing API admission failed"));
    assert_eq!(connected.status(), 302);
    let api_cookie = secure_cookie(&connected);
    let mut api_socket = socket(
        &running,
        &certificates,
        "/api/remote.mux",
        &api_cookie,
        false,
    )
    .await;
    assert_eq!(
        client
            .get(format!("{origin}/api/remoteConnection/pairingRequests"))
            .header("Cookie", &api_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );

    let applicant = Applicant::new();
    assert_eq!(
        client
            .post(format!("{origin}/api/remoteConnection/decidePairing"))
            .header("Origin", origin)
            .json(&json!({"id":applicant.id,"decision":"allow"}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let foreign = client
        .post(format!("{origin}/pairing/request"))
        .header("Origin", "https://foreign.invalid")
        .json(&applicant.payload())
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
    let malformed = client
        .post(format!("{origin}/pairing/request"))
        .header("Origin", origin)
        .json(&json!({"id":"AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA","secret":applicant.secret}))
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.status(), 400);
    let created_response = pairing(&client, origin, "request", &applicant).await;
    assert!(created_response.headers().get("set-cookie").is_none());
    let created = pairing_value(created_response).await;
    assert_eq!(created["state"], "pending");
    assert_eq!(created["pollIntervalMs"], 100);
    assert!(created["remainingMs"]
        .as_u64()
        .is_some_and(|value| value > 0 && value <= 4000));
    let code = created["code"].as_str().unwrap();
    assert!(
        code.len() == 8
            && code
                .bytes()
                .all(|byte| b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(&byte))
    );
    let repeated_response = pairing(&client, origin, "request", &applicant).await;
    assert!(repeated_response.headers().get("set-cookie").is_none());
    let repeated = pairing_value(repeated_response).await;
    assert_eq!(repeated["state"], "pending");
    assert!(repeated["code"] == created["code"]);
    let competing = Applicant::new();
    assert_eq!(
        pairing(&client, origin, "request", &competing)
            .await
            .status(),
        429
    );
    let conflicting = Applicant {
        id: applicant.id.clone(),
        secret: competing.secret.clone(),
    };
    assert_eq!(
        pairing(&client, origin, "request", &conflicting)
            .await
            .status(),
        429
    );
    assert_eq!(
        pairing_value(pairing_poll(&client, origin, &conflicting).await).await,
        json!({"state":"expired"})
    );
    let roster = pairing_roster(&client, origin, &owner).await;
    let rows = roster["requests"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let row = rows
        .iter()
        .find(|row| row["code"] == created["code"])
        .unwrap();
    let owner_id = row["id"].as_str().unwrap().to_owned();
    assert!(owner_id != applicant.id);
    let parsed_owner_id = uuid::Uuid::parse_str(&owner_id).unwrap();
    assert_eq!(parsed_owner_id.get_version_num(), 4);
    assert!(parsed_owner_id.to_string() == owner_id);
    assert!(row["sourceIp"]
        .as_str()
        .unwrap()
        .parse::<IpAddr>()
        .unwrap()
        .is_loopback());
    let forbidden = client
        .post(format!("{origin}/api/remoteConnection/decidePairing"))
        .header("Origin", origin)
        .header("Cookie", &api_cookie)
        .json(&json!({"id":owner_id,"decision":"allow"}))
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden.status(), 403);
    assert_eq!(
        pairing_decide(&client, origin, &owner, &applicant.id, "allow").await,
        json!({"state":"unavailable"})
    );
    assert_eq!(
        pairing_decide(&client, origin, &owner, &owner_id, "allow").await,
        json!({"state":"approved"})
    );
    assert_eq!(
        pairing_decide(&client, origin, &owner, &owner_id, "deny").await,
        json!({"state":"approved"})
    );
    let approved_retry = pairing(&client, origin, "request", &applicant).await;
    assert!(approved_retry.headers().get("set-cookie").is_none());
    assert_eq!(pairing_value(approved_retry).await["state"], "approved");
    assert!(pairing_roster(&client, origin, &owner).await["requests"]
        .as_array()
        .unwrap()
        .is_empty());
    let collected = pairing_poll(&client, origin, &applicant).await;
    let full_cookie = collected.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .to_owned();
    let guest = secure_cookie(&collected);
    assert!(guest != owner);
    assert_eq!(pairing_value(collected).await["state"], "collected");
    let retry = pairing_poll(&client, origin, &applicant).await;
    assert!(retry.headers()["set-cookie"].to_str().unwrap() == full_cookie);
    assert_eq!(pairing_value(retry).await["state"], "collected");
    let cancelled_collection = pairing(&client, origin, "cancel", &applicant).await;
    assert!(
        cancelled_collection.headers()["set-cookie"]
            .to_str()
            .unwrap()
            == full_cookie
    );
    assert_eq!(
        pairing_value(cancelled_collection).await["state"],
        "collected"
    );
    assert_eq!(
        pairing_decide(&client, origin, &owner, &owner_id, "deny").await,
        json!({"state":"unavailable"})
    );
    assert_eq!(
        invitation_state(&client, origin, &owner, &qr).await,
        "pending"
    );
    let session = rpc(
        &client,
        origin,
        &owner,
        "session.create",
        json!({"cwd":web.path()}),
    )
    .await["sessionId"]
        .clone();
    assert!(rpc(&client, origin, &guest, "host.describe", json!({})).await["version"].is_string());
    assert!(rpc(
        &client,
        origin,
        &guest,
        "session.history",
        json!({"sessionId":session,"limit":64})
    )
    .await["events"]
        .is_array());
    assert_eq!(
        client
            .post(format!("{origin}/api/authentication/logout"))
            .header("Origin", origin)
            .header("Cookie", &guest)
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &guest)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &owner)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    api_socket.close(None).await.unwrap();
    drop(api_socket);
    assert!(calls.try_recv().is_err());
    pairing_snapshot(
        "approval",
        json!({"anonymousDocument":401,"headBodyEmpty":true,"anonymousOwnerRoster":401,
        "apiOwnerRoster":403,"apiOwnerDecision":403,"anonymousOwnerDecision":401,"wrongOrigin":403,"malformedApplicant":400,
        "stateSequence":["pending","approved","collected"],"codeCharacters":8,"pollIntervalMs":100,
        "idempotentRequest":true,"newCreationThrottled":429,"conflictingSecret":429,"wrongSecretState":"expired",
        "ownerSeesOnlyPending":true,"ownerUsesDistinctGenerationId":true,"applicantIdDecision":"unavailable","sourceIpLoopback":true,"firstDecisionWins":true,"approvedRetryCreatesCookie":false,
        "collectionCookieSecure":true,"collectionCookieIndependent":true,"retryReturnsExactCookie":true,"cancelAfterCollectionReturnsExactCookie":true,
        "decisionAfterCollection":"unavailable","qrSlotUnaffected":true,"guestRpcAndHistoryReadable":true,
        "guestAfterLogout":401,"ownerAfterGuestLogout":200}),
    );
    running.stop().await;
}

#[tokio::test]
async fn remote_pairing_cancel_and_deny_preserve_terminal_states_without_browser_credentials() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Cancelled native pairing</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start_with_pairing(
        profile.path(),
        web.path(),
        &endpoint,
        &certificates,
        4000,
        50,
    )
    .await;
    let client = client(&certificates, running.address);
    let origin = &running.origin;
    let owner = owner_cookie(&client, &running).await;
    let pending = Applicant::new();
    let pending_created = pairing_value(pairing(&client, origin, "request", &pending).await).await;
    assert_eq!(pending_created["state"], "pending");
    let pending_owner_id =
        pairing_owner_id(&client, origin, &owner, &pending, &pending_created["code"]).await;
    let cancelled = pairing(&client, origin, "cancel", &pending).await;
    assert!(cancelled.headers().get("set-cookie").is_none());
    assert_eq!(pairing_value(cancelled).await, json!({"state":"cancelled"}));
    assert_eq!(
        pairing_value(pairing_poll(&client, origin, &pending).await).await,
        json!({"state":"cancelled"})
    );
    assert_eq!(
        pairing_decide(&client, origin, &owner, &pending_owner_id, "allow").await,
        json!({"state":"unavailable"})
    );
    let approved = Applicant::new();
    let approved_created =
        pairing_value(pairing(&client, origin, "request", &approved).await).await;
    assert_eq!(approved_created["state"], "pending");
    let approved_owner_id = pairing_owner_id(
        &client,
        origin,
        &owner,
        &approved,
        &approved_created["code"],
    )
    .await;
    assert_eq!(
        pairing_decide(&client, origin, &owner, &approved_owner_id, "allow").await,
        json!({"state":"approved"})
    );
    let cancelled = pairing(&client, origin, "cancel", &approved).await;
    assert!(cancelled.headers().get("set-cookie").is_none());
    assert_eq!(pairing_value(cancelled).await, json!({"state":"cancelled"}));
    let status = pairing_poll(&client, origin, &approved).await;
    assert!(status.headers().get("set-cookie").is_none());
    assert_eq!(pairing_value(status).await, json!({"state":"cancelled"}));
    let denied = Applicant::new();
    let denied_created = pairing_value(pairing(&client, origin, "request", &denied).await).await;
    assert_eq!(denied_created["state"], "pending");
    let denied_owner_id =
        pairing_owner_id(&client, origin, &owner, &denied, &denied_created["code"]).await;
    assert_eq!(
        pairing_decide(&client, origin, &owner, &denied_owner_id, "deny").await,
        json!({"state":"denied"})
    );
    assert_eq!(
        pairing_decide(&client, origin, &owner, &denied_owner_id, "allow").await,
        json!({"state":"denied"})
    );
    let status = pairing_poll(&client, origin, &denied).await;
    assert!(status.headers().get("set-cookie").is_none());
    assert_eq!(pairing_value(status).await, json!({"state":"denied"}));
    assert!(pairing_roster(&client, origin, &owner).await["requests"]
        .as_array()
        .unwrap()
        .is_empty());
    let unknown = Applicant::new();
    assert_eq!(
        pairing_decide(&client, origin, &owner, &unknown.id, "allow").await,
        json!({"state":"unavailable"})
    );
    assert_eq!(
        pairing_value(pairing_poll(&client, origin, &unknown).await).await,
        json!({"state":"expired"})
    );
    assert!(calls.try_recv().is_err());
    pairing_snapshot(
        "terminal",
        json!({"pendingCancel":"cancelled","approvalBeforeCollectCancel":"cancelled",
        "deny":"denied","denyThenAllow":"denied","cancelledDecision":"unavailable","unknownDecision":"unavailable",
        "missingApplicantState":"expired","ownerPendingRows":0,"cookieMinted":false}),
    );
    running.stop().await;
}

#[tokio::test]
async fn remote_pairing_expiry_returns_generic_state_and_never_mints_a_cookie() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Expired native pairing</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start_with_pairing(
        profile.path(),
        web.path(),
        &endpoint,
        &certificates,
        200,
        50,
    )
    .await;
    let client = client(&certificates, running.address);
    let origin = &running.origin;
    let owner = owner_cookie(&client, &running).await;
    let applicant = Applicant::new();
    let created = pairing_value(pairing(&client, origin, "request", &applicant).await).await;
    assert_eq!(created["state"], "pending");
    let owner_id = pairing_owner_id(&client, origin, &owner, &applicant, &created["code"]).await;
    tokio::time::sleep(Duration::from_millis(220)).await;
    let expired = pairing_poll(&client, origin, &applicant).await;
    assert!(expired.headers().get("set-cookie").is_none());
    assert_eq!(pairing_value(expired).await, json!({"state":"expired"}));
    assert_eq!(
        pairing_decide(&client, origin, &owner, &owner_id, "allow").await,
        json!({"state":"unavailable"})
    );
    assert!(pairing_roster(&client, origin, &owner).await["requests"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &owner)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert!(calls.try_recv().is_err());
    pairing_snapshot(
        "expiry",
        json!({"lifetimeMs":200,"state":"expired","httpStatus":200,"cookieMinted":false,
        "ownerDecision":"unavailable","ownerPendingRows":0,"ownerStillAuthenticated":true}),
    );
    running.stop().await;
}

async fn remote_device_request(
    client: &reqwest::Client,
    origin: &str,
    cookie: &str,
    method: &str,
    payload: Value,
) -> reqwest::Response {
    client
        .post(format!("{origin}/api/deviceHub/{method}"))
        .header("Origin", origin)
        .header("Cookie", cookie)
        .header("Sec-Fetch-Site", "same-origin")
        .json(&payload)
        .send()
        .await
        .unwrap()
}

async fn remote_device_call(
    client: &reqwest::Client,
    origin: &str,
    cookie: &str,
    method: &str,
    payload: Value,
) -> Value {
    let response = remote_device_request(client, origin, cookie, method, payload).await;
    assert_eq!(response.status(), 200, "Device Hub {method}");
    response.json().await.unwrap()
}

fn device_row<'a>(directory: &'a Value, id: &str) -> &'a Value {
    directory["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .expect("known device remains in directory")
}

fn device_status(row: &Value, status: &str) -> bool {
    row["states"]
        .as_array()
        .unwrap()
        .iter()
        .any(|state| state["source"] == "dsh/gateway" && state["status"] == status)
}

async fn remote_device_wait(
    client: &reqwest::Client,
    origin: &str,
    owner: &str,
    id: &str,
    status: &str,
) -> Value {
    timeout(WAIT, async {
        loop {
            let directory = remote_device_call(client, origin, owner, "list", json!({})).await;
            if device_status(device_row(&directory, id), status) {
                break directory;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

fn credential_id(cookie: &str) -> String {
    let value = cookie.split_once('=').unwrap().1;
    let encoded = value.split_once('.').unwrap().0;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(encoded).unwrap()).unwrap();
    claims["id"].as_str().unwrap().to_owned()
}

fn directory_is_public(directory: &Value, private: &[&str]) {
    let wire = directory.to_string();
    for secret in private {
        assert!(
            !wire.contains(secret),
            "private credential or profile value entered Device Hub output"
        );
    }
}

struct RemotePresence {
    response: reqwest::Response,
    buffered: Vec<u8>,
}

impl RemotePresence {
    async fn open(client: &reqwest::Client, origin: &str, cookie: &str) -> Self {
        let response = remote_device_request(client, origin, cookie, "presence", json!({})).await;
        assert_eq!(response.status(), 200);
        assert!(response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("application/x-ndjson"));
        assert!(response.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("no-store"));
        Self {
            response,
            buffered: Vec::new(),
        }
    }

    async fn first(&mut self) -> Value {
        timeout(WAIT, async {
            loop {
                if let Some(end) = self.buffered.iter().position(|byte| *byte == b'\n') {
                    let line: Vec<_> = self.buffered.drain(..=end).collect();
                    if line.iter().all(|byte| byte.is_ascii_whitespace()) {
                        continue;
                    }
                    return serde_json::from_slice(&line).unwrap();
                }
                let chunk = self
                    .response
                    .chunk()
                    .await
                    .unwrap()
                    .expect("open remote presence");
                self.buffered.extend_from_slice(&chunk);
                assert!(self.buffered.len() <= 4096);
            }
        })
        .await
        .unwrap()
    }

    async fn closed(&mut self) {
        timeout(WAIT, async {
            while let Ok(Some(chunk)) = self.response.chunk().await {
                assert!(chunk.iter().all(|byte| byte.is_ascii_whitespace()));
            }
        })
        .await
        .unwrap();
    }
}

async fn remote_recognize(
    client: &reqwest::Client,
    origin: &str,
    cookie: &str,
    evidence: &str,
) -> String {
    remote_device_call(
        client,
        origin,
        cookie,
        "reportRecognition",
        json!({"source":"browser-profile","evidence":evidence}),
    )
    .await;
    let directory = remote_device_call(client, origin, cookie, "list", json!({})).await;
    let id = directory["currentDeviceId"].as_str().unwrap().to_owned();
    assert_eq!(uuid::Uuid::parse_str(&id).unwrap().get_version_num(), 8);
    id
}

async fn denied_rpc(client: &reqwest::Client, origin: &str, cookie: &str) {
    let response = client.post(format!("{origin}/api/host.describe")).header("Origin", origin).header("Cookie", cookie)
        .json(&json!({"type":"client-request","method":"host.describe","rpcId":uuid::Uuid::new_v4(),"payload":{}})).send().await.unwrap();
    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn remote_device_hub_groups_browser_grants_and_durably_revokes_the_target_across_tls_restarts(
) {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Authenticated remote Device Hub</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start(profile.path(), web.path(), &endpoint, &certificates).await;
    let client = self::client(&certificates, running.address);
    let origin = &running.origin;
    assert_eq!(
        client
            .post(format!("{origin}/api/deviceHub/bind"))
            .header("Origin", origin)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .post(format!("{origin}/api/deviceHub/bind"))
            .header("Origin", origin)
            .bearer_auth("0".repeat(64))
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let owner = owner_cookie(&client, &running).await;
    let first_target = owner_cookie(&client, &running).await;
    let second_target = owner_cookie(&client, &running).await;
    let owner_credential = credential_id(&owner);
    let first_credential = credential_id(&first_target);
    let second_credential = credential_id(&second_target);
    assert!(owner_credential != first_credential && first_credential != second_credential);
    let profile_owner = uuid::Uuid::new_v4().to_string();
    let profile_target = uuid::Uuid::new_v4().to_string();
    let startup = reqwest::Url::parse(&running.login_url).unwrap();
    let token = startup
        .query_pairs()
        .find_map(|(key, value)| (key == "token").then(|| value.into_owned()))
        .unwrap();
    let mut connect = reqwest::Url::parse(&format!("{origin}/connect")).unwrap();
    connect
        .query_pairs_mut()
        .append_pair("token", &token)
        .append_pair("interactions", "none");
    let response = client
        .get(connect)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private Device Hub API admission failed"));
    assert_eq!(response.status(), 302);
    let api_cookie = secure_cookie(&response);
    let mut api_socket = socket(
        &running,
        &certificates,
        "/api/remote.mux",
        &api_cookie,
        false,
    )
    .await;
    for method in ["bind", "list"] {
        assert_eq!(
            remote_device_request(&client, origin, &api_cookie, method, json!({}))
                .await
                .status(),
            403
        );
    }
    api_socket.close(None).await.unwrap();
    drop(api_socket);
    assert_eq!(
        client
            .post(format!("{origin}/api/deviceHub/bind"))
            .header("Origin", "https://foreign.invalid")
            .header("Cookie", &owner)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let owner_bound = remote_device_call(&client, origin, &owner, "bind", json!({})).await;
    assert!(owner_bound["token"].is_null());
    assert!(uuid::Uuid::parse_str(owner_bound["hostId"].as_str().unwrap()).is_ok());
    for cookie in [&first_target, &second_target] {
        let bound = remote_device_call(&client, origin, cookie, "bind", json!({})).await;
        assert!(bound["token"].is_null());
        assert_eq!(bound["hostId"], owner_bound["hostId"]);
    }
    let unrecognized = remote_device_call(&client, origin, &owner, "list", json!({})).await;
    assert!(unrecognized["currentDeviceId"].is_null());
    assert_eq!(
        remote_device_request(
            &client,
            origin,
            &owner,
            "requestLogout",
            json!({"deviceId":uuid::Uuid::new_v4()})
        )
        .await
        .status(),
        403
    );
    let mut owner_presence = RemotePresence::open(&client, origin, &owner).await;
    let mut first_presence = RemotePresence::open(&client, origin, &first_target).await;
    let mut second_presence = RemotePresence::open(&client, origin, &second_target).await;
    for presence in [
        &mut owner_presence,
        &mut first_presence,
        &mut second_presence,
    ] {
        let frame = presence.first().await;
        assert_eq!(frame["hostId"], owner_bound["hostId"]);
        assert_eq!(frame["recognition"], "browser-profile");
    }
    remote_device_call(&client, origin, &owner, "reportBrowserDetails", json!({"platform":"Linux","browserName":"Firefox","browserVersion":"120","formFactor":"desktop"})).await;
    remote_device_call(
        &client,
        origin,
        &first_target,
        "reportBrowserDetails",
        json!({"platform":"Android","browserName":"Chrome","browserVersion":"140"}),
    )
    .await;
    let owner_id = remote_recognize(&client, origin, &owner, &profile_owner).await;
    let target_id = remote_recognize(&client, origin, &first_target, &profile_target).await;
    assert_eq!(
        remote_recognize(&client, origin, &second_target, &profile_target).await,
        target_id
    );
    assert_ne!(owner_id, target_id);
    let grouped = remote_device_call(&client, origin, &owner, "list", json!({})).await;
    assert_eq!(grouped["devices"].as_array().unwrap().len(), 2);
    assert_eq!(grouped["currentDeviceId"], owner_id);
    assert_eq!(
        device_row(&grouped, &owner_id)["browser"]["name"],
        "Firefox"
    );
    assert_eq!(
        device_row(&grouped, &target_id)["browser"]["name"],
        "Chrome"
    );
    for id in [&owner_id, &target_id] {
        assert_eq!(device_row(&grouped, id)["secure"], true);
        assert!(device_status(device_row(&grouped, id), "live"));
    }
    directory_is_public(
        &grouped,
        &[
            &owner,
            &first_target,
            &second_target,
            &owner_credential,
            &first_credential,
            &second_credential,
            &profile_owner,
            &profile_target,
        ],
    );
    assert_eq!(
        remote_device_request(
            &client,
            origin,
            &owner,
            "requestLogout",
            json!({"deviceId":owner_id})
        )
        .await
        .status(),
        409
    );
    drop(first_presence);
    assert!(device_status(
        device_row(
            &remote_device_call(&client, origin, &owner, "list", json!({})).await,
            &target_id
        ),
        "live"
    ));
    drop(second_presence);
    remote_device_wait(&client, origin, &owner, &target_id, "disconnected").await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let renewed = client
        .get(&running.login_url)
        .header("Cookie", &first_target)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private target renewal failed"));
    assert_eq!(renewed.status(), 303);
    let renewed_target = secure_cookie(&renewed);
    assert!(renewed_target != first_target);
    assert!(credential_id(&renewed_target) == first_credential);
    let port = running.address.port();
    drop(owner_presence);
    running.stop().await;

    let running =
        Running::start_on_port(profile.path(), web.path(), &endpoint, &certificates, port).await;
    let client = self::client(&certificates, running.address);
    let origin = &running.origin;
    let offline = remote_device_call(&client, origin, &owner, "list", json!({})).await;
    assert_eq!(offline["devices"].as_array().unwrap().len(), 2);
    assert_eq!(offline["currentDeviceId"], owner_id);
    for id in [&owner_id, &target_id] {
        assert!(device_status(device_row(&offline, id), "disconnected"));
    }
    directory_is_public(
        &offline,
        &[
            &owner,
            &first_target,
            &second_target,
            &renewed_target,
            &owner_credential,
            &first_credential,
            &second_credential,
            &profile_owner,
            &profile_target,
        ],
    );
    let mut owner_presence = RemotePresence::open(&client, origin, &owner).await;
    assert!(owner_presence.first().await["recognition"].is_null());
    let mut first_presence = RemotePresence::open(&client, origin, &renewed_target).await;
    let mut second_presence = RemotePresence::open(&client, origin, &second_target).await;
    assert!(first_presence.first().await["recognition"].is_null());
    assert!(second_presence.first().await["recognition"].is_null());
    let mut first_socket = socket(
        &running,
        &certificates,
        "/api/events.host",
        &first_target,
        true,
    )
    .await;
    let mut second_socket = socket(
        &running,
        &certificates,
        "/api/events.host",
        &second_target,
        true,
    )
    .await;
    for cookie in [&first_target, &renewed_target, &second_target] {
        assert!(
            rpc(&client, origin, cookie, "host.describe", json!({})).await["version"].is_string()
        );
    }
    let revoked = remote_device_call(
        &client,
        origin,
        &owner,
        "requestLogout",
        json!({"deviceId":target_id}),
    )
    .await;
    assert_eq!(revoked["status"], "completed");
    assert_eq!(revoked["deviceId"], target_id);
    assert_eq!(
        revoked["issuers"],
        json!([{"issuer":"hydra/web-auth","state":"revoked"}])
    );
    first_presence.closed().await;
    second_presence.closed().await;
    closed(&mut first_socket).await;
    closed(&mut second_socket).await;
    for cookie in [&first_target, &renewed_target, &second_target] {
        denied_rpc(&client, origin, cookie).await;
    }
    let remaining = remote_device_call(&client, origin, &owner, "list", json!({})).await;
    assert_eq!(remaining["devices"].as_array().unwrap().len(), 1);
    assert_eq!(remaining["currentDeviceId"], owner_id);
    assert!(rpc(&client, origin, &owner, "host.describe", json!({})).await["version"].is_string());
    let self_signed_out = owner_cookie(&client, &running).await;
    remote_device_call(&client, origin, &self_signed_out, "bind", json!({})).await;
    remote_device_call(&client, origin, &self_signed_out, "signOut", json!({})).await;
    denied_rpc(&client, origin, &self_signed_out).await;
    drop(first_presence);
    drop(second_presence);
    drop(first_socket);
    drop(second_socket);
    drop(owner_presence);
    running.stop().await;

    let running =
        Running::start_on_port(profile.path(), web.path(), &endpoint, &certificates, port).await;
    let client = self::client(&certificates, running.address);
    let origin = &running.origin;
    for cookie in [
        &first_target,
        &renewed_target,
        &second_target,
        &self_signed_out,
    ] {
        denied_rpc(&client, origin, cookie).await;
    }
    let final_directory = remote_device_call(&client, origin, &owner, "list", json!({})).await;
    assert_eq!(final_directory["devices"].as_array().unwrap().len(), 1);
    assert_eq!(final_directory["currentDeviceId"], owner_id);
    assert!(device_status(
        device_row(&final_directory, &owner_id),
        "disconnected"
    ));
    directory_is_public(
        &final_directory,
        &[
            &owner,
            &first_target,
            &second_target,
            &renewed_target,
            &self_signed_out,
            &owner_credential,
            &first_credential,
            &second_credential,
            &profile_owner,
            &profile_target,
        ],
    );
    assert!(calls.try_recv().is_err());
    let actual = json!({"transport":"https","anonymousBind":401,"bearerWithoutBrowserCookie":401,"apiBindAndList":403,"foreignOrigin":403,
        "bindToken":null,"currentBeforeRecognition":null,"unrecognizedLogout":403,"recognizedDeviceGroups":2,
        "targetBrowserGrants":2,"browserDetailsNested":true,"secure":true,"sharedProfileMergesGrants":true,
        "selfRemoteLogout":409,"oneTargetPresenceStillLive":true,"lastPresenceDisconnects":true,
        "renewedCookieKeepsCredential":true,"oldAndRenewedCookiesDistinct":true,"coldRestartKeepsOfflineRows":true,"recognitionPersists":true,
        "logout":{"status":"completed","issuer":"hydra/web-auth","presenceStreamsClosed":2,"wssClosed":2,"targetRpc":401},
        "revocationSurvivesRestart":true,"olderCookieRevoked":true,"ownerRetained":true,"signOutRevokesBrowser":true,
        "privateCredentialsAndEvidenceVisible":false,"remainingDeviceGroups":1,"modelCalls":0});
    let expected: Value =
        serde_json::from_str(include_str!("../snapshots/native-remote-device-hub.json")).unwrap();
    assert_eq!(actual, expected, "remote Device Hub transcript mismatch");
    running.stop().await;
}

async fn pending_pairing(client: &reqwest::Client, origin: &str, applicant: &Applicant) -> Value {
    let response = client
        .post(format!("{origin}/pairing/request"))
        .header("Origin", origin)
        .header("Sec-CH-UA-Platform", "\"Android\"")
        .header("Sec-CH-UA-Mobile", "?1")
        .json(&applicant.payload())
        .send()
        .await
        .unwrap();
    assert!(response.headers().get("set-cookie").is_none());
    let value = pairing_value(response).await;
    assert_eq!(value["state"], "pending");
    value
}

async fn pending_directory_row(
    client: &reqwest::Client,
    origin: &str,
    owner: &str,
    applicant: &Applicant,
    review: &str,
    code: &Value,
) -> Value {
    let directory = remote_device_call(client, origin, owner, "list", json!({})).await;
    let rows: Vec<_> = directory["devices"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["states"] == json!([{"source":"dsh/admission","status":"pending"}]))
        .collect();
    assert_eq!(rows.len(), 1);
    let row = rows[0];
    let id = row["id"].as_str().unwrap();
    let parsed = uuid::Uuid::parse_str(id).unwrap();
    assert_eq!(parsed.get_version_num(), 4);
    assert!(parsed.to_string() == id);
    assert!(id != applicant.id && id != review);
    assert_eq!(row["secure"], true);
    assert_eq!(row["kind"], "phone");
    assert_eq!(row["platform"], "Android");
    assert!(row.get("formFactor").is_none());
    assert!(row.get("lastLoginAt").is_none());
    assert!(row.get("code").is_none() && row.get("sourceIp").is_none());
    assert!(!row.to_string().contains("127.0.0.1"));
    directory_is_public(
        &directory,
        &[
            &applicant.id,
            &applicant.secret,
            review,
            code.as_str().unwrap(),
        ],
    );
    row.clone()
}

async fn directory_without(client: &reqwest::Client, origin: &str, owner: &str, id: &str) {
    let directory = remote_device_call(client, origin, owner, "list", json!({})).await;
    assert!(!directory["devices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == id));
}

fn pairing_directory_snapshot(section: &str, actual: Value) {
    let expected: Value = serde_json::from_str(include_str!(
        "../snapshots/native-pairing-device-directory.json"
    ))
    .unwrap();
    assert_eq!(actual, expected[section], "{section}: {actual:#}");
}

#[tokio::test]
async fn pairing_device_directory_retains_provisional_identity_until_collection_and_presence() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Pending pairing devices</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start_with_pairing(
        profile.path(),
        web.path(),
        &endpoint,
        &certificates,
        4000,
        50,
    )
    .await;
    let client = client(&certificates, running.address);
    let origin = &running.origin;
    let owner = owner_cookie(&client, &running).await;
    let mut owner_presence = RemotePresence::open(&client, origin, &owner).await;
    owner_presence.first().await;
    let profile_key = uuid::Uuid::new_v4().to_string();
    let owner_device = remote_recognize(&client, origin, &owner, &profile_key).await;
    let applicant = Applicant::new();
    let created = pending_pairing(&client, origin, &applicant).await;
    let review = pairing_owner_id(&client, origin, &owner, &applicant, &created["code"]).await;
    let pending = pending_directory_row(
        &client,
        origin,
        &owner,
        &applicant,
        &review,
        &created["code"],
    )
    .await;
    let provisional = pending["id"].as_str().unwrap().to_owned();
    let refused = remote_device_call(
        &client,
        origin,
        &owner,
        "requestLogout",
        json!({"deviceId":provisional}),
    )
    .await;
    assert_eq!(refused["status"], "rejected");
    assert_eq!(refused["reason"], "not-found");
    assert_eq!(
        pairing_decide(&client, origin, &owner, &review, "allow").await,
        json!({"state":"approved"})
    );
    let approved = pending_directory_row(
        &client,
        origin,
        &owner,
        &applicant,
        &review,
        &created["code"],
    )
    .await;
    assert_eq!(approved["id"], provisional);
    let issued = pairing_poll(&client, origin, &applicant).await;
    let guest = secure_cookie(&issued);
    assert_eq!(pairing_value(issued).await["state"], "collected");
    let preparing = remote_device_call(&client, origin, &owner, "list", json!({})).await;
    assert_eq!(preparing["devices"].as_array().unwrap().len(), 2);
    let row = device_row(&preparing, &provisional);
    assert_eq!(
        row["states"],
        json!([{"source":"dsh/admission","status":"preparing"}])
    );
    assert!(row.get("lastLoginAt").is_some());
    assert!(rpc(&client, origin, &guest, "host.describe", json!({})).await["version"].is_string());
    let mut guest_presence = RemotePresence::open(&client, origin, &guest).await;
    assert_eq!(
        guest_presence.first().await["recognition"],
        "browser-profile"
    );
    let live = remote_device_call(&client, origin, &owner, "list", json!({})).await;
    assert_eq!(live["devices"].as_array().unwrap().len(), 2);
    assert!(device_status(device_row(&live, &provisional), "live"));
    let guest_device = remote_recognize(&client, origin, &guest, &profile_key).await;
    assert_eq!(guest_device, owner_device);
    let recognized = remote_device_call(&client, origin, &owner, "list", json!({})).await;
    assert_eq!(recognized["devices"].as_array().unwrap().len(), 1);
    assert_eq!(recognized["currentDeviceId"], owner_device);
    let guest_credential = credential_id(&guest);
    let owner_credential = credential_id(&owner);
    directory_is_public(
        &recognized,
        &[
            &owner,
            &guest,
            &applicant.id,
            &applicant.secret,
            &review,
            &profile_key,
            &guest_credential,
            &owner_credential,
        ],
    );
    drop(guest_presence);

    let denied = Applicant::new();
    let created = pending_pairing(&client, origin, &denied).await;
    let review = pairing_owner_id(&client, origin, &owner, &denied, &created["code"]).await;
    let row =
        pending_directory_row(&client, origin, &owner, &denied, &review, &created["code"]).await;
    assert_eq!(
        pairing_decide(&client, origin, &owner, &review, "deny").await,
        json!({"state":"denied"})
    );
    directory_without(&client, origin, &owner, row["id"].as_str().unwrap()).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let cancelled = Applicant::new();
    let created = pending_pairing(&client, origin, &cancelled).await;
    let review = pairing_owner_id(&client, origin, &owner, &cancelled, &created["code"]).await;
    let row = pending_directory_row(
        &client,
        origin,
        &owner,
        &cancelled,
        &review,
        &created["code"],
    )
    .await;
    assert_eq!(
        pairing_value(pairing(&client, origin, "cancel", &cancelled).await).await,
        json!({"state":"cancelled"})
    );
    directory_without(&client, origin, &owner, row["id"].as_str().unwrap()).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    let cancelled_approval = Applicant::new();
    let created = pending_pairing(&client, origin, &cancelled_approval).await;
    let review = pairing_owner_id(
        &client,
        origin,
        &owner,
        &cancelled_approval,
        &created["code"],
    )
    .await;
    let row = pending_directory_row(
        &client,
        origin,
        &owner,
        &cancelled_approval,
        &review,
        &created["code"],
    )
    .await;
    assert_eq!(
        pairing_decide(&client, origin, &owner, &review, "allow").await,
        json!({"state":"approved"})
    );
    let still_pending = pending_directory_row(
        &client,
        origin,
        &owner,
        &cancelled_approval,
        &review,
        &created["code"],
    )
    .await;
    assert_eq!(still_pending["id"], row["id"]);
    assert_eq!(
        pairing_value(pairing(&client, origin, "cancel", &cancelled_approval).await).await,
        json!({"state":"cancelled"})
    );
    directory_without(&client, origin, &owner, row["id"].as_str().unwrap()).await;
    assert!(calls.try_recv().is_err());
    pairing_directory_snapshot(
        "handoff",
        json!({"pendingState":{"source":"dsh/admission","status":"pending"},
        "pendingSecure":true,"pendingKind":"phone","pendingPlatform":"Android","pendingLastLoginAt":false,
        "provisionalUuidVersion":4,"provisionalDiffersFromApplicantAndReview":true,"pendingLogout":"rejected/not-found",
        "approvedRetainsPendingIdentity":true,"collectedRetainsIdentity":true,
        "collectedState":{"source":"dsh/admission","status":"preparing"},"collectedLastLoginAt":true,
        "presenceRetainsIdentity":true,"presenceState":{"source":"dsh/gateway","status":"live"},
        "realRpcAfterCollection":true,"profileRecognitionMergesKnownDevice":true,
        "denialWithdraws":true,"cancelWithdraws":true,"approvedCancelWithdraws":true,
        "pairingCredentialsAndNetworkMetadataVisible":false}),
    );
    drop(owner_presence);
    running.stop().await;
}

#[tokio::test]
async fn pairing_device_directory_withdraws_an_expired_admission_without_issuing_credentials() {
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Expiring pending device</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start_with_pairing(
        profile.path(),
        web.path(),
        &endpoint,
        &certificates,
        200,
        50,
    )
    .await;
    let client = client(&certificates, running.address);
    let origin = &running.origin;
    let owner = owner_cookie(&client, &running).await;
    let applicant = Applicant::new();
    let created = pending_pairing(&client, origin, &applicant).await;
    let review = pairing_owner_id(&client, origin, &owner, &applicant, &created["code"]).await;
    let row = pending_directory_row(
        &client,
        origin,
        &owner,
        &applicant,
        &review,
        &created["code"],
    )
    .await;
    tokio::time::sleep(Duration::from_millis(220)).await;
    directory_without(&client, origin, &owner, row["id"].as_str().unwrap()).await;
    let expired = pairing_poll(&client, origin, &applicant).await;
    assert!(expired.headers().get("set-cookie").is_none());
    assert_eq!(pairing_value(expired).await, json!({"state":"expired"}));
    assert!(calls.try_recv().is_err());
    pairing_directory_snapshot(
        "expiry",
        json!({"lifetimeMs":200,"unexpiredAdmissionVisible":true,"expiredAdmissionVisible":false,"state":"expired","cookieMinted":false}),
    );
    running.stop().await;
}

fn protected_login_reply(response: &reqwest::Response) {
    assert!(response.headers()["cache-control"]
        .to_str()
        .unwrap()
        .contains("no-store"));
    assert!(response.headers()["referrer-policy"] == "no-referrer");
}

fn launcher_token(running: &Running) -> String {
    reqwest::Url::parse(&running.login_url)
        .unwrap()
        .query_pairs()
        .find_map(|(key, value)| (key == "token").then(|| value.into_owned()))
        .unwrap()
}

async fn manual_token(client: &reqwest::Client, origin: &str, token: &str) -> reqwest::Response {
    client
        .post(format!("{origin}/authentication/token"))
        .header("Origin", origin)
        .header("Sec-Fetch-Site", "same-origin")
        .header("Content-Type", "text/plain")
        .body(token.to_owned())
        .send()
        .await
        .unwrap()
}

async fn login_metadata(client: &reqwest::Client, origin: &str, owner: &str, name: &str) -> Value {
    let response = client
        .get(format!("{origin}/api/remoteConnection/{name}"))
        .header("Cookie", owner)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    protected_login_reply(&response);
    response.json().await.unwrap()
}

#[tokio::test]
async fn token_browser_sign_in_reuses_the_owner_url_and_rotates_the_launcher_secret_after_restart()
{
    let profile = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    let keys = tempfile::tempdir().unwrap();
    let certificates = Certificates::generate(keys.path());
    fs::write(
        web.path().join("index.html"),
        "<title>Token sign-in</title>",
    )
    .unwrap();
    let (endpoint, mut calls) = start_model().await;
    let running = Running::start_with_pairing(
        profile.path(),
        web.path(),
        &endpoint,
        &certificates,
        4000,
        50,
    )
    .await;
    let client = self::client(&certificates, running.address);
    let origin = &running.origin;
    let token = launcher_token(&running);
    assert!(token.len() == 43 && URL_SAFE_NO_PAD.decode(&token).unwrap().len() == 32);
    let landing = client.get(origin).send().await.unwrap();
    assert_eq!(landing.status(), 401);
    protected_login_reply(&landing);
    let document = remote_document(landing).await;
    assert!(document.contains("Sign in to Hydra"));
    assert!(document.contains("Token"));
    assert!(document.contains("<h2>Pair this device</h2>"));
    assert!(!document.contains(&token));
    let head = client.head(origin).send().await.unwrap();
    assert_eq!(head.status(), 401);
    protected_login_reply(&head);
    assert!(head.bytes().await.unwrap().is_empty());
    for name in ["loginOrigin", "loginUrl"] {
        let response = client
            .get(format!("{origin}/api/remoteConnection/{name}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401);
        protected_login_reply(&response);
    }
    let owner = owner_cookie(&client, &running).await;
    let advertised_origin = login_metadata(&client, origin, &owner, "loginOrigin").await;
    assert_eq!(advertised_origin, json!({"origin":origin}));
    let advertised_url = login_metadata(&client, origin, &owner, "loginUrl").await;
    assert!(advertised_url["url"].as_str().unwrap() == running.login_url);
    let mut api_connect = reqwest::Url::parse(&format!("{origin}/connect")).unwrap();
    api_connect
        .query_pairs_mut()
        .append_pair("token", &token)
        .append_pair("interactions", "none");
    let response = client
        .get(api_connect)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private token metadata API admission failed"));
    assert_eq!(response.status(), 302);
    let api_cookie = secure_cookie(&response);
    let mut api_socket = socket(
        &running,
        &certificates,
        "/api/remote.mux",
        &api_cookie,
        false,
    )
    .await;
    for name in ["loginOrigin", "loginUrl"] {
        let endpoint = format!("{origin}/api/remoteConnection/{name}");
        for (request, status) in [
            (client.get(&endpoint).header("Cookie", &api_cookie), 403),
            (
                client
                    .get(&endpoint)
                    .header("Cookie", &owner)
                    .header("Sec-Fetch-Site", "cross-site"),
                403,
            ),
            (
                client
                    .get(&endpoint)
                    .header("Cookie", &owner)
                    .header("Origin", "https://foreign.invalid"),
                403,
            ),
            (
                client
                    .get(format!("{endpoint}?unused=1"))
                    .header("Cookie", &owner),
                400,
            ),
            (
                client
                    .post(&endpoint)
                    .header("Cookie", &owner)
                    .header("Origin", origin),
                405,
            ),
        ] {
            let response = request.send().await.unwrap();
            assert_eq!(response.status().as_u16(), status);
            protected_login_reply(&response);
        }
    }
    api_socket.close(None).await.unwrap();
    drop(api_socket);
    let manual_endpoint = format!("{origin}/authentication/token");
    let wrong = Applicant::new().secret;
    assert!(wrong != token);
    for (request, status) in [
        (
            client
                .post(&manual_endpoint)
                .header("Origin", origin)
                .header("Content-Type", "text/plain")
                .body("!".repeat(43)),
            400,
        ),
        (
            client
                .post(&manual_endpoint)
                .header("Origin", origin)
                .header("Content-Type", "text/plain")
                .body(wrong),
            401,
        ),
        (
            client
                .post(&manual_endpoint)
                .header("Origin", "https://foreign.invalid")
                .header("Content-Type", "text/plain")
                .body(token.clone()),
            403,
        ),
        (
            client
                .post(&manual_endpoint)
                .header("Content-Type", "text/plain")
                .body(token.clone()),
            403,
        ),
        (
            client
                .post(&manual_endpoint)
                .header("Origin", origin)
                .header("Sec-Fetch-Site", "cross-site")
                .header("Content-Type", "text/plain")
                .body(token.clone()),
            403,
        ),
        (
            client
                .post(&manual_endpoint)
                .header("Origin", origin)
                .header("Content-Type", "application/json")
                .body(token.clone()),
            415,
        ),
        (client.get(&manual_endpoint).header("Origin", origin), 405),
        (
            client
                .post(&manual_endpoint)
                .header("Origin", origin)
                .header("Content-Type", "text/plain")
                .body("A".repeat(44)),
            413,
        ),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status().as_u16(), status);
        protected_login_reply(&response);
        assert!(response.headers().get("set-cookie").is_none());
    }
    let qr = invitation(&client, origin, &owner).await;
    let applicant = Applicant::new();
    assert_eq!(
        pairing_value(pairing(&client, origin, "request", &applicant).await).await["state"],
        "pending"
    );
    let first = manual_token(&client, origin, &token).await;
    assert_eq!(first.status(), 204);
    protected_login_reply(&first);
    let first_cookie = secure_cookie(&first);
    let second = manual_token(&client, origin, &token).await;
    assert_eq!(second.status(), 204);
    protected_login_reply(&second);
    let second_cookie = secure_cookie(&second);
    assert!(credential_id(&first_cookie) != credential_id(&second_cookie));
    assert!(credential_id(&first_cookie) != credential_id(&owner));
    let direct = client
        .get(&running.login_url)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private direct token login failed"));
    assert_eq!(direct.status(), 303);
    protected_login_reply(&direct);
    assert!(direct.headers()["location"] == "./");
    let direct_cookie = secure_cookie(&direct);
    assert!(credential_id(&direct_cookie) != credential_id(&first_cookie));
    for cookie in [&first_cookie, &second_cookie, &direct_cookie] {
        assert_eq!(
            client
                .get(origin)
                .header("Cookie", cookie)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        assert!(
            rpc(&client, origin, cookie, "host.describe", json!({})).await["version"].is_string()
        );
    }
    assert_eq!(
        invitation_state(&client, origin, &owner, &qr).await,
        "pending"
    );
    assert_eq!(
        pairing_value(pairing_poll(&client, origin, &applicant).await).await["state"],
        "pending"
    );
    let cancelled = pairing(&client, origin, "cancel", &applicant).await;
    assert_eq!(pairing_value(cancelled).await["state"], "cancelled");
    assert_eq!(
        client
            .post(format!("{origin}/api/authentication/logout"))
            .header("Origin", origin)
            .header("Cookie", &first_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &first_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &second_cookie)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let port = running.address.port();
    running.stop().await;

    let running =
        Running::start_on_port(profile.path(), web.path(), &endpoint, &certificates, port).await;
    let client = self::client(&certificates, running.address);
    let origin = &running.origin;
    let old_manual = manual_token(&client, origin, &token).await;
    assert_eq!(old_manual.status(), 401);
    protected_login_reply(&old_manual);
    assert!(old_manual.headers().get("set-cookie").is_none());
    let mut old_url = reqwest::Url::parse(origin).unwrap();
    old_url.query_pairs_mut().append_pair("token", &token);
    let old_direct = client
        .get(old_url)
        .send()
        .await
        .unwrap_or_else(|_| panic!("private old-token login transport failed"));
    assert_eq!(old_direct.status(), 401);
    protected_login_reply(&old_direct);
    assert!(old_direct.headers().get("set-cookie").is_none());
    assert_eq!(
        client
            .get(origin)
            .header("Cookie", &owner)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let next_url = login_metadata(&client, origin, &owner, "loginUrl").await;
    let advertised = next_url["url"].as_str().unwrap();
    assert!(advertised == running.login_url);
    let next_token = launcher_token(&running);
    assert!(next_token != token);
    let next = manual_token(&client, origin, &next_token).await;
    assert_eq!(next.status(), 204);
    protected_login_reply(&next);
    let next_cookie = secure_cookie(&next);
    assert!(
        rpc(&client, origin, &next_cookie, "host.describe", json!({})).await["version"].is_string()
    );
    assert!(calls.try_recv().is_err());
    let actual = json!({"transport":"https","anonymousRoot":401,"sharedHeading":"Sign in to Hydra","pairingHeadingLevel":2,"tokenCard":true,
        "rawTokenInAnonymousPage":false,"anonymousHeadEmpty":true,"anonymousMetadata":401,"apiMetadata":403,
        "crossSiteMetadata":403,"foreignOriginMetadata":403,"metadataQuery":400,"metadataMethod":405,
        "ownerOriginMatchesAdvertised":true,"ownerUrlMatchesLauncher":true,"allMetadataNoStoreAndNoReferrer":true,
        "manualFailures":{"malformed":400,"wrong":401,"foreignOrigin":403,"missingOrigin":403,"crossSite":403,"media":415,"method":405,"oversized":413},
        "manual":204,"freshSecureBrowserCredentials":2,"directGet":303,"cleanLocation":"./","protectedRpc":true,
        "qrSlotUnaffected":true,"pairingSlotUnaffected":true,"grantsRevokeIndependently":true,
        "oldManualTokenAfterRestart":401,"oldLinkAfterRestart":401,"persistedOwnerCanReadNewUrl":true,
        "newLauncherTokenWorks":true,"modelCalls":0});
    let expected: Value = serde_json::from_str(include_str!(
        "../snapshots/native-token-browser-sign-in.json"
    ))
    .unwrap();
    assert_eq!(
        actual, expected,
        "token browser sign-in transcript mismatch"
    );
    running.stop().await;
}
