//! DeepSeek browser authorization with origin-bound grants and a private loopback callback.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::{
    header::{HeaderMap, HeaderName, HeaderValue},
    Client, Url,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
};
use uuid::Uuid;

#[path = "rust_host_deepseek_account_details.rs"]
mod details;
pub(crate) use details::{AccountError, AccountOperation, NotificationEvent};
#[path = "rust_host_deepseek_chat_history_export.rs"]
mod chat_history_export;
pub(crate) use chat_history_export::{
    ChatHistoryAccess, ChatHistoryOptions,
};

use super::super::{
    credentials::{CredentialSnapshot, Credentials},
    documents::invalid,
};

pub(super) const KEY: &str = "deepseek-account-platform/default";
pub(crate) const NAMESPACE: &str = "deepseek-account";
const DEVICE: &str = "deepseek-account-platform/device";

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Config {
    pub platform_origin: String,
    pub inference_origin: String,
    harness_origin: String,
    desktop_platform: Option<String>,
    embedded_page_dist: String,
    allow_loopback_http: bool,
    rewrite_browser_origin: bool,
    request_headers: BTreeMap<String, String>,
    account_request_headers: BTreeMap<String, String>,
    request_timeout_ms: u64,
    balance_timeout_ms: u64,
    logout_max_retries: usize,
    logout_retry_delay_ms: u64,
    pub attempt_timeout_ms: u64,
    pub notification_poll_interval_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            platform_origin: "https://platform.deepseek.com".into(),
            inference_origin: "https://api.deepseek.com".into(),
            harness_origin: "https://harness.deepseek.com".into(),
            desktop_platform: None,
            embedded_page_dist: String::new(),
            allow_loopback_http: false,
            rewrite_browser_origin: false,
            request_headers: BTreeMap::new(),
            account_request_headers: BTreeMap::new(),
            request_timeout_ms: 30_000,
            balance_timeout_ms: 30_000,
            logout_max_retries: 5,
            logout_retry_delay_ms: 1_000,
            attempt_timeout_ms: 600_000,
            notification_poll_interval_ms: 600_000,
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Metadata {
    version: String,
    locale: String,
    timezone_offset_seconds: i32,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").into(),
            locale: "en-US".into(),
            timezone_offset_seconds: 0,
        }
    }
}

pub(crate) struct RequestCredential {
    pub headers: HeaderMap,
    pub identity: String,
    pub revision: String,
}

impl Config {
    pub fn defaults() -> Value {
        json!(Self::default())
    }

    pub fn schema() -> Value {
        json!({"platformOrigin":{"type":"string"},"inferenceOrigin":{"type":"string"},"harnessOrigin":{"type":"string"},
            "desktopPlatform":{"type":"union","list":[{"type":"const","value":"win32"},{"type":"const","value":"darwin"},{"type":"const","value":null}]},
            "embeddedPageDist":{"type":"string"},"allowLoopbackHttp":{"type":"boolean"},"rewriteBrowserOrigin":{"type":"boolean"},
            "requestHeaders":{"type":"dict","inner":{"type":"string","role":"secret"}},"accountRequestHeaders":{"type":"dict","inner":{"type":"string","role":"secret"}},
            "requestTimeoutMs":{"type":"number"},"balanceTimeoutMs":{"type":"number"},"logoutMaxRetries":{"type":"number"},"logoutRetryDelayMs":{"type":"number"},"attemptTimeoutMs":{"type":"number"},
            "notificationPollIntervalMs":{"type":"number","min":1,"max":2147483647,"step":1}})
    }

