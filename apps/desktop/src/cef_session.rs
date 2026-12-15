//! One CEF Browser connection with restricted tool dispatch and cancellable callbacks.

pub(crate) use crate::cef_process::Config;
use crate::cef_process::{Event, Worker};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex, Weak,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REGEX_JOBS: usize = 4;
const MAX_CALLBACKS: usize = 64;

/// Immutable debug capabilities selected for this worker's launch.
#[derive(Clone, Copy, Default)]
pub(crate) struct DebugPolicy {
    pub scripts: bool,
    pub full_cdp: bool,
}

impl DebugPolicy {
    fn resolve(mut self) -> Result<Self, String> {
        for (name, capability) in [
            ("HYDRA_CEF_ALLOW_SCRIPT_EXECUTION", &mut self.scripts),
            ("HYDRA_CEF_ALLOW_FULL_CDP", &mut self.full_cdp),
        ] {
            match std::env::var(name) {
                Ok(value) if value == "0" => *capability = false,
                Ok(value) if value == "1" => {}
                Err(std::env::VarError::NotPresent) => {}
                _ => return Err(format!("{name} must be 0 or 1")),
            }
        }
        Ok(self)
    }
}

#[derive(Default)]
struct DebugState {
    script: Option<Value>,
    cdp: Option<Value>,
}

/// Browser inventory and process completion for the owning Desktop connection.
pub(crate) enum Update {
    Tabs(Value),
    Agent(Value),
    Event(Value),
    Closed(Result<(), String>),
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum CallbackKind {
    Permission,
    Model,
}

struct PendingCallback {
    message: Value,
    generation: u64,
    tab: u64,
}

struct RegexJob {
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

struct Runtime {
    worker: Mutex<Weak<Worker>>,
    jobs: Mutex<BTreeMap<u64, RegexJob>>,
    inventory: Mutex<Value>,
    callbacks: Mutex<BTreeMap<(CallbackKind, u64), PendingCallback>>,
    page_agent_owner: Mutex<Option<String>>,
    update: Arc<dyn Fn(Update) + Send + Sync>,
    debug: Mutex<DebugState>,
    admission: Mutex<()>,
    browser_config: Mutex<[Value; 2]>,
    regex_generation: AtomicU64,
    control_generation: AtomicU64,
    closing: AtomicBool,
    canceling: AtomicBool,
}

impl Runtime {
    fn worker(&self) -> Option<Arc<Worker>> {
        self.worker.lock().unwrap().upgrade()
    }

    fn cancel_jobs(&self) {
        self.regex_generation.fetch_add(1, Ordering::AcqRel);
        for job in self.jobs.lock().unwrap().values() {
            job.cancel.store(true, Ordering::Release);
        }
    }

    fn cancel_control(&self) {
        {
            let _admission = self.admission.lock().unwrap();
            self.control_generation.fetch_add(1, Ordering::AcqRel);
            self.reset_debug();
        }
        self.cancel_jobs();
        self.cancel_callbacks(|_| true);
    }

    fn reset_debug(&self) {
        *self.debug.lock().unwrap() = DebugState::default();
        if let Some(worker) = self.worker() {
            let mut args = self.browser_config.lock().unwrap()[1].clone();
            args["cefAgentSettings"] = json!(true);
            args["experimentalScriptExecution"] = json!(false);
            args["fullCdpAccess"] = json!(false);
            let _ = worker.send(json!({"type":"command","method":"configure_browser","args":args}));
        }
    }

    fn cancel_callbacks(&self, matches: impl Fn(&PendingCallback) -> bool) {
        let mut callbacks = self.callbacks.lock().unwrap();
        let keys: Vec<_> = callbacks
            .iter()
            .filter_map(|(key, pending)| matches(pending).then_some(*key))
            .collect();
        let removed: Vec<_> = keys
            .into_iter()
            .filter_map(|key| callbacks.remove(&key).map(|pending| (key, pending)))
            .collect();
        drop(callbacks);
        for ((kind, id), pending) in removed {
            self.deny_callback(pending.message.clone());
            (self.update)(Update::Agent(cancellation(kind, id, &pending.message)));
        }
    }

    fn callback(&self, message: Value) {
        let Some((kind, id, canceled)) = callback_key(&message) else {
            return;
        };
        if canceled {
            let mut callbacks = self.callbacks.lock().unwrap();
            let matches = callbacks.get(&(kind, id)).is_some_and(|pending| {
                kind != CallbackKind::Model
                    || pending.message["pageAgentOwner"] == message["pageAgentOwner"]
            });
            if matches {
                callbacks.remove(&(kind, id));
            }
            drop(callbacks);
            if matches {
                (self.update)(Update::Agent(message));
            }
            return;
        }
        let generation = self.control_generation.load(Ordering::Acquire);
        let tab = message["tabId"].as_u64().filter(|tab| *tab > 0);
        let assigned = self.inventory.lock().unwrap()["agentTabId"].as_u64();
        let owner_matches = kind != CallbackKind::Model
            || message["pageAgentOwner"].as_str().is_some_and(|owner| {
                self.page_agent_owner.lock().unwrap().as_deref() == Some(owner)
            });
        let mut callbacks = self.callbacks.lock().unwrap();
        if callbacks.contains_key(&(kind, id)) {
            return;
        }
        if self.closing.load(Ordering::Acquire)
            || self.canceling.load(Ordering::Acquire)
            || generation != self.control_generation.load(Ordering::Acquire)
            || callbacks.len() >= MAX_CALLBACKS
            || tab.is_none()
            || tab != assigned
            || !owner_matches
        {
            drop(callbacks);
            self.deny_callback(message);
            return;
        }
        callbacks.insert(
            (kind, id),
            PendingCallback {
                message: message.clone(),
                generation,
                tab: tab.unwrap(),
            },
        );
        drop(callbacks);
        (self.update)(Update::Agent(message));
    }

