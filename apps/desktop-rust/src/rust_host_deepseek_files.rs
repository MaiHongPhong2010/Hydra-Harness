//! Bounded DeepSeek Files uploads and private, credential-scoped request-image reuse.

use cap_std::{
    ambient_authority,
    fs::{Dir, DirBuilder},
};
use futures_util::{stream, StreamExt, TryStreamExt};
use reqwest::{header::HeaderMap, Client, Method, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fmt, io,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex as AsyncMutex;

use super::{documents, request_image::RequestImage};

pub(super) const BETA: &str = "files-api-2025-04-14";
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_INDEX_BYTES: u64 = 8 * 1024 * 1024;
const INDEX: &str = "files-v3.json";
const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Clone)]
pub(super) struct Policy {
    pub expires_after_seconds: u64,
    pub refresh_margin_seconds: u64,
    pub quota_cleanup_batch: usize,
    pub upload_concurrency: usize,
    pub upload_timeout_ms: f64,
    pub upload_max_retries: usize,
    pub upload_retry_delay_ms: u64,
}

#[derive(Clone, Debug)]
pub(super) struct Error {
    pub code: &'static str,
    pub status: Option<u16>,
    message: String,
    retry_after_ms: u64,
}
impl Error {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            status: None,
            message: message.into(),
            retry_after_ms: 0,
        }
    }
    /// Authentication, quota and invalid image failures retain their terminal route outcome.
    pub fn inline_fallback(&self) -> bool {
        if self.code == "AUTH" && self.status == Some(403) {
            return true;
        }
        !matches!(self.code, "AUTH" | "QUOTA" | "INVALID_REQUEST" | "ABORTED")
    }
    pub fn into_io_error(self) -> io::Error {
        super::model_failure::new(self.code, self.message)
    }
    pub fn into_account_io_error(self) -> io::Error {
        if self.status == Some(401) {
            let error = super::model_failure::http_parts(
                StatusCode::UNAUTHORIZED,
                &HeaderMap::new(),
                &Value::Null,
            );
            let error = super::model_failure::with_public_message(&error, self.message);
            super::model_failure::with_code(&error, self.code)
        } else {
            self.into_io_error()
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
fn local_error(_: io::Error) -> Error {
    Error::new("FILES_API", "DeepSeek Files cache could not be updated")
}

#[derive(Clone)]
pub(super) struct Connection {
    client: Client,
    root: String,
    headers: HeaderMap,
    scope: String,
}
impl Connection {
    /// Use the exact API root derived from the selected Messages endpoint, its selected
    /// credential headers and a redirect-refusing provider client.
    pub fn new(client: Client, base: &str, headers: HeaderMap) -> io::Result<Self> {
        let mut root = Url::parse(base).map_err(io::Error::other)?;
        if !matches!(root.scheme(), "http" | "https")
            || root.host_str().is_none()
            || !root.username().is_empty()
            || root.password().is_some()
            || root.query().is_some()
            || root.fragment().is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid DeepSeek Files API root",
            ));
        }
        let path = root.path().trim_end_matches('/').to_owned();
        root.set_path(&path);
        let root = root.as_str().trim_end_matches('/').to_owned();
        let mut credential: Vec<_> = headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_bytes()))
            .collect();
        credential.sort();
        let mut digest = Sha256::new();
        digest.update(root.as_bytes());
        digest.update([0]);
        for (name, value) in credential {
            digest.update(name.as_bytes());
            digest.update([0]);
            digest.update(value);
            digest.update([0]);
        }
        let scope = digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self {
            client,
            root,
            headers,
            scope,
        })
    }
    fn url(&self, id: Option<&str>) -> Url {
        let mut url = Url::parse(&format!("{}/files", self.root)).expect("validated Files root");
        if let Some(id) = id {
            url.path_segments_mut().unwrap().push(id);
        }
        url
    }
    async fn request(
        &self,
        method: Method,
        url: Url,
        body: Option<(String, Vec<u8>)>,
    ) -> Result<Value, Error> {
        let mut request = self
            .client
            .request(method, url)
            .headers(self.headers.clone())
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", BETA);
        if let Some((content_type, body)) = body {
            request = request.header("content-type", content_type).body(body);
        }
        let mut response = request.send().await.map_err(|error| {
            Error::new(
                if error.is_timeout() {
                    "TIMEOUT"
                } else {
                    "TRANSPORT"
                },
                "DeepSeek Files API request failed",
            )
        })?;
        let status = response.status();
        let headers = response.headers().clone();
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| Error::new("TRANSPORT", "DeepSeek Files API response could not be read"))?
        {
            if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(Error::new(
                    "INVALID_RESPONSE",
                    "DeepSeek Files API response exceeds its byte limit",
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let parsed = serde_json::from_slice::<Value>(&bytes);
        if !status.is_success() {
            return Err(http_error(status, &headers, parsed.as_ref().ok()));
        }
        parsed.map_err(|_| {
            Error::new(
                "INVALID_RESPONSE",
                "DeepSeek Files API returned invalid JSON",
            )
        })
    }
    async fn upload(&self, image: &RequestImage, policy: &Policy) -> Result<Record, Error> {
        let (content_type, body) = multipart(image, policy.expires_after_seconds)?;
        let response = self
            .request(Method::POST, self.url(None), Some((content_type, body)))
            .await?;
        let file = parse_file(&response)?;
        if file.bytes != image.data.len() as u64 {
            return Err(Error::new(
                "INVALID_RESPONSE",
                "DeepSeek Files upload response does not match the submitted image",
            ));
        }
        let expires = file
            .created_at
            .checked_add(policy.expires_after_seconds.saturating_mul(1000))
            .filter(|value| *value <= MAX_SAFE)
            .ok_or_else(|| {
                Error::new(
                    "INVALID_RESPONSE",
                    "DeepSeek Files upload expiry is invalid",
                )
            })?;
        Ok(Record {
            scope: self.scope.clone(),
            attachment_id: image.attachment_id.clone(),
            variant_id: image.variant_id.clone(),
            file_id: file.id,
            bytes: file.bytes,
            created_at: file.created_at,
            expires_at: expires,
        })
    }
    async fn delete(&self, id: &str) -> Result<(), Error> {
        let response = self
            .request(Method::DELETE, self.url(Some(id)), None)
            .await?;
        if response["id"] != id || response["type"] != "file_deleted" {
            return Err(Error::new(
                "INVALID_RESPONSE",
                "DeepSeek Files API returned an invalid deletion response",
            ));
        }
        Ok(())
    }
    async fn reclaim(&self, count: usize, indexed: &HashSet<String>) -> Result<usize, Error> {
        let mut after: Option<String> = None;
        let mut cursors = HashSet::new();
        let mut oldest: Vec<File> = Vec::new();
        loop {
            let mut url = self.url(None);
            url.query_pairs_mut().append_pair("limit", "1000");
            if let Some(after) = &after {
                url.query_pairs_mut().append_pair("after_id", after);
            }
            let page = self.request(Method::GET, url, None).await?;
            let files = page["data"].as_array().ok_or_else(|| {
                Error::new(
                    "INVALID_RESPONSE",
                    "DeepSeek Files API returned an invalid list",
                )
            })?;
            let more = page["has_more"].as_bool().ok_or_else(|| {
                Error::new(
                    "INVALID_RESPONSE",
                    "DeepSeek Files API returned an invalid list",
                )
            })?;
            for file in files {
                let file = parse_file(file)?;
                if file.filename.starts_with("dsh-") && indexed.contains(&file.id) {
                    oldest.push(file);
                }
            }
            oldest.sort_by_key(|file| file.created_at);
            oldest.truncate(count);
            if !more {
                break;
            }
            let next = page["last_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    Error::new(
                        "INVALID_RESPONSE",
                        "DeepSeek Files API list has no continuation",
                    )
                })?;
            if !cursors.insert(next.to_owned()) {
                return Err(Error::new(
                    "INVALID_RESPONSE",
                    "DeepSeek Files API repeated a list continuation",
                ));
            }
            after = Some(next.to_owned());
        }
        for file in &oldest {
            self.delete(&file.id).await?;
        }
        Ok(oldest.len())
    }
}