    pub fn parse(value: Value) -> io::Result<Self> {
        let mut config: Self = serde_json::from_value(value)
            .map_err(|_| invalid("invalid DeepSeek account settings"))?;
        config.platform_origin = origin(&config.platform_origin, config.allow_loopback_http)?;
        config.harness_origin = origin(&config.harness_origin, config.allow_loopback_http)?;
        config.inference_origin = origin(&config.inference_origin, config.allow_loopback_http)?;
        if config
            .desktop_platform
            .as_deref()
            .is_some_and(|platform| !matches!(platform, "win32" | "darwin"))
            || !(1..=120_000).contains(&config.request_timeout_ms)
            || !(1..=120_000).contains(&config.balance_timeout_ms)
            || config.logout_max_retries > 5
            || !(1..=60_000).contains(&config.logout_retry_delay_ms)
            || !(1..=3_600_000).contains(&config.attempt_timeout_ms)
            || !(1..=2_147_483_647).contains(&config.notification_poll_interval_ms)
        {
            return Err(invalid("invalid DeepSeek account deadlines or platform"));
        }
        checked_headers(&config.request_headers)?;
        checked_headers(&config.account_request_headers)?;
        Ok(config)
    }

    pub fn request_credential(
        &self,
        snapshot: &CredentialSnapshot<'_>,
        destination: &Url,
    ) -> io::Result<Option<RequestCredential>> {
        if destination.origin().ascii_serialization() != self.inference_origin
            || !destination.username().is_empty()
            || destination.password().is_some()
        {
            return Ok(None);
        }
        let Some(record) = snapshot.record("deepseek-account-platform", "default") else {
            return Ok(None);
        };
        let (token, issuer) = grant(record)?;
        if issuer != self.platform_origin || token.starts_with("dsh_mock_") {
            return Ok(None);
        }
        if self.inference_origin == "https://api.deepseek.com"
            && loopback(&Url::parse(issuer).map_err(|_| invalid("invalid account issuer"))?)
        {
            return Ok(None);
        }
        let mut value =
            HeaderValue::from_str(token).map_err(|_| invalid("invalid account grant"))?;
        value.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("x-dsh-auth-token", value);
        let revision = revision(record)?;
        let mut identity = Sha256::new();
        identity.update(issuer.as_bytes());
        identity.update([0]);
        identity.update(b"x-dsh-auth-token\0");
        identity.update(token.as_bytes());
        let identity = identity
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Some(RequestCredential {
            headers,
            identity,
            revision,
        }))
    }

    fn client(&self) -> io::Result<Client> {
        Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_millis(self.request_timeout_ms))
            .build()
            .map_err(|_| invalid("account HTTP client unavailable"))
    }

    fn headers(&self, metadata: &Metadata) -> io::Result<HeaderMap> {
        if metadata.version.len() > 256
            || metadata.locale.len() > 256
            || metadata.timezone_offset_seconds.unsigned_abs() > 86_400
        {
            return Err(invalid("invalid account client metadata"));
        }
        let mut headers = checked_headers(&self.request_headers)?;
        for (name, value) in [
            ("x-client-bundle-id", String::new()),
            (
                "x-client-platform",
                self.desktop_platform
                    .as_deref()
                    .map_or("web", |platform| {
                        if platform == "win32" {
                            "desktop-win"
                        } else {
                            "desktop-mac"
                        }
                    })
                    .into(),
            ),
            ("x-client-version", metadata.version.clone()),
            ("x-client-locale", wire_locale(&metadata.locale).into()),
            (
                "x-client-timezone-offset",
                metadata.timezone_offset_seconds.to_string(),
            ),
        ] {
            headers.insert(
                HeaderName::from_static(name),
                HeaderValue::from_str(&value)
                    .map_err(|_| invalid("invalid account client metadata"))?,
            );
        }
        Ok(headers)
    }

    async fn request(
        &self,
        client: &Client,
        path: &str,
        body: Option<&Value>,
        headers: HeaderMap,
    ) -> io::Result<Value> {
        let url = format!("{}{path}", self.platform_origin);
        let request = match body {
            Some(body) => client.post(url).json(body),
            None => client.get(url),
        };
        let mut response = request
            .headers(headers)
            .send()
            .await
            .map_err(|_| invalid("account request failed"))?;
        if !response.status().is_success() {
            return Err(invalid("account request rejected"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| invalid("account response failed"))?
        {
            if chunk.len() > 65_536usize.saturating_sub(bytes.len()) {
                return Err(invalid("account response exceeded limit"));
            }
            bytes.extend_from_slice(&chunk);
        }
        let mut value: Value =
            serde_json::from_slice(&bytes).map_err(|_| invalid("invalid account response"))?;
        if value["code"] != 0
            || value["data"]["biz_code"] != 0
            || value["data"].get("biz_data").is_none()
        {
            return Err(invalid("account protocol rejected"));
        }
        Ok(value["data"]["biz_data"].take())
    }

    fn browser_url(&self, value: &str, path: &str) -> io::Result<Url> {
        let mut url =
            Url::parse(value).map_err(|_| invalid("invalid account browser destination"))?;
        if !(url.origin().ascii_serialization() == self.platform_origin
            || self.rewrite_browser_origin && url.scheme() == "https")
            || url.path() != path
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid("invalid account browser destination"));
        }
        if self.rewrite_browser_origin {
            let base =
                Url::parse(&self.platform_origin).map_err(|_| invalid("invalid account origin"))?;
            url.set_scheme(base.scheme())
                .map_err(|_| invalid("invalid account origin"))?;
            url.set_host(base.host_str())
                .map_err(|_| invalid("invalid account origin"))?;
            url.set_port(base.port())
                .map_err(|_| invalid("invalid account origin"))?;
        }
        Ok(url)
    }

    pub(super) async fn logout(
        &self,
        record: &Value,
        metadata: &Metadata,
        stop: &mut watch::Receiver<bool>,
    ) {
        let Ok((token, issuer)) = grant(record) else {
            return;
        };
        if issuer != self.platform_origin {
            return;
        }
        let Ok(client) = self.client() else { return };
        let Ok(mut headers) = self.headers(metadata) else {
            return;
        };
        let Ok(mut token) = HeaderValue::from_str(token) else {
            return;
        };
        token.set_sensitive(true);
        headers.insert("x-dsh-auth-token", token);
        let body = json!({});
        for attempt in 0..=self.logout_max_retries {
            let request = self.request(
                &client,
                "/auth-api/v0/users/logout",
                Some(&body),
                headers.clone(),
            );
            tokio::select! {biased; _=stop.wait_for(|value|*value)=>return, result=request=>if result.is_ok(){return}}
            if attempt < self.logout_max_retries {
                tokio::select! {biased; _=stop.wait_for(|value|*value)=>return, _=tokio::time::sleep(Duration::from_millis(self.logout_retry_delay_ms.saturating_mul(1u64<<attempt)))=>{}}
            }
        }
    }
}

