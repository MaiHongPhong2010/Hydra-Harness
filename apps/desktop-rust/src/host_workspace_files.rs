//! Session-scoped workspace reads and pull-driven observations over Web HTTP.

use super::{
    chat::Chat, workspace_file_content as content, workspace_file_search as search, Host, HostBody,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use futures_util::{stream, StreamExt};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::{
    body::{Bytes, Frame, Incoming},
    header, Method, Request, Response, StatusCode,
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    sync::{watch, Notify},
    task::JoinHandle,
};

#[derive(Clone, Copy)]
pub(super) enum Route {
    Stat,
    FollowFile,
    Text,
    Bytes,
    List,
    FollowDirectory,
    Search,
}

impl Route {
    pub fn resolve(path: &str) -> Option<Self> {
        match path {
            "/api/workspace-files.stat" => Some(Self::Stat),
            "/api/workspace-files.follow" => Some(Self::FollowFile),
            "/api/workspace-files.read" => Some(Self::Text),
            "/api/workspace-files.readBytes" => Some(Self::Bytes),
            "/api/workspace-files.list" => Some(Self::List),
            "/api/workspace-files.followDirectory" => Some(Self::FollowDirectory),
            "/api/workspace-files.search" => Some(Self::Search),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Config {
    pub poll_interval_ms: u64,
    pub max_observers: usize,
    pub max_concurrent_stats: usize,
    pub max_concurrent_reads: usize,
    pub max_entries: usize,
    pub content: content::Limits,
    pub search: search::Limits,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            poll_interval_ms: 500,
            max_observers: 32,
            max_concurrent_stats: 32,
            max_concurrent_reads: 4,
            max_entries: 2000,
            content: content::Limits::default(),
            search: search::Limits::default(),
        }
    }
}

impl Config {
    pub fn defaults() -> Value {
        let config = Self::default();
        json!({
            "workspaceFilePollIntervalMs":config.poll_interval_ms,
            "workspaceFileMaxObservers":config.max_observers,
            "workspaceFileMaxConcurrentStats":config.max_concurrent_stats,
            "workspaceFileMaxConcurrentReads":config.max_concurrent_reads,
            "workspaceFileMaxEntries":config.max_entries,
            "workspaceFileMaxBytes":config.content.max_bytes,
            "workspaceFileMaxFileBytes":config.content.max_file_bytes,
            "workspaceFileMaxLines":config.content.max_lines,
            "workspaceFileSearchMaxResults":config.search.max_results,
            "workspaceFileSearchMaxEntries":config.search.max_entries,
            "workspaceFileSearchGraceMs":config.search.grace_ms,
            "workspaceFileSearchTimeoutMs":config.search.timeout_ms,
            "workspaceFileSearchStderrMaxBytes":config.search.stderr_max_bytes
        })
    }

    const FIELDS: [(&'static str, u64, u64); 13] = [
        ("workspaceFilePollIntervalMs", 50, 60_000),
        ("workspaceFileMaxObservers", 1, 256),
        ("workspaceFileMaxConcurrentStats", 1, 256),
        ("workspaceFileMaxConcurrentReads", 1, 16),
        ("workspaceFileMaxEntries", 1, 10_000),
        ("workspaceFileMaxBytes", 1, 16 * 1024 * 1024),
        ("workspaceFileMaxFileBytes", 1, 128 * 1024 * 1024),
        ("workspaceFileMaxLines", 1, 20_000),
        ("workspaceFileSearchMaxResults", 1, 5000),
        ("workspaceFileSearchMaxEntries", 1, 1_000_000),
        ("workspaceFileSearchGraceMs", 1, 60_000),
        ("workspaceFileSearchTimeoutMs", 1, 300_000),
        ("workspaceFileSearchStderrMaxBytes", 1, 1024 * 1024),
    ];

    pub fn schema() -> Value {
        Value::Object(
            Self::FIELDS
                .into_iter()
                .map(|(name, min, max)| {
                    (
                        name.into(),
                        json!({"type":"number","min":min,"max":max,"step":1}),
                    )
                })
                .collect(),
        )
    }

    pub fn from_api_proxy(value: &Value) -> io::Result<Self> {
        for (name, min, max) in Self::FIELDS {
            if !value[name]
                .as_u64()
                .is_some_and(|limit| (min..=max).contains(&limit))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Invalid {name} workspace file limit."),
                ));
            }
        }
        let get = |name: &str| {
            value[name]
                .as_u64()
                .expect("validated workspace file limit")
        };
        Ok(Self {
            poll_interval_ms: get("workspaceFilePollIntervalMs"),
            max_observers: get("workspaceFileMaxObservers") as usize,
            max_concurrent_stats: get("workspaceFileMaxConcurrentStats") as usize,
            max_concurrent_reads: get("workspaceFileMaxConcurrentReads") as usize,
            max_entries: get("workspaceFileMaxEntries") as usize,
            content: content::Limits {
                max_bytes: get("workspaceFileMaxBytes") as usize,
                max_file_bytes: get("workspaceFileMaxFileBytes") as usize,
                max_lines: get("workspaceFileMaxLines") as usize,
            },
            search: search::Limits {
                max_results: get("workspaceFileSearchMaxResults") as usize,
                max_entries: get("workspaceFileSearchMaxEntries") as usize,
                grace_ms: get("workspaceFileSearchGraceMs"),
                timeout_ms: get("workspaceFileSearchTimeoutMs"),
                stderr_max_bytes: get("workspaceFileSearchStderrMaxBytes") as usize,
            },
        })
    }
}