    fn answer(&self, message: &Value) -> Result<(), String> {
        let (kind, id) = match message["method"].as_str() {
            Some("browser_permission_response") => {
                (CallbackKind::Permission, message["args"]["id"].as_u64())
            }
            Some("page_agent_llm_response") => {
                (CallbackKind::Model, message["args"]["callId"].as_u64())
            }
            _ => return Err("This is not a Browser callback reply".into()),
        };
        let id = id.ok_or("The Browser callback reply has no request ID")?;
        let assigned = self.inventory.lock().unwrap()["agentTabId"].as_u64();
        let mut callbacks = self.callbacks.lock().unwrap();
        let pending = callbacks
            .get(&(kind, id))
            .ok_or("The Browser callback has already ended")?;
        if pending.generation != self.control_generation.load(Ordering::Acquire)
            || self.closing.load(Ordering::Acquire)
            || self.canceling.load(Ordering::Acquire)
            || Some(pending.tab) != assigned
            || (kind == CallbackKind::Model
                && message["args"]["pageAgentOwner"] != pending.message["pageAgentOwner"])
        {
            return Err("The Browser callback no longer owns its tab or model request".into());
        }
        let worker = self
            .worker()
            .ok_or("The Browser callback process has closed")?;
        worker.send(json!({"type":"agent","message":message}))?;
        callbacks.remove(&(kind, id));
        Ok(())
    }

    fn join_jobs(&self) -> Result<(), String> {
        self.cancel_jobs();
        let jobs = std::mem::take(&mut *self.jobs.lock().unwrap());
        let mut failed = false;
        for (_, job) in jobs {
            failed |= job.thread.join().is_err();
        }
        if failed {
            Err("A CEF regular expression worker did not finish cleanly".into())
        } else {
            Ok(())
        }
    }

    fn event(self: &Arc<Self>, frame: Value, update: &impl Fn(Update)) {
        match frame["type"].as_str() {
            Some("regex-evaluate") => self.regex(frame),
            Some("regex-cancel") => {
                if let Some(job) = frame["id"].as_u64().and_then(|id| {
                    self.jobs
                        .lock()
                        .unwrap()
                        .get(&id)
                        .map(|job| job.cancel.clone())
                }) {
                    job.store(true, Ordering::Release);
                }
            }
            Some("event") if frame["event"] == "hydra-desktop:browser-lab-tabs" => {
                let value = frame["value"].clone();
                let mut inventory = self.inventory.lock().unwrap();
                if inventory["agentTabId"].as_u64().is_some()
                    && inventory["agentTabId"] != value["agentTabId"]
                {
                    self.cancel_jobs();
                    self.reset_debug();
                }
                *inventory = value.clone();
                drop(inventory);
                self.cancel_callbacks(|pending| Some(pending.tab) != value["agentTabId"].as_u64());
                update(Update::Tabs(value));
            }
            Some("event") => update(Update::Event(frame)),
            _ => {}
        }
    }

    fn deny_callback(&self, message: Value) {
        if let Some((worker, reply)) = self.worker().zip(callback_denial(&message)) {
            let _ = worker.send(reply);
        }
    }

    fn regex(self: &Arc<Self>, frame: Value) {
        let Some(id) = frame["id"].as_u64().filter(|id| *id > 0) else {
            return;
        };
        let allowed = frame["tabId"]
            .as_u64()
            .filter(|tab| *tab > 0)
            .is_some_and(|tab| Some(tab) == self.inventory.lock().unwrap()["agentTabId"].as_u64());
        let Some(worker) = self.worker() else {
            return;
        };
        let mut jobs = self.jobs.lock().unwrap();
        let finished: Vec<_> = jobs
            .iter()
            .filter_map(|(id, job)| job.thread.is_finished().then_some(*id))
            .collect();
        for id in finished {
            if let Some(job) = jobs.remove(&id) {
                let _ = job.thread.join();
            }
        }
        if jobs.contains_key(&id) {
            return;
        }
        if !allowed || self.closing.load(Ordering::Acquire) || jobs.len() >= MAX_REGEX_JOBS {
            let _ = worker.send(json!({"type":"regex-result","id":id,
                "error":"The Browser regular expression request has no current tab or exceeds its concurrency limit"}));
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let task_cancel = cancel.clone();
        let runtime = self.clone();
        let generation = self.regex_generation.load(Ordering::Acquire);
        let task = thread::spawn(move || {
            let reply = crate::browser_cef_regex::evaluate(&frame, task_cancel.clone());
            if !task_cancel.load(Ordering::Acquire)
                && !runtime.closing.load(Ordering::Acquire)
                && runtime.regex_generation.load(Ordering::Acquire) == generation
            {
                let _ = worker.send(reply);
            }
        });
        jobs.insert(
            id,
            RegexJob {
                cancel,
                thread: task,
            },
        );
    }
}

/// Process and callbacks owned by one Rust Desktop Browser connection.
pub(crate) struct Session {
    pub pid: u32,
    pub handle: String,
    worker: Arc<Worker>,
    runtime: Arc<Runtime>,
    operations: Mutex<()>,
    fixture_origin: Option<String>,
    host_port: u16,
    debug_policy: DebugPolicy,
}

impl Session {
    /// Opens debug capabilities only when the Host explicitly enables them at launch.
    pub fn open(
        config: Config,
        debug_policy: DebugPolicy,
        callback: impl Fn(Update) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let debug_policy = debug_policy.resolve()?;
        let timeout = config.startup_timeout;
        let fixture_origin = config.fixture_origin.clone();
        let host_port = config.host_port;
        if !config.profile.is_absolute() || host_port == 0 {
            return Err(
                "CEF requires an absolute private profile and a protected Host port".into(),
            );
        }
        let download_directory = config.profile.join("downloads");
        std::fs::create_dir_all(&download_directory).map_err(|error| {
            format!("Cannot create private Browser download directory: {error}")
        })?;
        let runtime = Arc::new(Runtime {
            worker: Mutex::new(Weak::new()),
            jobs: Mutex::default(),
            inventory: Mutex::new(json!({})),
            callbacks: Mutex::default(),
            page_agent_owner: Mutex::new(None),
            update: Arc::new(callback),
            debug: Mutex::default(),
            admission: Mutex::new(()),
            browser_config: Mutex::new(std::array::from_fn(|_| {
                json!({
                    "navigationPolicy":"ask","downloadPolicy":"ask","uploadPolicy":"ask",
                    "downloadDirectory":download_directory,"askWhereToSave":false,
                    "readinessTimeoutMs":4_000,"experimentalScriptExecution":false,
                    "fullCdpAccessAllowed":debug_policy.full_cdp,"fullCdpAccess":false
                })
            })),
            regex_generation: AtomicU64::new(1),
            control_generation: AtomicU64::new(1),
            closing: AtomicBool::new(false),
            canceling: AtomicBool::new(false),
        });
        let observed = runtime.clone();
        let (ready, started) = mpsc::sync_channel(1);
        let worker = Arc::new(Worker::spawn(config, move |event| match event {
            Event::Ready { pid, handle } => {
                let _ = ready.try_send((pid, handle));
            }
            Event::Agent(message) => observed.callback(message),
            Event::Flush(done) => {
                let _ = done.send(());
            }
            Event::Event(frame) => observed.event(frame, &|update| (observed.update)(update)),
            Event::Closed(result) => {
                observed.closing.store(true, Ordering::Release);
                observed.cancel_control();
                (observed.update)(Update::Closed(result));
            }
        })?);
        *runtime.worker.lock().unwrap() = Arc::downgrade(&worker);
        let (pid, handle) = started
            .recv_timeout(timeout)
            .map_err(|_| "CEF did not deliver its contained Browser surface")?;
        let session = Self {
            pid,
            handle,
            worker,
            runtime,
            operations: Mutex::new(()),
            fixture_origin,
            host_port,
            debug_policy,
        };
        for from_host in [false, true] {
            let capability = session.command(
                "configure_browser",
                json!({
                    "cefAgentSettings":from_host,"navigationPolicy":"ask","downloadPolicy":"ask",
                    "uploadPolicy":"ask","experimentalScriptExecution":false,
                    "fullCdpAccessAllowed":debug_policy.full_cdp,"fullCdpAccess":false,"readinessTimeoutMs":4_000,
                    "downloadDirectory":download_directory,"askWhereToSave":false
                }),
            )?;
            if debug_policy.scripts && capability["scriptTargetPinning"] != true {
                return Err(
                    "The CEF worker cannot confirm document-pinned JavaScript execution".into(),
                );
            }
        }
        let tabs = session.command("lab_tabs", json!({}))?;
        *session.runtime.inventory.lock().unwrap() = tabs;
        Ok(session)
    }

