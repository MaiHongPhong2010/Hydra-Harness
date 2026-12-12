//! Session-owned process and agent jobs with bounded, consuming output controls.

use super::process::{Exit, Process, Read};
use futures_util::FutureExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    future::Future,
    io,
    panic::AssertUnwindSafe,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{watch, Mutex as AsyncMutex},
    task::JoinHandle,
};
use uuid::Uuid;

const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Delivery {
    Quiet,
    Wakeup,
}

#[derive(Clone)]
pub(super) struct Config {
    pub max_concurrent_jobs_per_owner: usize,
    pub max_retained_jobs: usize,
    pub max_output_bytes: usize,
    pub wait_timeout_ms: u64,
    pub max_wait_timeout_ms: u64,
    pub completion_delivery: Delivery,
    pub max_consecutive_wakes: u64,
}

impl Config {
    pub fn defaults(namespace: &str) -> Value {
        match namespace {
            "jobs" => {
                json!({"maxConcurrentJobsPerOwner":10,"maxRetainedJobs":16,"maxOutputBytes":32768})
            }
            "tool-jobs" => {
                json!({"waitTimeoutMs":30000,"maxWaitTimeoutMs":600000,"completionDelivery":"wakeup","maxConsecutiveWakes":3})
            }
            _ => Value::Null,
        }
    }

    pub fn schema(namespace: &str) -> Value {
        let count = json!({"type":"number","min":1,"max":MAX_SAFE,"step":1});
        match namespace {
            "jobs" => {
                json!({"maxConcurrentJobsPerOwner":count,"maxRetainedJobs":count,"maxOutputBytes":count})
            }
            "tool-jobs" => {
                json!({"waitTimeoutMs":count,"maxWaitTimeoutMs":count,"maxConsecutiveWakes":count,
                "completionDelivery":{"type":"union","list":[{"type":"const","value":"quiet"},{"type":"const","value":"wakeup"}]}})
            }
            _ => Value::Null,
        }
    }

    pub fn parse(registry: &Value, tools: &Value) -> io::Result<Self> {
        fn fields(value: &Value, namespace: &str) -> io::Result<()> {
            let defaults = Config::defaults(namespace);
            let fields = value
                .as_object()
                .ok_or_else(|| invalid("jobs settings must be a mapping"))?;
            if fields.keys().any(|key| defaults.get(key).is_none()) {
                return Err(invalid("unknown jobs setting"));
            }
            Ok(())
        }
        fn number(value: &Value, namespace: &str, key: &str) -> io::Result<u64> {
            let defaults = Config::defaults(namespace);
            value
                .get(key)
                .or_else(|| defaults.get(key))
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite() && n.fract() == 0.0 && *n > 0.0 && *n <= MAX_SAFE as f64)
                .map(|n| n as u64)
                .ok_or_else(|| invalid("jobs limits must be positive safe integers"))
        }
        fields(registry, "jobs")?;
        fields(tools, "tool-jobs")?;
        let count = |key| {
            usize::try_from(number(registry, "jobs", key)?)
                .map_err(|_| invalid("jobs limit exceeds platform capacity"))
        };
        let delivery = match tools.get("completionDelivery").and_then(Value::as_str) {
            None if tools.get("completionDelivery").is_none() => Delivery::Wakeup,
            Some("quiet") => Delivery::Quiet,
            Some("wakeup") => Delivery::Wakeup,
            _ => return Err(invalid("completionDelivery must be quiet or wakeup")),
        };
        let config = Self {
            max_concurrent_jobs_per_owner: count("maxConcurrentJobsPerOwner")?,
            max_retained_jobs: count("maxRetainedJobs")?,
            max_output_bytes: count("maxOutputBytes")?,
            wait_timeout_ms: number(tools, "tool-jobs", "waitTimeoutMs")?,
            max_wait_timeout_ms: number(tools, "tool-jobs", "maxWaitTimeoutMs")?,
            completion_delivery: delivery,
            max_consecutive_wakes: number(tools, "tool-jobs", "maxConsecutiveWakes")?,
        };
        if config.wait_timeout_ms > config.max_wait_timeout_ms {
            return Err(invalid("waitTimeoutMs exceeds maxWaitTimeoutMs"));
        }
        if config.max_concurrent_jobs_per_owner > config.max_retained_jobs {
            return Err(invalid("maxConcurrentJobsPerOwner exceeds maxRetainedJobs"));
        }
        Ok(config)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct JobId(Uuid);

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "job-{}", self.0)
    }
}