pub(super) fn revision(record: &Value) -> io::Result<String> {
    let (token, issuer) = grant(record)?;
    let mut hash = Sha256::new();
    hash.update(issuer.as_bytes());
    hash.update([0]);
    hash.update(token.as_bytes());
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub(super) fn grant(record: &Value) -> io::Result<(&str, &str)> {
    let payload = &record["payload"];
    let token = payload["token"]
        .as_str()
        .filter(|token| {
            !token.is_empty()
                && token.len() <= 65_536
                && token.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        })
        .ok_or_else(|| invalid("invalid account grant"))?;
    let issuer = payload["issuer"]
        .as_str()
        .ok_or_else(|| invalid("invalid account grant"))?;
    if record["kind"] != "grant"
        || payload["version"] != 1
        || Url::parse(issuer).ok().is_none_or(|url| {
            !matches!(url.scheme(), "http" | "https")
                || !plain_origin(&url)
                || url.origin().ascii_serialization() != issuer
        })
    {
        return Err(invalid("invalid account grant"));
    }
    Ok((token, issuer))
}

pub(super) fn device(credentials: &Credentials) -> io::Result<String> {
    let mut identity = None;
    credentials.modify_record(DEVICE, |current| {
        let value = match current {
            Some(value) => value.clone(),
            None => json!({"kind":"grant","payload":{"id":Uuid::new_v4().to_string()}}),
        };
        let id = value["payload"]["id"]
            .as_str()
            .filter(|id| Uuid::parse_str(id).is_ok())
            .ok_or_else(|| invalid("invalid account device identity"))?;
        if value["kind"] != "grant" {
            return Err(invalid("invalid account device identity"));
        }
        identity = Some(id.to_owned());
        Ok(Some(value))
    })?;
    identity.ok_or_else(|| invalid("account device identity unavailable"))
}

pub(super) struct Authorized {
    pub record: Value,
    pub completion: Url,
    pub callback: TcpStream,
    pub initial_profile: Option<Value>,
}

pub(super) async fn authorize(
    config: &Config,
    device: &str,
    metadata: &Metadata,
    login_source: &str,
    cancel: &mut watch::Receiver<bool>,
    notice: impl Fn(Value),
) -> io::Result<Authorized> {
    let client = config.client()?;
    let headers = config.headers(metadata)?;
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let callback = Url::parse(&format!("http://{}/oauth/callback", listener.local_addr()?))
        .map_err(|_| invalid("invalid account callback"))?;
    let verifier = random_secret();
    let state = random_secret();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut authorize_id = None;
    let mut pending_callback = None;
    let flow = async {
        let initialized=config.request(&client,"/auth-api/v0/dsh/auth_init",Some(&json!({"code_challenge":challenge,"code_challenge_method":"S256","state":state,"redirect_uri":callback.as_str(),"locale":wire_locale(&metadata.locale),"login_source":login_source})),headers.clone()).await?;
        let authorize =
            config.browser_url(nonempty(&initialized["authorize_url"])?, "/dsh/authorize")?;
        let id = nonempty(&initialized["authorize_id"])?;
        authorize_id = Some(id.to_owned());
        let seconds = initialized["expires_in"]
            .as_f64()
            .filter(|value| value.is_finite() && *value > 0.0)
            .ok_or_else(|| invalid("invalid account expiry"))?;
        let ttl = Duration::from_secs_f64(seconds.min(config.attempt_timeout_ms as f64 / 1000.0));
        notice(
            json!({"message":"Open the browser to sign in with DeepSeek.","url":authorize.as_str(),"phase":"waiting-browser"}),
        );
        tokio::time::timeout(ttl,async {
            let (code,stream)=receive_callback(&listener,&callback,&state).await?;
            pending_callback=Some(stream);
            notice(json!({"message":"Completing DeepSeek sign-in.","phase":"exchanging"}));
            let result=config.request(&client,"/auth-api/v0/dsh/auth_exchange",Some(&json!({"code":code,"code_verifier":verifier,"redirect_uri":callback.as_str(),"device_id":device,"device_model":format!("{}-{}",platform(),architecture()),"os_version":os_version()})),headers.clone()).await;
            let validated=result.and_then(|result|{
                let token=nonempty(&result["token"])?;
                let record=json!({"kind":"grant","payload":{"version":1,"token":token,"issuer":config.platform_origin}});grant(&record)?;
                let mut completion=config.browser_url(nonempty(&result["authorized_url"])? ,"/dsh/authorized")?;
                completion.query_pairs_mut().append_pair("login_source",login_source);
                let initial_profile = result.get("user").and_then(details::initial_profile);
                Ok((record,completion,initial_profile))
            });
            validated.map(|(record,completion,initial_profile)|Authorized{record,completion,initial_profile,callback:pending_callback.take().expect("validated callback owns its stream")})
        }).await.map_err(|_|invalid("account authorization expired"))?
    };
    let result = tokio::select! {biased; _=cancel.wait_for(|value|*value)=>Err(invalid("account authorization cancelled")), result=tokio::time::timeout(Duration::from_millis(config.attempt_timeout_ms),flow)=>result.unwrap_or_else(|_|Err(invalid("account authorization expired")))};
    if result.is_err() {
        if let Some(mut stream) = pending_callback {
            reply(&mut stream, 204, None).await;
        }
        if let Some(id) = authorize_id {
            let _ = config
                .request(
                    &client,
                    "/auth-api/v0/dsh/auth_cancel",
                    Some(&json!({"authorize_id":id,"code_verifier":verifier})),
                    headers,
                )
                .await;
        }
    }
    result
}

pub(super) async fn reply(stream: &mut TcpStream, status: u16, location: Option<&str>) {
    let reason = match status {
        302 => "Found",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "No Content",
    };
    let location = location
        .map(|url| format!("Location: {url}\r\n"))
        .unwrap_or_default();
    let response=format!("HTTP/1.1 {status} {reason}\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: 0\r\n{location}\r\n");
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        stream.write_all(response.as_bytes()).await?;
        stream.shutdown().await
    })
    .await;
}

