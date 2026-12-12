//! Value-free key and account authorization over the shared credential store.

use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, RwLock,
    },
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

#[path = "rust_host_deepseek_account_auth.rs"]
pub(super) mod deepseek_account;
#[path = "rust_host_deepseek_platform.rs"]
mod deepseek_platform;
pub(super) use deepseek_platform::Method as DeepSeekMethod;

use super::{
    account_pool::Pool,
    accounts,
    credentials::{self, Credentials},
    gemini_web_auth, model_defaults,
    oauth_chatgpt::{Config, Poll},
    profile::Settings,
};

const RETAIN: Duration = Duration::from_secs(5 * 60);
const MAX_RETAINED: usize = 128;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    List,
    Begin,
    State,
    Answer,
    Cancel,
    Logout,
    Usage,
    DeepSeek(DeepSeekMethod),
}

pub(super) struct Runtime {
    credentials: Arc<Credentials>,
    settings: Arc<Settings>,
    host: broadcast::Sender<Value>,
    flows: BTreeMap<String, &'static Value>,
    attempts: Mutex<BTreeMap<String, Attempt>>,
    closing: AtomicBool,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    active: RwLock<()>,
    stop: watch::Sender<bool>,
    pool: Arc<Pool>,
    deepseek_revision: watch::Sender<u64>,
    deepseek_profile: Mutex<Option<deepseek_platform::CachedProfile>>,
    account_catalog: Arc<super::deepseek_account_catalog::Runtime>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Running,
    Authorized,
    Cancelled,
    Failed,
}

struct Attempt {
    key: String,
    prompt: Option<String>,
    status: Status,
    finished: Option<Instant>,
    notice: Option<Value>,
    cancel: watch::Sender<bool>,
}

impl Runtime {
    pub fn new(
        credentials: Arc<Credentials>,
        settings: Arc<Settings>,
        host: broadcast::Sender<Value>,
        account_catalog: Arc<super::deepseek_account_catalog::Runtime>,
    ) -> Arc<Self> {
        let flows = model_defaults::login_flows()
            .filter_map(|(provider, login)| {
                let key = format!("llm-pi-ai/{provider}");
                credentials::valid_record_key(&key).then_some((key, login))
            })
            .collect();
        let stop = watch::channel(false).0;
        let pool = Pool::new(
            Arc::clone(&credentials),
            Arc::clone(&settings),
            host.clone(),
            stop.clone(),
        );
        Arc::new(Self {
            credentials,
            settings,
            host,
            flows,
            attempts: Mutex::default(),
            closing: AtomicBool::new(false),
            tasks: Mutex::default(),
            active: RwLock::new(()),
            stop,
            pool,
            deepseek_revision: watch::channel(0).0,
            deepseek_profile: Mutex::new(None),
            account_catalog,
        })
    }

    /// Admitted writes survive carrier disconnects; shutdown waits for the current commit.
    pub async fn rpc(self: &Arc<Self>, operation: Operation, payload: Value) -> Value {
        if let Operation::DeepSeek(method) = operation {
            return Box::pin(self.platform_rpc(method, payload)).await;
        }
        let runtime = Arc::clone(self);
        tokio::task::spawn_blocking(move || runtime.dispatch(operation, payload))
            .await
            .unwrap_or_else(|_| rejected("authorization is unavailable"))
    }