impl JobId {
    fn parse(value: &str) -> io::Result<Self> {
        value
            .strip_prefix("job-")
            .and_then(|value| Uuid::parse_str(value).ok())
            .map(Self)
            .ok_or_else(|| invalid("invalid background job id"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Running,
    Stopping,
    Completed,
    Killed,
    Failed,
}

impl Status {
    fn terminal(self) -> bool {
        !matches!(self, Self::Running | Self::Stopping)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Completed => "completed",
            Self::Killed => "killed",
            Self::Failed => "failed",
        }
    }
}

struct Record {
    id: JobId,
    owner: String,
    kind: String,
    label: String,
    output_limit: usize,
    backend: Backend,
    status: Status,
    detail: Option<String>,
    started_at: u64,
    finished_at: Option<u64>,
    reported: bool,
    delivery: Option<Uuid>,
    waiters: usize,
    settled: watch::Sender<bool>,
}

impl Record {
    fn public(&self) -> Value {
        let mut value = json!({"id":self.id.to_string(),"kind":self.kind,"label":self.label,
            "status":self.status.name(),"startedAt":self.started_at});
        if let Some(detail) = &self.detail {
            value["detail"] = json!(detail);
        }
        if let Some(finished) = self.finished_at {
            value["finishedAt"] = json!(finished);
        }
        value
    }

    fn status_line(&self) -> String {
        match &self.detail {
            Some(detail) => format!("[status: {}, {detail}]", self.status.name()),
            None => format!("[status: {}]", self.status.name()),
        }
    }
}

struct State {
    config: Config,
    records: HashMap<JobId, Record>,
    order: Vec<JobId>,
    closed: bool,
}

pub(super) struct Runtime {
    state: Mutex<State>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    changed: watch::Sender<u64>,
}

pub(super) struct Notice {
    pub id: JobId,
    token: Uuid,
    pub text: String,
    pub summary: String,
}

pub(super) struct Output {
    pub text: String,
    pub value: Value,
}

/// The rendered result of a drained child agent; worker failures use safe user-visible errors.
pub(super) struct AgentOutput {
    pub text: String,
}

/// A bounded observer log, independent of the model's consuming final result.
pub(super) struct ObservedOutput {
    pub text: String,
    pub lossy: bool,
}

/// Producer writes are accepted only while the exact owning job remains active.
#[derive(Clone)]
pub(super) struct AgentProgress {
    runtime: Weak<Runtime>,
    owner: String,
    id: JobId,
}

impl AgentProgress {
    pub fn append(&self, text: &str) -> bool {
        let Some(runtime) = self.runtime.upgrade() else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        let state = runtime.state.lock().unwrap();
        let Ok(record) = record(&state, &self.owner, self.id) else {
            return false;
        };
        let Backend::Agent(agent) = &record.backend else {
            return false;
        };
        if record.status.terminal() || !agent.append_log(text, record.output_limit) {
            return false;
        }
        drop(state);
        runtime.notify();
        true
    }

    pub fn update_progress(&self, line: &str) -> bool {
        let Some(runtime) = self.runtime.upgrade() else {
            return false;
        };
        let mut state = runtime.state.lock().unwrap();
        let Ok(record) = record_mut(&mut state, &self.owner, self.id) else {
            return false;
        };
        let Backend::Agent(agent) = &record.backend else {
            return false;
        };
        if record.status.terminal() || !agent.accepting_progress() {
            return false;
        }
        let line = head(line, record.output_limit);
        if record.detail.as_deref() == Some(line.as_str()) {
            return true;
        }
        record.detail = Some(line);
        drop(state);
        runtime.notify();
        true
    }
}

#[derive(Clone)]
enum Backend {
    Process(Process),
    Agent(Arc<Agent>),
}

#[derive(Clone, Copy)]
enum AgentEnd {
    Completed,
    Cancelled,
    Failed,
}

enum Completion {
    Process(Exit),
    Agent(AgentEnd),
}

struct Agent {
    cancel: watch::Sender<bool>,
    completed: watch::Receiver<Option<AgentEnd>>,
    output: Mutex<AgentBuffer>,
    closed: AtomicBool,
    worker: AsyncMutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct AgentBuffer {
    result: String,
    log: String,
    lossy: bool,
    finished: bool,
}

impl Agent {
    fn start<F>(
        limit: usize,
        progress: AgentProgress,
        build: impl FnOnce(watch::Receiver<bool>, AgentProgress) -> F + Send + 'static,
    ) -> Arc<Self>
    where
        F: Future<Output = io::Result<AgentOutput>> + Send + 'static,
    {
        let (cancel, receive) = watch::channel(false);
        let (completed, finished) = watch::channel(None);
        let agent = Arc::new(Self {
            cancel,
            completed: finished,
            output: Mutex::new(AgentBuffer::default()),
            closed: AtomicBool::new(false),
            worker: AsyncMutex::new(None),
        });
        let owned = Arc::clone(&agent);
        let worker = tokio::spawn(async move {
            let result = AssertUnwindSafe(async move { build(receive, progress).await })
                .catch_unwind()
                .await;
            let (text, end) = match result {
                Ok(Ok(output)) => (output.text, AgentEnd::Completed),
                Ok(Err(error)) => {
                    let end = if error.kind() == io::ErrorKind::Interrupted {
                        AgentEnd::Cancelled
                    } else {
                        AgentEnd::Failed
                    };
                    (error.to_string(), end)
                }
                Err(_) => ("Agent job worker panicked".to_owned(), AgentEnd::Failed),
            };
            {
                let mut output = owned.output.lock().unwrap();
                output.finished = true;
                if !owned.closed.load(Ordering::Acquire) {
                    output.result = fit(&text, "", limit, "\n[output truncated]");
                }
            }
            completed.send_replace(Some(end));
        });
        *agent
            .worker
            .try_lock()
            .expect("new agent job has no worker waiter") = Some(worker);
        agent
    }

    async fn done(&self) -> io::Result<AgentEnd> {
        let mut completed = self.completed.clone();
        loop {
            if let Some(end) = *completed.borrow() {
                return Ok(end);
            }
            completed
                .changed()
                .await
                .map_err(|_| io::Error::other("agent job supervisor stopped before completion"))?;
        }
    }

    fn read(&self) -> io::Result<String> {
        let mut output = self.output.lock().unwrap();
        if self.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "agent job is shut down",
            ));
        }
        Ok(std::mem::take(&mut output.result))
    }

    fn append_log(&self, text: &str, limit: usize) -> bool {
        let mut output = self.output.lock().unwrap();
        if output.finished || self.closed.load(Ordering::Acquire) {
            return false;
        }
        if text.len() >= limit {
            output.lossy |= !output.log.is_empty() || text.len() > limit;
            output.log = tail(text, limit).to_owned();
        } else {
            output.log.push_str(text);
            if output.log.len() > limit {
                output.lossy = true;
                output.log = tail(&output.log, limit).to_owned();
            }
        }
        true
    }

    fn accepting_progress(&self) -> bool {
        !self.output.lock().unwrap().finished && !self.closed.load(Ordering::Acquire)
    }

    fn observed_output(&self) -> io::Result<ObservedOutput> {
        let output = self.output.lock().unwrap();
        if self.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "agent job is shut down",
            ));
        }
        Ok(ObservedOutput {
            text: output.log.clone(),
            lossy: output.lossy,
        })
    }

    async fn shutdown(&self) -> io::Result<()> {
        self.closed.store(true, Ordering::Release);
        self.cancel.send_replace(true);
        let mut worker = self.worker.lock().await;
        if let Some(task) = worker.as_mut() {
            let joined = task.await;
            worker.take();
            joined.map_err(|_| io::Error::other("agent job worker did not drain"))?;
        }
        *self.output.lock().unwrap() = AgentBuffer::default();
        self.done().await.map(|_| ())
    }
}