async fn receive_callback(
    listener: &TcpListener,
    callback: &Url,
    state: &str,
) -> io::Result<(String, TcpStream)> {
    loop {
        let (mut stream, peer) = listener.accept().await?;
        if !peer.ip().is_loopback() {
            continue;
        }
        let request = tokio::time::timeout(Duration::from_secs(5), async {
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|value| value == b"\r\n\r\n") {
                let count = stream.read(&mut chunk).await?;
                if count == 0 || request.len() + count > 8192 {
                    return Err(invalid("invalid account callback"));
                }
                request.extend_from_slice(&chunk[..count]);
            }
            Ok::<_, io::Error>(request)
        })
        .await;
        let code = request
            .ok()
            .and_then(Result::ok)
            .and_then(|request| callback_code(&request, callback, state));
        if let Some(code) = code {
            return Ok((code, stream));
        }
        reply(&mut stream, 400, None).await;
    }
}

fn callback_code(request: &[u8], callback: &Url, state: &str) -> Option<String> {
    let text = std::str::from_utf8(request).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split_whitespace();
    if first.next()? != "GET" {
        return None;
    }
    let target = first.next()?;
    if !target.starts_with('/')
        || target.starts_with("//")
        || first.next()? != "HTTP/1.1"
        || first.next().is_some()
    {
        return None;
    }
    let mut host = None;
    for line in lines.take_while(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("host") {
            if host.is_some() {
                return None;
            }
            host = Some(value.trim());
        }
    }
    let expected = format!("{}:{}", callback.host_str()?, callback.port()?);
    if host? != expected {
        return None;
    }
    let url = callback.join(target).ok()?;
    if url.origin() != callback.origin()
        || url.path() != "/oauth/callback"
        || url.fragment().is_some()
    {
        return None;
    }
    let mut codes = Vec::new();
    let mut states = Vec::new();
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "code" => codes.push(value.into_owned()),
            "state" => states.push(value.into_owned()),
            _ => {}
        }
    }
    if codes.len() != 1 || states.len() != 1 || codes[0].is_empty() {
        return None;
    }
    let expected = Sha256::digest(state.as_bytes());
    let actual = Sha256::digest(states[0].as_bytes());
    if expected
        .iter()
        .zip(actual.iter())
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        != 0
    {
        return None;
    }
    codes.pop()
}