#[derive(Clone)]
pub(super) struct Query {
    pub session_id: String,
    pub path: String,
}

impl Query {
    fn take(session_id: String, values: &mut BTreeMap<String, String>) -> Result<Self, Value> {
        Ok(Self {
            session_id,
            path: required(values, "path", 4096)?,
        })
    }
}

enum Input {
    Stat(Query),
    Follow(Query, bool),
    Text(Query, content::TextRange),
    Bytes(Query, Option<String>, Option<content::ByteRange>),
    List(Query),
    Search(String, search::Request),
}

fn bad(message: &str) -> Value {
    failure("gateway/bad-request", message)
}

fn required(values: &mut BTreeMap<String, String>, key: &str, max: usize) -> Result<String, Value> {
    values
        .remove(key)
        .filter(|value| !value.trim().is_empty() && value.len() <= max)
        .ok_or_else(|| bad(&format!("A nonempty {key} is required.")))
}

fn number(
    values: &mut BTreeMap<String, String>,
    key: &str,
    min: u64,
) -> Result<Option<u64>, Value> {
    const MAX_SAFE: u64 = 9_007_199_254_740_991;
    values
        .remove(key)
        .map(|value| {
            value
                .parse::<u64>()
                .ok()
                .filter(|value| (min..=MAX_SAFE).contains(value))
                .ok_or_else(|| bad(&format!("{key} must be a valid integer.")))
        })
        .transpose()
}

fn boolean(values: &mut BTreeMap<String, String>, key: &str, default: bool) -> Result<bool, Value> {
    match values.remove(key).as_deref() {
        None => Ok(default),
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        _ => Err(bad(&format!("{key} must be true or false."))),
    }
}

fn valid_form(query: &str) -> bool {
    let mut bytes = query.bytes();
    let mut decoded = Vec::with_capacity(query.len());
    while let Some(byte) = bytes.next() {
        match byte {
            b'%' => {
                let (Some(high), Some(low)) = (bytes.next(), bytes.next()) else {
                    return false;
                };
                let (Some(high), Some(low)) =
                    ((high as char).to_digit(16), (low as char).to_digit(16))
                else {
                    return false;
                };
                decoded.push((high * 16 + low) as u8);
            }
            b'#' => return false,
            _ => decoded.push(byte),
        }
    }
    !decoded.contains(&0) && std::str::from_utf8(&decoded).is_ok()
}

impl Input {
    fn parse(route: Route, query: Option<&str>) -> Result<Self, Value> {
        let query = query
            .filter(|query| query.len() <= 48 * 1024 && valid_form(query))
            .ok_or_else(|| bad("An encoded session file query is required."))?;
        let url = reqwest::Url::parse(&format!("http://localhost/?{query}"))
            .map_err(|_| bad("The session file query is invalid."))?;
        let mut values = BTreeMap::new();
        let mut excluded_paths = Vec::new();
        for (key, value) in url.query_pairs() {
            if key == "excludedPath" && matches!(route, Route::Search) {
                if excluded_paths.len() >= 128 || value.len() > 4096 {
                    return Err(bad("The search exclusions exceed their limits."));
                }
                excluded_paths.push(value.into_owned());
            } else if values
                .insert(key.into_owned(), value.into_owned())
                .is_some()
            {
                return Err(bad("A query field may appear only once."));
            }
        }
        let session = required(&mut values, "sessionId", 256)?;
        let input = match route {
            Route::Stat => Self::Stat(Query::take(session, &mut values)?),
            Route::FollowFile => Self::Follow(Query::take(session, &mut values)?, false),
            Route::FollowDirectory => Self::Follow(Query::take(session, &mut values)?, true),
            Route::List => Self::List(Query::take(session, &mut values)?),
            Route::Text => Self::Text(
                Query::take(session, &mut values)?,
                content::TextRange {
                    offset: number(&mut values, "offset", 1)?,
                    limit: number(&mut values, "limit", 1)?,
                },
            ),
            Route::Bytes => {
                let query = Query::take(session, &mut values)?;
                let base = values
                    .contains_key("baseFile")
                    .then(|| required(&mut values, "baseFile", 4096))
                    .transpose()?;
                let offset = number(&mut values, "offset", 0)?;
                let length = number(&mut values, "length", 1)?;
                let window = boolean(&mut values, "window", false)?;
                let range = (window || offset.is_some() || length.is_some())
                    .then_some(content::ByteRange { offset, length });
                Self::Bytes(query, base, range)
            }
            Route::Search => Self::Search(
                session,
                search::Request {
                    query: required(&mut values, "query", 4096)?,
                    excluded_paths,
                    include_hidden: boolean(&mut values, "includeHidden", false)?,
                    respect_gitignore: boolean(&mut values, "respectGitignore", true)?,
                },
            ),
        };
        if !values.is_empty() {
            return Err(bad("The request contains an unsupported query field."));
        }
        Ok(input)
    }
}

