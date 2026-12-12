//! Export and download the chat history of one captured DeepSeek account sign-in.

use super::{grant, revision, Config, Metadata};
use reqwest::{header::HeaderMap, Client, Url};
use serde_json::{json, Value};
use std::{future::Future, io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    sync::watch,
    time::{sleep, Instant},
};

const MAX_RESPONSE_BYTES: usize = 65_536;
const DOWNLOAD_PROGRESS_BYTES: u64 = 1024 * 1024;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Deployment-owned bounds for obtaining one account export.
pub(crate) struct ChatHistoryOptions {
    pub max_bytes: u64,
    pub poll_interval_ms: u64,
    pub wait_timeout_ms: u64,
}

/// Safe account import failure without response payloads, URLs, or credentials.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ChatHistoryError {
    pub reason: &'static str,
    pub message: &'static str,
}

impl std::fmt::Display for ChatHistoryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message)
    }
}

impl std::error::Error for ChatHistoryError {}

/// Metadata of the staged archive after its complete bounded download.
pub(crate) struct ChatHistoryOutcome {
    pub exported_at: u64,
    pub reused: bool,
    pub received: u64,
}

/// Account requests remain bound to their captured grant across polling and download.
pub(crate) struct ChatHistoryAccess {
    client: Client,
    download_client: Client,
    origin: String,
    headers: HeaderMap,
    revision: String,
    authorization: Arc<super::super::Runtime>,
    revoked: watch::Receiver<u64>,
    stopped: watch::Receiver<bool>,
    config: Config,
    allow_loopback_http: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Requested {
    Created,
    Exists,
    NoChatUser,
}

enum Task {
    Waiting,
    Retry,
    NoChatUser,
    Finished { url: Url, exported_at: u64 },
}

enum HttpError {
    Expired,
    Rejected,
}

impl ChatHistoryAccess {
    /// Capture request identity and credential headers without releasing the stored grant.
    pub(in super::super) fn open(
        config: Config,
        record: &Value,
        metadata: Metadata,
        authorization: Arc<super::super::Runtime>,
        revoked: watch::Receiver<u64>,
    ) -> io::Result<Self> {
        let (token, issuer) = grant(record)?;
        if issuer != config.platform_origin {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "account issuer mismatch",
            ));
        }
        let headers = config
            .detail_headers(&metadata, token)
            .map_err(|_| io::Error::other("invalid account export request identity"))?;
        let client = config.client()?;
        let download_client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_millis(config.request_timeout_ms))
            .read_timeout(Duration::from_millis(config.request_timeout_ms))
            .build()
            .map_err(|_| io::Error::other("account export download client unavailable"))?;
        Ok(Self {
            client,
            download_client,
            origin: config.harness_origin.clone(),
            headers,
            revision: revision(record)?,
            stopped: authorization.stop.subscribe(),
            authorization,
            revoked,
            allow_loopback_http: config.allow_loopback_http,
            config,
        })
    }

    /// Obtain the current sign-in's export and stream it into the caller-owned staging file.
    pub async fn download<W: AsyncWrite + Unpin>(
        &mut self,
        writer: &mut W,
        options: ChatHistoryOptions,
        cancel: &mut watch::Receiver<bool>,
        mut progress: impl FnMut(Value),
    ) -> Result<ChatHistoryOutcome, ChatHistoryError> {
        if options.max_bytes == 0
            || options.poll_interval_ms == 0
            || options.wait_timeout_ms == 0
            || options.wait_timeout_ms > MAX_SAFE_INTEGER
        {
            return Err(error("account-request-failed"));
        }
        let deadline = Instant::now()
            .checked_add(Duration::from_millis(options.wait_timeout_ms))
            .ok_or_else(|| error("account-request-failed"))?;
        self.current().await?;
        progress(json!({"type":"export","state":"requesting"}));
        let mut requested = self.request_export(cancel).await?;
        let mut requested_again = false;
        loop {
            if requested == Requested::NoChatUser {
                return Err(error("no-chat-account"));
            }
            match self.read_export(cancel).await? {
                Task::Finished { url, exported_at } => {
                    let received = self
                        .download_archive(writer, url, options.max_bytes, cancel, &mut progress)
                        .await?;
                    return Ok(ChatHistoryOutcome {
                        exported_at,
                        reused: requested == Requested::Exists,
                        received,
                    });
                }
                Task::NoChatUser => return Err(error("no-chat-account")),
                Task::Retry => {
                    if requested_again {
                        return Err(error("export-failed"));
                    }
                    requested_again = true;
                    requested = self.request_export(cancel).await?;
                }
                Task::Waiting => {
                    progress(json!({"type":"export","state":"waiting"}));
                    let interval = Duration::from_millis(options.poll_interval_ms);
                    if Instant::now()
                        .checked_add(interval)
                        .is_none_or(|next| next > deadline)
                    {
                        return Err(error("export-timeout"));
                    }
                    self.wait(sleep(interval), cancel).await?;
                }
            }
        }
    }

    async fn request_export(
        &mut self,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Requested, ChatHistoryError> {
        let (code, _) = self.account("/api/v0/chat_history/export", cancel).await?;
        parse_requested(code)
    }

    async fn read_export(
        &mut self,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Task, ChatHistoryError> {
        let (code, body) = self
            .account("/api/v0/chat_history/download", cancel)
            .await?;
        parse_task(code, &body, self.allow_loopback_http)
    }

    async fn account(
        &mut self,
        path: &'static str,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(i64, Value), ChatHistoryError> {
        self.current().await?;
        let request = self
            .client
            .get(format!("{}{path}", self.origin))
            .headers(self.headers.clone());
        let result = self.wait(account_answer(request), cancel).await?;
        let value = match result {
            Ok(value) => value,
            Err(HttpError::Expired) => {
                let _ = self
                    .authorization
                    .reject_deepseek_account(&self.revision)
                    .await;
                return Err(error("signed-out"));
            }
            Err(HttpError::Rejected) => return Err(error("account-request-failed")),
        };
        self.current().await?;
        Ok(value)
    }

    async fn current(&self) -> Result<(), ChatHistoryError> {
        if *self.stopped.borrow()
            || self.authorization.settings.snapshot().deepseek_account() != self.config
            || self.revoked.has_changed().unwrap_or(true)
        {
            return Err(error("signed-out"));
        }
        let credentials = Arc::clone(&self.authorization.credentials);
        let captured = self.revision.clone();
        let issuer = self.config.platform_origin.clone();
        let unchanged = tokio::task::spawn_blocking(move || {
            let snapshot = credentials.snapshot();
            let Some(record) = snapshot.record("deepseek-account-platform", "default") else {
                return false;
            };
            grant(record).is_ok_and(|(_, current_issuer)| current_issuer == issuer)
                && revision(record).is_ok_and(|revision| revision == captured)
        })
        .await
        .map_err(|_| error("signed-out"))?;
        if !unchanged
            || *self.stopped.borrow()
            || self.revoked.has_changed().unwrap_or(true)
            || self.authorization.settings.snapshot().deepseek_account() != self.config
        {
            return Err(error("signed-out"));
        }
        Ok(())
    }

    async fn wait<T>(
        &mut self,
        work: impl Future<Output = T>,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<T, ChatHistoryError> {
        if *cancel.borrow() {
            return Err(error("cancelled"));
        }
        if self.revoked.has_changed().unwrap_or(true) {
            return Err(error("signed-out"));
        }
        if *self.stopped.borrow() {
            return Err(error("cancelled"));
        }
        tokio::select! {
            biased;
            _ = cancel.wait_for(|value| *value) => Err(error("cancelled")),
            _ = self.stopped.wait_for(|value| *value) => Err(error("cancelled")),
            _ = self.revoked.changed() => Err(error("signed-out")),
            value = work => Ok(value),
        }
    }

    async fn download_archive<W: AsyncWrite + Unpin>(
        &mut self,
        writer: &mut W,
        url: Url,
        max_bytes: u64,
        cancel: &mut watch::Receiver<bool>,
        progress: &mut impl FnMut(Value),
    ) -> Result<u64, ChatHistoryError> {
        self.current().await?;
        // A signed URL authorizes the download independently of the account.
        let request = self.download_client.get(url);
        let mut response = self
            .wait(request.send(), cancel)
            .await?
            .map_err(|_| error("download-failed"))?;
        if !response.status().is_success() {
            return Err(error("download-failed"));
        }
        let total = response.content_length();
        if total.is_some_and(|total| total > max_bytes) {
            return Err(error("too-large"));
        }
        let mut received = 0u64;
        let mut reported = 0u64;
        progress(json!({"type":"download","received":received,"total":total}));
        loop {
            let next = self
                .wait(response.chunk(), cancel)
                .await?
                .map_err(|_| error("download-failed"))?;
            let Some(chunk) = next else { break };
            received = received
                .checked_add(chunk.len() as u64)
                .filter(|count| *count <= max_bytes)
                .ok_or_else(|| error("too-large"))?;
            self.wait(writer.write_all(&chunk), cancel)
                .await?
                .map_err(|_| error("staging-failed"))?;
            if received - reported >= DOWNLOAD_PROGRESS_BYTES {
                reported = received;
                progress(json!({"type":"download","received":received,"total":total}));
            }
        }
        if total.is_some_and(|total| total != received) {
            return Err(error("download-failed"));
        }
        self.current().await?;
        self.wait(writer.flush(), cancel)
            .await?
            .map_err(|_| error("staging-failed"))?;
        if received != reported {
            progress(json!({"type":"download","received":received,"total":total}));
        }
        Ok(received)
    }
}

async fn account_answer(request: reqwest::RequestBuilder) -> Result<(i64, Value), HttpError> {
    let mut response = request.send().await.map_err(|_| HttpError::Rejected)?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(HttpError::Expired);
    }
    if !response.status().is_success() {
        return Err(HttpError::Rejected);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| HttpError::Rejected)? {
        if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(bytes.len()) {
            return Err(HttpError::Rejected);
        }
        bytes.extend_from_slice(&chunk);
    }
    let mut answer: Value = serde_json::from_slice(&bytes).map_err(|_| HttpError::Rejected)?;
    if answer["code"].as_i64() == Some(40003) {
        return Err(HttpError::Expired);
    }
    if answer["code"].as_i64() != Some(0) || answer["data"].get("biz_data").is_none() {
        return Err(HttpError::Rejected);
    }
    let code = answer["data"]["biz_code"]
        .as_i64()
        .ok_or(HttpError::Rejected)?;
    Ok((code, answer["data"]["biz_data"].take()))
}

fn parse_requested(code: i64) -> Result<Requested, ChatHistoryError> {
    match code {
        0 => Ok(Requested::Created),
        1 => Ok(Requested::NoChatUser),
        2 => Ok(Requested::Exists),
        _ => Err(error("account-request-failed")),
    }
}

fn parse_task(
    code: i64,
    value: &Value,
    allow_loopback_http: bool,
) -> Result<Task, ChatHistoryError> {
    match code {
        1 => return Ok(Task::NoChatUser),
        2 | 3 => return Ok(Task::Retry),
        0 => {}
        _ => return Err(error("account-request-failed")),
    }
    match value["status"].as_str() {
        Some("INIT" | "PENDING") => Ok(Task::Waiting),
        Some("FAILED") => Ok(Task::Retry),
        Some("FINISHED") => {
            let url = value["history_download_url"]
                .as_str()
                .and_then(|url| Url::parse(url).ok())
                .filter(|url| fetchable(url, allow_loopback_http))
                .ok_or_else(|| error("account-request-failed"))?;
            let exported_at = value["exported_at"]
                .as_u64()
                .and_then(|time| time.checked_mul(1000))
                .filter(|time| *time <= MAX_SAFE_INTEGER)
                .ok_or_else(|| error("account-request-failed"))?;
            Ok(Task::Finished { url, exported_at })
        }
        _ => Err(error("account-request-failed")),
    }
}

fn fetchable(url: &Url, allow_loopback_http: bool) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && (url.scheme() == "https"
            || (allow_loopback_http && url.scheme() == "http" && super::loopback(url)))
}