    pub async fn shutdown(self: &Arc<Self>) {
        self.closing.store(true, Ordering::Release);
        self.stop.send_replace(true);
        let runtime = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || {
            let _active = runtime.active.write().unwrap();
            let mut attempts = runtime.attempts.lock().unwrap();
            for attempt in attempts
                .values_mut()
                .filter(|attempt| attempt.status == Status::Running)
            {
                runtime.settle(attempt, Status::Cancelled);
            }
            attempts.clear();
        })
        .await;
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        for task in tasks {
            let _ = task.await;
        }
        self.pool.shutdown().await;
    }

    pub fn pool(&self) -> Arc<Pool> {
        Arc::clone(&self.pool)
    }

    fn dispatch(self: &Arc<Self>, operation: Operation, payload: Value) -> Value {
        let _active = self.active.read().unwrap();
        let mut attempts = self.attempts.lock().unwrap();
        if self.closing.load(Ordering::Acquire) {
            return rejected("authorization is unavailable");
        }
        if !payload.is_object() {
            return rejected("invalid authorization request");
        }
        if matches!(operation, Operation::Usage) {
            drop(attempts);
            return self.usage(payload);
        }
        attempts.retain(|_, attempt| attempt.finished.is_none_or(|time| time.elapsed() < RETAIN));
        let result = match operation {
            Operation::List => {
                let Ok(rows) = accounts::read(&self.credentials, accounts::CHATGPT) else {
                    return rejected("authorization accounts are unavailable");
                };
                let Ok(account_view) = accounts::view(&rows) else {
                    return rejected("authorization accounts are unavailable");
                };
                let mut entries = self.flows.iter().map(|(key, flow)| {
                json!({"key":key,"label":flow["label"],
                    "methods":[{"id":"api-key","label":flow["methodLabel"]}],
                    "inFlight":attempts.values().any(|attempt| attempt.key == *key && attempt.status == Status::Running),
                    "accounts":[]})
                }).collect::<Vec<_>>();
                entries.push(json!({"key":accounts::CHATGPT,"label":"ChatGPT",
                    "methods":[{"id":"oauth","label":"Sign in with ChatGPT (device code)"}],
                    "inFlight":attempts.values().any(|attempt|attempt.key==accounts::CHATGPT && attempt.status==Status::Running),
                    "accounts":account_view}));
                let snapshot = self.credentials.snapshot();
                let Ok(gemini_accounts) =
                    gemini_web_auth::accounts(snapshot.record("llm-account-auth", "gemini-web"))
                else {
                    return rejected("authorization accounts are unavailable");
                };
                entries.push(json!({"key":gemini_web_auth::KEY,"label":"Gemini Web",
                    "methods":[{"id":"cookies","label":"Import Cookies"}],
                    "inFlight":attempts.values().any(|attempt|attempt.key==gemini_web_auth::KEY && attempt.status==Status::Running),
                    "accounts":gemini_accounts}));
                let config = self.settings.snapshot().deepseek_account();
                let deepseek_accounts =
                    match snapshot.record("deepseek-account-platform", "default") {
                        Some(record) => {
                            let Ok((_, issuer)) = deepseek_account::grant(record) else {
                                return rejected("authorization accounts are unavailable");
                            };
                            if issuer == config.platform_origin {
                                let Ok(id) = deepseek_account::revision(record) else {
                                    return rejected("authorization accounts are unavailable");
                                };
                                vec![json!({"id":id,"label":"DeepSeek"})]
                            } else {
                                Vec::new()
                            }
                        }
                        None => Vec::new(),
                    };
                entries.push(json!({"key":deepseek_account::KEY,"label":"DeepSeek",
                    "methods":[{"id":"browser","label":"DeepSeek"}],
                    "inFlight":attempts.values().any(|attempt|attempt.key==deepseek_account::KEY && attempt.status==Status::Running),
                    "accounts":deepseek_accounts,"platformLinks":{
                        "usageUrl":format!("{}/usage",config.platform_origin),
                        "topUpUrl":format!("{}/top_up",config.platform_origin)
                    }}));
                ok(json!({"entries":entries}))
            }
            Operation::Begin => {
                let Some(key) = record_key(&payload) else {
                    return rejected("authorization flow is unavailable");
                };
                let account = key == accounts::CHATGPT;
                let gemini = key == gemini_web_auth::KEY;
                let deepseek = key == deepseek_account::KEY;
                if !self.flows.contains_key(key) && !account && !gemini && !deepseek {
                    return rejected("authorization flow is unavailable");
                }
                if account && accounts::read(&self.credentials, key).is_err() {
                    return rejected("authorization accounts are unavailable");
                }
                if gemini
                    && gemini_web_auth::accounts(
                        self.credentials
                            .snapshot()
                            .record("llm-account-auth", "gemini-web"),
                    )
                    .is_err()
                {
                    return rejected("authorization accounts are unavailable");
                }
                if payload.get("method").is_some_and(|method| {
                    method
                        != if account {
                            "oauth"
                        } else if deepseek {
                            "browser"
                        } else if gemini {
                            "cookies"
                        } else {
                            "api-key"
                        }
                }) {
                    return rejected("authorization method is unavailable");
                }
                if attempts
                    .values()
                    .any(|attempt| attempt.key == key && attempt.status == Status::Running)
                {
                    return rejected("authorization attempt is already running");
                }
                let id = Uuid::new_v4().to_string();
                let metadata = if deepseek {
                    match serde_json::from_value::<deepseek_account::Metadata>(
                        payload.get("client").cloned().unwrap_or_else(|| json!({})),
                    ) {
                        Ok(metadata) => Some(metadata),
                        Err(_) => return rejected("invalid account client metadata"),
                    }
                } else {
                    None
                };
                let login_source = payload
                    .get("loginSource")
                    .and_then(Value::as_str)
                    .unwrap_or("desktop");
                if deepseek && !matches!(login_source, "web" | "desktop") {
                    return rejected("invalid account login source");
                }
                let cancel = watch::channel(false).0;
                attempts.insert(
                    id.clone(),
                    Attempt {
                        key: key.into(),
                        prompt: (!account && !deepseek).then(|| Uuid::new_v4().to_string()),
                        status: Status::Running,
                        finished: None,
                        notice: None,
                        cancel: cancel.clone(),
                    },
                );
                if account {
                    let runtime = Arc::clone(self);
                    let config = self.settings.snapshot().authorization();
                    let task_id = id.clone();
                    let receiver = cancel.subscribe();
                    let task =
                        tokio::spawn(
                            async move { runtime.run_device(task_id, config, receiver).await },
                        );
                    let mut tasks = self.tasks.lock().unwrap();
                    tasks.retain(|task| !task.is_finished());
                    tasks.push(task);
                }
                if let Some(metadata) = metadata {
                    let runtime = Arc::clone(self);
                    let config = self.settings.snapshot().deepseek_account();
                    let task_id = id.clone();
                    let login_source = login_source.to_owned();
                    let task = tokio::spawn(async move {
                        runtime
                            .run_deepseek(
                                task_id,
                                config,
                                metadata,
                                login_source,
                                cancel.subscribe(),
                            )
                            .await
                    });
                    let mut tasks = self.tasks.lock().unwrap();
                    tasks.retain(|task| !task.is_finished());
                    tasks.push(task);
                }
                ok(json!({"attemptId":id}))
            }
            Operation::State | Operation::Answer | Operation::Cancel => {
                let Some(id) = payload["attemptId"]
                    .as_str()
                    .filter(|id| Uuid::parse_str(id).is_ok())
                else {
                    return rejected("authorization attempt is unavailable");
                };
                let Some(attempt) = attempts.get_mut(id) else {
                    return rejected("authorization attempt is unavailable");
                };
                match operation {
                    Operation::State => {
                        let mut view = json!({"id":id,"status":attempt.status});
                        if let Some(notice) = &attempt.notice {
                            view["notice"] = notice.clone();
                        }
                        if let Some(prompt) = &attempt.prompt {
                            let message = if attempt.key == gemini_web_auth::KEY {
                                json!("Gemini cookies JSON")
                            } else {
                                self.flows[&attempt.key]["message"].clone()
                            };
                            view["prompt"] = json!({"id":prompt,"kind":"secret","message":message});
                        }
                        if attempt.status == Status::Failed {
                            view["error"] = json!("authorization failed")
                        }
                        ok(json!({"attempt":view}))
                    }
                    Operation::Cancel => {
                        if attempt.status == Status::Running {
                            self.settle(attempt, Status::Cancelled)
                        }
                        ok(json!({}))
                    }
                    Operation::Answer => {
                        if attempt.status != Status::Running {
                            return rejected("authorization attempt is no longer running");
                        }
                        if attempt.prompt.is_none()
                            || payload["promptId"].as_str() != attempt.prompt.as_deref()
                        {
                            return rejected("authorization prompt is unavailable");
                        }
                        let Some(value) = payload["value"]
                            .as_str()
                            .filter(|value| value.encode_utf16().count() <= 65_536)
                        else {
                            return rejected("authorization answer is invalid");
                        };
                        attempt.prompt = None;
                        if attempt.key == gemini_web_auth::KEY {
                            let runtime = Arc::clone(self);
                            let config = self.settings.snapshot().account_settings().clone();
                            let previous = self
                                .credentials
                                .snapshot()
                                .record("llm-account-auth", "gemini-web")
                                .cloned();
                            let task_id = id.to_owned();
                            let value = value.to_owned();
                            let cancel = attempt.cancel.subscribe();
                            let task = tokio::spawn(async move {
                                runtime
                                    .run_gemini_import(task_id, config, value, previous, cancel)
                                    .await;
                            });
                            let mut tasks = self.tasks.lock().unwrap();
                            tasks.retain(|task| !task.is_finished());
                            tasks.push(task);
                            return ok(json!({}));
                        }
                        let changed = if value.is_empty() {
                            Err(())
                        } else {
                            self.credentials
                                .modify_record(&attempt.key, |_| {
                                    Ok(Some(json!({"kind":"api-key","key":value})))
                                })
                                .map_err(|_| ())
                        };
                        match changed {
                            Ok(changed) => {
                                if changed {
                                    self.event("credentials/record-updated", json!([attempt.key]))
                                }
                                self.settle(attempt, Status::Authorized);
                            }
                            Err(()) => self.settle(attempt, Status::Failed),
                        }
                        ok(json!({}))
                    }
                    _ => unreachable!("attempt operation"),
                }
            }
            Operation::Logout => {
                let Some(key) = record_key(&payload) else {
                    return rejected("authorization flow is unavailable");
                };
                if key == deepseek_account::KEY {
                    for attempt in attempts
                        .values_mut()
                        .filter(|attempt| attempt.key == key && attempt.status == Status::Running)
                    {
                        self.settle(attempt, Status::Cancelled);
                    }
                }
                if attempts
                    .values()
                    .any(|attempt| attempt.key == key && attempt.status == Status::Running)
                {
                    return rejected("cancel authorization before signing out");
                }
                if key == deepseek_account::KEY {
                    let config = self.settings.snapshot().deepseek_account();
                    let metadata = match serde_json::from_value::<deepseek_account::Metadata>(
                        payload.get("client").cloned().unwrap_or_else(|| json!({})),
                    ) {
                        Ok(metadata) => metadata,
                        Err(_) => return rejected("invalid account client metadata"),
                    };
                    let mut removed = None;
                    let changed = self.credentials.modify_record(key, |current| {
                        if let Some(current) = current {
                            let (_, issuer) = deepseek_account::grant(current)?;
                            if issuer != config.platform_origin {
                                return Err(std::io::Error::other("account issuer changed"));
                            }
                            if payload.get("accountId").is_some_and(|id| {
                                id.as_str() != deepseek_account::revision(current).ok().as_deref()
                            }) {
                                return Err(std::io::Error::other("account changed"));
                            }
                            removed = Some(current.clone());
                        }
                        Ok(None)
                    });
                    return match changed {
                        Ok(changed) => {
                            if changed {
                                self.deepseek_changed();
                            }
                            if let Some(record) = removed {
                                let mut stop = self.stop.subscribe();
                                let task = tokio::spawn(async move {
                                    config.logout(&record, &metadata, &mut stop).await
                                });
                                let mut tasks = self.tasks.lock().unwrap();
                                tasks.retain(|task| !task.is_finished());
                                tasks.push(task);
                            }
                            ok(json!({}))
                        }
                        Err(_) => rejected("sign-out failed"),
                    };
                }
                let mut retiring_account = None;
                let removal = if let Some(id) = payload.get("accountId") {
                    if key == gemini_web_auth::KEY {
                        let Some(id) = id.as_str().filter(|id| !id.is_empty() && id.len() <= 256)
                        else {
                            return rejected("sign-out failed");
                        };
                        let removal = self.credentials.modify_record(key, |current| {
                            if current
                                .and_then(|row| row.pointer("/payload/accountId"))
                                .and_then(Value::as_str)
                                != Some(id)
                            {
                                return Err(std::io::Error::other("account unavailable"));
                            }
                            Ok(None)
                        });
                        return match removal {
                            Ok(changed) => {
                                super::media_gemini_web::retire(&self.credentials, Some(id), None);
                                if changed {
                                    self.event("credentials/record-updated", json!([key]));
                                }
                                ok(json!({}))
                            }
                            Err(_) => rejected("sign-out failed"),
                        };
                    }
                    if key != accounts::CHATGPT {
                        return rejected("sign-out failed");
                    }
                    let Some(id) = id
                        .as_str()
                        .filter(|id| !id.is_empty() && id.encode_utf16().count() <= 256)
                    else {
                        return rejected("sign-out failed");
                    };
                    accounts::remove(&self.credentials, key, id)
                } else {
                    self.credentials.modify_record(key, |current| {
                        if key == gemini_web_auth::KEY {
                            retiring_account = current
                                .and_then(|row| row.pointer("/payload/accountId"))
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                        }
                        Ok(None)
                    })
                };
                match removal {
                    Ok(changed) => {
                        if key == gemini_web_auth::KEY {
                            super::media_gemini_web::retire(
                                &self.credentials,
                                retiring_account.as_deref(),
                                None,
                            );
                        }
                        if changed {
                            self.event("credentials/record-updated", json!([key]))
                        }
                        ok(json!({}))
                    }
                    Err(_) => rejected("sign-out failed"),
                }
            }
            Operation::Usage => {
                rejected("Account usage could not be loaded. Try again or sign in again.")
            }
            Operation::DeepSeek(_) => unreachable!("Platform RPC uses the asynchronous path"),
        };
        while attempts
            .values()
            .filter(|attempt| attempt.finished.is_some())
            .count()
            > MAX_RETAINED
        {
            let id = attempts
                .iter()
                .filter_map(|(id, attempt)| attempt.finished.map(|time| (id.clone(), time)))
                .min_by_key(|(_, time)| *time)
                .unwrap()
                .0;
            attempts.remove(&id);
        }
        result
    }

    pub fn deepseek_revocation(&self) -> watch::Receiver<u64> {
        self.deepseek_revision.subscribe()
    }

    /// Capture one account sign-in for an export and discard it when that sign-in changes.
    pub async fn open_deepseek_chat_export(
        self: &Arc<Self>,
        metadata: deepseek_account::Metadata,
    ) -> std::io::Result<Option<deepseek_account::ChatHistoryAccess>> {
        if self.closing.load(Ordering::Acquire) {
            return Ok(None);
        }
        let revoked = self.deepseek_revocation();
        let config = self.settings.snapshot().deepseek_account();
        let credentials = Arc::clone(&self.credentials);
        let record = tokio::task::spawn_blocking(move || {
            credentials
                .snapshot()
                .record("deepseek-account-platform", "default")
                .cloned()
        })
        .await
        .map_err(std::io::Error::other)?;
        let Some(record) = record else {
            return Ok(None);
        };
        if revoked.has_changed().unwrap_or(true) {
            return Ok(None);
        }
        deepseek_account::ChatHistoryAccess::open(
            config,
            &record,
            metadata,
            Arc::clone(self),
            revoked,
        )
        .map(Some)
    }

    pub async fn deepseek_credential(
        &self,
        endpoint: &reqwest::Url,
    ) -> std::io::Result<Option<deepseek_account::RequestCredential>> {
        let credentials = Arc::clone(&self.credentials);
        let config = self.settings.snapshot().deepseek_account();
        let endpoint = endpoint.clone();
        if self.closing.load(Ordering::Acquire) {
            return Ok(None);
        }
        tokio::task::spawn_blocking(move || {
            config.request_credential(&credentials.snapshot(), &endpoint)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    pub async fn deepseek_credential_is_current(&self, revision: &str) -> std::io::Result<bool> {
        let config = self.settings.snapshot().deepseek_account();
        let endpoint =
            reqwest::Url::parse(&config.inference_origin).map_err(std::io::Error::other)?;
        Ok(self
            .deepseek_credential(&endpoint)
            .await?
            .is_some_and(|credential| credential.revision == revision))
    }

    pub async fn reject_deepseek_account(self: &Arc<Self>, revision: &str) -> std::io::Result<()> {
        let runtime = Arc::clone(self);
        let issuer = self.settings.snapshot().deepseek_account().platform_origin;
        let revision = revision.to_owned();
        tokio::task::spawn_blocking(move || {
            let _active = runtime.active.read().unwrap();
            if runtime.closing.load(Ordering::Acquire) {
                return Ok(());
            }
            let changed = runtime
                .credentials
                .modify_record(deepseek_account::KEY, |current| {
                    let Some(current) = current else {
                        return Ok(None);
                    };
                    let (_, current_issuer) = deepseek_account::grant(current)?;
                    if current_issuer == issuer && deepseek_account::revision(current)? == revision
                    {
                        Ok(None)
                    } else {
                        Ok(Some(current.clone()))
                    }
                })?;
            if changed {
                runtime.deepseek_changed();
            }
            Ok::<_, std::io::Error>(())
        })
        .await
        .map_err(std::io::Error::other)?
    }

    fn deepseek_changed(&self) {
        self.deepseek_revision
            .send_modify(|revision| *revision = revision.wrapping_add(1));
        self.deepseek_profile.lock().unwrap().take();
        self.account_catalog.invalidate();
        self.event("credentials/record-updated", json!([deepseek_account::KEY]));
    }

    async fn run_deepseek(
        self: Arc<Self>,
        id: String,
        config: deepseek_account::Config,
        metadata: deepseek_account::Metadata,
        login_source: String,
        mut cancel: watch::Receiver<bool>,
    ) {
        let credentials = Arc::clone(&self.credentials);
        let prepared = tokio::task::spawn_blocking(move || {
            let previous = credentials
                .snapshot()
                .record("deepseek-account-platform", "default")
                .cloned();
            if let Some(previous) = &previous {
                deepseek_account::grant(previous)?;
            }
            Ok::<_, std::io::Error>((deepseek_account::device(&credentials)?, previous))
        })
        .await;
        let authorized = match prepared {
            Ok(Ok((device, previous))) => deepseek_account::authorize(
                &config,
                &device,
                &metadata,
                &login_source,
                &mut cancel,
                |notice| {
                    if let Some(attempt) = self
                        .attempts
                        .lock()
                        .unwrap()
                        .get_mut(&id)
                        .filter(|attempt| attempt.status == Status::Running)
                    {
                        attempt.notice = Some(notice);
                    }
                },
            )
            .await
            .map(|authorized| (authorized, previous)),
            _ => Err(std::io::Error::other("account storage unavailable")),
        };
        let (mut authorized, previous) = match authorized {
            Ok(authorized) => authorized,
            Err(_) => {
                if let Some(attempt) = self
                    .attempts
                    .lock()
                    .unwrap()
                    .get_mut(&id)
                    .filter(|attempt| attempt.status == Status::Running)
                {
                    self.settle(
                        attempt,
                        if self.closing.load(Ordering::Acquire) || *cancel.borrow() {
                            Status::Cancelled
                        } else {
                            Status::Failed
                        },
                    );
                }
                return;
            }
        };
        let runtime = Arc::clone(&self);
        let record = authorized.record.clone();
        let initial = authorized.initial_profile.take().and_then(|outcome| {
            deepseek_account::revision(&record)
                .ok()
                .map(|revision| deepseek_platform::CachedProfile::initial(revision, outcome))
        });
        let committed = tokio::task::spawn_blocking(move || {
            let mut attempts = runtime.attempts.lock().unwrap();
            let Some(attempt) = attempts
                .get_mut(&id)
                .filter(|attempt| attempt.status == Status::Running)
            else {
                return false;
            };
            if runtime.closing.load(Ordering::Acquire) {
                runtime.settle(attempt, Status::Cancelled);
                return false;
            }
            let current = runtime.settings.snapshot().deepseek_account();
            let saved = if current.platform_origin != config.platform_origin
                || current.inference_origin != config.inference_origin
            {
                Err(std::io::Error::other("account deployment changed"))
            } else {
                runtime
                    .credentials
                    .modify_record(deepseek_account::KEY, |current| {
                        if current != previous.as_ref() {
                            return Err(std::io::Error::other("account changed"));
                        }
                        Ok(Some(record))
                    })
            };
            match saved {
                Ok(changed) => {
                    if changed {
                        runtime.deepseek_changed();
                    }
                    if let Some(initial) = initial {
                        *runtime.deepseek_profile.lock().unwrap() = Some(initial);
                    }
                    runtime.settle(attempt, Status::Authorized);
                    true
                }
                Err(_) => {
                    runtime.settle(attempt, Status::Failed);
                    false
                }
            }
        })
        .await
        .unwrap_or(false);
        if committed {
            deepseek_account::reply(
                &mut authorized.callback,
                302,
                Some(authorized.completion.as_str()),
            )
            .await;
        } else {
            deepseek_account::reply(&mut authorized.callback, 204, None).await;
        }
    }

    async fn run_gemini_import(
        self: Arc<Self>,
        id: String,
        config: Value,
        value: String,
        previous: Option<Value>,
        mut cancel: watch::Receiver<bool>,
    ) {
        let mut stopped = self.stop.subscribe();
        let result = tokio::select! {
            biased;
            _ = stopped.wait_for(|value|*value) => Err("authorization stopped".into()),
            result = gemini_web_auth::import(&config, &value, &mut cancel) => result,
        };
        let runtime = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || {
            let mut attempts = runtime.attempts.lock().unwrap();
            let Some(attempt) = attempts
                .get_mut(&id)
                .filter(|attempt| attempt.status == Status::Running)
            else {
                return;
            };
            if runtime.closing.load(Ordering::Acquire) {
                runtime.settle(attempt, Status::Cancelled);
                return;
            }
            let stored = result.map_err(|_| ()).and_then(|grant| {
                if previous
                    .as_ref()
                    .and_then(|row| row.pointer("/payload/accountId"))
                    .is_some_and(|account| account != &grant["accountId"])
                {
                    return Err(());
                }
                runtime
                    .credentials
                    .modify_record(gemini_web_auth::KEY, |current| {
                        if current.and_then(|row| row.pointer("/payload/revision"))
                            != previous
                                .as_ref()
                                .and_then(|row| row.pointer("/payload/revision"))
                        {
                            return Err(std::io::Error::other("account changed"));
                        }
                        Ok(Some(json!({"kind":"grant","payload":grant})))
                    })
                    .map_err(|_| ())
            });
            match stored {
                Ok(changed) => {
                    if let Some(previous) = &previous {
                        super::media_gemini_web::retire(
                            &runtime.credentials,
                            previous
                                .pointer("/payload/accountId")
                                .and_then(Value::as_str),
                            previous
                                .pointer("/payload/revision")
                                .and_then(Value::as_str),
                        );
                    }
                    if changed {
                        runtime.event("credentials/record-updated", json!([gemini_web_auth::KEY]));
                    }
                    runtime.settle(attempt, Status::Authorized);
                }
                Err(()) => runtime.settle(attempt, Status::Failed),
            }
        })
        .await;
    }

    async fn run_device(
        self: Arc<Self>,
        id: String,
        config: Config,
        mut cancel: watch::Receiver<bool>,
    ) {
        let mut stopped = self.stop.subscribe();
        let attempt = async {
            let client = config.client()?;
            let device = config.start(&client).await?;
            {
                let mut attempts = self.attempts.lock().unwrap();
                let Some(attempt) = attempts
                    .get_mut(&id)
                    .filter(|attempt| attempt.status == Status::Running)
                else {
                    return Err(std::io::Error::other("authorization cancelled"));
                };
                attempt.notice = Some(config.notice(&device));
            }
            let mut interval = device.interval;
            loop {
                match config.poll(&client, &device).await? {
                    Poll::Complete(credential) => return Ok(credential),
                    Poll::Pending => {}
                    Poll::SlowDown => interval = interval.saturating_add(Duration::from_secs(5)),
                }
                tokio::time::sleep(interval).await;
            }
        };
        let credential = tokio::select! {
            biased;
            _ = stopped.wait_for(|value|*value) => Err(std::io::Error::other("authorization stopped")),
            _ = cancel.wait_for(|value|*value) => Err(std::io::Error::other("authorization cancelled")),
            result = tokio::time::timeout(Duration::from_millis(config.login_timeout_ms.min(900_000)),attempt) =>
                result.unwrap_or_else(|_|Err(std::io::Error::other("authorization expired"))),
        };
        let runtime = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || {
            let mut attempts = runtime.attempts.lock().unwrap();
            let Some(attempt) = attempts
                .get_mut(&id)
                .filter(|attempt| attempt.status == Status::Running)
            else {
                return;
            };
            if runtime.closing.load(Ordering::Acquire) {
                runtime.settle(attempt, Status::Cancelled);
                return;
            }
            let stored = credential.and_then(|credential| {
                runtime
                    .credentials
                    .modify_record(accounts::CHATGPT, |current| {
                        Ok(Some(accounts::add(current, credential)?))
                    })
            });
            match stored {
                Ok(changed) => {
                    if changed {
                        runtime.event("credentials/record-updated", json!([accounts::CHATGPT]))
                    }
                    runtime.settle(attempt, Status::Authorized);
                }
                Err(_) => runtime.settle(attempt, Status::Failed),
            }
        })
        .await;
    }

    fn usage(&self, payload: Value) -> Value {
        let failure = || rejected("Account usage could not be loaded. Try again or sign in again.");
        if record_key(&payload) != Some(accounts::CHATGPT) {
            return failure();
        }
        let Some(id) = payload["accountId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.encode_utf16().count() <= 256)
        else {
            return failure();
        };
        match self.pool.usage(id) {
            Ok(usage) => ok(json!({"usage":usage})),
            Err(_) => failure(),
        }
    }

    fn event(&self, event: &str, args: Value) {
        let _ = self
            .host
            .send(json!({"type":"host/remote-event","event":event,"args":args}));
    }

    fn settle(&self, attempt: &mut Attempt, status: Status) {
        attempt.status = status;
        attempt.prompt = None;
        attempt.finished = Some(Instant::now());
        attempt.cancel.send_replace(true);
        self.event("authorization/settled", json!([attempt.key, status]));
    }
}

fn record_key(payload: &Value) -> Option<&str> {
    payload["key"]
        .as_str()
        .filter(|key| credentials::valid_record_key(key))
}

fn ok(value: Value) -> Value {
    json!({"ok":true,"value":value})
}
fn rejected(message: &str) -> Value {
    json!({"ok":false,"error":{"code":"internal","message":message,"details":{}}})
}