struct State {
    observers: AtomicUsize,
    stats: AtomicUsize,
    reads: AtomicUsize,
    stop: watch::Sender<bool>,
    idle: Notify,
}
pub(super) struct Runtime {
    state: Arc<State>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            state: Arc::new(State {
                observers: AtomicUsize::new(0),
                stats: AtomicUsize::new(0),
                reads: AtomicUsize::new(0),
                stop: watch::channel(false).0,
                idle: Notify::new(),
            }),
        }
    }
}

pub(super) struct Lease {
    state: Arc<State>,
    slot: Slot,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.slot.count(&self.state).fetch_sub(1, Ordering::SeqCst);
        self.state.idle.notify_waiters();
    }
}

#[derive(Clone, Copy)]
enum Slot {
    Observer,
    Stat,
    Read,
}

impl Slot {
    fn count(self, state: &State) -> &AtomicUsize {
        match self {
            Self::Observer => &state.observers,
            Self::Stat => &state.stats,
            Self::Read => &state.reads,
        }
    }
}

struct CancelTask(watch::Sender<bool>);

impl Drop for CancelTask {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

impl Runtime {
    pub fn closed(&self) -> bool {
        *self.state.stop.borrow()
    }
    pub fn cancellation(&self) -> watch::Receiver<bool> {
        self.state.stop.subscribe()
    }
    pub fn claim_stat(&self, limit: usize) -> Option<Lease> {
        self.claim(Slot::Stat, limit)
    }
    pub fn claim_read(&self, limit: usize) -> Option<Lease> {
        self.claim(Slot::Read, limit)
    }
    fn claim(&self, slot: Slot, limit: usize) -> Option<Lease> {
        if self.closed() {
            return None;
        }
        slot.count(&self.state)
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
                (count < limit).then_some(count + 1)
            })
            .ok()?;
        let lease = Lease {
            state: Arc::clone(&self.state),
            slot,
        };
        if self.closed() {
            return None;
        }
        Some(lease)
    }

    /// Cancel observations and wait for requests to release their leases after filesystem or process cleanup.
    pub async fn shutdown(&self) {
        self.state.stop.send_replace(true);
        loop {
            let idle = self.state.idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            if self.state.stats.load(Ordering::SeqCst) == 0
                && self.state.reads.load(Ordering::SeqCst) == 0
            {
                break;
            }
            idle.await;
        }
    }

    pub async fn task<T>(
        &self,
        start: impl FnOnce(watch::Receiver<bool>) -> JoinHandle<Result<T, Value>>,
    ) -> Result<T, Value> {
        let (cancel, signal) = watch::channel(false);
        let _cancel = CancelTask(cancel);
        let mut stop = self.cancellation();
        if *stop.borrow() {
            return Err(unknown_workspace());
        }
        let task = start(signal);
        tokio::select! {
            biased;
            _ = stop.wait_for(|closed| *closed) => Err(unknown_workspace()),
            result = task => result.map_err(|_| failure("workspace-file/access-denied", "The workspace operation could not be completed."))?,
        }
    }
}

pub(super) fn failure(code: &str, message: &str) -> Value {
    json!({"ok":false,"error":{"code":code,"message":message,"details":{}}})
}

pub(super) fn unknown_workspace() -> Value {
    failure(
        "workspace-file/unknown-workspace",
        "The session has no readable workspace.",
    )
}
pub(super) fn busy() -> Value {
    failure(
        "workspace-file/too-many",
        "Workspace file requests are busy. Try again shortly.",
    )
}