impl Backend {
    fn cancel(&self) {
        match self {
            Self::Process(process) => process.cancel(),
            Self::Agent(agent) => {
                agent.cancel.send_replace(true);
            }
        }
    }

    async fn done(&self) -> io::Result<Completion> {
        match self {
            Self::Process(process) => process.done().await.map(Completion::Process),
            Self::Agent(agent) => agent.done().await.map(Completion::Agent),
        }
    }

    async fn read(&self) -> io::Result<String> {
        match self {
            Self::Process(process) => process.read().await.map(process_text),
            Self::Agent(agent) => agent.read(),
        }
    }

    async fn shutdown(&self) -> io::Result<()> {
        match self {
            Self::Process(process) => process.shutdown().await,
            Self::Agent(agent) => agent.shutdown().await,
        }
    }
}

struct Waiter<'a> {
    runtime: &'a Runtime,
    id: JobId,
    counted: bool,
}

impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        if self.counted {
            if let Some(record) = self.runtime.state.lock().unwrap().records.get_mut(&self.id) {
                record.waiters -= 1;
            }
        }
    }
}

impl Runtime {
    pub fn new(config: Config) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                config,
                records: HashMap::new(),
                order: Vec::new(),
                closed: false,
            }),
            tasks: Mutex::new(Vec::new()),
            changed: watch::channel(0).0,
        })
    }

    pub fn configure(&self, config: Config) {
        self.state.lock().unwrap().config = config;
    }

    pub fn config(&self) -> Config {
        self.state.lock().unwrap().config.clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn notify(&self) {
        self.changed
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    pub fn wake_notifications(&self) {
        self.notify();
    }

    /// Admission and synchronous spawn share one lock; a failed admission starts no process.
    pub fn start(
        self: &Arc<Self>,
        owner: &str,
        kind: &str,
        label: &str,
        output_limit: usize,
        starter: impl FnOnce() -> io::Result<Process>,
    ) -> io::Result<JobId> {
        self.start_backend(owner, kind, label, output_limit, |_, _| {
            starter().map(Backend::Process)
        })
    }

    /// Admit before constructing child work. Cancellation must drain the child before returning Interrupted.
    pub fn start_agent<F>(
        self: &Arc<Self>,
        owner: &str,
        kind: &str,
        label: &str,
        output_limit: usize,
        build: impl FnOnce(watch::Receiver<bool>) -> F + Send + 'static,
    ) -> io::Result<JobId>
    where
        F: Future<Output = io::Result<AgentOutput>> + Send + 'static,
    {
        self.start_agent_with_progress(owner, kind, label, output_limit, move |cancel, _| {
            build(cancel)
        })
    }

    /// Admit a worker whose bounded observation log never becomes model output.
    pub fn start_agent_with_progress<F>(
        self: &Arc<Self>,
        owner: &str,
        kind: &str,
        label: &str,
        output_limit: usize,
        build: impl FnOnce(watch::Receiver<bool>, AgentProgress) -> F + Send + 'static,
    ) -> io::Result<JobId>
    where
        F: Future<Output = io::Result<AgentOutput>> + Send + 'static,
    {
        self.start_backend(owner, kind, label, output_limit, |id, limit| {
            let progress = AgentProgress {
                runtime: Arc::downgrade(self),
                owner: owner.to_owned(),
                id,
            };
            Ok(Backend::Agent(Agent::start(limit, progress, build)))
        })
    }

    fn start_backend(
        self: &Arc<Self>,
        owner: &str,
        kind: &str,
        label: &str,
        output_limit: usize,
        starter: impl FnOnce(JobId, usize) -> io::Result<Backend>,
    ) -> io::Result<JobId> {
        if owner.is_empty()
            || owner.len() > 512
            || kind.is_empty()
            || kind.len() > 64
            || label.trim().is_empty()
            || label.len() > 4096
            || output_limit == 0
        {
            return Err(invalid("invalid background job declaration"));
        }
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(invalid("background job owner is shutting down"));
        }
        if state
            .records
            .values()
            .filter(|record| record.owner == owner && !record.status.terminal())
            .count()
            >= state.config.max_concurrent_jobs_per_owner
        {
            return Err(invalid(
                "background job limit reached; kill or collect an existing job before retrying",
            ));
        }
        self.tasks
            .lock()
            .unwrap()
            .retain(|task| !task.is_finished());
        while state.records.len() >= state.config.max_retained_jobs {
            let oldest = state.order.iter().copied().find(|id| {
                state.records.get(id).is_some_and(|record| {
                    record.status.terminal() && record.reported && record.delivery.is_none()
                })
            });
            let Some(oldest) = oldest else {
                return Err(invalid("retained background job limit reached; collect an existing job before retrying"));
            };
            state.records.remove(&oldest);
            state.order.retain(|id| *id != oldest);
        }
        let limit = output_limit.min(state.config.max_output_bytes);
        let id = JobId(Uuid::new_v4());
        let backend = starter(id, limit)?;
        state.records.insert(
            id,
            Record {
                id,
                owner: owner.to_owned(),
                kind: kind.to_owned(),
                label: label.to_owned(),
                output_limit: limit,
                backend: backend.clone(),
                status: Status::Running,
                detail: None,
                started_at: now(),
                finished_at: None,
                reported: false,
                delivery: None,
                waiters: 0,
                settled: watch::channel(false).0,
            },
        );
        state.order.push(id);
        let runtime = Arc::clone(self);
        let task = tokio::spawn(async move {
            runtime.settle(id, backend.done().await);
        });
        let mut tasks = self.tasks.lock().unwrap();
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
        drop(tasks);
        drop(state);
        self.notify();
        Ok(id)
    }

    fn settle(&self, id: JobId, outcome: io::Result<Completion>) {
        let mut state = self.state.lock().unwrap();
        let Some(record) = state.records.get_mut(&id) else {
            return;
        };
        if record.status.terminal() {
            return;
        }
        match outcome {
            Ok(Completion::Process(exit)) => {
                record.status = if exit.killed {
                    Status::Killed
                } else {
                    Status::Completed
                };
                let mut facts = Vec::new();
                if let Some(code) = exit.code {
                    facts.push(format!("exit code: {code}"));
                }
                if let Some(signal) = exit.signal {
                    facts.push(format!("signal: {signal}"));
                }
                if facts.is_empty() {
                    facts.push("process stopped".to_owned());
                }
                record.detail = Some(facts.join(", "));
            }
            Ok(Completion::Agent(end)) => {
                let (status, detail) = match end {
                    AgentEnd::Completed => (Status::Completed, "agent completed"),
                    AgentEnd::Cancelled => (Status::Killed, "agent cancelled"),
                    AgentEnd::Failed => (Status::Failed, "agent failed"),
                };
                record.status = status;
                record.detail = Some(detail.to_owned());
            }
            Err(_) => {
                record.status = Status::Failed;
                record.detail = Some(
                    match &record.backend {
                        Backend::Process(_) => "process supervision failed",
                        Backend::Agent(_) => "agent supervision failed",
                    }
                    .to_owned(),
                );
            }
        }
        record.finished_at = Some(now());
        record.reported |= record.waiters > 0;
        record.settled.send_replace(true);
        drop(state);
        self.notify();
    }

    pub fn list(&self, owner: &str) -> Value {
        let state = self.state.lock().unwrap();
        json!(state
            .order
            .iter()
            .filter_map(|id| state.records.get(id))
            .filter(|record| record.owner == owner)
            .map(Record::public)
            .collect::<Vec<_>>())
    }

    /// Read retained agent progress without advancing the model's output cursor.
    pub fn observed_output(&self, owner: &str, id: JobId) -> io::Result<ObservedOutput> {
        let state = self.state.lock().unwrap();
        match &record(&state, owner, id)?.backend {
            Backend::Agent(agent) => agent.observed_output(),
            Backend::Process(_) => {
                Err(invalid("this job does not supply an agent observation log"))
            }
        }
    }

    /// A parent remains unsettled while work or an uncollected completion belongs to it.
    pub fn has_pending(&self, owner: &str) -> bool {
        self.state.lock().unwrap().records.values().any(|record| {
            record.owner == owner
                && (!record.status.terminal() || !record.reported || record.delivery.is_some())
        })
    }

    pub async fn read(&self, owner: &str, id: JobId) -> io::Result<Output> {
        let backend = record(&self.state.lock().unwrap(), owner, id)?
            .backend
            .clone();
        let read = backend.read().await?;
        let mut state = self.state.lock().unwrap();
        let record = record_mut(&mut state, owner, id)?;
        let reported = record.status.terminal() && !record.reported;
        record.reported |= record.status.terminal();
        let text = fit(&read, "", record.output_limit, "\n[output truncated]");
        let rendered = fit(
            if text.is_empty() {
                "(no new output)"
            } else {
                text.trim_end_matches('\n')
            },
            &format!("\n{}", record.status_line()),
            record.output_limit,
            "\n[output truncated]",
        );
        let output = Output {
            text: rendered,
            value: json!({"text":text,"job":record.public()}),
        };
        drop(state);
        if reported {
            self.notify();
        }
        Ok(output)
    }

    /// Timeout or caller cancellation ends only this wait, never the underlying work.
    pub async fn wait(
        &self,
        owner: &str,
        id: JobId,
        timeout: Duration,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<()> {
        let mut settled = {
            let mut state = self.state.lock().unwrap();
            let record = record_mut(&mut state, owner, id)?;
            if record.status.terminal() {
                let reported = !record.reported;
                record.reported = true;
                drop(state);
                if reported {
                    self.notify();
                }
                return Ok(());
            }
            if *cancel.borrow() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "job wait cancelled",
                ));
            }
            record.waiters += 1;
            record.settled.subscribe()
        };
        let mut cancel = cancel.clone();
        let mut waiter = Waiter {
            runtime: self,
            id,
            counted: true,
        };
        let interrupted = tokio::select! {
            biased;
            _ = settled.changed() => false,
            _ = tokio::time::sleep(timeout) => false,
            _ = async { while !*cancel.borrow_and_update() { if cancel.changed().await.is_err() { break; } } } => true,
        };
        let mut state = self.state.lock().unwrap();
        let record = record_mut(&mut state, owner, id)?;
        record.waiters -= 1;
        waiter.counted = false;
        if record.status.terminal() {
            let reported = !record.reported;
            record.reported = true;
            drop(state);
            if reported {
                self.notify();
            }
            return Ok(());
        }
        if interrupted {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "job wait cancelled",
            ));
        }
        Ok(())
    }

    pub fn kill(&self, owner: &str, id: JobId) -> io::Result<Output> {
        let mut state = self.state.lock().unwrap();
        let record = record_mut(&mut state, owner, id)?;
        let terminal = record.status.terminal();
        if !terminal {
            record.backend.cancel();
            record.status = Status::Stopping;
        }
        record.reported = true;
        let text = if terminal {
            format!("job {id} had already finished {}", record.status_line())
        } else {
            format!("requested cancellation of job {id}")
        };
        let output = Output {
            text: fit(&text, "", record.output_limit, "\n[result truncated]"),
            value: json!({"outcome":if terminal {"already-finished"} else {"cancellation-requested"},"job":record.public()}),
        };
        drop(state);
        if !terminal {
            self.notify();
        }
        Ok(output)
    }

    /// Reserves pending notices until durable delivery is acknowledged or released.
    pub fn claim_notices(&self, owner: &str) -> Vec<Notice> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Vec::new();
        }
        let order = state.order.clone();
        let mut notices = Vec::new();
        for id in order {
            let record = state.records.get_mut(&id).unwrap();
            if record.owner != owner
                || !record.status.terminal()
                || record.reported
                || record.delivery.is_some()
            {
                continue;
            }
            let token = Uuid::new_v4();
            record.delivery = Some(token);
            notices.push(Notice {
                id,
                token,
                text: completion_notice(record),
                summary: head(
                    &format!("{} {} {}", record.kind, record.label, record.status_line()),
                    512,
                ),
            });
        }
        notices
    }

    pub fn ack_notices(&self, owner: &str, notices: &[Notice]) {
        let mut state = self.state.lock().unwrap();
        let mut changed = false;
        for notice in notices {
            if let Ok(record) = record_mut(&mut state, owner, notice.id) {
                if record.delivery == Some(notice.token) {
                    record.reported = true;
                    record.delivery = None;
                    changed = true;
                }
            }
        }
        drop(state);
        if changed {
            self.notify();
        }
    }

    /// Retry requires a later real lifecycle transition, avoiding persistent-error wake loops.
    pub fn release_notices(&self, owner: &str, notices: &[Notice]) {
        let mut state = self.state.lock().unwrap();
        for notice in notices {
            if let Ok(record) = record_mut(&mut state, owner, notice.id) {
                if record.delivery == Some(notice.token) {
                    record.delivery = None;
                }
            }
        }
    }

    pub async fn discard(&self, owner: &str, id: JobId) -> io::Result<()> {
        let backend = {
            let mut state = self.state.lock().unwrap();
            let record = record_mut(&mut state, owner, id)?;
            record.reported = true;
            record.delivery = Some(Uuid::new_v4());
            if !record.status.terminal() {
                record.status = Status::Stopping;
            }
            record.backend.cancel();
            record.backend.clone()
        };
        backend.shutdown().await?;
        let mut state = self.state.lock().unwrap();
        if state
            .records
            .get(&id)
            .is_some_and(|record| record.owner != owner)
        {
            return Err(invalid("unknown background job for this session"));
        }
        state.records.remove(&id);
        state.order.retain(|existing| *existing != id);
        drop(state);
        self.notify();
        Ok(())
    }

    /// Suppress notices, drain owned workers, and release retained output.
    pub async fn retire_owner(&self, owner: &str) -> io::Result<()> {
        let backends = {
            let mut state = self.state.lock().unwrap();
            state
                .records
                .values_mut()
                .filter(|record| record.owner == owner)
                .map(|record| {
                    record.reported = true;
                    record.delivery = Some(Uuid::new_v4());
                    record.backend.cancel();
                    record.backend.clone()
                })
                .collect::<Vec<_>>()
        };
        let mut failure = None;
        for backend in backends {
            if let Err(error) = backend.shutdown().await {
                failure.get_or_insert(error);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        let mut state = self.state.lock().unwrap();
        let removed: HashSet<_> = state
            .records
            .iter()
            .filter(|(_, record)| record.owner == owner)
            .map(|(id, _)| *id)
            .collect();
        state.records.retain(|id, _| !removed.contains(id));
        state.order.retain(|id| !removed.contains(id));
        drop(state);
        self.notify();
        Ok(())
    }

    pub async fn shutdown(&self) -> io::Result<()> {
        let backends = {
            let mut state = self.state.lock().unwrap();
            state.closed = true;
            state
                .records
                .values_mut()
                .map(|record| {
                    record.reported = true;
                    record.backend.cancel();
                    record.backend.clone()
                })
                .collect::<Vec<_>>()
        };
        let mut failure = None;
        for backend in backends {
            if let Err(error) = backend.shutdown().await {
                failure.get_or_insert(error);
            }
        }
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        for task in tasks {
            if task.await.is_err() {
                failure.get_or_insert_with(|| io::Error::other("job monitor failed"));
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        let mut state = self.state.lock().unwrap();
        state.records.clear();
        state.order.clear();
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Tool {
    List,
    Output,
    Kill,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputArgs {
    job_id: String,
    wait: Option<bool>,
    timeout_ms: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KillArgs {
    job_id: String,
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

impl Tool {
    pub const ALL: [Self; 3] = [Self::List, Self::Output, Self::Kill];

    pub fn name(self) -> &'static str {
        match self {
            Self::List => "job_list",
            Self::Output => "job_output",
            Self::Kill => "job_kill",
        }
    }

    pub fn schema(self) -> Value {
        let (description, properties, required) = match self {
            Self::List => ("List your running and finished background jobs.", json!({}), json!([])),
            Self::Output => ("Read new output from a background job. A bounded wait leaves the job alive when it expires.",
                json!({"job_id":{"type":"string"},"wait":{"type":"boolean"},"timeout_ms":{"type":"number","exclusiveMinimum":0}}), json!(["job_id"])),
            Self::Kill => ("Request cancellation of your background job. The job is killed only after its work stops.",
                json!({"job_id":{"type":"string"},"reason":{"type":"string"}}), json!(["job_id"])),
        };
        json!({"name":self.name(),"description":description,"parameters":{"type":"object","additionalProperties":false,
            "properties":properties,"required":required}})
    }

    pub async fn execute(
        self,
        runtime: &Runtime,
        owner: &str,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, String> {
        let execute = async {
            match self {
                Self::List => {
                    let _: Empty = serde_json::from_str(arguments)
                        .map_err(|_| invalid("invalid job_list arguments"))?;
                    let jobs = runtime.list(owner);
                    let values = jobs.as_array().unwrap();
                    let text = if values.is_empty() {
                        "(no background jobs)".to_owned()
                    } else {
                        values
                            .iter()
                            .map(|job| {
                                format!(
                                    "{} [{}] {} — {}",
                                    job["id"].as_str().unwrap(),
                                    job["kind"].as_str().unwrap(),
                                    job["status"].as_str().unwrap(),
                                    job["label"].as_str().unwrap()
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    Ok(Output {
                        text: fit(
                            &text,
                            "",
                            runtime.config().max_output_bytes,
                            "\n[result truncated]",
                        ),
                        value: jobs,
                    })
                }
                Self::Output => {
                    let args: OutputArgs = serde_json::from_str(arguments)
                        .map_err(|_| invalid("invalid job_output arguments"))?;
                    let id = JobId::parse(&args.job_id)?;
                    if args.wait == Some(true) {
                        let config = runtime.config();
                        let timeout = args.timeout_ms.unwrap_or(config.wait_timeout_ms as f64);
                        if !timeout.is_finite() || timeout <= 0.0 {
                            return Err(invalid("job wait timeout must be positive and finite"));
                        }
                        let timeout = timeout.min(config.max_wait_timeout_ms as f64);
                        runtime
                            .wait(owner, id, Duration::from_secs_f64(timeout / 1000.0), cancel)
                            .await?;
                    }
                    runtime.read(owner, id).await
                }
                Self::Kill => {
                    let args: KillArgs = serde_json::from_str(arguments)
                        .map_err(|_| invalid("invalid job_kill arguments"))?;
                    if args
                        .reason
                        .as_ref()
                        .is_some_and(|reason| reason.len() > 4096)
                    {
                        return Err(invalid("job kill reason exceeds 4096 bytes"));
                    }
                    runtime.kill(owner, JobId::parse(&args.job_id)?)
                }
            }
        };
        execute.await.map_err(|error: io::Error| error.to_string())
    }
}

fn record<'a>(state: &'a State, owner: &str, id: JobId) -> io::Result<&'a Record> {
    state
        .records
        .get(&id)
        .filter(|record| record.owner == owner)
        .ok_or_else(|| invalid("unknown background job for this session"))
}

fn record_mut<'a>(state: &'a mut State, owner: &str, id: JobId) -> io::Result<&'a mut Record> {
    state
        .records
        .get_mut(&id)
        .filter(|record| record.owner == owner)
        .ok_or_else(|| invalid("unknown background job for this session"))
}

fn process_text(mut read: Read) -> String {
    let mut text = std::mem::take(&mut read.stdout.text);
    if !read.stderr.text.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("[stderr]\n");
        text.push_str(&read.stderr.text);
    }
    if read.stdout.dropped_bytes > 0 || read.stderr.dropped_bytes > 0 {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        let paths = [&read.stdout, &read.stderr]
            .into_iter()
            .filter(|output| {
                output.dropped_bytes > 0
                    && !output.spill_capped
                    && !output.pipe_truncated
                    && output.error.is_none()
            })
            .map(|output| output.spill_path.display().to_string())
            .collect::<Vec<_>>();
        text.push_str(&format!(
            "[some output was dropped from memory; full output: {}]",
            if paths.is_empty() {
                "(unavailable)".to_owned()
            } else {
                paths.join(", ")
            }
        ));
    }
    if read.stdout.spill_capped_new || read.stderr.spill_capped_new {
        text.push_str("\n[full output retention limit reached]");
    }
    for (name, output) in [("stdout", &read.stdout), ("stderr", &read.stderr)] {
        if output.pipe_truncated_new {
            text.push_str(&format!("\n[{name} capture stopped before pipe EOF]"));
        }
        if output.error_new {
            if let Some(error) = &output.error {
                text.push_str(&format!("\n[{name} capture failed: {error}]"));
            }
        }
    }
    text
}

fn completion_notice(record: &Record) -> String {
    let prefix = format!("background job {}", record.id);
    let detail = format!(
        " ({}: {}) finished {}",
        record.kind,
        record.label,
        record.status_line()
    );
    let complete = format!("{prefix}{detail}. Read its output with job_output.");
    let bytes = record.output_limit;
    if complete.len() <= bytes {
        return complete;
    }
    let action = "\nDone; job_output.";
    let fixed = format!("{prefix}\n[notice truncated]{action}");
    if fixed.len() <= bytes {
        return format!(
            "{prefix}{}\n[notice truncated]{action}",
            head(&detail, bytes - fixed.len())
        );
    }
    if prefix.len() + action.len() <= bytes {
        return format!("{prefix}{action}");
    }
    if action.len() >= bytes {
        return tail(action, bytes).to_owned();
    }
    format!("{}{action}", head(&prefix, bytes - action.len()))
}

fn head(text: &str, bytes: usize) -> String {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn tail(text: &str, bytes: usize) -> &str {
    let mut start = text.len().saturating_sub(bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn fit(text: &str, suffix: &str, bytes: usize, omitted: &str) -> String {
    if text.len().saturating_add(suffix.len()) <= bytes {
        return format!("{text}{suffix}");
    }
    let fixed = format!("{omitted}{suffix}");
    if fixed.len() >= bytes {
        return tail(&fixed, bytes).to_owned();
    }
    format!("{}{fixed}", tail(text, bytes - fixed.len()))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(MAX_SAFE as u128) as u64
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod agent_backend_tests {
    use super::*;
    use tokio::{sync::oneshot, time::timeout};

    fn runtime(capacity: usize, bytes: usize) -> Arc<Runtime> {
        Runtime::new(Config::parse(&json!({"maxConcurrentJobsPerOwner":capacity,"maxRetainedJobs":capacity,"maxOutputBytes":bytes}), &json!({})).unwrap())
    }

    async fn terminal(runtime: &Runtime, owner: &str, id: JobId) {
        let mut changed = runtime.subscribe();
        timeout(Duration::from_secs(2), async {
            loop {
                if record(&runtime.state.lock().unwrap(), owner, id)
                    .unwrap()
                    .status
                    .terminal()
                {
                    return;
                }
                changed.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn agent_admission_starts_no_rejected_child_and_discard_waits_for_actual_drain() {
        let runtime = runtime(1, 1024);
        let (started, began) = oneshot::channel();
        let (observed, cancelled) = oneshot::channel();
        let (release, drained) = oneshot::channel();
        let id = runtime
            .start_agent(
                "parent",
                "subagent",
                "Owned child",
                1024,
                move |mut cancel| async move {
                    started.send(()).unwrap();
                    cancel.wait_for(|cancel| *cancel).await.unwrap();
                    observed.send(()).unwrap();
                    drained.await.unwrap();
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "Child cancelled after drain",
                    ))
                },
            )
            .unwrap();
        began.await.unwrap();
        let rejected_started = Arc::new(AtomicBool::new(false));
        let rejected = Arc::clone(&rejected_started);
        assert!(runtime
            .start_agent("parent", "subagent", "Rejected child", 1024, move |_| {
                rejected.store(true, Ordering::Release);
                async {
                    Ok(AgentOutput {
                        text: "must not run".into(),
                    })
                }
            })
            .is_err());
        tokio::task::yield_now().await;
        assert!(!rejected_started.load(Ordering::Acquire));
        assert_eq!(
            runtime.kill("parent", id).unwrap().value["job"]["status"],
            "stopping"
        );
        cancelled.await.unwrap();
        assert!(runtime.has_pending("parent"));
        assert!(runtime.claim_notices("parent").is_empty());
        let owned = Arc::clone(&runtime);
        let discard = tokio::spawn(async move { owned.discard("parent", id).await });
        tokio::task::yield_now().await;
        assert!(!discard.is_finished());
        release.send(()).unwrap();
        discard.await.unwrap().unwrap();
        assert!(!runtime.has_pending("parent"));
        assert_eq!(runtime.list("parent"), json!([]));
        runtime.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn agent_output_uses_shared_bounded_cursor_and_reservations_keep_completion_pending() {
        let runtime = runtime(1, 128);
        let (ready, work) = oneshot::channel();
        let (control, receive_control) = oneshot::channel();
        let id = runtime
            .start_agent(
                "parent",
                "subagent",
                "Bounded child",
                1024,
                move |cancel| async move {
                    control.send(cancel).unwrap();
                    work.await.unwrap();
                    Ok(AgentOutput {
                        text: "\u{1ebf}".repeat(400),
                    })
                },
            )
            .unwrap();
        let worker_control = receive_control.await.unwrap();
        let (cancel_wait, cancelled_wait) = watch::channel(false);
        runtime
            .wait("parent", id, Duration::from_millis(1), &cancelled_wait)
            .await
            .unwrap();
        cancel_wait.send_replace(true);
        assert_eq!(
            runtime
                .wait("parent", id, Duration::from_secs(1), &cancelled_wait)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert!(!*worker_control.borrow());
        assert!(runtime.read("foreign", id).await.is_err());
        ready.send(()).unwrap();
        terminal(&runtime, "parent", id).await;
        assert!(runtime.has_pending("parent"));
        assert!(runtime.claim_notices("foreign").is_empty());
        let first = runtime.claim_notices("parent");
        assert_eq!(first.len(), 1);
        assert!(runtime.claim_notices("parent").is_empty());
        let changed = runtime.subscribe();
        runtime.release_notices("parent", &first);
        assert!(runtime.has_pending("parent"));
        assert!(!changed.has_changed().unwrap());
        let retry = runtime.claim_notices("parent");
        assert_eq!(retry.len(), 1);
        runtime.ack_notices("parent", &retry);
        assert!(changed.has_changed().unwrap());
        assert!(!runtime.has_pending("parent"));
        let output = runtime.read("parent", id).await.unwrap();
        assert!(output.text.len() <= 128);
        assert!(output.value["text"].as_str().unwrap().len() <= 128);
        assert!(output.value["text"]
            .as_str()
            .unwrap()
            .ends_with("[output truncated]"));
        assert_eq!(output.value["job"]["detail"], "agent completed");
        assert_eq!(runtime.read("parent", id).await.unwrap().value["text"], "");
        let next = runtime
            .start_agent("parent", "subagent", "Next child", 128, |_| async {
                Ok(AgentOutput {
                    text: "next".into(),
                })
            })
            .unwrap();
        assert!(runtime.read("parent", id).await.is_err());
        terminal(&runtime, "parent", next).await;
        let mut changed = runtime.subscribe();
        runtime.read("parent", next).await.unwrap();
        changed.changed().await.unwrap();
        assert!(!runtime.has_pending("parent"));
        runtime.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn agent_shutdown_cancels_and_joins_every_worker_before_releasing_records() {
        let runtime = runtime(2, 1024);
        let mut observed = Vec::new();
        let mut releases = Vec::new();
        for owner in ["first", "second"] {
            let (cancelled, receive) = oneshot::channel();
            let (release, drained) = oneshot::channel();
            observed.push(receive);
            releases.push(release);
            runtime
                .start_agent(
                    owner,
                    "subagent",
                    "Draining child",
                    1024,
                    move |mut cancel| async move {
                        cancel.wait_for(|cancel| *cancel).await.unwrap();
                        cancelled.send(()).unwrap();
                        drained.await.unwrap();
                        Err(io::Error::new(io::ErrorKind::Interrupted, "Child drained"))
                    },
                )
                .unwrap();
        }
        let owned = Arc::clone(&runtime);
        let shutdown = tokio::spawn(async move { owned.shutdown().await });
        for receiver in observed {
            receiver.await.unwrap();
        }
        assert!(!shutdown.is_finished());
        assert!(runtime
            .start_agent(
                "third",
                "subagent",
                "Rejected shutdown child",
                1024,
                |_| async {
                    Ok(AgentOutput {
                        text: String::new(),
                    })
                }
            )
            .is_err());
        for release in releases {
            release.send(()).unwrap();
        }
        shutdown.await.unwrap().unwrap();
        assert!(!runtime.has_pending("first") && !runtime.has_pending("second"));
        assert_eq!(runtime.list("first"), json!([]));
    }

    #[tokio::test]
    async fn agent_failure_and_worker_panic_have_typed_failed_status_without_process_exit_facts() {
        async fn panic_worker(_: watch::Receiver<bool>) -> io::Result<AgentOutput> {
            panic!("fixture worker panic");
        }
        let runtime = runtime(2, 1024);
        let failed = runtime
            .start_agent("parent", "subagent", "Failed child", 1024, |_| async {
                Err(io::Error::other("Safe child failure"))
            })
            .unwrap();
        let panicked = runtime
            .start_agent("parent", "subagent", "Panicked child", 1024, panic_worker)
            .unwrap();
        for id in [failed, panicked] {
            terminal(&runtime, "parent", id).await;
            let output = runtime.read("parent", id).await.unwrap();
            assert_eq!(output.value["job"]["status"], "failed");
            assert_eq!(output.value["job"]["detail"], "agent failed");
            assert!(!output.text.contains("exit code") && !output.text.contains("process"));
        }
        assert!(!runtime.has_pending("parent"));
        runtime.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn workflow_observation_is_live_and_separate_from_the_final_result_cursor() {
        let runtime = runtime(1, 1024);
        let (ready, began) = oneshot::channel();
        let (release, finish) = oneshot::channel();
        let id = runtime
            .start_agent_with_progress(
                "parent",
                "workflow",
                "Audit sources",
                1024,
                move |_, progress| async move {
                    assert!(progress.update_progress("Compare sources"));
                    assert!(progress.append("▸ Compare sources\nagent #1 reader started\n"));
                    ready
                        .send(progress)
                        .unwrap_or_else(|_| panic!("fixture lost progress handle"));
                    finish.await.unwrap();
                    Ok(AgentOutput {
                        text: "workflow completed\nReturn value: 42".into(),
                    })
                },
            )
            .unwrap();
        let progress = began.await.unwrap();
        assert_eq!(runtime.list("parent")[0]["detail"], "Compare sources");
        assert!(runtime.observed_output("foreign", id).is_err());
        let before = runtime.observed_output("parent", id).unwrap();
        assert_eq!(before.text, "▸ Compare sources\nagent #1 reader started\n");
        assert!(!before.lossy);
        assert_eq!(runtime.read("parent", id).await.unwrap().value["text"], "");
        assert_eq!(
            runtime.observed_output("parent", id).unwrap().text,
            before.text
        );
        release.send(()).unwrap();
        terminal(&runtime, "parent", id).await;
        assert!(!progress.append("late log must be discarded"));
        assert!(!progress.update_progress("late phase"));
        assert_eq!(runtime.list("parent")[0]["detail"], "agent completed");
        assert_eq!(
            runtime.read("parent", id).await.unwrap().value["text"],
            "workflow completed\nReturn value: 42"
        );
        assert_eq!(runtime.read("parent", id).await.unwrap().value["text"], "");
        assert_eq!(
            runtime.observed_output("parent", id).unwrap().text,
            before.text
        );
        runtime.shutdown().await.unwrap();
        assert!(!progress.append("retired"));
    }

    #[tokio::test]
    async fn workflow_observation_keeps_a_bounded_unicode_tail_and_does_not_outlive_cleanup() {
        let runtime = runtime(1, 64);
        let (ready, began) = oneshot::channel();
        let (release, drained) = oneshot::channel();
        let (cancelled, saw_cancel) = oneshot::channel();
        let id = runtime
            .start_agent_with_progress(
                "parent",
                "workflow",
                "Bounded progress",
                1024,
                move |mut cancel, progress| async move {
                    assert!(!progress.append(""));
                    assert!(progress.append(&"đang chạy\n".repeat(20)));
                    assert!(progress.append("latest member completed\n"));
                    assert!(progress.update_progress(&"giai đoạn ".repeat(20)));
                    ready
                        .send(progress)
                        .unwrap_or_else(|_| panic!("fixture lost progress handle"));
                    cancel.wait_for(|cancel| *cancel).await.unwrap();
                    cancelled.send(()).unwrap();
                    drained.await.unwrap();
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "Workflow drained",
                    ))
                },
            )
            .unwrap();
        let progress = began.await.unwrap();
        let observed = runtime.observed_output("parent", id).unwrap();
        assert!(observed.lossy);
        assert!(observed.text.len() <= 64);
        assert!(observed.text.ends_with("latest member completed\n"));
        assert!(runtime.list("parent")[0]["detail"].as_str().unwrap().len() <= 64);
        let owned = Arc::clone(&runtime);
        let discard = tokio::spawn(async move { owned.discard("parent", id).await });
        saw_cancel.await.unwrap();
        assert!(!discard.is_finished());
        assert!(!progress.append("after teardown"));
        release.send(()).unwrap();
        discard.await.unwrap().unwrap();
        assert!(runtime.observed_output("parent", id).is_err());
        assert!(!progress.update_progress("retired phase"));
        runtime.shutdown().await.unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_settings_before_starting_jobs() {
        let empty = json!({});
        let defaults = Config::parse(&empty, &empty).unwrap();
        assert_eq!(defaults.max_retained_jobs, 16);
        assert_eq!(defaults.max_concurrent_jobs_per_owner, 10);
        assert!(Config::parse(&json!({"maxRetainedJobs":9}), &empty).is_err());
        assert!(Config::parse(&json!({"maxOutputBytes":0}), &empty).is_err());
        assert!(Config::parse(&json!({"unknown":1}), &empty).is_err());
        assert!(Config::parse(&empty, &json!({"waitTimeoutMs":600001})).is_err());
        assert!(Config::parse(&empty, &json!({"maxConsecutiveWakes":1.5})).is_err());
        assert!(Config::parse(&empty, &json!({"completionDelivery":"always"})).is_err());
        assert!(Config::parse(&json!({"maxOutputBytes":64.0}), &empty).is_ok());
    }

    #[test]
    fn output_retains_status_within_utf8_byte_limit() {
        let suffix = "\n[status: completed, exit code: 0]";
        for bytes in 1..160 {
            let text = fit(
                &"đã xong\n".repeat(80),
                suffix,
                bytes,
                "\n[output truncated]",
            );
            assert!(text.len() <= bytes);
            if bytes > suffix.len() + "\n[output truncated]".len() {
                assert!(text.ends_with(suffix));
            }
        }
    }

    #[test]
    fn job_ids_require_registry_uuid_prefix() {
        let id = JobId(Uuid::new_v4());
        assert_eq!(JobId::parse(&id.to_string()).unwrap(), id);
        assert!(JobId::parse("bash-1").is_err());
        assert!(JobId::parse(&Uuid::new_v4().to_string()).is_err());
    }

    #[test]
    fn capture_notices_follow_shared_cursor_flags() {
        fn stream() -> super::super::process::Output {
            super::super::process::Output {
                text: String::new(),
                dropped_bytes: 0,
                start_byte: 1,
                end_byte: 1,
                spill_path: "fixture-spill".into(),
                spill_bytes: 1,
                spill_capped: true,
                pipe_truncated: true,
                error: Some("fixture capture failure".into()),
                spill_capped_new: false,
                pipe_truncated_new: false,
                error_new: false,
            }
        }
        let mut stdout = stream();
        stdout.text = "raw command text".into();
        stdout.dropped_bytes = 1;
        stdout.spill_capped_new = true;
        stdout.pipe_truncated_new = true;
        stdout.error_new = true;
        let first = process_text(Read {
            stdout,
            stderr: stream(),
            exit: None,
        });
        assert!(first.starts_with("raw command text\n"));
        assert!(first.contains("full output: (unavailable)"));
        assert_eq!(first.matches("retention limit reached").count(), 1);
        assert_eq!(
            first
                .matches("stdout capture stopped before pipe EOF")
                .count(),
            1
        );
        assert_eq!(
            first
                .matches("stdout capture failed: fixture capture failure")
                .count(),
            1
        );
        assert_eq!(
            process_text(Read {
                stdout: stream(),
                stderr: stream(),
                exit: None
            }),
            ""
        );
    }
}
