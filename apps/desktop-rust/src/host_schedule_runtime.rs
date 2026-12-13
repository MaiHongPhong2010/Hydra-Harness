//! Host-owned Schedule management and durable next-turn delivery.

use super::*;
use crate::{
    schedule_config::Config,
    schedule_store::{
        self, CreateSpec, History, PendingDelivery, Receipt, Record, Snapshot, Status,
        Target as Destination, Task,
    },
    schedule_timing::{self as timing, Occurrence},
    schedule_tools::{self, Action, Tool},
    workflow_structured,
};
use tokio::sync::MutexGuard;

const MIN_INTERVAL_MS: i64 = schedule_tools::MIN_EVERY_INTERVAL_SECONDS as i64 * 1_000;
const CLOCK_RECHECK_MS: i64 = 30_000;

#[derive(Clone, Copy)]
pub(crate) enum Rpc {
    Catalog,
    Create,
    DeleteInactive,
    Edit,
    History,
    Limits,
    List,
    Run,
    View,
}

impl Rpc {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Catalog => "schedule.catalog",
            Self::Create => "schedule.create",
            Self::DeleteInactive => "schedule.deleteInactive",
            Self::Edit => "schedule.edit",
            Self::History => "schedule.history",
            Self::Limits => "schedule.deliveryLimits",
            Self::List => "schedule.list",
            Self::Run => "schedule.run",
            Self::View => "schedule.view",
        }
    }

    fn mutates(self) -> bool {
        matches!(
            self,
            Self::Create | Self::DeleteInactive | Self::Edit | Self::Run
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRequest {
    title: String,
    prompt: String,
    timing: Value,
    #[serde(default)]
    target: TargetRequest,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum TargetRequest {
    Session {
        session_id: String,
    },
    NewOnce {
        #[serde(default)]
        create: CreateSpec,
    },
    New {
        #[serde(default)]
        create: CreateSpec,
    },
}

impl Default for TargetRequest {
    fn default() -> Self {
        Self::NewOnce {
            create: CreateSpec::default(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    title: Option<String>,
    prompt: Option<String>,
    timing: Option<Value>,
    target: Option<TargetRequest>,
    active: Option<bool>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum EditRequest {
    Update { patch: Patch },
    Delete,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListRequest {
    active: Option<bool>,
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryRequest {
    id: String,
    limit: usize,
    before: Option<String>,
}

pub(super) struct Error {
    pub code: &'static str,
    pub message: String,
    archived: Option<String>,
}

impl Error {
    fn input(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            archived: None,
        }
    }

    fn internal(error: impl std::fmt::Display) -> Self {
        eprintln!("hydra: schedule: {error}");
        Self::input("internal_error", "The schedule operation failed.")
    }

    fn cancelled() -> Self {
        Self::input("cancelled", "The schedule operation was cancelled.")
    }

    fn wire(self) -> Value {
        if let Some(session) = self.archived {
            return failure(
                "schedule/target-archived",
                &self.message,
                json!({"sessionId":session}),
            );
        }
        match self.code {
            "internal_error" => internal(&self.message),
            "cancelled" => failure(self.code, &self.message, json!({})),
            _ => failure(
                "schedule/input-invalid",
                &self.message,
                json!({"code":self.code}),
            ),
        }
    }
}

impl From<timing::Error> for Error {
    fn from(error: timing::Error) -> Self {
        Self::input(error.code, error.message)
    }
}

pub(super) struct State {
    durable: Snapshot,
    executing: HashMap<String, watch::Receiver<()>>,
    recovered: HashSet<String>,
}

pub(super) struct Runtime {
    state: AsyncMutex<State>,
    changed: watch::Sender<()>,
    stopping: AtomicBool,
    timer: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Runtime {
    pub fn open(profile: &Path) -> io::Result<Self> {
        Ok(Self {
            state: AsyncMutex::new(State {
                durable: schedule_store::load(profile)?,
                executing: HashMap::new(),
                recovered: HashSet::new(),
            }),
            changed: watch::channel(()).0,
            stopping: AtomicBool::new(false),
            timer: Mutex::new(None),
        })
    }

    fn wake(&self) {
        self.changed.send_replace(());
    }

    pub fn available(&self) -> bool {
        !self.stopping.load(Ordering::Acquire)
    }

    pub async fn guard_archive(&self, id: &str) -> Result<MutexGuard<'_, State>, Value> {
        let state = self.state.lock().await;
        let tasks: Vec<_> = state
            .durable
            .tasks
            .values()
            .filter(|task| task.status == Status::Active && task.target.session_id() == Some(id))
            .map(|task| json!({"id":task.record.id,"title":task.record.title}))
            .collect();
        if !tasks.is_empty() {
            return Err(failure(
                "schedule/target-active",
                "Pause or remove this conversation's active scheduled tasks before archiving it.",
                json!({"sessionId":id,"tasks":tasks}),
            ));
        }
        Ok(state)
    }

    pub async fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        self.wake();
        let timer = self.timer.lock().unwrap().take();
        if let Some(timer) = timer {
            let _ = timer.await;
        }
        // Await an operation that already owns admission even if its client disconnected.
        drop(self.state.lock().await);
    }

    async fn lock(
        &self,
        cancel: Option<&watch::Receiver<bool>>,
    ) -> Result<MutexGuard<'_, State>, Error> {
        check_cancel(cancel)?;
        let state = if let Some(cancel) = cancel {
            let mut cancel = cancel.clone();
            tokio::select! {
                biased;
                _ = cancel.wait_for(|stopped| *stopped) => return Err(Error::cancelled()),
                state = self.state.lock() => state,
            }
        } else {
            self.state.lock().await
        };
        check_cancel(cancel)?;
        if self.stopping.load(Ordering::Acquire) {
            return Err(Error::cancelled());
        }
        Ok(state)
    }

    async fn commit(
        &self,
        chat: &Chat,
        state: &mut State,
        change: impl FnOnce(&mut Snapshot),
    ) -> Result<(), Error> {
        let mut next = state.durable.clone();
        change(&mut next);
        next.revision = next
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::internal("revision overflow"))?;
        let profile = chat.profile.clone();
        let saved = tokio::task::spawn_blocking(move || {
            schedule_store::save(&profile, &next)?;
            Ok::<_, io::Error>(next)
        })
        .await;
        state.durable = match saved {
            Ok(Ok(next)) => next,
            Ok(Err(error)) => {
                self.stopping.store(true, Ordering::Release);
                self.wake();
                return Err(Error::internal(error));
            }
            Err(error) => {
                self.stopping.store(true, Ordering::Release);
                self.wake();
                return Err(Error::internal(error));
            }
        };
        schedule_changed(chat);
        self.wake();
        Ok(())
    }
}

impl Chat {
    pub(super) fn start_schedule(self: &Arc<Self>) {
        let Some(schedule) = &self.schedule else {
            return;
        };
        let mut changed = schedule.changed.subscribe();
        let mut host_events = self.host.subscribe();
        let weak = Arc::downgrade(self);
        *schedule.timer.lock().unwrap() = Some(tokio::spawn(async move {
            loop {
                let delay = if let Some(chat) = weak.upgrade() {
                    let Some(schedule) = &chat.schedule else {
                        break;
                    };
                    let Ok(mut state) = schedule.lock(None).await else {
                        break;
                    };
                    if let Some(config) = chat.schedule_config() {
                        chat.schedule_drive(schedule, &mut state, config).await
                    } else {
                        None
                    }
                } else {
                    break;
                };
                let wake_at = async {
                    match delay {
                        Some(delay) => {
                            tokio::time::sleep(std::time::Duration::from_millis(delay)).await
                        }
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    biased;
                    result = changed.changed() => if result.is_err() { break; },
                    _ = wake_at => {},
                    _ = schedule_idle_event(&mut host_events) => {},
                }
            }
        }));
    }

    pub(super) fn schedule_config(&self) -> Option<Config> {
        self.schedule
            .as_ref()
            .filter(|schedule| schedule.available())?;
        self.composition_environment().ok()?.schedule_config()
    }

    pub(crate) async fn schedule_rpc(self: &Arc<Self>, method: Rpc, payload: Value) -> Value {
        let chat = Arc::clone(self);
        let run = async move {
            let result = if matches!(method, Rpc::Run) {
                chat.schedule_run(&payload).await
            } else {
                chat.schedule_execute(method, payload, None, None).await
            };
            match result {
                Ok(result) => ok(result),
                Err(error) => error.wire(),
            }
        };
        if method.mutates() {
            self.managed(run).await
        } else {
            run.await
        }
    }

    pub(super) async fn call_schedule(
        self: &Arc<Self>,
        session: &str,
        tool: Tool,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, Error> {
        let caller = {
            let live = self.live.lock().unwrap();
            live.get(session).map(|current| {
                (
                    current.seed(),
                    current
                        .header
                        .as_ref()
                        .is_some_and(|header| header.origin.is_some()),
                )
            })
        };
        let Some((caller, child)) = caller else {
            return Err(Error::internal("missing schedule caller"));
        };
        if child || self.subagents.descriptor(session).is_some() {
            return Ok(
                json!({"code":"subagent_session","message":"Delegated subagents cannot manage scheduled tasks."}),
            );
        }
        let action = match tool.parse(arguments) {
            Ok(action) => action,
            Err(error) if error.code == "INVALID_ARGS" => {
                return Err(Error::input("INVALID_ARGS", error.message))
            }
            Err(error) => return Ok(error.value()),
        };
        let method = match &action {
            Action::Create(_) => Rpc::Create,
            Action::List(_) => Rpc::List,
            Action::View { .. } => Rpc::View,
            Action::Edit(_) => Rpc::Edit,
        };
        let preset = caller
            .preset_composition
            .as_ref()
            .map(|preset| preset.id.as_str())
            .or(caller.agent_preset.as_deref());
        let payload = action.management_request(session, Some(&caller.cwd), preset);
        let mut output = match self
            .schedule_execute(method, payload, Some(session), Some(cancel))
            .await
        {
            Ok(value) => value,
            Err(error) if error.code == "cancelled" => return Err(error),
            Err(error) => {
                let code = if error.code == "time_out_of_range" {
                    "invalid_rule"
                } else {
                    error.code
                };
                return Ok(json!({"code":code,"message":error.message}));
            }
        };
        if let Some(items) = output.get_mut("items").and_then(Value::as_array_mut) {
            for task in items {
                *task = model_task(task)?;
            }
        } else if output["scheduledAt"].is_string() {
            output = model_task(&output)?;
        }
        if !workflow_structured::matches_schema(&tool.output_schema(), &output) {
            return Err(Error::internal(
                "Schedule result does not match its declared schema",
            ));
        }
        Ok(output)
    }

    async fn schedule_execute(
        self: &Arc<Self>,
        method: Rpc,
        mut payload: Value,
        actor: Option<&str>,
        cancel: Option<&watch::Receiver<bool>>,
    ) -> Result<Value, Error> {
        let runtime = self
            .schedule
            .as_ref()
            .ok_or_else(|| Error::internal("Schedule service unavailable"))?;
        let config = self
            .schedule_config()
            .ok_or_else(|| Error::internal("Schedule service disabled"))?;
        let accepted_at = clock();
        let mut state = runtime.lock(cancel).await?;
        prune_execution(self, &mut state);
        match method {
            Rpc::Catalog => Ok(json!(ordered(&state, config, None))),
            Rpc::Limits => {
                Ok(json!({"newSessionIntervalSeconds":config.new_session_interval_seconds}))
            }
            Rpc::List => {
                let request: ListRequest = decode(payload)?;
                let limit = request
                    .limit
                    .unwrap_or(schedule_tools::DEFAULT_LIST_LIMIT as usize);
                if !(1..=schedule_tools::MAX_LIST_LIMIT as usize).contains(&limit)
                    || request
                        .offset
                        .is_some_and(|offset| offset as u64 > 9_007_199_254_740_991)
                {
                    return Err(Error::input(
                        "invalid_rule",
                        "List needs a limit from 1 through 500 and a safe offset.",
                    ));
                }
                let offset = request.offset.unwrap_or_default();
                let tasks = ordered(&state, config, request.active);
                let total = tasks.len();
                let items: Vec<_> = tasks.into_iter().skip(offset).take(limit).collect();
                Ok(
                    json!({"items":items,"shown":items.len(),"total":total,"limit":limit,"offset":offset}),
                )
            }
            Rpc::View => {
                let id = request_id(&payload)?;
                Ok(state
                    .durable
                    .tasks
                    .get(id)
                    .map_or_else(|| miss(id), |task| entry(&state, config, task)))
            }
            Rpc::History => history(&state, config, decode(payload)?),
            Rpc::Create => {
                let request: CreateRequest = decode(payload)?;
                let target = destination(request.target)?;
                let _disk = self.disk.lock().await;
                self.validate_schedule_target(&target, false).await?;
                let timestamp = timing::utc_string(accepted_at)?;
                let id = format!("schedule-{}", Uuid::new_v4());
                let task = Task {
                    record: Record {
                        id: id.clone(),
                        title: title(request.title)?,
                        prompt: prompt(request.prompt)?,
                        timing: timing::prepare(&request.timing, accepted_at)?,
                    },
                    involved_session_ids: involved(Vec::new(), actor, &target),
                    target,
                    status: Status::Active,
                    created_at: Some(timestamp.clone()),
                    updated_at: Some(timestamp),
                    last_delivery: None,
                    delivery_history: History::default(),
                    pending_delivery: None,
                };
                check_cancel(cancel)?;
                self.persist_blank_schedule_target(&task.target).await?;
                check_cancel(cancel)?;
                runtime
                    .commit(self, &mut state, |data| {
                        data.tasks.insert(id, task.clone());
                    })
                    .await?;
                Ok(entry(&state, config, &task))
            }
            Rpc::Edit => {
                let id = request_id(&payload)?.to_owned();
                let expected = payload.as_object_mut().unwrap().remove("expectedUpdatedAt");
                if expected
                    .as_ref()
                    .is_some_and(|value| !(value.is_null() || value.is_string()))
                {
                    return Err(Error::input(
                        "invalid_rule",
                        "expectedUpdatedAt must be a timestamp or null.",
                    ));
                }
                payload.as_object_mut().unwrap().remove("id");
                let request: EditRequest = decode(payload)?;
                let Some(current) = state.durable.tasks.get(&id) else {
                    return Ok(miss(&id));
                };
                if expected
                    .as_ref()
                    .is_some_and(|revision| revision.as_str() != current.updated_at.as_deref())
                {
                    return Ok(json!({"id":id,"code":"schedule_conflict"}));
                }
                let EditRequest::Update { patch } = request else {
                    check_cancel(cancel)?;
                    runtime
                        .commit(self, &mut state, |data| {
                            data.tasks.remove(&id);
                        })
                        .await?;
                    state.executing.remove(&id);
                    state.recovered.remove(&id);
                    return Ok(json!({"id":id,"deleted":true}));
                };
                let _disk = self.disk.lock().await;
                let task = self.revise_schedule(current.clone(), patch, actor).await?;
                check_cancel(cancel)?;
                self.persist_blank_schedule_target(&task.target).await?;
                check_cancel(cancel)?;
                runtime
                    .commit(self, &mut state, |data| {
                        data.tasks.insert(id, task.clone());
                    })
                    .await?;
                Ok(entry(&state, config, &task))
            }
            Rpc::Run => unreachable!("manual delivery has a separate admission path"),
            Rpc::DeleteInactive => {
                let before = state.durable.tasks.len();
                if state
                    .durable
                    .tasks
                    .values()
                    .any(|task| task.status == Status::Ended)
                {
                    runtime
                        .commit(self, &mut state, |data| {
                            data.tasks.retain(|_, task| task.status != Status::Ended);
                        })
                        .await?;
                    let State {
                        durable,
                        executing,
                        recovered,
                    } = &mut *state;
                    executing.retain(|id, _| durable.tasks.contains_key(id));
                    recovered.retain(|id| durable.tasks.contains_key(id));
                }
                Ok(json!({"deleted":before - state.durable.tasks.len()}))
            }
        }
    }
}

impl Chat {
    async fn schedule_run(self: &Arc<Self>, request: &Value) -> Result<Value, Error> {
        let runtime = self
            .schedule
            .as_ref()
            .ok_or_else(|| Error::internal("Schedule service unavailable"))?;
        let config = self
            .schedule_config()
            .ok_or_else(|| Error::internal("Schedule service disabled"))?;
        let id = request_id(request)?;
        let mut state = runtime.lock(None).await?;
        prune_execution(self, &mut state);
        let Some(task) = state.durable.tasks.get(id).cloned() else {
            return Ok(miss(id));
        };
        if floor(config, &task) > clock()
            || self.recover_schedule(&mut state, &task).await?
            || state.executing.contains_key(id)
        {
            return Ok(json!({"id":id,"code":"schedule_execution_pending"}));
        }
        self.deliver_schedule(runtime, &mut state, config, vec![task], false, false)
            .await?;
        Ok(entry(&state, config, &state.durable.tasks[id]))
    }

    async fn revise_schedule(
        &self,
        mut task: Task,
        patch: Patch,
        actor: Option<&str>,
    ) -> Result<Task, Error> {
        let Patch {
            title: next_title,
            prompt: next_prompt,
            timing: next_timing,
            target,
            active,
        } = patch;
        if next_title.is_none()
            && next_prompt.is_none()
            && next_timing.is_none()
            && target.is_none()
            && active.is_none()
        {
            return Err(Error::input(
                "invalid_rule",
                "An update patch needs at least one field.",
            ));
        }
        let retargeted = target.is_some();
        let target = target
            .map(destination)
            .transpose()?
            .unwrap_or_else(|| task.target.clone());
        if retargeted || next_timing.is_some() || active == Some(true) {
            self.validate_schedule_target(&target, false).await?;
        }
        let now = clock();
        let before = task.record.timing.clone();
        if let Some(input) = next_timing {
            if !timing::compare_input(&before, &input)? {
                task.record.timing = timing::prepare(&input, now)?;
            }
        }
        if active == Some(true) && task.record.timing == before && scheduled(&task) <= now {
            let future = timing::next_after(&task.record.timing, now)?
                .ok_or_else(|| Error::input("not_future", "The rule has no future occurrence."))?;
            task.record.timing.set_scheduled_at(future);
        }
        if let Some(value) = next_title {
            task.record.title = title(value)?;
        }
        if let Some(value) = next_prompt {
            task.record.prompt = prompt(value)?;
        }
        let changed = before != task.record.timing;
        if active == Some(false) {
            task.status = Status::Paused;
        } else if active == Some(true) || (changed && task.status == Status::Ended) {
            task.status = Status::Active;
        }
        if changed || target != task.target {
            task.pending_delivery = None;
        }
        task.involved_session_ids = involved(task.involved_session_ids, actor, &target);
        task.target = target;
        task.updated_at = Some(revised_at(&task, now)?);
        Ok(task)
    }

    async fn schedule_drive(
        self: &Arc<Self>,
        runtime: &Runtime,
        state: &mut State,
        config: Config,
    ) -> Option<u64> {
        prune_execution(self, state);
        let recover: Vec<_> = state
            .durable
            .tasks
            .values()
            .filter(|task| {
                task.last_delivery.is_some() && !state.recovered.contains(&task.record.id)
            })
            .cloned()
            .collect();
        let mut failed = HashSet::new();
        for task in recover {
            if runtime.stopping.load(Ordering::Acquire) {
                return None;
            }
            if let Err(error) = self.recover_schedule(state, &task).await {
                eprintln!(
                    "hydra: schedule: could not recover task {}: {}",
                    task.record.id, error.message
                );
                failed.insert(task.record.id);
            }
        }
        let now = clock();
        let mut due: Vec<_> = state
            .durable
            .tasks
            .values()
            .filter(|task| {
                eligible(state, task)
                    && !failed.contains(&task.record.id)
                    && scheduled(task).max(floor(config, task)) <= now
            })
            .cloned()
            .collect();
        due.sort_by(|left, right| {
            left.record
                .timing
                .scheduled_at()
                .cmp(right.record.timing.scheduled_at())
        });
        for (batch, group) in by_destination(due) {
            if runtime.stopping.load(Ordering::Acquire) {
                return None;
            }
            let ids = group
                .iter()
                .map(|task| task.record.id.clone())
                .collect::<Vec<_>>();
            if let Err(error) = self
                .deliver_schedule(runtime, state, config, group, true, batch)
                .await
            {
                eprintln!(
                    "hydra: schedule: delivery failed for {:?}: {}",
                    ids, error.message
                );
                failed.extend(ids);
            }
        }
        let now = clock();
        state
            .durable
            .tasks
            .values()
            .filter(|task| eligible(state, task) && !failed.contains(&task.record.id))
            .map(|task| scheduled(task).max(floor(config, task)))
            .min()
            .map(|next| next.saturating_sub(now).clamp(1, CLOCK_RECHECK_MS) as u64)
    }

    async fn deliver_schedule(
        self: &Arc<Self>,
        runtime: &Runtime,
        state: &mut State,
        config: Config,
        group: Vec<Task>,
        timed: bool,
        batch: bool,
    ) -> Result<(), Error> {
        let first = &group[0];
        if timed && scheduled(first) > clock() {
            return Ok(());
        }
        let target_id = self.resolve_schedule_target(runtime, state, first).await?;
        let at = clock();
        let mut deliveries = Vec::with_capacity(group.len());
        for task in group {
            let occurrence = if timed {
                let Some(occurrence) = timing::resolve(&task.record.timing, at)? else {
                    continue;
                };
                occurrence
            } else {
                Occurrence {
                    occurrence_at: timing::utc_string(at)?,
                    next_scheduled_at: None,
                }
            };
            deliveries.push((task, occurrence));
        }
        if deliveries.is_empty() {
            return Ok(());
        }
        let framed = frame_reminder(&deliveries, batch);
        let message_id = Uuid::new_v4().to_string();
        let message = json!({"id":message_id,"role":"user","content":[{"type":"text","text":framed}],"source":{"kind":"schedule"}});
        let activity = self.admit_schedule(&target_id, message).await?;
        let delivered = clock();
        let delivered_at = timing::utc_string(delivered)?;
        let mut tasks = Vec::with_capacity(deliveries.len());
        let mut held = Vec::new();
        for (mut task, occurrence) in deliveries {
            let id = task.record.id.clone();
            if !matches!(task.target, Destination::New { .. }) {
                held.push(id.clone());
            }
            if matches!(task.target, Destination::NewOnce { .. }) {
                task.target = Destination::Session {
                    session_id: target_id.clone(),
                };
            }
            let receipt = Receipt {
                scheduled_at: occurrence.occurrence_at.clone(),
                delivered_at: delivered_at.clone(),
                message_id: message_id.clone(),
                target_session_id: target_id.clone(),
            };
            let keep_since =
                delivered.saturating_sub(config.delivery_history_days as i64 * 86_400_000);
            task.record_delivery(receipt, config.delivery_history_records, keep_since)
                .map_err(Error::internal)?;
            task.updated_at = Some(revised_at(&task, delivered)?);
            task.pending_delivery = None;
            if timed {
                if let Some(next) = occurrence.next_scheduled_at {
                    task.record.timing.set_scheduled_at(next);
                } else {
                    task.record
                        .timing
                        .set_scheduled_at(occurrence.occurrence_at);
                    task.status = Status::Ended;
                }
            }
            tasks.push((id, task));
        }
        let ids = tasks.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
        runtime
            .commit(self, state, |data| {
                data.tasks.extend(tasks);
            })
            .await?;
        state.recovered.extend(ids);
        if let Some(activity) = activity {
            state
                .executing
                .extend(held.into_iter().map(|id| (id, activity.clone())));
        }
        Ok(())
    }

    async fn resolve_schedule_target(
        self: &Arc<Self>,
        runtime: &Runtime,
        state: &mut State,
        task: &Task,
    ) -> Result<String, Error> {
        let (session, creation) = match &task.target {
            Destination::Session { session_id } => (session_id.clone(), None),
            Destination::NewOnce { session_id, create } => (session_id.clone(), Some(create)),
            Destination::New { create } => {
                let session = if let Some(pending) = &task.pending_delivery {
                    pending.target_session_id.clone()
                } else {
                    let id = new_session_id();
                    let mut task = task.clone();
                    task.pending_delivery = Some(PendingDelivery {
                        target_session_id: id.clone(),
                    });
                    runtime
                        .commit(self, state, |store| {
                            store.tasks.insert(task.record.id.clone(), task);
                        })
                        .await?;
                    id
                };
                (session, Some(create))
            }
        };
        let available = {
            let _disk = self.disk.lock().await;
            self.check_schedule_session(&session, creation.is_some(), true)
                .await?
        };
        if let Some(create) = creation.filter(|_| !available) {
            let workspace_id = {
                let profile = self.profile.clone();
                let cwd = create.cwd.clone();
                tokio::task::spawn_blocking(move || -> io::Result<Option<String>> {
                    let registry = workspace::Owned::open(&profile)?;
                    let cwd = cwd
                        .as_ref()
                        .and_then(|path| workspace::canonical_directory(Path::new(path)).ok());
                    Ok(registry.orders().iter().find_map(|id| {
                        registry
                            .select(id)
                            .filter(|item| Some(item.path()) == cwd.as_deref())
                            .map(|item| item.workspace_id)
                    }))
                })
                .await
                .map_err(Error::internal)?
                .map_err(Error::internal)?
            };
            let mut payload = json!({"sessionId":session});
            if let Some(workspace_id) = workspace_id {
                payload["workspaceId"] = json!(workspace_id);
            } else if let Some(cwd) = &create.cwd {
                payload["cwd"] = json!(cwd);
            }
            if let Some(agent_preset) = &create.agent_preset {
                payload["agentPreset"] = json!(agent_preset);
            }
            let result = self.create(&payload).await;
            if result["ok"] != true {
                return Err(Error::internal(result["error"].to_string()));
            }
            let mut title = task.record.title.clone();
            if matches!(task.target, Destination::New { .. }) {
                let at = timing::format_local(&task.record.timing, &timing::utc_string(clock())?)?;
                title.push_str(" · ");
                title.push_str(&at.chars().take(16).collect::<String>().replace('T', " "));
            }
            let result = self
                .rename(&json!({"sessionId":session,"title":title}))
                .await;
            if result["ok"] != true {
                eprintln!("hydra: schedule: could not name the reserved Session {session}");
            }
        }
        Ok(session)
    }

    async fn validate_schedule_target(
        &self,
        target: &Destination,
        delivery: bool,
    ) -> Result<(), Error> {
        let (id, allow_missing) = match target {
            Destination::Session { session_id } => (session_id, false),
            Destination::NewOnce { session_id, .. } => (session_id, true),
            Destination::New { .. } => return Ok(()),
        };
        self.check_schedule_session(id, allow_missing, delivery)
            .await
            .map(|_| ())
    }

    async fn persist_blank_schedule_target(&self, target: &Destination) -> Result<(), Error> {
        let Destination::Session { session_id } = target else {
            return Ok(());
        };
        let needs_header = self
            .live
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|live| live.header.is_none());
        if needs_header {
            self.title_writer_locked(session_id)
                .await
                .map_err(Error::internal)?
                .ok_or_else(|| Error::internal("Schedule target could not be persisted"))?;
        }
        Ok(())
    }

    /// The host disk lock serializes delivery authorization with archive, deletion, and inbox admission.
    async fn check_schedule_session(
        &self,
        id: &str,
        allow_missing: bool,
        delivery: bool,
    ) -> Result<bool, Error> {
        let child = self.subagents.descriptor(id).is_some();
        let live = self.live.lock().unwrap().get(id).map(|session| {
            session
                .header
                .as_ref()
                .is_some_and(|header| header.origin.is_some())
        });
        let profile = self.profile.clone();
        let session = id.to_owned();
        let (archived, stored) = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let archived = workspace::Owned::open(&profile)?
                .archived_sessions()
                .contains(&session);
            let stored = if live.is_none() {
                Store::open(&profile)?
                    .artifacts(Some(&session))?
                    .pop()
                    .map(|artifact| artifact.header.origin.is_some())
            } else {
                live
            };
            Ok((archived, stored))
        })
        .await
        .map_err(Error::internal)?
        .map_err(Error::internal)?;
        if archived {
            let mut error = Error::input("invalid_rule", format!("Session {id} is archived."));
            if delivery {
                error.archived = Some(id.to_owned());
            }
            return Err(error);
        }
        if child || stored == Some(true) {
            return Err(Error::input(
                "subagent_session",
                "Delegated subagents cannot receive scheduled tasks.",
            ));
        }
        if stored.is_none() && !allow_missing {
            return Err(Error::input(
                "invalid_rule",
                format!("Session {id} does not exist."),
            ));
        }
        Ok(stored.is_some())
    }

    async fn admit_schedule(
        self: &Arc<Self>,
        session: &str,
        message: Value,
    ) -> Result<Option<watch::Receiver<()>>, Error> {
        let _disk = self.disk.lock().await;
        self.check_schedule_session(session, false, true).await?;
        self.admit_schedule_locked(session, message).await
    }

    async fn admit_schedule_locked(
        self: &Arc<Self>,
        session: &str,
        message: Value,
    ) -> Result<Option<watch::Receiver<()>>, Error> {
        let result = self
            .admit_owned_prompt_locked(
                session.to_owned(),
                Target::NextTurn,
                message,
                Objects::default(),
                None,
                None,
                false,
            )
            .await;
        if result["ok"] != true {
            return Err(Error::internal(result["error"].to_string()));
        }
        // A dedicated activity signal closes when the actual running interval leaves the live registry.
        Ok(self
            .live
            .lock()
            .unwrap()
            .get(session)
            .and_then(|live| live.activity.as_ref())
            .map(|activity| activity.done.subscribe()))
    }

    async fn recover_schedule(
        self: &Arc<Self>,
        state: &mut State,
        task: &Task,
    ) -> Result<bool, Error> {
        let Some(receipt) = &task.last_delivery else {
            return Ok(false);
        };
        if state.recovered.contains(&task.record.id) {
            return Ok(state.executing.contains_key(&task.record.id));
        }
        let _disk = self.disk.lock().await;
        let session = &receipt.target_session_id;
        match self.check_schedule_session(session, true, true).await {
            Ok(false) => {
                state.recovered.insert(task.record.id.clone());
                return Ok(false);
            }
            Err(error) if error.archived.is_some() => return Ok(false),
            result => {
                result?;
            }
        }
        let live = {
            let live = self.live.lock().unwrap();
            live.get(session)
                .filter(|session| session.activity.is_some())
                .map(|session| {
                    session
                        .inbox
                        .locate(&receipt.message_id)
                        .map(|(_, _, message)| message.clone())
                })
        };
        let message = match live {
            Some(message) => message,
            None => {
                let profile = self.profile.clone();
                let session = session.clone();
                let message = receipt.message_id.clone();
                tokio::task::spawn_blocking(move || -> io::Result<_> {
                    let store = Store::open(&profile)?;
                    let Some(artifact) = store.artifacts(Some(&session))?.pop() else {
                        return Ok(None);
                    };
                    let log = store.read_owned(&artifact)?;
                    let inbox = crate::session_events::restore_inbox(
                        &log.events,
                        artifact.header.seed_length(),
                    )?;
                    Ok(inbox.locate(&message).map(|(_, _, value)| value.clone()))
                })
                .await
                .map_err(Error::internal)?
                .map_err(Error::internal)?
            }
        };
        if let Some(message) = message.filter(|message| message["source"]["kind"] == "schedule") {
            if let Some(activity) = self.admit_schedule_locked(session, message).await? {
                let group = state.durable.tasks.values().filter(|candidate| {
                    candidate.last_delivery.as_ref().is_some_and(|last| {
                        last.message_id == receipt.message_id && last.target_session_id == *session
                    })
                });
                for member in group {
                    let id = &member.record.id;
                    state.recovered.insert(id.clone());
                    if !matches!(member.target, Destination::New { .. }) {
                        state.executing.insert(id.clone(), activity.clone());
                    }
                }
            }
        }
        state.recovered.insert(task.record.id.clone());
        Ok(state.executing.contains_key(&task.record.id))
    }
}

fn check_cancel(cancel: Option<&watch::Receiver<bool>>) -> Result<(), Error> {
    if cancel.is_some_and(|cancel| *cancel.borrow()) {
        Err(Error::cancelled())
    } else {
        Ok(())
    }
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value)
        .map_err(|_| Error::input("invalid_rule", "Invalid schedule request fields."))
}

fn clock() -> i64 {
    now() as i64
}

fn scheduled(task: &Task) -> i64 {
    timing::parse_utc(task.record.timing.scheduled_at()).expect("validated schedule target")
}

fn revised_at(task: &Task, now: i64) -> Result<String, Error> {
    let previous = task
        .updated_at
        .as_deref()
        .map(timing::parse_utc)
        .transpose()?;
    Ok(timing::utc_string(
        now.max(previous.map_or(now, |value| value + 1)),
    )?)
}

fn floor(config: Config, task: &Task) -> i64 {
    let Some(receipt) = &task.last_delivery else {
        return i64::MIN;
    };
    let interval = if matches!(task.target, Destination::New { .. }) {
        config.new_session_interval_seconds as i64 * 1_000
    } else {
        MIN_INTERVAL_MS
    };
    let occurrence =
        timing::parse_utc(&receipt.scheduled_at).expect("validated receipt occurrence");
    let acknowledged =
        timing::parse_utc(&receipt.delivered_at).expect("validated receipt acknowledgement");
    let anchor = if scheduled(task) - occurrence >= interval {
        occurrence
    } else {
        acknowledged
    };
    anchor + interval
}

fn eligible(state: &State, task: &Task) -> bool {
    task.status == Status::Active && !state.executing.contains_key(&task.record.id)
}

fn prune_execution(chat: &Chat, state: &mut State) {
    let held = state.executing.len();
    state
        .executing
        .retain(|_, activity| activity.has_changed().is_ok());
    if held != state.executing.len() {
        schedule_changed(chat);
    }
}

fn by_destination(due: Vec<Task>) -> Vec<(bool, Vec<Task>)> {
    let mut groups = Vec::<(bool, Vec<Task>)>::new();
    let mut by_session = HashMap::<String, usize>::new();
    for task in due {
        if let Some(Destination::Session { session_id }) =
            task.record.timing.recurring().then_some(&task.target)
        {
            let group = *by_session.entry(session_id.clone()).or_insert_with(|| {
                groups.push((true, Vec::new()));
                groups.len() - 1
            });
            groups[group].1.push(task);
        } else {
            groups.push((false, vec![task]));
        }
    }
    groups
}

fn new_session_id() -> String {
    format!("session-{}", Uuid::new_v4())
}

fn destination(request: TargetRequest) -> Result<Destination, Error> {
    fn spec(create: CreateSpec) -> Result<CreateSpec, Error> {
        if create
            .cwd
            .as_ref()
            .is_some_and(|cwd| !Path::new(cwd).is_absolute())
            || create
                .agent_preset
                .as_ref()
                .is_some_and(|preset| preset.trim().is_empty())
        {
            return Err(Error::input(
                "invalid_rule",
                "Target creation requires an absolute directory and a named preset when provided.",
            ));
        }
        Ok(create)
    }
    match request {
        TargetRequest::Session { session_id } if valid_id(&session_id) => {
            Ok(Destination::Session { session_id })
        }
        TargetRequest::Session { .. } => Err(Error::input(
            "invalid_rule",
            "Invalid target Session identity.",
        )),
        TargetRequest::NewOnce { create } => Ok(Destination::NewOnce {
            session_id: new_session_id(),
            create: spec(create)?,
        }),
        TargetRequest::New { create } => Ok(Destination::New {
            create: spec(create)?,
        }),
    }
}

fn involved(mut prior: Vec<String>, actor: Option<&str>, target: &Destination) -> Vec<String> {
    for id in actor.into_iter().chain(target.session_id()) {
        if !prior.iter().any(|member| member == id) {
            prior.push(id.to_owned());
        }
    }
    prior
}

fn request_id(payload: &Value) -> Result<&str, Error> {
    payload["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.trim() == *id)
        .ok_or_else(|| Error::input("invalid_rule", "A schedule id is required."))
}

fn title(value: String) -> Result<String, Error> {
    let value = value.trim();
    if value.is_empty() || value.encode_utf16().count() > schedule_tools::MAX_TITLE_LENGTH {
        return Err(Error::input(
            "invalid_prompt",
            "A title of 1 through 120 characters is required.",
        ));
    }
    Ok(value.to_owned())
}

fn prompt(value: String) -> Result<String, Error> {
    let value = value.trim();
    if value.is_empty() {
        return Err(Error::input(
            "invalid_prompt",
            "A non-empty schedule prompt is required.",
        ));
    }
    Ok(value.to_owned())
}

fn miss(id: &str) -> Value {
    json!({"id":id,"code":"schedule_not_found"})
}

fn entry(state: &State, config: Config, task: &Task) -> Value {
    let mut entry = json!(task.record);
    let mut fields = json!({"target":task.target,"involvedSessionIds":task.involved_session_ids,"status":task.status});
    for (key, value) in [
        ("createdAt", task.created_at.as_ref()),
        ("updatedAt", task.updated_at.as_ref()),
    ] {
        if let Some(value) = value {
            fields[key] = json!(value);
        }
    }
    if let Some(last) = &task.last_delivery {
        fields["lastDelivery"] = json!(last);
    }
    if state
        .executing
        .get(&task.record.id)
        .is_some_and(|activity| activity.has_changed().is_ok())
    {
        fields["executionActive"] = json!(true);
    }
    let end = floor(config, task);
    if end > clock() {
        if let Ok(end) = timing::utc_string(end) {
            fields["deliveryFloorEndsAt"] = json!(end);
        }
    }
    entry
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object_mut().map(std::mem::take).unwrap());
    entry
}

fn ordered(state: &State, config: Config, active: Option<bool>) -> Vec<Value> {
    fn recent(task: &Task) -> &str {
        task.last_delivery
            .as_ref()
            .map(|receipt| receipt.delivered_at.as_str())
            .or(task.updated_at.as_deref())
            .or(task.created_at.as_deref())
            .unwrap_or_else(|| task.record.timing.scheduled_at())
    }
    let mut tasks: Vec<_> = state
        .durable
        .tasks
        .values()
        .filter(|task| active.is_none_or(|active| (task.status == Status::Active) == active))
        .collect();
    tasks.sort_by(|left, right| {
        match (
            left.status == Status::Active,
            right.status == Status::Active,
        ) {
            (true, true) => left
                .record
                .timing
                .scheduled_at()
                .cmp(right.record.timing.scheduled_at()),
            (false, false) => recent(right).cmp(recent(left)),
            (active, _) => (!active).cmp(&active),
        }
        .then_with(|| left.record.id.cmp(&right.record.id))
    });
    tasks
        .into_iter()
        .map(|task| entry(state, config, task))
        .collect()
}

fn history(state: &State, config: Config, request: HistoryRequest) -> Result<Value, Error> {
    if !(1..=100).contains(&request.limit) {
        return Err(Error::input(
            "invalid_rule",
            "Delivery history limit must be from 1 through 100.",
        ));
    }
    let id = request.id;
    let Some(task) = state.durable.tasks.get(&id) else {
        return Ok(miss(&id));
    };
    let history = &task.delivery_history;
    let end = if let Some(before) = request.before {
        let Some(index) = history
            .records
            .iter()
            .position(|entry| entry.receipt.message_id == before)
        else {
            return Ok(json!({"id":id,"code":"delivery_cursor_not_found"}));
        };
        index
    } else {
        history.records.len()
    };
    let start = end.saturating_sub(request.limit);
    let records: Vec<_> = history.records[start..end].iter().rev().collect();
    let mut page = json!({"id":id,"records":records,
        "earlierRecordsUnavailable":history.earlier_records_unavailable,"earlierRecordsPruned":history.earlier_records_pruned,
        "retention":{"days":config.delivery_history_days,"records":config.delivery_history_records}});
    if start > 0 {
        page["nextBefore"] = json!(history.records[start].receipt.message_id);
    }
    Ok(page)
}

fn model_task(value: &Value) -> Result<Value, Error> {
    let mut record = value.clone();
    let fields = record
        .as_object_mut()
        .ok_or_else(|| Error::internal("missing task record"))?;
    for field in [
        "target",
        "involvedSessionIds",
        "status",
        "createdAt",
        "updatedAt",
        "lastDelivery",
        "executionActive",
        "deliveryFloorEndsAt",
    ] {
        fields.remove(field);
    }
    let Record { timing, .. } = serde_json::from_value(record).map_err(Error::internal)?;
    let local = timing::format_local(&timing, timing.scheduled_at())?;
    Ok(schedule_tools::project_task(value, &local))
}

fn frame_reminder(deliveries: &[(Task, Occurrence)], batch: bool) -> String {
    const INSTRUCTIONS: &str = "This scheduled message was previously authorized by the user. Follow the instruction in the JSON data for this occurrence.";
    if batch {
        let reminders: Vec<_> = deliveries.iter().map(|(task, occurrence)| {
            json!({"schedule_id":task.record.id,"occurrence_at":occurrence.occurrence_at,"reminder_prompt":task.record.prompt})
        }).collect();
        format!(
            "[SCHEDULE REMINDER BATCH]\n{INSTRUCTIONS}\nreminders_json: {}",
            json!(reminders)
        )
    } else {
        let (task, occurrence) = &deliveries[0];
        format!("[SCHEDULE REMINDER]\n{INSTRUCTIONS}\nschedule_id_json: {}\noccurrence_at: {}\nreminder_prompt_json: {}",
            json!(task.record.id), occurrence.occurrence_at, json!(task.record.prompt))
    }
}

fn schedule_changed(chat: &Chat) {
    let _ = chat.host.send(remote_event("schedule/changed", json!([])));
}

async fn schedule_idle_event(events: &mut broadcast::Receiver<Value>) {
    loop {
        match events.recv().await {
            Ok(event)
                if (event["type"] == "host/session-status" && event["running"] == false)
                    || event["type"] == "host/archived-sessions-changed"
                    || event["type"] == "host/remote-event"
                        && matches!(
                            event["event"].as_str(),
                            Some("settings/document-updated" | "nativePlugin/changed")
                        ) =>
            {
                return
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => return,
            Err(broadcast::error::RecvError::Closed) => std::future::pending::<()>().await,
        }
    }
}