fn error(reason: &'static str) -> ChatHistoryError {
    let message = match reason {
        "signed-out" => {
            "No DeepSeek account is signed in, or the sign-in changed during the import."
        }
        "no-chat-account" => "The account has no DeepSeek chat history.",
        "export-failed" => "DeepSeek could not finish the chat history export.",
        "export-timeout" => "DeepSeek did not finish the chat history export before the deadline.",
        "download-failed" => "The chat history export download failed.",
        "too-large" => "The chat history export exceeds the configured upload limit.",
        "staging-failed" => "The chat history export could not be written to the staging file.",
        "cancelled" => "The chat history import was cancelled.",
        _ => "A request to the DeepSeek account API failed.",
    };
    ChatHistoryError { reason, message }
}

#[cfg(test)]
mod tests {
    use super::super::super::super::{
        authorization::Runtime,
        credentials::Credentials,
        deepseek_account_catalog,
        profile::{Selection, Settings},
    };
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::broadcast,
    };

    fn envelope(code: i64, body: Value) -> String {
        json!({"code":0,"data":{"biz_code":code,"biz_data":body}}).to_string()
    }

    async fn server(
        responses: Vec<(u16, String)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).await.unwrap();
                    assert_ne!(count, 0);
                    request.extend_from_slice(&buffer[..count]);
                    assert!(request.len() < 16 * 1024);
                }
                requests.push(String::from_utf8(request).unwrap());
                stream.write_all(
                    format!("HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()
                ).await.unwrap();
            }
            requests
        });
        (origin, task)
    }

    fn runtime(origin: &str) -> (tempfile::TempDir, Arc<Runtime>, Arc<Credentials>) {
        let profile = tempfile::tempdir().unwrap();
        let config = json!({"platformOrigin":origin,"harnessOrigin":origin,"inferenceOrigin":origin,
            "allowLoopbackHttp":true,"requestHeaders":{"cookie":"account-only=yes","x-client-version":"spoofed"},
            "accountRequestHeaders":{"x-private-deployment":"account-only"}});
        std::fs::write(
            profile.path().join("settings.yaml"),
            json!({"deepseek-account":config}).to_string(),
        )
        .unwrap();
        let credentials = Arc::new(Credentials::open(profile.path()).unwrap());
        credentials.modify_record(super::super::KEY, |_| {
            Ok(Some(json!({"kind":"grant","payload":{"version":1,"token":"fixture-token","issuer":origin}})))
        }).unwrap();
        let settings =
            Arc::new(Settings::open(profile.path(), Selection::new("fixture", "fixture")).unwrap());
        let runtime = Runtime::new(
            Arc::clone(&credentials),
            settings,
            broadcast::channel(16).0,
            deepseek_account_catalog::Runtime::new(),
        );
        (profile, runtime, credentials)
    }

    fn options() -> ChatHistoryOptions {
        ChatHistoryOptions {
            max_bytes: 1024,
            poll_interval_ms: 1,
            wait_timeout_ms: 10_000,
        }
    }

    #[test]
    fn task_parser_pins_codes_versions_and_signed_link_policy() {
        assert!(parse_requested(0).is_ok());
        assert!(parse_requested(1).is_ok());
        assert!(parse_requested(2).is_ok());
        assert!(parse_requested(3).is_err());
        assert!(matches!(
            parse_task(0, &json!({"status":"INIT"}), false).unwrap(),
            Task::Waiting
        ));
        assert!(matches!(
            parse_task(0, &json!({"status":"FAILED"}), false).unwrap(),
            Task::Retry
        ));
        for code in [2, 3] {
            assert!(matches!(
                parse_task(code, &Value::Null, false).unwrap(),
                Task::Retry
            ));
        }
        let valid = json!({"status":"FINISHED","history_download_url":"https://cdn.example.test/archive.zip?signature=opaque","exported_at":123});
        let Task::Finished { exported_at, .. } = parse_task(0, &valid, false).unwrap() else {
            panic!("finished task")
        };
        assert_eq!(exported_at, 123000);
        for url in [
            "http://cdn.example.test/archive.zip",
            "https://user:pass@cdn.example.test/a",
            "file:///a",
            "http://127.0.0.1:12/a",
        ] {
            let mut value = valid.clone();
            value["history_download_url"] = json!(url);
            assert!(parse_task(0, &value, false).is_err());
        }
        let mut local = valid.clone();
        local["history_download_url"] = json!("http://127.0.0.1:12/a");
        assert!(parse_task(0, &local, true).is_ok());
        for time in [json!(-1), json!(1.5), json!(u64::MAX)] {
            let mut value = valid.clone();
            value["exported_at"] = time;
            assert!(parse_task(0, &value, false).is_err());
        }
    }

    #[tokio::test]
    async fn captured_account_polls_and_downloads_without_forwarding_credentials() {
        let (cdn, downloaded) = server(vec![(200, "PK-export-bytes".into())]).await;
        let (origin, requested)=server(vec![
            (200,envelope(2,Value::Null)),
            (200,envelope(0,json!({"status":"PENDING"}))),
            (200,envelope(0,json!({"status":"FINISHED","history_download_url":format!("{cdn}/signed.zip"),"exported_at":123}))),
        ]).await;
        let (_profile, runtime, _credentials) = runtime(&origin);
        let mut access = runtime
            .open_deepseek_chat_export(Metadata::default())
            .await
            .unwrap()
            .unwrap();
        let (_cancel, mut cancel) = watch::channel(false);
        let mut bytes = Vec::new();
        let mut progress = Vec::new();
        let result = access
            .download(&mut bytes, options(), &mut cancel, |event| {
                progress.push(event)
            })
            .await
            .unwrap();
        assert_eq!(bytes, b"PK-export-bytes");
        assert!(result.reused);
        assert_eq!(result.exported_at, 123000);
        assert_eq!(result.received, b"PK-export-bytes".len() as u64);
        assert_eq!(progress[0], json!({"type":"export","state":"requesting"}));
        assert!(progress.contains(&json!({"type":"export","state":"waiting"})));
        let account = requested.await.unwrap();
        assert_eq!(account.len(), 3);
        assert!(account[0].starts_with("GET /api/v0/chat_history/export HTTP/1.1"));
        assert!(account[1].starts_with("GET /api/v0/chat_history/download HTTP/1.1"));
        for request in account {
            let request = request.to_ascii_lowercase();
            assert!(request.contains("x-dsh-auth-token: fixture-token"));
            assert!(request.contains("cookie: account-only=yes"));
            assert!(!request.contains("spoofed"));
        }
        let download = downloaded.await.unwrap();
        assert!(download[0].starts_with("GET /signed.zip HTTP/1.1"));
        assert!(!download[0]
            .to_ascii_lowercase()
            .contains("x-dsh-auth-token"));
        assert!(!download[0].to_ascii_lowercase().contains("cookie:"));
        assert!(!download[0]
            .to_ascii_lowercase()
            .contains("x-private-deployment"));
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn a_failed_task_is_requested_only_once_more() {
        let (origin, requested) = server(vec![
            (200, envelope(0, Value::Null)),
            (200, envelope(0, json!({"status":"FAILED"}))),
            (200, envelope(0, Value::Null)),
            (200, envelope(3, Value::Null)),
        ])
        .await;
        let (_profile, runtime, _credentials) = runtime(&origin);
        let mut access = runtime
            .open_deepseek_chat_export(Metadata::default())
            .await
            .unwrap()
            .unwrap();
        let (_cancel, mut cancel) = watch::channel(false);
        let error = access
            .download(&mut Vec::new(), options(), &mut cancel, |_| {})
            .await
            .err()
            .unwrap();
        assert_eq!(error.reason, "export-failed");
        assert_eq!(requested.await.unwrap().len(), 4);
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn cancellation_and_replaced_grants_stop_before_the_next_account_request() {
        for replaced in [false, true] {
            let (origin, requested) = server(vec![
                (200, envelope(0, Value::Null)),
                (200, envelope(0, json!({"status":"PENDING"}))),
            ])
            .await;
            let (_profile, runtime, credentials) = runtime(&origin);
            let mut access = runtime
                .open_deepseek_chat_export(Metadata::default())
                .await
                .unwrap()
                .unwrap();
            let (cancelled, mut cancel) = watch::channel(false);
            let error=access.download(&mut Vec::new(),options(),&mut cancel,|event|{
                if event["state"]=="waiting" {
                    if replaced {
                        credentials.modify_record(super::super::KEY, |_| {
                            Ok(Some(json!({"kind":"grant","payload":{"version":1,"token":"replacement-token","issuer":origin}})))
                        }).unwrap();
                        runtime.deepseek_changed();
                    } else {
                        cancelled.send_replace(true);
                    }
                }
            }).await.err().unwrap();
            assert_eq!(
                error.reason,
                if replaced { "signed-out" } else { "cancelled" }
            );
            assert_eq!(requested.await.unwrap().len(), 2);
            runtime.shutdown().await;
        }
    }

    #[tokio::test]
    async fn expired_account_rejects_only_its_captured_credential() {
        let (origin, requested) = server(vec![(401, "{}".into())]).await;
        let (_profile, runtime, credentials) = runtime(&origin);
        let mut access = runtime
            .open_deepseek_chat_export(Metadata::default())
            .await
            .unwrap()
            .unwrap();
        let (_cancel, mut cancel) = watch::channel(false);
        let error = access
            .download(&mut Vec::new(), options(), &mut cancel, |_| {})
            .await
            .err()
            .unwrap();
        assert_eq!(error.reason, "signed-out");
        assert!(credentials
            .snapshot()
            .record("deepseek-account-platform", "default")
            .is_none());
        assert_eq!(requested.await.unwrap().len(), 1);
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn declared_download_limit_is_enforced_before_staging() {
        let (cdn, downloaded) = server(vec![(200, "archive-too-large".into())]).await;
        let (origin,requested)=server(vec![
            (200,envelope(0,Value::Null)),
            (200,envelope(0,json!({"status":"FINISHED","history_download_url":format!("{cdn}/signed.zip"),"exported_at":0}))),
        ]).await;
        let (_profile, runtime, _credentials) = runtime(&origin);
        let mut access = runtime
            .open_deepseek_chat_export(Metadata::default())
            .await
            .unwrap()
            .unwrap();
        let (_cancel, mut cancel) = watch::channel(false);
        let mut bytes = Vec::new();
        let mut limits = options();
        limits.max_bytes = 3;
        let error = access
            .download(&mut bytes, limits, &mut cancel, |_| {})
            .await
            .err()
            .unwrap();
        assert_eq!(error.reason, "too-large");
        assert!(bytes.is_empty());
        assert_eq!(requested.await.unwrap().len(), 2);
        assert_eq!(downloaded.await.unwrap().len(), 1);
        runtime.shutdown().await;
    }
}