    /// Sends a trusted Desktop control or callback without waiting for a response.
    pub fn send(&self, frame: Value) -> Result<(), String> {
        if frame["type"] == "agent"
            && matches!(
                frame["message"]["method"].as_str(),
                Some("browser_permission_response" | "page_agent_llm_response")
            )
        {
            return self.runtime.answer(&frame["message"]);
        }
        if frame["type"] == "agent" {
            return Err("Agent Browser operations must use the approved request path".into());
        }
        self.worker.send(frame)
    }

    /// Returns the latest worker inventory without issuing a Browser request.
    pub fn flush_events(&self) -> Result<(), String> {
        self.worker.flush_events(REQUEST_TIMEOUT)
    }

    pub fn inventory(&self) -> Value {
        self.runtime.inventory.lock().unwrap().clone()
    }

    /// Runs a trusted Desktop command outside the UI thread.
    pub fn command(&self, method: &str, args: Value) -> Result<Value, String> {
        if self.runtime.closing.load(Ordering::Acquire) {
            return Err("The CEF Browser connection has closed".into());
        }
        if method == "configure_browser"
            && ((!self.debug_policy.scripts && args["experimentalScriptExecution"] == true)
                || (!self.debug_policy.full_cdp
                    && (args["fullCdpAccess"] == true || args["fullCdpAccessAllowed"] == true)))
        {
            return Err("The Browser launch policy does not allow these debug capabilities".into());
        }
        let reply = self.worker.request(
            json!({"type":"command","method":method,"args":args}),
            REQUEST_TIMEOUT,
        )?;
        if method == "configure_browser" {
            if let Some(fields) = args.as_object() {
                let mut configs = self.runtime.browser_config.lock().unwrap();
                let slot = usize::from(args["cefAgentSettings"] == true);
                if let Some(saved) = configs[slot].as_object_mut() {
                    for (key, value) in fields {
                        saved.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        Ok(reply)
    }

    /// Executes one Host-authorized core Browser request and retains its original ID.
    pub fn agent(&self, mut message: Value) -> Result<Value, String> {
        if message["method"] == "release_browser_task" {
            self.cancel()?;
            return Ok(
                json!({"id":message["id"],"ok":true,"result":{"success":true,"message":"Browser task released"}}),
            );
        }
        let generation = self.runtime.control_generation.load(Ordering::Acquire);
        let _operation = self.operations.lock().unwrap();
        if self.runtime.closing.load(Ordering::Acquire) {
            return Err("The CEF Browser connection has closed".into());
        }
        if generation != self.runtime.control_generation.load(Ordering::Acquire) {
            return Err("The user took over this Browser tab".into());
        }
        if debug_method(message["method"].as_str().unwrap_or_default()) {
            return self.debug_request(message, generation);
        }
        prepare_agent(&mut message, self.fixture_origin.as_deref(), self.host_port)?;
        if message["method"] == "page_agent_run" {
            let owner = message["args"]["pageAgentOwner"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
            if owner.is_empty()
                || owner.len() > 160
                || !owner
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                return Err("The PageAgent model owner is invalid".into());
            }
            message["args"]["pageAgentOwner"] = json!(owner);
            *self.runtime.page_agent_owner.lock().unwrap() = Some(owner);
        } else if matches!(
            message["method"].as_str(),
            Some("page_agent_status" | "page_agent_stop")
        ) {
            if let Some(owner) = self.runtime.page_agent_owner.lock().unwrap().clone() {
                message["args"]["pageAgentOwner"] = json!(owner);
            }
        }
        let result = self.guarded_request(json!({"type":"agent","message":message}), generation);
        if generation != self.runtime.control_generation.load(Ordering::Acquire) {
            return Err("The user took over this Browser tab".into());
        }
        result
    }

    fn guarded_request(&self, frame: Value, generation: u64) -> Result<Value, String> {
        self.worker.request_guarded(frame, REQUEST_TIMEOUT, || {
            let guard = self.runtime.admission.lock().unwrap();
            if self.runtime.control_generation.load(Ordering::Acquire) != generation
                || self.runtime.canceling.load(Ordering::Acquire)
                || self.runtime.closing.load(Ordering::Acquire)
            {
                return Err("The Browser operation lost its control approval".into());
            }
            Ok(guard)
        })
    }

    fn worker_agent(
        &self,
        id: &Value,
        method: &str,
        args: Value,
        generation: u64,
    ) -> Result<Value, String> {
        let reply = self.guarded_request(
            json!({"type":"agent","message":{"id":id,"method":method,"args":args}}),
            generation,
        )?;
        if reply["ok"] != true {
            return Err(reply["error"]
                .as_str()
                .unwrap_or("The Browser debug request failed")
                .to_owned());
        }
        Ok(reply["result"].clone())
    }

    fn enable_debug(&self, scripts: bool, cdp: bool, generation: u64) -> Result<(), String> {
        for from_host in [false, true] {
            let mut args =
                self.runtime.browser_config.lock().unwrap()[usize::from(from_host)].clone();
            args["cefAgentSettings"] = json!(from_host);
            args["experimentalScriptExecution"] = json!(scripts);
            args["fullCdpAccess"] = json!(cdp);
            let response = self.guarded_request(
                json!({"type":"command","method":"configure_browser","args":args}),
                generation,
            )?;
            if scripts && response["scriptTargetPinning"] != true {
                return Err("The worker cannot pin JavaScript to its approved document".into());
            }
            if cdp && response["fullCdpAccessAllowed"] != true {
                return Err("The worker launch policy blocks full CDP access".into());
            }
        }
        if !cdp {
            self.runtime.debug.lock().unwrap().cdp = None;
        }
        Ok(())
    }

    fn debug_request(&self, mut message: Value, generation: u64) -> Result<Value, String> {
        let method = message["method"]
            .as_str()
            .ok_or("Missing Browser debug operation")?
            .to_owned();
        prepare_debug(&mut message, self.debug_policy)?;
        let id = message["id"].clone();
        let args = message["args"].clone();
        let result =
            match method.as_str() {
                "get_page_identity" => {
                    let state = self.worker_agent(
                        &id,
                        "get_browser_state",
                        json!({"tabId":args["tabId"],"metadataOnly":true,"waitForReady":true}),
                        generation,
                    )?;
                    let target =
                        script_target(&state, self.fixture_origin.as_deref(), self.host_port)?;
                    if args["tabId"]
                        .as_u64()
                        .is_some_and(|tab| Some(tab) != target["tabId"].as_u64())
                    {
                        return Err("The Browser debug target changed".into());
                    }
                    self.runtime.debug.lock().unwrap().script = Some(target.clone());
                    target
                }
                "get_cdp_target" => {
                    self.enable_debug(false, true, generation)?;
                    let target = self.worker_agent(&id, &method, args.clone(), generation)?;
                    validate_cdp_target(&target, self.fixture_origin.as_deref(), self.host_port)?;
                    if args["tabId"]
                        .as_u64()
                        .is_some_and(|tab| Some(tab) != target["tabId"].as_u64())
                    {
                        return Err("The Browser CDP target changed".into());
                    }
                    self.runtime.debug.lock().unwrap().cdp = Some(target.clone());
                    target
                }
                "execute_javascript" | "execute_javascript_page" => {
                    let pinned =
                        self.runtime.debug.lock().unwrap().script.clone().ok_or(
                            "Obtain the current Browser document before approving JavaScript",
                        )?;
                    check_script_pin(&args, &pinned)?;
                    let state = self.worker_agent(
                        &id,
                        "get_browser_state",
                        json!({"tabId":args["tabId"],"metadataOnly":true,"waitForReady":true}),
                        generation,
                    )?;
                    let current =
                        script_target(&state, self.fixture_origin.as_deref(), self.host_port)?;
                    check_script_pin(&args, &current)?;
                    self.enable_debug(true, false, generation)?;
                    let executed = self.worker_agent(&id, &method, args, generation);
                    let disabled = if generation
                        != self.runtime.control_generation.load(Ordering::Acquire)
                        || self.runtime.canceling.load(Ordering::Acquire)
                        || self.runtime.closing.load(Ordering::Acquire)
                    {
                        self.runtime.reset_debug();
                        Ok(())
                    } else {
                        self.enable_debug(false, false, generation)
                    };
                    if let Err(error) = disabled {
                        self.runtime.closing.store(true, Ordering::Release);
                        let _ = self.worker.shutdown();
                        return Err(format!("Cannot confirm Browser debug shutdown: {error}"));
                    }
                    executed?
                }
                "cdp_command" | "cdp_read_events" => {
                    let target = self
                        .runtime
                        .debug
                        .lock()
                        .unwrap()
                        .cdp
                        .clone()
                        .ok_or("Obtain the current scoped CDP target before approval")?;
                    check_cdp_pin(&args, &target)?;
                    self.worker_agent(&id, &method, args, generation)?
                }
                _ => return Err("Unknown Browser debug operation".into()),
            };
        if generation != self.runtime.control_generation.load(Ordering::Acquire)
            || self.runtime.closing.load(Ordering::Acquire)
        {
            self.runtime.reset_debug();
            return Err("The Browser debug approval was revoked".into());
        }
        Ok(json!({"id":id,"ok":true,"result":result}))
    }

    /// Cancels current page work and callbacks, retaining the process for explicit reuse.
    pub fn cancel(&self) -> Result<(), String> {
        self.runtime.canceling.store(true, Ordering::Release);
        self.runtime.cancel_control();
        let canceled = self
            .worker
            .request(json!({"type":"cancel"}), REQUEST_TIMEOUT)
            .map(|_| ());
        let joined = self.runtime.join_jobs();
        self.runtime.canceling.store(false, Ordering::Release);
        canceled.and(joined)
    }

    /// Cancels callbacks and waits for the complete worker process tree to close.
    pub fn shutdown(&self) -> Result<(), String> {
        self.runtime.closing.store(true, Ordering::Release);
        self.runtime.cancel_control();
        let stopped = self.worker.shutdown();
        let joined = self.runtime.join_jobs();
        stopped.and(joined)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn callback_denial(message: &Value) -> Option<Value> {
    match message["event"].as_str() {
        Some("browser:permission") => Some(json!({"type":"agent","message":{
            "method":"browser_permission_response","args":{"id":message["id"]}
        }})),
        Some("page-agent:llm") => Some(json!({"type":"agent","message":{
            "method":"page_agent_llm_response","args":{"callId":message["id"],
                "pageAgentOwner":message["pageAgentOwner"],"ok":false,
                "error":"PageAgent model callbacks are unavailable in this Browser connection"}
        }})),
        _ => None,
    }
}

fn debug_method(method: &str) -> bool {
    matches!(
        method,
        "get_page_identity"
            | "get_cdp_target"
            | "execute_javascript"
            | "execute_javascript_page"
            | "cdp_command"
            | "cdp_read_events"
    )
}

fn prepare_debug(message: &mut Value, policy: DebugPolicy) -> Result<(), String> {
    let method = message["method"]
        .as_str()
        .ok_or("Missing Browser debug method")?
        .to_owned();
    let args = message["args"]
        .as_object_mut()
        .ok_or("Browser debug arguments must be an object")?;
    let target = matches!(method.as_str(), "get_page_identity" | "get_cdp_target");
    let script = matches!(
        method.as_str(),
        "get_page_identity" | "execute_javascript" | "execute_javascript_page"
    );
    if !debug_method(&method) || (script && !policy.scripts) || (!script && !policy.full_cdp) {
        return Err("The Browser launch policy does not allow this debug facility".into());
    }
    let marker = if target {
        "hostDebugTarget"
    } else {
        "hostDebugApproved"
    };
    let other = if target {
        "hostDebugApproved"
    } else {
        "hostDebugTarget"
    };
    if args.get(marker) != Some(&Value::Bool(true)) || args.contains_key(other) {
        return Err("This Browser debug operation requires its explicit Host approval".into());
    }
    args.remove(marker);
    if !target {
        if args
            .get("tabId")
            .and_then(Value::as_u64)
            .is_none_or(|id| id == 0)
            || args.get("expectedOrigin").and_then(Value::as_str).is_none()
        {
            return Err("The Browser debug operation has no approved target".into());
        }
        if script {
            if args
                .get("document")
                .and_then(Value::as_u64)
                .is_none_or(|id| id == 0)
                || args
                    .get("script")
                    .and_then(Value::as_str)
                    .is_none_or(|script| script.trim().is_empty() || script.len() > 16_384)
            {
                return Err(
                    "JavaScript requires an approved document and a script up to 16 KiB".into(),
                );
            }
        } else {
            if args
                .get("cdpScope")
                .and_then(Value::as_u64)
                .is_none_or(|id| id == 0)
            {
                return Err("The CDP operation has no approved document scope".into());
            }
            if method == "cdp_command" {
                check_debug_command(
                    args.get("method").and_then(Value::as_str).unwrap_or(""),
                    args.get("params").unwrap_or(&Value::Null),
                )?;
            }
        }
    }
    Ok(())
}

fn check_debug_command(method: &str, params: &Value) -> Result<(), String> {
    let (domain, command) = method
        .split_once('.')
        .ok_or("Expected Domain.command for CDP")?;
    if method.len() > 128
        || [domain, command].iter().any(|part| {
            !part.starts_with(|c: char| c.is_ascii_alphabetic())
                || !part.bytes().all(|b| b.is_ascii_alphanumeric())
        })
        || matches!(
            domain,
            "Browser"
                | "SystemInfo"
                | "Target"
                | "Tethering"
                | "Storage"
                | "Security"
                | "ServiceWorker"
                | "Cast"
                | "Tracing"
        )
        || matches!(
            method,
            "DOM.setFileInputFiles"
                | "Input.dispatchDragEvent"
                | "Page.setDownloadBehavior"
                | "Page.createIsolatedWorld"
                | "Page.setBypassCSP"
                | "Page.crash"
                | "Page.close"
                | "Network.getAllCookies"
                | "Network.getCookies"
                | "Network.setCookie"
                | "Network.setCookies"
                | "Network.deleteCookies"
                | "Network.clearBrowserCookies"
                | "Network.clearBrowserCache"
                | "Network.loadNetworkResource"
        )
        || !params.is_object()
        || params.to_string().len() > 64 * 1024
        || ["sessionId", "targetId", "browserContextId"]
            .iter()
            .any(|key| params.get(*key).is_some())
    {
        return Err("This CDP command is outside the assigned page's debugging permissions".into());
    }
    Ok(())
}

fn script_target(state: &Value, fixture: Option<&str>, host_port: u16) -> Result<Value, String> {
    let tab = state["tabId"]
        .as_u64()
        .filter(|tab| *tab > 0)
        .ok_or("The Browser debug tab is unavailable")?;
    let document = state["document"]
        .as_u64()
        .filter(|doc| *doc > 0)
        .ok_or("The Browser cannot confirm its current document")?;
    let url = state["url"]
        .as_str()
        .ok_or("The Browser debug document has no URL")?;
    validate_url(url, fixture, host_port)?;
    if state["settled"] != true || state["agentTabId"].as_u64() != Some(tab) {
        return Err("The Browser debug document is loading or no longer assigned".into());
    }
    let origin = reqwest::Url::parse(url)
        .map_err(|_| "Invalid Browser debug URL")?
        .origin()
        .ascii_serialization();
    Ok(
        json!({"tabId":tab,"document":document,"origin":origin,"url":url,"title":state["title"],"settled":true}),
    )
}

fn validate_cdp_target(
    target: &Value,
    fixture: Option<&str>,
    host_port: u16,
) -> Result<(), String> {
    let origin = target["origin"]
        .as_str()
        .ok_or("The Browser CDP target has no origin")?;
    validate_url(origin, fixture, host_port)?;
    let parsed = reqwest::Url::parse(origin).map_err(|_| "Invalid Browser CDP origin")?;
    if origin != parsed.origin().ascii_serialization()
        || target["tabId"].as_u64().is_none_or(|id| id == 0)
        || target["cdpScope"].as_u64().is_none_or(|id| id == 0)
    {
        return Err("The Browser cannot confirm the scoped CDP target".into());
    }
    Ok(())
}

fn check_script_pin(args: &Value, target: &Value) -> Result<(), String> {
    if args["tabId"] != target["tabId"]
        || args["document"] != target["document"]
        || args["expectedOrigin"] != target["origin"]
    {
        return Err("The approved Browser JavaScript document changed".into());
    }
    Ok(())
}

fn check_cdp_pin(args: &Value, target: &Value) -> Result<(), String> {
    if args["tabId"] != target["tabId"]
        || args["cdpScope"] != target["cdpScope"]
        || args["expectedOrigin"] != target["origin"]
    {
        return Err("The approved Browser CDP scope changed".into());
    }
    Ok(())
}

fn callback_key(message: &Value) -> Option<(CallbackKind, u64, bool)> {
    let (kind, canceled) = match message["event"].as_str()? {
        "browser:permission" => (CallbackKind::Permission, false),
        "browser:permission-cancelled" => (CallbackKind::Permission, true),
        "page-agent:llm" => (CallbackKind::Model, false),
        "page-agent:llm-cancelled" => (CallbackKind::Model, true),
        _ => return None,
    };
    Some((kind, message["id"].as_u64().filter(|id| *id > 0)?, canceled))
}

fn cancellation(kind: CallbackKind, id: u64, original: &Value) -> Value {
    match kind {
        CallbackKind::Permission => json!({"event":"browser:permission-cancelled","id":id}),
        CallbackKind::Model => {
            json!({"event":"page-agent:llm-cancelled","id":id,"pageAgentOwner":original["pageAgentOwner"]})
        }
    }
}

fn prepare_agent(
    message: &mut Value,
    fixture_origin: Option<&str>,
    host_port: u16,
) -> Result<(), String> {
    if !message.is_object() || !message.get("args").is_some_and(Value::is_object) {
        return Err("Browser requests require an object with operation arguments".into());
    }
    if message["args"].get("hostDebugTarget").is_some()
        || message["args"].get("hostDebugApproved").is_some()
    {
        return Err("Browser debug approval markers cannot authorize ordinary operations".into());
    }
    let method_text = message["method"]
        .as_str()
        .ok_or("Missing Browser operation")?
        .to_owned();
    let method = method_text.as_str();
    if !matches!(
        method,
        "navigate"
            | "open_new_tab"
            | "switch_to_tab"
            | "close_tab"
            | "get_browser_state"
            | "browser_screenshot"
            | "click_element"
            | "input_text"
            | "fill_fields"
            | "scroll"
            | "wait_for"
            | "find_element"
            | "press"
            | "select_option"
            | "hover_element"
            | "handle_dialog"
            | "back"
            | "forward"
            | "get_page_identity"
            | "wait"
            | "click_at"
            | "drag_element"
            | "drop"
            | "resize"
            | "console_messages"
            | "network_requests"
            | "network_request"
            | "get_upload_target"
            | "upload_file"
            | "select_text"
            | "scroll_horizontally"
            | "page_agent_run"
            | "page_agent_status"
            | "page_agent_stop"
            | "lab_claim_tab"
            | "lab_observe"
            | "lab_find"
            | "lab_open_frame"
            | "lab_act"
            | "lab_wait_for"
            | "lab_screenshot"
            | "lab_visual_click"
            | "lab_visual_select"
            | "lab_page_metrics"
            | "reload"
            | "stop"
    ) {
        return Err("This Browser operation is unavailable in the native CEF connection".into());
    }
    let file_transfer = method == "upload_file"
        || matches!(method, "drop" | "lab_act")
            && (method == "drop" || message["args"]["action"] == "drop")
            && message["args"]["filePaths"]
                .as_array()
                .is_some_and(|paths| !paths.is_empty());
    if file_transfer {
        if message["args"]["hostTransferApproved"] != true {
            return Err(
                "Browser file transfers require Host-confirmed files and target approval".into(),
            );
        }
        message["args"]
            .as_object_mut()
            .expect("validated Browser args")
            .remove("hostTransferApproved");
    }
    if matches!(method, "navigate" | "open_new_tab") {
        if let Some(url) = message["args"].get("url") {
            validate_url(
                url.as_str().ok_or("Enter a Browser URL")?,
                fixture_origin,
                host_port,
            )?;
        } else if method == "navigate" {
            return Err("Enter a Browser URL".into());
        }
        message["args"]["navigationApproved"] = json!(true);
    }
    Ok(())
}

fn validate_url(text: &str, fixture_origin: Option<&str>, host_port: u16) -> Result<(), String> {
    let url = reqwest::Url::parse(text).map_err(|_| "Enter an HTTP or HTTPS URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() == Some(host_port)
    {
        return Err(
            "The Browser URL is unavailable or belongs to the protected Hydra Host port".into(),
        );
    }
    if fixture_origin.is_some_and(|origin| origin != url.origin().ascii_serialization()) {
        return Err("The Browser fixture only admits its exact owned origin".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> Arc<Runtime> {
        Arc::new(Runtime {
            worker: Mutex::new(Weak::new()),
            jobs: Mutex::default(),
            inventory: Mutex::new(json!({"agentTabId":7})),
            callbacks: Mutex::default(),
            page_agent_owner: Mutex::new(None),
            update: Arc::new(|_| {}),
            debug: Mutex::default(),
            admission: Mutex::new(()),
            browser_config: Mutex::new([json!({}), json!({})]),
            regex_generation: AtomicU64::new(1),
            control_generation: AtomicU64::new(1),
            closing: AtomicBool::new(false),
            canceling: AtomicBool::new(false),
        })
    }

    #[test]
    fn changing_assigned_tabs_cancels_old_regex_work_without_revoking_the_agent_operation() {
        for next in [json!(8), Value::Null] {
            let runtime = runtime();
            let canceled = Arc::new(AtomicBool::new(false));
            let task_cancel = canceled.clone();
            runtime.jobs.lock().unwrap().insert(
                1,
                RegexJob {
                    cancel: canceled.clone(),
                    thread: thread::spawn(move || {
                        for _ in 0..100 {
                            if task_cancel.load(Ordering::Acquire) {
                                break;
                            }
                            thread::sleep(Duration::from_millis(1));
                        }
                    }),
                },
            );
            let updated = Mutex::new(Value::Null);
            runtime.event(
                json!({"type":"event","event":"hydra-desktop:browser-lab-tabs",
                "value":{"agentTabId":next,"tabs":[]}}),
                &|update| {
                    if let Update::Tabs(tabs) = update {
                        *updated.lock().unwrap() = tabs;
                    }
                },
            );
            assert!(canceled.load(Ordering::Acquire));
            assert_eq!(runtime.regex_generation.load(Ordering::Acquire), 2);
            assert_eq!(runtime.control_generation.load(Ordering::Acquire), 1);
            assert_eq!(runtime.inventory.lock().unwrap()["agentTabId"], next);
            assert_eq!(updated.lock().unwrap()["agentTabId"], next);
            runtime.join_jobs().unwrap();
        }
    }

    #[test]
    fn explicit_takeover_revokes_active_and_queued_agent_generations() {
        let runtime = runtime();
        let waiting = runtime.control_generation.load(Ordering::Acquire);
        runtime.cancel_control();
        assert_ne!(waiting, runtime.control_generation.load(Ordering::Acquire));
        assert_eq!(runtime.regex_generation.load(Ordering::Acquire), 2);
        let resumed = runtime.control_generation.load(Ordering::Acquire);
        runtime.join_jobs().unwrap();
        assert_eq!(resumed, runtime.control_generation.load(Ordering::Acquire));
    }

    #[test]
    fn approved_navigation_preserves_id_and_rejects_transfers_and_privileged_methods() {
        let mut request =
            json!({"id":7,"method":"navigate","args":{"url":"https://example.invalid"}});
        prepare_agent(&mut request, None, 3080).unwrap();
        assert_eq!(request["id"], 7);
        assert_eq!(request["args"]["navigationApproved"], true);
        for malformed in [
            Value::Null,
            json!([]),
            json!({"method":"navigate","args":[]}),
        ] {
            assert!(prepare_agent(&mut malformed.clone(), None, 3080).is_err());
        }
        for method in [
            "upload_file",
            "execute_javascript",
            "cdp_command",
            "configure_browser",
        ] {
            assert!(
                prepare_agent(&mut json!({"id":8,"method":method,"args":{}}), None, 3080).is_err()
            );
        }
    }

    #[test]
    fn verified_file_transfers_drop_the_host_marker_and_text_only_drop_needs_no_file_grant() {
        for request in [
            json!({"id":9,"method":"upload_file","args":{"filePath":"C:/private/input.txt"}}),
            json!({"id":9,"method":"drop","args":{"filePaths":["C:/private/input.txt"]}}),
            json!({"id":9,"method":"lab_act","args":{"action":"drop","filePaths":["C:/private/input.txt"]}}),
        ] {
            assert!(prepare_agent(&mut request.clone(), None, 3080).is_err());
            let mut approved = request;
            approved["args"]["hostTransferApproved"] = json!(true);
            prepare_agent(&mut approved, None, 3080).unwrap();
            assert!(approved["args"].get("hostTransferApproved").is_none());
        }
        prepare_agent(
            &mut json!({"id":9,"method":"drop","args":{"filePaths":[],"data":[]}}),
            None,
            3080,
        )
        .unwrap();
    }

    #[test]
    fn page_agent_and_lab_methods_are_available_without_script_or_cdp_execution() {
        for method in [
            "wait",
            "click_at",
            "drag_element",
            "resize",
            "console_messages",
            "network_requests",
            "network_request",
            "get_upload_target",
            "select_text",
            "scroll_horizontally",
            "page_agent_run",
            "page_agent_status",
            "page_agent_stop",
            "lab_claim_tab",
            "lab_observe",
            "lab_find",
            "lab_open_frame",
            "lab_act",
            "lab_wait_for",
            "lab_screenshot",
            "lab_visual_click",
            "lab_visual_select",
            "lab_page_metrics",
            "reload",
            "stop",
        ] {
            prepare_agent(&mut json!({"id":1,"method":method,"args":{}}), None, 3080).unwrap();
        }
        for method in [
            "execute_javascript",
            "execute_javascript_page",
            "cdp_command",
            "cdp_read_events",
        ] {
            assert!(
                prepare_agent(&mut json!({"id":1,"method":method,"args":{}}), None, 3080).is_err()
            );
        }
    }

    #[test]
    fn callback_cancellation_clears_owners_without_accepting_other_page_agent_runs() {
        let runtime = runtime();
        *runtime.page_agent_owner.lock().unwrap() = Some("run-1".into());
        runtime
            .callback(json!({"event":"page-agent:llm","id":3,"tabId":7,"pageAgentOwner":"run-1"}));
        assert_eq!(runtime.callbacks.lock().unwrap().len(), 1);
        runtime
            .callback(json!({"event":"page-agent:llm","id":3,"tabId":7,"pageAgentOwner":"other"}));
        assert_eq!(runtime.callbacks.lock().unwrap().len(), 1);
        runtime
            .callback(json!({"event":"page-agent:llm-cancelled","id":3,"pageAgentOwner":"other"}));
        assert_eq!(runtime.callbacks.lock().unwrap().len(), 1);
        runtime.cancel_control();
        assert!(runtime.callbacks.lock().unwrap().is_empty());
        assert!(runtime.answer(&json!({"method":"page_agent_llm_response","args":{"callId":3,"pageAgentOwner":"run-1","ok":true}})).is_err());
    }

    #[test]
    fn callback_admission_requires_the_assigned_tab_and_preserves_original_duplicate_owners() {
        let runtime = runtime();
        runtime.callback(json!({"event":"browser:permission","id":1,"tabId":8,"request":{"origin":"https://other.invalid"}}));
        assert!(runtime.callbacks.lock().unwrap().is_empty());
        runtime.callback(json!({"event":"browser:permission","id":1,"tabId":7,"request":{"origin":"https://original.invalid"}}));
        runtime.callback(json!({"event":"browser:permission","id":1,"tabId":7,"request":{"origin":"https://replacement.invalid"}}));
        assert_eq!(
            runtime.callbacks.lock().unwrap()[&(CallbackKind::Permission, 1)].message["request"]
                ["origin"],
            "https://original.invalid"
        );
        for id in 2..=MAX_CALLBACKS as u64 + 1 {
            runtime.callback(json!({"event":"browser:permission","id":id,"tabId":7,"request":{}}));
        }
        assert_eq!(runtime.callbacks.lock().unwrap().len(), MAX_CALLBACKS);
        runtime.cancel_control();
        assert!(runtime.callbacks.lock().unwrap().is_empty());
    }

    #[test]
    fn unsolicited_permission_and_model_callbacks_are_refused_for_their_original_owner() {
        let denial = callback_denial(&json!({"event":"browser:permission","id":81})).unwrap();
        assert_eq!(denial["message"]["method"], "browser_permission_response");
        assert_eq!(denial["message"]["args"], json!({"id":81}));
        let denial =
            callback_denial(&json!({"event":"page-agent:llm","id":82,"pageAgentOwner":"child"}))
                .unwrap();
        assert_eq!(denial["message"]["args"]["callId"], 82);
        assert_eq!(denial["message"]["args"]["pageAgentOwner"], "child");
        assert_eq!(denial["message"]["args"]["ok"], false);
        assert!(callback_denial(&json!({"event":"page-agent:llm-cancelled"})).is_none());
    }

    #[test]
    fn navigation_excludes_the_host_port_and_confines_only_explicit_fixture_runs() {
        for url in [
            "http://127.0.0.1:3080/",
            "http://example.invalid:3080/",
            "http://localhost:3080/",
            "http://127.0.0.2:3080/",
            "http://[::1]:3080/",
            "http://[::ffff:127.0.0.1]:3080/",
            "file:///C:/secret",
            "https://user:secret@example.invalid/",
        ] {
            assert!(validate_url(url, None, 3080).is_err(), "{url}");
        }
        validate_url("https://example.invalid/path", None, 3080).unwrap();
        validate_url("http://localhost:8000/path", None, 3080).unwrap();
        validate_url(
            "http://127.0.0.1:8000/path",
            Some("http://127.0.0.1:8000"),
            3080,
        )
        .unwrap();
        assert!(validate_url(
            "http://127.0.0.1:8001/path",
            Some("http://127.0.0.1:8000"),
            3080
        )
        .is_err());
    }

    #[test]
    fn debug_facilities_need_launch_capability_and_the_correct_per_operation_marker() {
        let script = json!({"id":1,"method":"execute_javascript","args":{"script":"return 1","tabId":7,"document":4,"expectedOrigin":"https://site.invalid","hostDebugApproved":true}});
        assert!(prepare_debug(&mut script.clone(), DebugPolicy::default()).is_err());
        let policy = DebugPolicy {
            scripts: true,
            full_cdp: true,
        };
        let mut allowed = script.clone();
        prepare_debug(&mut allowed, policy).unwrap();
        assert!(allowed["args"].get("hostDebugApproved").is_none());
        let mut missing = script.clone();
        missing["args"]
            .as_object_mut()
            .unwrap()
            .remove("hostDebugApproved");
        assert!(prepare_debug(&mut missing, policy).is_err());
        let mut wrong = script;
        wrong["args"]["hostDebugTarget"] = json!(true);
        assert!(prepare_debug(&mut wrong, policy).is_err());
        let mut target =
            json!({"id":2,"method":"get_page_identity","args":{"hostDebugTarget":true}});
        prepare_debug(&mut target, policy).unwrap();
        assert!(target["args"].get("hostDebugTarget").is_none());
        for method in ["navigate", "click_element", "page_agent_run"] {
            assert!(prepare_agent(
                &mut json!({"id":3,"method":method,"args":{"hostDebugApproved":true}}),
                None,
                3080
            )
            .is_err());
        }
    }

    #[test]
    fn debug_scopes_reject_changed_documents_origins_tabs_and_cross_target_commands() {
        let target = script_target(&json!({"tabId":7,"agentTabId":7,"document":4,"url":"https://site.invalid/path","title":"Site","settled":true}),None,3080).unwrap();
        let approved = json!({"tabId":7,"document":4,"expectedOrigin":"https://site.invalid"});
        check_script_pin(&approved, &target).unwrap();
        for (field, value) in [
            ("tabId", json!(8)),
            ("document", json!(5)),
            ("expectedOrigin", json!("https://other.invalid")),
        ] {
            let mut changed = approved.clone();
            changed[field] = value;
            assert!(check_script_pin(&changed, &target).is_err());
        }
        assert!(script_target(&json!({"tabId":7,"agentTabId":8,"document":4,"url":"https://site.invalid","settled":true}),None,3080).is_err());
        for (method, params) in [
            ("Browser.getVersion", json!({})),
            ("Target.getTargets", json!({})),
            ("DOM.setFileInputFiles", json!({})),
            ("Runtime.evaluate", json!({"targetId":"other"})),
        ] {
            assert!(check_debug_command(method, &params).is_err());
        }
        check_debug_command(
            "Runtime.evaluate",
            &json!({"expression":"1+1","returnByValue":true}),
        )
        .unwrap();
        let cdp = json!({"tabId":7,"origin":"https://site.invalid","cdpScope":3});
        validate_cdp_target(&cdp, None, 3080).unwrap();
        check_cdp_pin(
            &json!({"tabId":7,"expectedOrigin":"https://site.invalid","cdpScope":3}),
            &cdp,
        )
        .unwrap();
        assert!(check_cdp_pin(
            &json!({"tabId":7,"expectedOrigin":"https://site.invalid","cdpScope":4}),
            &cdp
        )
        .is_err());
    }
}