fn terminal(value: &Value) -> bool {
    matches!(
        value["error"]["code"].as_str(),
        Some(
            "workspace-file/unknown-workspace"
                | "workspace-file/access-denied"
                | "gateway/bad-request"
                | "workspace-file/not-regular-file"
                | "workspace-file/not-directory"
        )
    )
}

fn response(status: StatusCode, value: Value) -> Response<HostBody> {
    let mut response = Response::new(super::box_body(Full::new(Bytes::from(value.to_string()))));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    if status == StatusCode::SERVICE_UNAVAILABLE {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("1"));
    }
    response
}

fn read_response(result: Result<Value, Value>) -> Response<HostBody> {
    match result {
        Ok(value) => response(StatusCode::OK, json!({"ok":true,"value":value})),
        Err(error) => response(error_status(&error), error),
    }
}

fn error_status(value: &Value) -> StatusCode {
    match value["error"]["code"].as_str() {
        Some("gateway/bad-request") => StatusCode::BAD_REQUEST,
        Some("workspace-file/too-many") => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::OK,
    }
}

fn binary_response(page: content::BytePage) -> Response<HostBody> {
    let encoded = URL_SAFE_NO_PAD.encode(page.metadata().to_string());
    let mut reply = Response::new(super::box_body(Full::new(Bytes::from(page.data))));
    let headers = reply.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, "application/octet-stream"),
        (header::CACHE_CONTROL, "no-store"),
        (header::CONTENT_DISPOSITION, "attachment"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ] {
        headers.insert(name, header::HeaderValue::from_static(value));
    }
    headers.insert(
        "x-hydra-workspace-file",
        header::HeaderValue::from_str(&encoded).expect("metadata is URL-safe base64"),
    );
    reply
}

fn frame(value: &Value) -> Result<Frame<Bytes>, io::Error> {
    Ok(Frame::data(Bytes::from(format!("{value}\n"))))
}

struct Follow {
    chat: Arc<Chat>,
    runtime: Arc<Runtime>,
    query: Query,
    config: Config,
    directory: bool,
    _lease: Lease,
    last: Value,
    cancel: watch::Receiver<bool>,
}

impl Host {
    pub(super) async fn workspace_file_resource(
        &self,
        request: Request<Incoming>,
        route: Route,
    ) -> Response<HostBody> {
        if request.method() != Method::GET {
            let mut reply = response(
                StatusCode::METHOD_NOT_ALLOWED,
                bad("Workspace file requests require GET."),
            );
            reply
                .headers_mut()
                .insert(header::ALLOW, header::HeaderValue::from_static("GET"));
            return reply;
        }
        let input = match Input::parse(route, request.uri().query()) {
            Ok(input) => input,
            Err(error) => return response(StatusCode::BAD_REQUEST, error),
        };
        let Some(chat) = &self.chat else {
            return response(StatusCode::NOT_IMPLEMENTED, unknown_workspace());
        };
        if self.profile.is_none() {
            return response(StatusCode::NOT_IMPLEMENTED, unknown_workspace());
        }
        let config = chat.workspace_file_config();
        let runtime = &self.workspace_files;
        match input {
            Input::Stat(query) => {
                let value = chat.workspace_file_stat(&query, runtime).await;
                let status = if value["error"]["code"] == "workspace-file/too-many" {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::OK
                };
                response(status, value)
            }
            Input::Follow(query, directory) => {
                follow_response(chat, runtime, query, config, directory).await
            }
            Input::Text(query, range) => read_response(
                chat.workspace_file_text(query, range, config, runtime)
                    .await,
            ),
            Input::Bytes(query, base, range) => {
                match chat
                    .workspace_file_bytes(query, base, range, config, runtime)
                    .await
                {
                    Ok(page) => binary_response(page),
                    Err(error) => response(error_status(&error), error),
                }
            }
            Input::List(query) => {
                read_response(chat.workspace_file_list(query, config, runtime).await)
            }
            Input::Search(session, request) => read_response(
                chat.workspace_file_search(session, request, config, runtime)
                    .await,
            ),
        }
    }
}