fn random_secret() -> String {
    // Three independent UUIDs supply more than 256 random bits before SHA-256 extraction.
    let mut hash = Sha256::new();
    for _ in 0..3 {
        hash.update(Uuid::new_v4().as_bytes());
    }
    URL_SAFE_NO_PAD.encode(hash.finalize())
}
fn platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        std::env::consts::OS
    }
}
fn architecture() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        value => value,
    }
}
fn os_version() -> String {
    format!(
        "{} {}",
        platform(),
        os_release().unwrap_or_else(|| "unknown".into())
    )
}

#[cfg(windows)]
fn os_release() -> Option<String> {
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(version: *mut OSVERSIONINFOW) -> i32;
    }
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // RtlGetVersion writes one initialized, correctly sized OSVERSIONINFOW.
    (unsafe { RtlGetVersion(&mut version) } == 0).then(|| {
        format!(
            "{}.{}.{}",
            version.dwMajorVersion, version.dwMinorVersion, version.dwBuildNumber
        )
    })
}

#[cfg(target_os = "linux")]
fn os_release() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .map(|value| value.trim().to_owned())
}

#[cfg(target_os = "macos")]
fn os_release() -> Option<String> {
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const std::ffi::c_char,
            old: *mut std::ffi::c_void,
            length: *mut usize,
            new: *mut std::ffi::c_void,
            new_length: usize,
        ) -> std::ffi::c_int;
    }
    let mut bytes = [0u8; 256];
    let mut length = bytes.len();
    // The fixed kernel string is read into a bounded writable buffer; no new value is supplied.
    if unsafe {
        sysctlbyname(
            c"kern.osrelease".as_ptr(),
            bytes.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || length > bytes.len()
    {
        return None;
    }
    std::str::from_utf8(&bytes[..length])
        .ok()
        .map(|value| value.trim_end_matches('\0').to_owned())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn os_release() -> Option<String> {
    None
}
fn wire_locale(locale: &str) -> &'static str {
    if locale
        .split(['-', '_'])
        .next()
        .is_some_and(|value| value.eq_ignore_ascii_case("zh"))
    {
        "zh_CN"
    } else {
        "en_US"
    }
}
fn nonempty(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= 65_536)
        .ok_or_else(|| invalid("invalid account response"))
}
fn loopback(url: &Url) -> bool {
    matches!(
        url.host_str(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    )
}
fn plain_origin(url: &Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
}
fn origin(value: &str, allow_loopback_http: bool) -> io::Result<String> {
    let url = Url::parse(value).map_err(|_| invalid("invalid account origin"))?;
    if !plain_origin(&url)
        || !(url.scheme() == "https"
            || allow_loopback_http && url.scheme() == "http" && loopback(&url))
    {
        return Err(invalid("invalid account origin"));
    }
    Ok(url.origin().ascii_serialization())
}
fn checked_headers(values: &BTreeMap<String, String>) -> io::Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (name, value) in values {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| invalid("invalid account headers"))?;
        if matches!(
            name.as_str(),
            "authorization"
                | "x-dsh-auth-token"
                | "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "content-type"
        ) || headers.contains_key(&name)
        {
            return Err(invalid("reserved or duplicate account header"));
        }
        let mut value =
            HeaderValue::from_str(value).map_err(|_| invalid("invalid account headers"))?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    Ok(headers)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notification_poll_interval_matches_the_browser_timer_bounds() {
        assert_eq!(Config::default().notification_poll_interval_ms, 600_000);
        for value in [json!(0), json!(2_147_483_648u64), json!(1.5), Value::Null] {
            assert!(Config::parse(json!({"notificationPollIntervalMs":value})).is_err());
        }
        assert_eq!(
            Config::parse(json!({"notificationPollIntervalMs":2_147_483_647}))
                .unwrap()
                .notification_poll_interval_ms,
            2_147_483_647
        );
    }

    #[test]
    fn account_destinations_and_callback_are_bound() {
        assert!(Config::parse(
            json!({"platformOrigin":"http://example.com","allowLoopbackHttp":true})
        )
        .is_err());
        let config = Config::parse(
            json!({"platformOrigin":"http://127.0.0.1:1234","allowLoopbackHttp":true}),
        )
        .unwrap();
        assert!(config
            .browser_url("https://evil.test/dsh/authorize", "/dsh/authorize")
            .is_err());
        assert!(config
            .browser_url("http://127.0.0.1:1234/elsewhere", "/dsh/authorize")
            .is_err());
        let callback = Url::parse("http://127.0.0.1:4321/oauth/callback").unwrap();
        let request =
            b"GET /oauth/callback?code=c&state=s HTTP/1.1\r\nHost: 127.0.0.1:4321\r\n\r\n";
        assert_eq!(callback_code(request, &callback, "s").as_deref(), Some("c"));
        assert!(callback_code(request, &callback, "wrong").is_none());
        assert!(callback_code(
            b"GET /oauth/callback?code=c&state=s&state=s HTTP/1.1\r\nHost: 127.0.0.1:4321\r\n\r\n",
            &callback,
            "s"
        )
        .is_none());
        assert!(callback_code(
            b"GET /oauth/callback?code=c&state=s HTTP/1.1\r\nHost: attacker.test\r\n\r\n",
            &callback,
            "s"
        )
        .is_none());
        assert_eq!(random_secret().len(), 43);
        assert_ne!(random_secret(), random_secret());
    }
    #[test]
    fn account_headers_and_grants_reject_credential_confusion() {
        assert!(Config::parse(json!({"requestHeaders":{"Authorization":"secret"}})).is_err());
        assert!(Config::parse(json!({"requestHeaders":{"X-Test":"a","x-test":"b"}})).is_err());
        assert!(grant(&json!({"kind":"api-key","key":"x"})).is_err());
        assert!(grant(&json!({"kind":"grant","payload":{"version":1,"token":"secret\n","issuer":"https://platform.deepseek.com"}})).is_err());
        let value = json!({"kind":"grant","payload":{"version":1,"token":"secret","issuer":"https://platform.deepseek.com"}});
        assert_eq!(revision(&value).unwrap().len(), 64);
        let mut changed = value.clone();
        changed["payload"]["token"] = json!("other");
        assert_ne!(revision(&value).unwrap(), revision(&changed).unwrap());
    }

    #[test]
    fn account_release_checks_the_actual_destination_and_issuer() {
        let directory = tempfile::tempdir().unwrap();
        let credentials = Credentials::open(directory.path()).unwrap();
        let config = Config::parse(json!({"platformOrigin":"http://127.0.0.1:1234", "inferenceOrigin":"http://127.0.0.1:5678", "allowLoopbackHttp":true})).unwrap();
        let record = json!({"kind":"grant","payload":{"version":1,"token":"account-token","issuer":"http://127.0.0.1:1234"}});
        credentials
            .modify_record(KEY, |_| Ok(Some(record.clone())))
            .unwrap();
        let destination = Url::parse("http://127.0.0.1:5678/anthropic/v1/messages").unwrap();
        let snapshot = credentials.snapshot();
        let released = config
            .request_credential(&snapshot, &destination)
            .unwrap()
            .unwrap();
        assert_eq!(released.headers["x-dsh-auth-token"], "account-token");
        assert!(released.headers["x-dsh-auth-token"].is_sensitive());
        assert_eq!(released.revision, revision(&record).unwrap());
        for url in [
            "https://api.deepseek.com/anthropic/v1/messages",
            "http://127.0.0.1:5679/models",
            "http://user@127.0.0.1:5678/models",
        ] {
            assert!(config
                .request_credential(&snapshot, &Url::parse(url).unwrap())
                .unwrap()
                .is_none());
        }
        let mut changed = record.clone();
        changed["payload"]["issuer"] = json!("https://platform.deepseek.com");
        credentials
            .modify_record(KEY, |_| Ok(Some(changed)))
            .unwrap();
        assert!(config
            .request_credential(&credentials.snapshot(), &destination)
            .unwrap()
            .is_none());
        let mut changed = record;
        changed["payload"]["token"] = json!("dsh_mock_never_release");
        credentials
            .modify_record(KEY, |_| Ok(Some(changed)))
            .unwrap();
        assert!(config
            .request_credential(&credentials.snapshot(), &destination)
            .unwrap()
            .is_none());
        assert!(Config::parse(
            json!({"inferenceOrigin":"http://external.example","allowLoopbackHttp":true})
        )
        .is_err());
    }
}