fn http_error(status: StatusCode, headers: &HeaderMap, body: Option<&Value>) -> Error {
    let detail = body
        .map(|body| {
            ["code", "type", "message"]
                .into_iter()
                .filter_map(|field| body["error"][field].as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let lower = detail.to_lowercase();
    let quota = [
        "quota",
        "storage",
        "stored files",
        "file count",
        "too many files",
        "insufficient_balance",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    let code = if matches!(status.as_u16(), 401 | 403) {
        "AUTH"
    } else if quota {
        "QUOTA"
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        "RATE_LIMIT"
    } else if status.is_server_error() {
        "SERVER"
    } else if status == StatusCode::PAYLOAD_TOO_LARGE || rejected_image(&detail) {
        "INVALID_REQUEST"
    } else {
        "FILES_API"
    };
    let mut error = Error::new(
        code,
        format!("DeepSeek Files API returned HTTP {}", status.as_u16()),
    );
    error.status = Some(status.as_u16());
    error.retry_after_ms = headers
        .get("retry-after-ms")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<f64>().ok())
        .or_else(|| {
            headers
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| {
                    value
                        .parse::<f64>()
                        .ok()
                        .map(|seconds| seconds * 1000.0)
                        .or_else(|| {
                            httpdate::parse_http_date(value)
                                .ok()
                                .and_then(|deadline| {
                                    deadline.duration_since(SystemTime::now()).ok()
                                })
                                .map(|delay| delay.as_secs_f64() * 1000.0)
                        })
                })
        })
        .filter(|delay| delay.is_finite() && *delay > 0.0)
        .map(|delay| delay.ceil().min(u64::MAX as f64) as u64)
        .unwrap_or(0);
    error
}

struct File {
    id: String,
    bytes: u64,
    created_at: u64,
    filename: String,
}
fn parse_file(value: &Value) -> Result<File, Error> {
    let invalid = || {
        Error::new(
            "INVALID_RESPONSE",
            "DeepSeek Files API returned invalid file metadata",
        )
    };
    let text = |field: &str| {
        value[field]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or_else(invalid)
    };
    if value["type"] != "file" {
        return Err(invalid());
    }
    let id = text("id")?.to_owned();
    let filename = text("filename")?.to_owned();
    text("mime_type")?;
    let bytes = value["size_bytes"]
        .as_f64()
        .filter(|bytes| {
            bytes.is_finite() && bytes.fract() == 0.0 && *bytes >= 0.0 && *bytes <= MAX_SAFE as f64
        })
        .map(|bytes| bytes as u64)
        .ok_or_else(invalid)?;
    let created = chrono::DateTime::parse_from_rfc3339(text("created_at")?)
        .map_err(|_| invalid())?
        .timestamp()
        .checked_mul(1000)
        .ok_or_else(invalid)?;
    let created_at = u64::try_from(created)
        .ok()
        .filter(|value| *value <= MAX_SAFE)
        .ok_or_else(invalid)?;
    Ok(File {
        id,
        bytes,
        created_at,
        filename,
    })
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn image_id(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(digest)
}
fn multipart(image: &RequestImage, seconds: u64) -> Result<(String, Vec<u8>), Error> {
    let extension = match image.media_type {
        "image/png" => "png",
        "image/jpeg" => "jpeg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => {
            return Err(Error::new(
                "INVALID_REQUEST",
                "Unsupported DeepSeek request image media type",
            ))
        }
    };
    if image.data.is_empty()
        || image.data.len() > MAX_IMAGE_BYTES
        || !image_id(&image.attachment_id)
        || !image_id(&image.variant_id)
        || !(3600..=2_592_000).contains(&seconds)
    {
        return Err(Error::new(
            "INVALID_REQUEST",
            "Invalid DeepSeek Files request image or expiry",
        ));
    }
    let boundary = format!("hydra-files-{}", uuid::Uuid::new_v4());
    let filename = format!(
        "dsh-{}-{}.{}",
        &image.attachment_id[7..23],
        &image.variant_id[7..15],
        extension
    );
    let prefix=format!("--{boundary}\r\nContent-Disposition: form-data; name=\"expires_after[anchor]\"\r\n\r\ncreated_at\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"expires_after[seconds]\"\r\n\r\n{seconds}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {}\r\n\r\n",image.media_type);
    let ending = format!("\r\n--{boundary}--\r\n");
    let mut body = Vec::with_capacity(prefix.len() + image.data.len() + ending.len());
    body.extend_from_slice(prefix.as_bytes());
    body.extend_from_slice(&image.data);
    body.extend_from_slice(ending.as_bytes());
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    scope: String,
    attachment_id: String,
    variant_id: String,
    file_id: String,
    bytes: u64,
    created_at: u64,
    expires_at: u64,
}
impl Record {
    fn valid(&self) -> bool {
        digest(&self.scope)
            && image_id(&self.attachment_id)
            && image_id(&self.variant_id)
            && !self.file_id.is_empty()
            && [self.bytes, self.created_at, self.expires_at]
                .iter()
                .all(|n| *n <= MAX_SAFE)
    }
    fn reusable(&self, now: u64, margin: u64) -> bool {
        self.expires_at.saturating_sub(now) > margin
    }
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Index {
    format_version: u8,
    records: Vec<Record>,
}

#[derive(Default)]
struct State {
    locks: HashMap<String, Weak<AsyncMutex<()>>>,
    quota: HashMap<String, Arc<AsyncMutex<usize>>>,
    backoff: HashMap<String, (u64, u64)>,
}
pub(super) struct Store {
    profile: PathBuf,
    state: Mutex<State>,
    _owner: Option<Arc<std::fs::File>>,
}
impl Store {
    /// Retain the profile lease through local index work that outlives a cancelled request.
    pub fn new(profile: PathBuf, owner: Option<Arc<std::fs::File>>) -> Arc<Self> {
        Arc::new(Self {
            profile,
            state: Mutex::new(State::default()),
            _owner: owner,
        })
    }
    fn index_dir(&self) -> io::Result<Dir> {
        let root = Dir::open_ambient_dir(&self.profile, ambient_authority())?;
        let builder = DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use cap_std::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match root.create_dir_with("llm-deepseek", &builder) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        root.open_dir("llm-deepseek")
    }
    fn load(dir: &Dir) -> io::Result<Vec<Record>> {
        let text = documents::read_bounded(dir, INDEX, true, MAX_INDEX_BYTES)?;
        let Ok(index) = serde_json::from_str::<Index>(&text) else {
            return Ok(Vec::new());
        };
        let mut keys = HashSet::new();
        if index.format_version != 3
            || index
                .records
                .iter()
                .any(|record| !record.valid() || !keys.insert((&record.scope, &record.variant_id)))
        {
            return Ok(Vec::new());
        }
        Ok(index.records)
    }
    async fn get(
        self: &Arc<Self>,
        connection: &Connection,
        variant: &str,
        margin: u64,
    ) -> Result<Option<Record>, Error> {
        let store = Arc::clone(self);
        let scope = connection.scope.clone();
        let variant = variant.to_owned();
        tokio::task::spawn_blocking(move || {
            let dir = store.index_dir()?;
            Ok(Self::load(&dir)?.into_iter().find(|record| {
                record.scope == scope
                    && record.variant_id == variant
                    && record.reusable(now(), margin)
            }))
        })
        .await
        .map_err(|_| Error::new("FILES_API", "DeepSeek Files cache worker stopped"))?
        .map_err(local_error)
    }
    async fn commit(
        self: &Arc<Self>,
        candidate: Record,
        margin: u64,
    ) -> Result<(Record, bool), Error> {
        let store = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let dir = store.index_dir()?;
            let _lock = documents::lock(&dir, INDEX, Duration::from_secs(2))?;
            let mut records = Self::load(&dir)?;
            let now = now();
            if let Some(record) = records.iter().find(|record| {
                record.scope == candidate.scope
                    && record.variant_id == candidate.variant_id
                    && record.reusable(now, margin)
            }) {
                return Ok((record.clone(), false));
            }
            records.retain(|record| {
                record.reusable(now, margin)
                    && !(record.scope == candidate.scope
                        && record.variant_id == candidate.variant_id)
            });
            records.push(candidate.clone());
            let data = serde_json::to_vec(&Index {
                format_version: 3,
                records,
            })
            .map_err(io::Error::other)?;
            documents::publish_bounded(&dir, INDEX, &data, MAX_INDEX_BYTES)?;
            Ok((candidate, true))
        })
        .await
        .map_err(|_| Error::new("FILES_API", "DeepSeek Files cache worker stopped"))?
        .map_err(local_error)
    }
    async fn invalidate(
        self: &Arc<Self>,
        scope: String,
        generations: Vec<(String, String)>,
    ) -> Result<(), Error> {
        let store = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let dir = store.index_dir()?;
            let _lock = documents::lock(&dir, INDEX, Duration::from_secs(2))?;
            let mut records = Self::load(&dir)?;
            let previous = records.len();
            records.retain(|record| {
                record.scope != scope
                    || !generations
                        .iter()
                        .any(|(variant, id)| record.variant_id == *variant && record.file_id == *id)
            });
            if previous != records.len() {
                documents::publish_bounded(
                    &dir,
                    INDEX,
                    &serde_json::to_vec(&Index {
                        format_version: 3,
                        records,
                    })
                    .map_err(io::Error::other)?,
                    MAX_INDEX_BYTES,
                )?;
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::new("FILES_API", "DeepSeek Files cache worker stopped"))?
        .map_err(local_error)
    }
    fn lock(&self, key: String) -> Arc<AsyncMutex<()>> {
        let mut state = self.state.lock().unwrap();
        state.locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = state.locks.get(&key).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(AsyncMutex::new(()));
        state.locks.insert(key, Arc::downgrade(&lock));
        lock
    }
    async fn quota_slot(
        self: &Arc<Self>,
        connection: &Connection,
        count: usize,
    ) -> Result<bool, Error> {
        let lock = {
            let mut state = self.state.lock().unwrap();
            Arc::clone(
                state
                    .quota
                    .entry(connection.scope.clone())
                    .or_insert_with(|| Arc::new(AsyncMutex::new(0))),
            )
        };
        let mut available = lock.lock().await;
        if *available > 0 {
            *available -= 1;
            return Ok(true);
        }
        let store = Arc::clone(self);
        let scope = connection.scope.clone();
        let indexed = tokio::task::spawn_blocking(move || {
            let dir = store.index_dir()?;
            Ok::<_, io::Error>(
                Self::load(&dir)?
                    .into_iter()
                    .filter(|record| record.scope == scope)
                    .map(|record| record.file_id)
                    .collect::<HashSet<_>>(),
            )
        })
        .await
        .map_err(|_| Error::new("FILES_API", "DeepSeek Files cache worker stopped"))?
        .map_err(local_error)?;
        if indexed.is_empty() {
            return Ok(false);
        }
        let deleted = connection.reclaim(count, &indexed).await?;
        *available = deleted.saturating_sub(1);
        Ok(deleted > 0)
    }
    async fn ensure(
        self: &Arc<Self>,
        connection: &Connection,
        policy: &Policy,
        image: &RequestImage,
        decision: &Mutex<Option<bool>>,
        deadline: tokio::time::Instant,
    ) -> Result<String, Error> {
        let margin = policy.refresh_margin_seconds.saturating_mul(1000);
        if let Some(record) = self.get(connection, &image.variant_id, margin).await? {
            return Ok(record.file_id);
        }
        {
            let mut decision = decision.lock().unwrap();
            let skip = *decision.get_or_insert_with(|| {
                let mut state = self.state.lock().unwrap();
                if let Some((_, remaining)) = state.backoff.get_mut(&connection.scope) {
                    if *remaining > 0 {
                        *remaining -= 1;
                        return true;
                    }
                }
                false
            });
            if skip {
                return Err(Error::new(
                    "FILES_API_SKIPPED",
                    "DeepSeek Files upload skipped after a timeout",
                ));
            }
        }
        let lock = self.lock(format!("{}\0{}", connection.scope, image.variant_id));
        let _lock = lock.lock().await;
        if let Some(record) = self.get(connection, &image.variant_id, margin).await? {
            return Ok(record.file_id);
        }
        let mut reclaimed = false;
        for attempt in 0..=policy.upload_max_retries {
            match connection.upload(image, policy).await {
                Ok(candidate) => {
                    self.state.lock().unwrap().backoff.remove(&connection.scope);
                    let (record, accepted) = self.commit(candidate.clone(), margin).await?;
                    if !accepted {
                        let _ = connection.delete(&candidate.file_id).await;
                    }
                    return Ok(record.file_id);
                }
                Err(error)
                    if attempt < policy.upload_max_retries
                        && error.code == "QUOTA"
                        && !reclaimed =>
                {
                    if !self
                        .quota_slot(connection, policy.quota_cleanup_batch)
                        .await?
                    {
                        return Err(error);
                    }
                    reclaimed = true;
                }
                Err(error) if attempt < policy.upload_max_retries && error.code == "RATE_LIMIT" => {
                    let wait = Duration::from_millis(
                        error.retry_after_ms.max(policy.upload_retry_delay_ms),
                    );
                    if wait >= deadline.saturating_duration_since(tokio::time::Instant::now()) {
                        return Err(error);
                    }
                    tokio::time::sleep(wait).await;
                }
                Err(error) => return Err(error),
            }
        }
        unreachable!("bounded upload attempts return an outcome")
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(MAX_SAFE as u128) as u64
}

pub(super) struct Request {
    store: Arc<Store>,
    connection: Connection,
    policy: Policy,
    used: Vec<(String, String)>,
    retried: bool,
}
impl Request {
    pub fn new(store: Arc<Store>, connection: Connection, policy: Policy) -> Self {
        Self {
            store,
            connection,
            policy,
            used: Vec::new(),
            retried: false,
        }
    }
    pub fn begin_attempt(&mut self) {
        self.used.clear();
    }
    pub async fn resolve(
        &mut self,
        versions: &[Arc<RequestImage>],
    ) -> Result<HashMap<String, String>, Error> {
        let decision = Arc::new(Mutex::new(None));
        let timeout = Duration::from_secs_f64(self.policy.upload_timeout_ms / 1000.0);
        let mut operations = Vec::with_capacity(versions.len());
        for image in versions {
            let store = Arc::clone(&self.store);
            let connection = self.connection.clone();
            let policy = self.policy.clone();
            let decision = Arc::clone(&decision);
            let image = Arc::clone(image);
            operations.push(async move {
                let previous = store
                    .state
                    .lock()
                    .unwrap()
                    .backoff
                    .get(&connection.scope)
                    .copied();
                let deadline = tokio::time::Instant::now() + timeout;
                let result = tokio::time::timeout_at(
                    deadline,
                    store.ensure(&connection, &policy, &image, &decision, deadline),
                )
                .await;
                match result {
                    Ok(result) => {
                        result.map(|id| (image.attachment_id.clone(), image.variant_id.clone(), id))
                    }
                    Err(_) => {
                        let mut state = store.state.lock().unwrap();
                        if state.backoff.get(&connection.scope).copied() == previous {
                            let interval =
                                previous.map_or(1, |(interval, _)| interval.saturating_mul(2));
                            state
                                .backoff
                                .insert(connection.scope.clone(), (interval, interval));
                        }
                        Err(Error::new(
                            "TIMEOUT",
                            "DeepSeek Files image resolution timed out",
                        ))
                    }
                }
            });
        }
        let resolved: Vec<_> = stream::iter(operations)
            .buffer_unordered(self.policy.upload_concurrency)
            .try_collect()
            .await?;
        self.used = resolved
            .iter()
            .map(|(_, variant, id)| (variant.clone(), id.clone()))
            .collect();
        Ok(resolved
            .into_iter()
            .map(|(attachment, _, id)| (attachment, id))
            .collect())
    }
    /// Remove rejected exact generations even when the single stale-id retry was already used.
    pub async fn retry(&mut self, detail: &str) -> Result<bool, Error> {
        if self.used.is_empty() || !rejected_file(detail) {
            return Ok(false);
        }
        let exact: Vec<_> = self
            .used
            .iter()
            .filter(|(_, id)| names_id(detail, id))
            .cloned()
            .collect();
        let generations = if exact.is_empty() {
            self.used.clone()
        } else {
            exact
        };
        self.store
            .invalidate(self.connection.scope.clone(), generations)
            .await?;
        Ok(!std::mem::replace(&mut self.retried, true))
    }
}

fn rejected_file(detail: &str) -> bool {
    static FILE: OnceLock<regex::Regex> = OnceLock::new();
    static MISSING: OnceLock<regex::Regex> = OnceLock::new();
    FILE.get_or_init(||regex::Regex::new(r"(?i)\bfile(?:[_ -]?(?:id|api|not[_ -]?found|deleted|expired))?").unwrap()).is_match(detail)
        &&MISSING.get_or_init(||regex::Regex::new(r"(?i)(?:expired|not[_ -]?found|deleted|do(?:es)? not exist|not created under (?:this|your) account|invalid.{0,20}file[_ -]?(?:id|api)|file[_ -]?(?:id|api).{0,20}invalid)").unwrap()).is_match(detail)
}
fn rejected_image(detail: &str) -> bool {
    static IMAGE: OnceLock<regex::Regex> = OnceLock::new();
    IMAGE.get_or_init(||regex::Regex::new(r"(?i)(?:(?:unsupported|invalid|cannot read|failed to (?:decode|process)).{0,40}image|image.{0,40}(?:unsupported|invalid|cannot be decoded))").unwrap()).is_match(detail)
}
fn names_id(detail: &str, id: &str) -> bool {
    let word = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '-';
    detail.match_indices(id).any(|(start, _)| {
        detail[..start]
            .chars()
            .next_back()
            .is_none_or(|ch| !word(ch))
            && detail[start + id.len()..]
                .chars()
                .next()
                .is_none_or(|ch| !word(ch))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::mpsc,
    };

    fn policy() -> Policy {
        Policy {
            expires_after_seconds: 604800,
            refresh_margin_seconds: 3600,
            quota_cleanup_batch: 100,
            upload_concurrency: 3,
            upload_timeout_ms: 2000.0,
            upload_max_retries: 2,
            upload_retry_delay_ms: 1,
        }
    }
    fn image() -> Arc<RequestImage> {
        Arc::new(RequestImage {
            attachment_id: format!("sha256:{}", "a".repeat(64)),
            variant_id: format!("sha256:{}", "b".repeat(64)),
            data: b"\x89PNG\r\n\x1a\nverified request bytes".to_vec(),
            media_type: "image/png",
            width: 1,
            height: 1,
            has_alpha: false,
        })
    }
    fn client() -> Client {
        Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
    }
    fn connection(base: &str, key: &str) -> Connection {
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", key.parse().unwrap());
        let root = base.trim_end_matches('/');
        let root = if root.ends_with("/v1") {
            root.to_owned()
        } else {
            format!("{root}/v1")
        };
        Connection::new(client(), &root, headers).unwrap()
    }
    fn wire(id: &str, bytes: usize) -> Value {
        json!({"id":id,"type":"file","mime_type":"image/png","filename":"dsh-owned.png","size_bytes":bytes,"created_at":chrono::DateTime::from_timestamp((now()/1000)as i64,0).unwrap().to_rfc3339()})
    }
    struct Captured {
        path: String,
        headers: String,
        body: Vec<u8>,
    }
    async fn server(
        responses: Vec<(u16, Value)>,
    ) -> (
        String,
        mpsc::Receiver<Captured>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (send, receive) = mpsc::channel(16);
        let task = tokio::spawn(async move {
            for (status, body) in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 8192];
                let split = loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert_ne!(count, 0);
                    bytes.extend_from_slice(&buffer[..count]);
                    if let Some(split) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                        break split + 4;
                    }
                };
                let headers = String::from_utf8(bytes[..split].to_vec()).unwrap();
                let length = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                assert!(length <= MAX_IMAGE_BYTES + 4096);
                while bytes.len() < split + length {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert_ne!(count, 0);
                    bytes.extend_from_slice(&buffer[..count]);
                }
                let path = headers
                    .lines()
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .to_owned();
                send.send(Captured {
                    path,
                    headers,
                    body: bytes[split..split + length].to_vec(),
                })
                .await
                .unwrap();
                let body = body.to_string();
                socket.write_all(format!("HTTP/1.1 {status} fixture\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
        });
        (base, receive, task)
    }

    #[test]
    fn multipart_contains_exact_verified_bytes_and_owned_filename_without_user_header_input() {
        let image = image();
        let (content_type, body) = multipart(&image, 604800).unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(content_type.starts_with("multipart/form-data; boundary=hydra-files-"));
        assert!(text.contains("name=\"expires_after[anchor]\"\r\n\r\ncreated_at"));
        assert!(text.contains("name=\"expires_after[seconds]\"\r\n\r\n604800"));
        assert!(text.contains("filename=\"dsh-aaaaaaaaaaaaaaaa-bbbbbbbb.png\""));
        assert!(text.contains("Content-Type: image/png"));
        assert!(!text.contains("unsafe"));
        assert!(body
            .windows(image.data.len())
            .any(|data| data == image.data));
        assert_eq!(multipart(&image, 3599).unwrap_err().code, "INVALID_REQUEST");
        let mut oversized = Arc::try_unwrap(image).unwrap();
        oversized.data = vec![0; MAX_IMAGE_BYTES + 1];
        assert_eq!(
            multipart(&oversized, 604800).unwrap_err().code,
            "INVALID_REQUEST"
        );
    }

    #[tokio::test]
    async fn actual_upload_reuses_only_matching_route_credential_and_variant_across_store_instances(
    ) {
        let profile = tempfile::tempdir().unwrap();
        let image = image();
        let versions = vec![Arc::clone(&image)];
        let (base, mut requests, task) = server(
            ["file-a", "file-b", "file-c", "file-d"]
                .into_iter()
                .map(|id| (200, wire(id, image.data.len())))
                .collect(),
        )
        .await;
        let a = connection(&format!("{base}/a"), "key-a");
        let b = connection(&format!("{base}/b/v1/"), "key-a");
        let c = connection(&format!("{base}/a"), "key-b");
        let store = Store::new(profile.path().into(), None);
        let mut first = Request::new(Arc::clone(&store), a.clone(), policy());
        assert_eq!(
            first.resolve(&versions).await.unwrap()[&image.attachment_id],
            "file-a"
        );
        let capture = requests.recv().await.unwrap();
        assert_eq!(capture.path, "/a/v1/files");
        let headers = capture.headers.to_ascii_lowercase();
        assert!(headers.contains("x-api-key: key-a"));
        assert!(headers.contains("anthropic-version: 2023-06-01"));
        assert!(headers.contains(&format!("anthropic-beta: {BETA}")));
        assert!(capture
            .body
            .windows(image.data.len())
            .any(|part| part == image.data));
        let mut reopened =
            Request::new(Store::new(profile.path().into(), None), a.clone(), policy());
        assert_eq!(
            reopened.resolve(&versions).await.unwrap()[&image.attachment_id],
            "file-a"
        );
        assert!(requests.try_recv().is_err());
        assert_eq!(
            Request::new(Arc::clone(&store), b, policy())
                .resolve(&versions)
                .await
                .unwrap()[&image.attachment_id],
            "file-b"
        );
        assert_eq!(requests.recv().await.unwrap().path, "/b/v1/files");
        assert_eq!(
            Request::new(Arc::clone(&store), c, policy())
                .resolve(&versions)
                .await
                .unwrap()[&image.attachment_id],
            "file-c"
        );
        assert!(requests.recv().await.unwrap().headers.contains("key-b"));
        let mut changed = self::image();
        Arc::get_mut(&mut changed).unwrap().variant_id = format!("sha256:{}", "c".repeat(64));
        assert_eq!(
            first.resolve(&[changed]).await.unwrap()[&image.attachment_id],
            "file-d"
        );
        requests.recv().await.unwrap();
        task.await.unwrap();
        let serialized =
            documents::read_bounded(&store.index_dir().unwrap(), INDEX, true, MAX_INDEX_BYTES)
                .unwrap();
        assert!(!serialized.contains("key-a"));
        assert!(!serialized.contains("key-b"));
    }

    #[tokio::test]
    async fn concurrent_resolutions_serialize_one_upload_and_waiters_reuse_the_completed_record() {
        let profile = tempfile::tempdir().unwrap();
        let image = image();
        let versions = vec![Arc::clone(&image)];
        let (base, mut captures, task) =
            server(vec![(200, wire("shared", image.data.len()))]).await;
        let store = Store::new(profile.path().into(), None);
        let route = connection(&base, "key");
        let mut a = Request::new(Arc::clone(&store), route.clone(), policy());
        let mut b = Request::new(store, route, policy());
        let (a, b) = tokio::join!(a.resolve(&versions), b.resolve(&versions));
        assert_eq!(a.unwrap(), b.unwrap());
        captures.recv().await.unwrap();
        task.await.unwrap();
        assert!(captures.try_recv().is_err());
    }

    #[tokio::test]
    async fn dropping_resolution_closes_the_upload_and_cannot_publish_an_unvalidated_file_id() {
        let profile = tempfile::tempdir().unwrap();
        let store = Store::new(profile.path().into(), None);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let route = connection(&format!("http://{}", listener.local_addr().unwrap()), "key");
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 8192];
            assert!(socket.read(&mut buffer).await.unwrap() > 0);
            started.send(()).unwrap();
            loop {
                if socket.read(&mut buffer).await.unwrap() == 0 {
                    break;
                }
            }
        });
        let mut request = Request::new(Arc::clone(&store), route, policy());
        let versions = vec![image()];
        {
            let resolve = request.resolve(&versions);
            tokio::pin!(resolve);
            tokio::select! {result=&mut resolve=>panic!("upload finished before cancellation: {result:?}"),result=ready=>result.unwrap()}
        }
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(Store::load(&store.index_dir().unwrap()).unwrap().is_empty());
    }

    #[tokio::test]
    async fn one_request_consumes_one_timeout_backoff_skip_and_cached_images_remain_available() {
        let profile = tempfile::tempdir().unwrap();
        let store = Store::new(profile.path().into(), None);
        let route = connection("https://example.invalid", "key");
        let first = image();
        let cached = Record {
            scope: route.scope.clone(),
            attachment_id: first.attachment_id.clone(),
            variant_id: first.variant_id.clone(),
            file_id: "cached".into(),
            bytes: first.data.len() as u64,
            created_at: now(),
            expires_at: now() + 604800000,
        };
        store.commit(cached, 0).await.unwrap();
        store
            .state
            .lock()
            .unwrap()
            .backoff
            .insert(route.scope.clone(), (4, 4));
        let mut request = Request::new(Arc::clone(&store), route.clone(), policy());
        assert_eq!(
            request
                .resolve(&[first])
                .await
                .unwrap()
                .values()
                .next()
                .unwrap(),
            "cached"
        );
        assert_eq!(store.state.lock().unwrap().backoff[&route.scope], (4, 4));
        let mut other = image();
        Arc::get_mut(&mut other).unwrap().variant_id = format!("sha256:{}", "c".repeat(64));
        let decision = Mutex::new(None);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        for _ in 0..2 {
            assert_eq!(
                store
                    .ensure(&route, &policy(), &other, &decision, deadline)
                    .await
                    .unwrap_err()
                    .code,
                "FILES_API_SKIPPED"
            );
        }
        assert_eq!(store.state.lock().unwrap().backoff[&route.scope], (4, 3));
    }

    #[tokio::test]
    async fn stale_recovery_invalidates_exact_generations_on_both_first_and_terminal_second_rejection(
    ) {
        let profile = tempfile::tempdir().unwrap();
        let store = Store::new(profile.path().into(), None);
        let route = connection("https://example.invalid", "key");
        let image = image();
        let candidate = |id: &str| Record {
            scope: route.scope.clone(),
            attachment_id: image.attachment_id.clone(),
            variant_id: image.variant_id.clone(),
            file_id: id.into(),
            bytes: image.data.len() as u64,
            created_at: now(),
            expires_at: now() + 604800000,
        };
        store.commit(candidate("file-old"), 0).await.unwrap();
        let mut request = Request::new(Arc::clone(&store), route.clone(), policy());
        request.used = vec![(image.variant_id.clone(), "file-old".into())];
        assert!(request.retry("file_id 'file-old' expired").await.unwrap());
        assert!(store
            .get(&route, &image.variant_id, 0)
            .await
            .unwrap()
            .is_none());
        store.commit(candidate("file-new"), 0).await.unwrap();
        request.used = vec![(image.variant_id.clone(), "file-new".into())];
        assert!(!request.retry("file 'file-new' not found").await.unwrap());
        assert!(store
            .get(&route, &image.variant_id, 0)
            .await
            .unwrap()
            .is_none());
        store.commit(candidate("successor"), 0).await.unwrap();
        assert!(!request.retry("file-new expired").await.unwrap());
        assert_eq!(
            store
                .get(&route, &image.variant_id, 0)
                .await
                .unwrap()
                .unwrap()
                .file_id,
            "successor"
        );
    }

    #[test]
    fn account_authentication_preserves_401_without_changing_api_key_failure_conversion() {
        let failure = http_error(StatusCode::UNAUTHORIZED, &HeaderMap::new(), None);
        let ordinary = super::super::model_failure::facts(&failure.clone().into_io_error());
        let account = super::super::model_failure::facts(&failure.into_account_io_error());
        assert_eq!(ordinary["code"], "AUTH");
        assert!(ordinary.get("status").is_none());
        assert_eq!(account["code"], "AUTH");
        assert_eq!(account["status"], 401);
        assert_eq!(ordinary["message"], account["message"]);
    }

    #[test]
    fn provider_failures_keep_terminal_credentials_quota_and_image_outcomes_separate_from_inline_fallback(
    ) {
        let headers = HeaderMap::new();
        for (status, detail, code, fallback) in [
            (401, "invalid key", "AUTH", false),
            (403, "permission denied", "AUTH", true),
            (404, "unsupported files", "FILES_API", true),
            (429, "storage quota exceeded", "QUOTA", false),
            (429, "slow down", "RATE_LIMIT", true),
            (400, "invalid image", "INVALID_REQUEST", false),
            (503, "unavailable", "SERVER", true),
        ] {
            let failure = http_error(
                StatusCode::from_u16(status).unwrap(),
                &headers,
                Some(&json!({"error":{"message":detail,"secret":"do-not-expose"}})),
            );
            assert_eq!(failure.code, code);
            assert_eq!(failure.inline_fallback(), fallback);
            assert!(!failure.to_string().contains("do-not-expose"));
        }
        assert!(rejected_file("invalid file_id"));
        assert!(rejected_file("file not created under this account"));
        assert!(!rejected_file("image cannot be decoded"));
        assert!(names_id("file 'file-a' expired", "file-a"));
        assert!(!names_id("file-a-longer expired", "file-a"));
        assert!(!names_id("éfile-a expired", "file-a"));
        assert!(parse_file(&wire("ok", 1)).is_ok());
        let mut invalid = wire("bad", 1);
        invalid["size_bytes"] = json!(1.5);
        assert_eq!(parse_file(&invalid).err().unwrap().code, "INVALID_RESPONSE");
    }

    #[test]
    fn explicit_api_roots_preserve_custom_messages_prefixes_and_hash_credential_values() {
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", "private-key".parse().unwrap());
        let connection =
            Connection::new(client(), "https://example.invalid/custom/", headers).unwrap();
        assert_eq!(connection.root, "https://example.invalid/custom");
        assert_eq!(
            connection.url(None).as_str(),
            "https://example.invalid/custom/files"
        );
        assert!(digest(&connection.scope));
        assert!(!connection.scope.contains("private-key"));
        for root in [
            "file:///tmp/api",
            "https://key@example.invalid/v1",
            "https://example.invalid/v1?key=x",
            "https://example.invalid/v1#fragment",
        ] {
            assert!(Connection::new(client(), root, HeaderMap::new()).is_err());
        }
    }

    #[test]
    fn request_resolution_can_be_owned_by_a_sendable_model_stream() {
        fn assert_send<T: Send>(_: T) {}
        let profile = tempfile::tempdir().unwrap();
        let mut request = Request::new(
            Store::new(profile.path().into(), None),
            connection("https://example.invalid", "key"),
            policy(),
        );
        let versions = vec![image()];
        assert_send(request.resolve(&versions));
    }

    #[tokio::test]
    async fn quota_cleanup_deletes_only_positively_indexed_owned_ids_before_one_upload_retry() {
        let profile = tempfile::tempdir().unwrap();
        let image = image();
        let (base, mut captures, task) = server(vec![
            (429, json!({"error":{"message":"storage quota exceeded"}})),
            (
                200,
                json!({"data":[wire("unowned",1),wire("owned",1)],"has_more":false}),
            ),
            (200, json!({"id":"owned","type":"file_deleted"})),
            (200, wire("new", image.data.len())),
        ])
        .await;
        let store = Store::new(profile.path().into(), None);
        let route = connection(&base, "key");
        store
            .commit(
                Record {
                    scope: route.scope.clone(),
                    attachment_id: image.attachment_id.clone(),
                    variant_id: format!("sha256:{}", "c".repeat(64)),
                    file_id: "owned".into(),
                    bytes: 1,
                    created_at: now(),
                    expires_at: now() + 604800000,
                },
                0,
            )
            .await
            .unwrap();
        let mut request = Request::new(store, route, policy());
        assert_eq!(
            request.resolve(&[Arc::clone(&image)]).await.unwrap()[&image.attachment_id],
            "new"
        );
        let mut paths = Vec::new();
        for _ in 0..4 {
            paths.push(captures.recv().await.unwrap().path);
        }
        assert_eq!(
            paths,
            [
                "/v1/files",
                "/v1/files?limit=1000",
                "/v1/files/owned",
                "/v1/files"
            ]
        );
        task.await.unwrap();
    }
}