async fn follow_response(
    chat: &Arc<Chat>,
    runtime: &Arc<Runtime>,
    query: Query,
    config: Config,
    directory: bool,
) -> Response<HostBody> {
    let Some(lease) = runtime.claim(Slot::Observer, config.max_observers) else {
        return response(StatusCode::SERVICE_UNAVAILABLE, busy());
    };
    let initial = follow_sample(chat, &query, runtime, directory).await;
    if initial["error"]["code"] == "workspace-file/too-many" {
        return response(StatusCode::SERVICE_UNAVAILABLE, initial);
    }
    let cancel = runtime.cancellation();
    let state = if terminal(&initial) {
        None
    } else {
        Some(Follow {
            chat: Arc::clone(chat),
            runtime: Arc::clone(runtime),
            query,
            config,
            directory,
            _lease: lease,
            last: initial.clone(),
            cancel,
        })
    };
    let updates = stream::unfold(state, |state| async move {
        let mut state = state?;
        loop {
            if *state.cancel.borrow() {
                return None;
            }
            tokio::select! {
                biased;
                _ = state.cancel.wait_for(|closed| *closed) => return None,
                _ = tokio::time::sleep(Duration::from_millis(state.config.poll_interval_ms)) => {}
            }
            let value =
                follow_sample(&state.chat, &state.query, &state.runtime, state.directory).await;
            if *state.cancel.borrow() {
                return None;
            }
            if value == state.last {
                continue;
            }
            state.last = value.clone();
            let next = if terminal(&value) { None } else { Some(state) };
            return Some((frame(&value), next));
        }
    });
    let frames = stream::once(async move { frame(&initial) }).chain(updates);
    let mut reply = Response::new(StreamBody::new(frames).boxed_unsync());
    reply.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/x-ndjson"),
    );
    reply.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    reply
}

async fn follow_sample(
    chat: &Arc<Chat>,
    query: &Query,
    runtime: &Runtime,
    directory: bool,
) -> Value {
    if directory {
        match chat.workspace_directory_sample(query, runtime).await {
            Ok(value) => json!({"ok":true,"value":value}),
            Err(error) => error,
        }
    } else {
        chat.workspace_file_stat(query, runtime).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn query_requires_one_session_and_file_without_accepting_a_client_root() {
        let parsed = Input::parse(Route::Stat, Some("sessionId=s1&path=notes%2Fa.txt")).unwrap();
        assert!(matches!(parsed, Input::Stat(query) if query.path == "notes/a.txt"));
        for query in [
            None,
            Some("sessionId=s1"),
            Some("sessionId=&path=a"),
            Some("sessionId=s1&path="),
            Some("sessionId=s1&path=a&path=b"),
            Some("sessionId=s1&path=a&root=elsewhere"),
            Some("sessionId=s1&path=%00"),
            Some("sessionId=s1&path=%FF"),
            Some("sessionId=s1&path=%A"),
        ] {
            assert!(Input::parse(Route::Stat, query).is_err());
        }
    }

    #[test]
    fn observation_config_accepts_only_bounded_integer_values() {
        let value = Config::defaults();
        assert!(Config::from_api_proxy(&value).is_ok());
        for (field, invalid) in [
            ("workspaceFilePollIntervalMs", json!(49)),
            ("workspaceFilePollIntervalMs", json!(60001)),
            ("workspaceFileMaxObservers", json!(0)),
            ("workspaceFileMaxObservers", json!(257)),
            ("workspaceFileMaxConcurrentStats", json!(0)),
            ("workspaceFileMaxConcurrentStats", json!(1.5)),
            ("workspaceFileMaxConcurrentReads", json!(0)),
            ("workspaceFileMaxBytes", json!(0)),
            ("workspaceFileMaxFileBytes", json!(128 * 1024 * 1024 + 1)),
            ("workspaceFileSearchMaxEntries", json!(1_000_001)),
        ] {
            let mut candidate = value.clone();
            candidate[field] = invalid;
            assert!(Config::from_api_proxy(&candidate).is_err());
        }
        assert!(!terminal(&failure("workspace-file/not-found", "missing")));
        assert!(terminal(&unknown_workspace()));
    }
    #[tokio::test]
    async fn limits_release_and_shutdown_waits_for_inflight_metadata() {
        let runtime = Arc::new(Runtime::default());
        let stat = runtime.claim_stat(1).unwrap();
        assert!(runtime.claim_stat(1).is_none());
        let observer = runtime.claim(Slot::Observer, 1).unwrap();
        assert!(runtime.claim(Slot::Observer, 1).is_none());
        drop(observer);
        assert!(runtime.claim(Slot::Observer, 1).is_some());
        let read = runtime.claim_read(1).unwrap();
        assert!(runtime.claim_read(1).is_none());
        let stopped = Arc::clone(&runtime);
        let task = tokio::spawn(async move { stopped.shutdown().await });
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        assert!(runtime.closed());
        assert!(runtime.claim_stat(2).is_none());
        drop(stat);
        assert!(!task.is_finished());
        drop(read);
        task.await.unwrap();
    }
}
