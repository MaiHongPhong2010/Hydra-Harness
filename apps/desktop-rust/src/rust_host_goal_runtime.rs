//! Goal mutation ownership and continuation reservations for the exact live Chat agent.

use super::super::{goal_tools, goals};
use super::*;

#[derive(Default)]
pub(super) struct LiveGoal {
    activation: goals::Activation,
    attempt: Option<Attempt>,
    contexts: HashMap<String, Vec<Value>>,
    requested: u64,
    settled: u64,
    settlement: Arc<tokio::sync::Notify>,
    current: Option<goals::Ref>,
    cancel_request: Option<goals::Ref>,
}

struct Attempt {
    message: Value,
    admitted: bool,
    cancelled: bool,
}

impl LiveGoal {
    pub(super) fn observe(&mut self, events: &[Value]) {
        for event in events {
            if event["type"] == "goal/change" {
                self.current = if event["data"]["operation"] == "clear" {
                    None
                } else {
                    Some(
                        serde_json::from_value(json!({"id":event["data"]["goal"]["id"],
                        "revision":event["data"]["goal"]["revision"]}))
                        .expect("validated committed goal reference"),
                    )
                };
                self.settle_idle();
            }
            if event["type"] == "user/message" {
                if let Some(attempt) = &mut self.attempt {
                    if event["data"]["id"] == attempt.message["id"] {
                        attempt.admitted = true;
                    }
                }
            }
            if event["type"] == "turn/end" {
                match event["data"]["reason"]["kind"].as_str() {
                    Some("max-tokens" | "error") => self.activation = goals::Activation::Disarmed,
                    Some("aborted") => {
                        if let Some(attempt) = &mut self.attempt {
                            attempt.cancelled = true;
                        } else {
                            self.activation = goals::Activation::Disarmed;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub(super) fn disarm(&mut self) {
        self.activation = goals::Activation::Disarmed;
        self.attempt = None;
        self.contexts.clear();
        self.cancel_request = None;
        self.settlement.notify_waiters();
    }

    /// Request an asynchronous scheduling decision before an idle carrier may finish.
    pub(super) fn settle_idle(&mut self) {
        self.requested = self.requested.wrapping_add(1);
        self.settlement.notify_waiters();
    }

    /// An idle cancellation revokes authority immediately; its exact revision pauses durably later.
    pub(super) fn request_cancel(&mut self) {
        if self.activation != goals::Activation::Armed {
            return;
        }
        let Some(reference) = self.current.clone() else {
            return;
        };
        self.activation = goals::Activation::Disarmed;
        self.cancel_request = Some(reference);
        self.settle_idle();
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    session_id: String,
    objective: Option<String>,
    #[serde(rename = "ref")]
    reference: Option<goals::Ref>,
    max_goal_rounds: Option<Value>,
}

impl Request {
    fn mutation(self, operation: goals::Operation) -> Option<goals::Mutation> {
        let cap = match self.max_goal_rounds {
            Some(value) => Some(
                goals::Config::parse(&json!({"defaultMaxGoalRounds":value}))
                    .ok()?
                    .default_max_goal_rounds,
            ),
            None => None,
        };
        Some(match operation {
            goals::Operation::Create => goals::Mutation::Create {
                objective: self.objective.filter(|value| !value.is_empty())?,
                max_goal_rounds: cap,
            },
            goals::Operation::Edit => {
                if self.objective.is_none() && cap.is_none() {
                    return None;
                }
                goals::Mutation::Edit {
                    reference: self.reference?,
                    objective: self.objective,
                    max_goal_rounds: cap,
                }
            }
            goals::Operation::Pause => goals::Mutation::Pause {
                reference: self.reference?,
            },
            goals::Operation::Resume => goals::Mutation::Resume {
                reference: self.reference?,
            },
            goals::Operation::Complete => goals::Mutation::Complete {
                reference: self.reference?,
            },
            goals::Operation::Clear => goals::Mutation::Clear {
                reference: self.reference?,
            },
            goals::Operation::Block => return None,
        })
    }
}

fn goal_error(error: goals::Error) -> Value {
    failure(
        "internal",
        &error.to_string(),
        json!({"goalCode":error.code}),
    )
}

const GOAL_USAGE: &str = "Usage: /goal [<objective>|clear|edit <objective>|pause|resume]";

enum GoalCommand {
    Reply(Value),
    Change(goals::Mutation, &'static str),
}

fn goal_command_plan(input: &str, control: &str, current: Option<&goals::View>) -> GoalCommand {
    use goals::{Mutation, Phase};
    if input.is_empty() {
        return GoalCommand::Reply(current.map_or_else(
            || {
                goal_reply(
                    "success",
                    format!("No goal is currently set.\n{GOAL_USAGE}"),
                )
            },
            |goal| render_goal("Goal", goal),
        ));
    }
    let edit = control
        .strip_prefix("edit")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace));
    if edit && control == "edit" {
        return GoalCommand::Reply(goal_reply(
            "error",
            format!("Goal editing requires a replacement objective.\n{GOAL_USAGE}"),
        ));
    }
    let create = |objective: &str| {
        GoalCommand::Change(
            Mutation::Create {
                objective: objective.into(),
                max_goal_rounds: None,
            },
            "Goal created",
        )
    };
    if matches!(control, "pause" | "resume" | "clear") || edit {
        let Some(current) = current else {
            return GoalCommand::Reply(if control == "clear" {
                goal_reply("success", "No goal to clear.")
            } else {
                let action = if edit { "edit" } else { control };
                goal_reply(
                    "error",
                    format!("No goal is currently set; /goal {action} requires one. {GOAL_USAGE}"),
                )
            });
        };
        let reference = current.goal.reference();
        return match control {
            "pause" => GoalCommand::Change(Mutation::Pause { reference }, "Goal paused"),
            "resume" => GoalCommand::Change(Mutation::Resume { reference }, "Goal resumed"),
            "clear" => GoalCommand::Change(Mutation::Clear { reference }, "Goal cleared."),
            _ if current.goal.phase == Phase::Complete => create(input[4..].trim()),
            _ => GoalCommand::Change(
                Mutation::Edit {
                    reference,
                    objective: Some(input[4..].trim().into()),
                    max_goal_rounds: None,
                },
                "Goal updated",
            ),
        };
    }
    match current.filter(|current| current.goal.phase != Phase::Complete) {
        Some(current) => GoalCommand::Reply(goal_reply("error", format!(
            "A goal is already {}. Use /goal edit <objective> to change it or /goal clear before replacing it.",
            phase_label(current.goal.phase)
        ))),
        None => create(input),
    }
}

fn phase_label(phase: goals::Phase) -> &'static str {
    match phase {
        goals::Phase::Active => "active",
        goals::Phase::Paused => "paused",
        goals::Phase::Blocked => "blocked",
        goals::Phase::Complete => "complete",
    }
}

fn goal_reply(kind: &str, text: impl Into<String>) -> Value {
    json!({"kind":kind,"text":text.into()})
}

fn render_goal(title: &str, view: &goals::View) -> Value {
    use goals::{Activation, Phase};
    let goal = &view.goal;
    let commands = match goal.phase {
        Phase::Active if view.activation == Activation::Armed => {
            "/goal edit <objective>, /goal pause, /goal clear"
        }
        Phase::Active | Phase::Paused | Phase::Blocked => {
            "/goal edit <objective>, /goal resume, /goal clear"
        }
        Phase::Complete => "/goal <objective>, /goal clear",
    };
    let mut lines = vec![
        title.to_owned(),
        format!("Status: {}", phase_label(goal.phase)),
    ];
    if let Some(reason) = &goal.blocked_reason {
        lines.push(format!("Blocker: {}: {}", reason.code, reason.message));
    }
    let activation = if view.activation == Activation::Armed {
        "armed"
    } else {
        "disarmed"
    };
    lines.extend([
        format!("Objective: {}", goal.objective),
        format!("Rounds: {}/{}", view.rounds_started, goal.max_goal_rounds),
        format!("Activation: {activation}"),
        String::new(),
        format!("Commands: {commands}"),
    ]);
    goal_reply("success", lines.join("\n"))
}

fn prepare_goal_images(
    mut images: Value,
    config: super::super::request_image::Config,
) -> Result<Prepared, attachments::Error> {
    let invalid = attachments::Error("INVALID_COMMAND_IMAGES", "Invalid composer image batch.");
    let parts = images.as_array_mut().ok_or(invalid)?;
    for part in parts.iter_mut() {
        part.as_object_mut()
            .ok_or(attachments::Error(
                "INVALID_COMMAND_IMAGES",
                "Invalid composer image.",
            ))?
            .insert("type".into(), json!("image"));
    }
    parts.push(json!({"type":"text","text":"Reference attachments for the goal objective."}));
    let parts: Vec<PromptPart> = serde_json::from_value(images)
        .map_err(|_| attachments::Error("INVALID_COMMAND_IMAGES", "Invalid composer image."))?;
    Prepared::with_config(parts, config)
}

pub(super) struct CallError {
    pub message: String,
    pub info: Value,
}

impl From<&str> for CallError {
    fn from(message: &str) -> Self {
        Self {
            message: message.to_owned(),
            info: json!({"name":"Error"}),
        }
    }
}

impl From<goal_tools::Error> for CallError {
    fn from(error: goal_tools::Error) -> Self {
        Self {
            message: error.to_string(),
            info: json!({"name":if error.code.starts_with("GOAL_TOOL_") {"HarnessError"} else {"GoalError"},"code":error.code}),
        }
    }
}

impl From<Value> for CallError {
    fn from(error: Value) -> Self {
        let mut result = Self::from(
            error["error"]["message"]
                .as_str()
                .unwrap_or("Unable to save goal"),
        );
        if let Some(code) = error["error"]["details"]["goalCode"].as_str() {
            result.info = json!({"name":"GoalError","code":code});
        }
        result
    }
}

impl Chat {
    /// Wait for this exact Agent's idle state and its outstanding Goal scheduling decisions.
    pub(crate) async fn wait_for_automation_idle(&self, id: &str) -> io::Result<u64> {
        let notify = self
            .live
            .lock()
            .unwrap()
            .get(id)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "automation session is unavailable")
            })?
            .goal
            .settlement
            .clone();
        loop {
            let changed = notify.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let live = self.live.lock().unwrap();
                let session = live.get(id).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "automation session is unavailable")
                })?;
                if session.activity.is_none()
                    && (session.goal.requested == session.goal.settled
                        || self.closing.load(Ordering::Relaxed))
                {
                    return Ok(session.next_seq);
                }
            }
            changed.await;
        }
    }

    pub(super) fn take_goal_contexts(&self, id: &str, root: &str) -> Vec<Value> {
        self.live
            .lock()
            .unwrap()
            .get_mut(id)
            .and_then(|session| session.goal.contexts.remove(root))
            .unwrap_or_default()
    }

    pub(super) async fn goal_call(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        tool: goal_tools::Tool,
        root: &str,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<goal_tools::Output, CallError> {
        let _disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed) || *cancel.borrow() {
            return Err("Tool call canceled".into());
        }
        if !self.native_plugins.enabled(NativePlugin::Goal)
            || !self.native_plugins.enabled(NativePlugin::GoalTools)
        {
            return Err("Goal tools are unavailable".into());
        }
        let (live_driver, activation) = {
            let live = self.live.lock().unwrap();
            let session = live.get(step.session).ok_or("Goal agent is unavailable")?;
            (
                session.activity.as_ref().is_some_and(|activity| {
                    !activity.maintenance && Arc::ptr_eq(&activity.writer, &driver.writer)
                }),
                session.goal.activation,
            )
        };
        let profile = self.profile.clone();
        let id = step.session.to_owned();
        let (events, runtime_root) = tokio::task::spawn_blocking(move || {
            let store = Store::open(&profile)?;
            let artifact = store
                .artifacts(Some(&id))?
                .pop()
                .ok_or_else(|| io::Error::other("goal transcript is unavailable"))?;
            let events = store.read_owned(&artifact)?.events;
            Ok::<_, io::Error>((
                events,
                artifact.header.origin.as_deref() != Some("subagent"),
            ))
        })
        .await
        .map_err(|_| "Unable to read goal authority")?
        .map_err(|_| "Unable to read goal authority")?;
        if *cancel.borrow() {
            return Err("Tool call canceled".into());
        }
        let state = driver.writer.lock().unwrap().context.goals.clone();
        let settings = driver
            .settings
            .as_ref()
            .ok_or("Agent step settings are unavailable")?;
        let plan = tool
            .plan(
                arguments,
                Some(goal_tools::Execution {
                    live_driver,
                    runtime_root,
                    events: &events,
                }),
                &state,
                activation,
                &settings.goal_tools(),
            )
            .map_err(CallError::from)?;
        if let goal_tools::Plan::Mutation { mutation, wrapup } = plan {
            self.commit_goal_locked(step.session, &driver.writer, mutation)
                .await
                .map_err(CallError::from)?;
            if let Some(content) = wrapup {
                let message = goal_tools::wrapup_notice(
                    &driver.writer.lock().unwrap().context.goals,
                    content,
                );
                self.live
                    .lock()
                    .unwrap()
                    .get_mut(step.session)
                    .expect("goal driver is attached")
                    .goal
                    .contexts
                    .entry(root.to_owned())
                    .or_default()
                    .push(message);
            }
        }
        let activation = self
            .live
            .lock()
            .unwrap()
            .get(step.session)
            .ok_or("Goal agent is unavailable")?
            .goal
            .activation;
        Ok(goal_tools::result(
            &driver.writer.lock().unwrap().context.goals,
            activation,
        ))
    }

    pub(super) fn start_goal_notifications(self: &Arc<Self>) {
        let mut updates = self.goal_signal.subscribe();
        let weak = Arc::downgrade(self);
        let task = tokio::spawn(async move {
            while updates.changed().await.is_ok() {
                let Some(chat) = weak.upgrade() else { break };
                if chat.closing.load(Ordering::Relaxed) {
                    break;
                }
                if chat.deliver_goal_rounds().await.is_err() {
                    let _ = chat.host.send(json!({"type":"host/agent-error","message":"Unable to persist a goal continuation"}));
                }
            }
        });
        *self.goal_notifications.lock().unwrap() = Some(task);
    }

    pub(super) fn wake_goals(&self) {
        self.goal_signal.send_replace(());
    }

    pub async fn mutate_goal(
        self: &Arc<Self>,
        operation: goals::Operation,
        payload: &Value,
    ) -> Value {
        let Some(fields) = payload.as_object() else {
            return bad_request("invalid goal mutation request");
        };
        let allowed: &[&str] = match operation {
            goals::Operation::Create => &["sessionId", "objective", "maxGoalRounds"],
            goals::Operation::Edit => &["sessionId", "ref", "objective", "maxGoalRounds"],
            _ => &["sessionId", "ref"],
        };
        if matches!(operation, goals::Operation::Create | goals::Operation::Edit)
            && fields
                .get("objective")
                .is_some_and(|value| !value.as_str().is_some_and(|value| !value.is_empty()))
        {
            return bad_request("goal objective must be non-empty text");
        }
        let request_fields: serde_json::Map<String, Value> = fields
            .iter()
            .filter(|(key, _)| allowed.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let Ok(request) = serde_json::from_value::<Request>(Value::Object(request_fields)) else {
            return bad_request("invalid goal mutation request");
        };
        if !valid_id(&request.session_id) {
            return bad_request("invalid session ID");
        }
        let id = request.session_id.clone();
        let Some(mutation) = request.mutation(operation) else {
            return bad_request("invalid goal mutation fields");
        };
        let chat = Arc::clone(self);
        self.managed(async move {
            let _disk = chat.disk.lock().await;
            if let Some(refusal) = chat.mutation_refusal(&id) {
                return refusal;
            }
            if chat.closing.load(Ordering::Relaxed) {
                return internal("chat is shutting down");
            }
            if !chat.native_plugins.enabled(NativePlugin::Goal) {
                return internal("goal service is absent from this deployment");
            }
            match chat.goal_runtime_root(&id).await {
                Ok(false) => {
                    return failure(
                        "agent-busy",
                        "session-backed subagents cannot be mutated through the goal API",
                        json!({"sessionId":id}),
                    )
                }
                Err(_) => return internal("could not inspect the goal session"),
                Ok(true) => {}
            }
            let writer = match chat.title_writer_locked(&id).await {
                Ok(Some(writer)) => writer,
                Ok(None) => return session_not_found(&id),
                Err(_) => return internal("could not open the goal session"),
            };
            match chat.commit_goal_locked(&id, &writer, mutation).await {
                Ok(_) if operation == goals::Operation::Clear => ok(json!({"cleared":true})),
                Ok(reference) => ok(json!({"ref":reference})),
                Err(error) => error,
            }
        })
        .await
    }

    async fn goal_runtime_root(&self, id: &str) -> io::Result<bool> {
        let profile = self.profile.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            Ok(Store::open(&profile)?
                .artifacts(Some(&id))?
                .iter()
                .all(|artifact| artifact.header.origin.as_deref() != Some("subagent")))
        })
        .await?
    }

    pub(super) async fn goal_command(
        self: &Arc<Self>,
        id: &str,
        raw: &str,
        images: Value,
    ) -> Value {
        let images = if images.is_null() || images.as_array().is_some_and(Vec::is_empty) {
            Ok(None)
        } else {
            let config = self.settings.snapshot().request_image();
            match tokio::task::spawn_blocking(move || prepare_goal_images(images, config)).await {
                Ok(prepared) => prepared.map(Some),
                Err(_) => return internal("could not prepare the goal attachments"),
            }
        };
        let _disk = self.disk.lock().await;
        if let Some(refusal) = self.mutation_refusal(id) {
            return refusal;
        }
        if self.closing.load(Ordering::Relaxed) {
            return internal("chat is shutting down");
        }
        let preset = match self.command_preset(id).await {
            Ok(preset) => preset,
            Err(error) => return error,
        };
        if !self.native_goal_command(preset.as_deref()) {
            return failure(
                "command-changed",
                "Goal command is unavailable in the selected Agent preset",
                json!({}),
            );
        }
        let writer = match self.title_writer_locked(id).await {
            Ok(Some(writer)) => writer,
            Ok(None) => return session_not_found(id),
            Err(_) => return internal("could not open the goal session"),
        };
        let command = Uuid::new_v4().to_string();
        let mut rows = vec![row(
            "command/run",
            json!({"commandId":command,"name":"goal","args":raw,"source":{"kind":"user"}}),
        )];
        let activation = self.live.lock().unwrap()[id].goal.activation;
        let state = writer.lock().unwrap().context.goals.clone();
        let mut effect = None;
        let input = raw.trim();
        let control = input.to_lowercase();
        let plan = goal_command_plan(input, &control, state.view(activation).as_ref());
        let (plan, images) = match images {
            Err(error) => (GoalCommand::Reply(goal_reply("error", error.1)), None),
            Ok(Some(_)) if matches!(control.as_str(), "" | "edit" | "pause" | "resume" | "clear") => (
                GoalCommand::Reply(goal_reply("error", "Attachments only accompany a goal objective: /goal <objective> or /goal edit <objective>.")),
                None,
            ),
            Ok(prepared) => (plan, prepared),
        };
        let result = match plan {
            GoalCommand::Reply(result) => result,
            GoalCommand::Change(mutation, title) => {
                match state.prepare(mutation, &self.settings.snapshot().goals(), activation, now()) {
                    Ok(change) => {
                        let mut next = state;
                        let data = change.data().clone();
                        if next.apply_event(&json!({"type":"goal/change","data":data})).is_err() {
                            return internal("could not project the goal change");
                        }
                        effect = change.activation_effect();
                        rows.push(row("goal/change", data));
                        next.view(effect.unwrap_or(activation)).map_or_else(
                            || goal_reply("success", title),
                            |view| render_goal(title, &view),
                        )
                    }
                    Err(_) => goal_reply("error", "The goal command is not valid for the current state. Run /goal to view available commands."),
                }
            }
        };
        let changed = rows.len() > 1;
        if let Some(Prepared { content, objects }) = images.filter(|_| changed) {
            let message = json!({"id":Uuid::new_v4().to_string(),"role":"user","content":content,
                "source":{"kind":"user","rpcId":format!("command-goal-{command}")}});
            let submission = CommandSubmission::Goal {
                before: rows.clone(),
                done: command_done(&command, result.clone()),
            };
            let admitted = self
                .admit_owned_prompt_locked(
                    id.to_owned(),
                    Target::NextTurn,
                    message,
                    objects,
                    None,
                    Some(submission),
                    false,
                )
                .await;
            if admitted["ok"] == true {
                self.activate_committed_goal(id, effect);
                return ok(json!({"commandId":command,"result":result}));
            }
            let text = admitted["error"]["message"]
                .as_str()
                .unwrap_or("Unable to submit the goal attachments.");
            rows.truncate(1);
            rows.push(command_done(&command, goal_reply("error", text)));
            return self.finish_command(id, &writer, rows).await;
        }
        rows.push(command_done(&command, result));
        let events = match self.commit_locked(id, &writer, rows).await {
            Ok(events) => events,
            Err(_) => {
                if changed {
                    self.live
                        .lock()
                        .unwrap()
                        .get_mut(id)
                        .expect("goal writer is attached")
                        .goal
                        .disarm();
                }
                return internal("could not durably save the goal command");
            }
        };
        if changed {
            self.activate_committed_goal(id, effect);
        }
        command_receipt(&events)
    }

    async fn commit_goal_locked(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        mutation: goals::Mutation,
    ) -> Result<goals::Ref, Value> {
        let activation = self
            .live
            .lock()
            .unwrap()
            .get(id)
            .ok_or_else(|| session_not_found(id))?
            .goal
            .activation;
        let config = self.settings.snapshot().goals();
        let prepared = writer
            .lock()
            .unwrap()
            .context
            .goals
            .prepare(mutation, &config, activation, now())
            .map_err(goal_error)?;
        prepared
            .check_before_append(&writer.lock().unwrap().context.goals, activation)
            .map_err(goal_error)?;
        let reference = prepared.reference();
        if self
            .commit_locked(
                id,
                writer,
                vec![row("goal/change", prepared.data().clone())],
            )
            .await
            .is_err()
        {
            self.live
                .lock()
                .unwrap()
                .get_mut(id)
                .expect("goal writer is attached")
                .goal
                .disarm();
            return Err(internal("could not durably save the goal mutation"));
        }
        self.activate_committed_goal(id, prepared.activation_effect());
        Ok(reference)
    }

    fn activate_committed_goal(&self, id: &str, effect: Option<goals::Activation>) {
        if let Some(activation) = effect {
            let mut live = self.live.lock().unwrap();
            let goal = &mut live.get_mut(id).expect("goal writer is attached").goal;
            goal.activation = activation;
            if activation == goals::Activation::Disarmed {
                goal.attempt = None;
            }
        }
        self.wake_goals();
    }

    async fn deliver_goal_rounds(self: &Arc<Self>) -> io::Result<()> {
        let sessions: Vec<_> = self.live.lock().unwrap().keys().cloned().collect();
        let mut first_error = None;
        for id in sessions {
            let revision = {
                let live = self.live.lock().unwrap();
                let Some(session) = live.get(&id) else {
                    continue;
                };
                if session.goal.requested == session.goal.settled {
                    continue;
                }
                session.goal.requested
            };
            if let Err(error) = self.deliver_goal_round(&id).await {
                let _disk = self.disk.lock().await;
                if let Some(session) = self.live.lock().unwrap().get_mut(&id) {
                    session.goal.disarm();
                }
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
            if let Some(session) = self.live.lock().unwrap().get_mut(&id) {
                session.goal.settled = revision;
                session.goal.settlement.notify_waiters();
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub(super) async fn finish_goal_activity_locked(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
    ) -> io::Result<()> {
        if self.closing.load(Ordering::Relaxed) {
            if let Some(session) = self.live.lock().unwrap().get_mut(id) {
                session.goal.disarm();
            }
            return Ok(());
        }
        let (cancelled, activation) = {
            let live = self.live.lock().unwrap();
            let session = live.get(id).expect("goal writer is attached");
            (
                session.goal.attempt.as_ref().is_some_and(|attempt| {
                    attempt.cancelled
                        || !attempt.admitted
                            && session
                                .activity
                                .as_ref()
                                .is_some_and(|activity| *activity.cancel.borrow())
                }),
                session.goal.activation,
            )
        };
        if cancelled && activation == goals::Activation::Armed {
            let current = writer.lock().unwrap().context.goals.current().cloned();
            if let Some(current) = current.filter(|goal| goal.phase == goals::Phase::Active) {
                self.commit_goal_locked(
                    id,
                    writer,
                    goals::Mutation::Pause {
                        reference: current.reference(),
                    },
                )
                .await
                .map_err(|_| io::Error::other("could not pause the cancelled goal"))?;
            }
        }
        Ok(())
    }

    pub(super) async fn deliver_goal_round(self: &Arc<Self>, id: &str) -> io::Result<()> {
        let disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed) {
            return Ok(());
        }
        let cancelled = self
            .live
            .lock()
            .unwrap()
            .get_mut(id)
            .and_then(|session| session.goal.cancel_request.take());
        if let Some(reference) = cancelled {
            if let Some(writer) = self.title_writer_locked(id).await? {
                let current = writer.lock().unwrap().context.goals.current().cloned();
                if current.is_some_and(|goal| {
                    goal.reference() == reference && goal.phase == goals::Phase::Active
                }) {
                    self.commit_goal_locked(id, &writer, goals::Mutation::Pause { reference })
                        .await
                        .map_err(|_| {
                            io::Error::other("could not persist the idle goal cancellation")
                        })?;
                    return Ok(());
                }
            }
        }
        if !self.native_plugins.enabled(NativePlugin::Goal)
            || !self.native_plugins.enabled(NativePlugin::GoalDriver)
        {
            for session in self.live.lock().unwrap().values_mut() {
                session.goal.disarm();
            }
            return Ok(());
        }
        let ready = self.live.lock().unwrap().get(id).is_some_and(|session| {
            session.activity.is_none() && session.goal.activation == goals::Activation::Armed
        });
        if !ready {
            return Ok(());
        }
        let Some(writer) = self.title_writer_locked(id).await? else {
            return Ok(());
        };
        let (activation, abandoned) = {
            let mut live = self.live.lock().unwrap();
            let goal = &mut live.get_mut(id).expect("goal writer is attached").goal;
            let abandoned = goal
                .attempt
                .take()
                .is_some_and(|attempt| !attempt.admitted || attempt.cancelled);
            (goal.activation, abandoned)
        };
        let state = writer.lock().unwrap().context.goals.clone();
        let Some(current) = state.current() else {
            return Ok(());
        };
        if current.phase != goals::Phase::Active || activation != goals::Activation::Armed {
            return Ok(());
        }
        if abandoned {
            self.commit_goal_locked(
                &id,
                &writer,
                goals::Mutation::Pause {
                    reference: current.reference(),
                },
            )
            .await
            .map_err(|_| io::Error::other("could not pause a cancelled goal round"))?;
            return Ok(());
        }
        if self.live.lock().unwrap()[id].inbox.has_pending() {
            return Ok(());
        }
        let Some(message) = goal_tools::round_message(&state, activation) else {
            self.commit_goal_locked(
                &id,
                &writer,
                goals::Mutation::Block {
                    reference: current.reference(),
                    reason: goals::BlockReason {
                        code: "round-limit".into(),
                        message: format!(
                            "Goal reached its configured limit of {} rounds.",
                            current.max_goal_rounds
                        ),
                    },
                },
            )
            .await
            .map_err(|_| io::Error::other("could not persist the goal round limit"))?;
            return Ok(());
        };
        self.live
            .lock()
            .unwrap()
            .get_mut(id)
            .expect("goal writer is attached")
            .goal
            .attempt = Some(Attempt {
            message: message.clone(),
            admitted: false,
            cancelled: false,
        });
        drop(disk);
        let result = self
            .admit_prompt(
                id.to_owned(),
                Target::NextTurn,
                message.clone(),
                Prepared::new(Vec::new())
                    .expect("empty attachment batch")
                    .objects,
                None,
                None,
            )
            .await;
        if result["ok"] != true {
            let _disk = self.disk.lock().await;
            if let Some(session) = self.live.lock().unwrap().get_mut(id) {
                if session
                    .goal
                    .attempt
                    .as_ref()
                    .is_some_and(|attempt| attempt.message["id"] == message["id"])
                {
                    session.goal.attempt = None;
                    if result["error"]["code"] != "agent-busy" {
                        session.goal.activation = goals::Activation::Disarmed;
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) async fn goal_followup_allowed_locked(
        &self,
        id: &str,
        message: &Value,
    ) -> io::Result<bool> {
        let candidate = {
            let live = self.live.lock().unwrap();
            live.get(id).and_then(|session| {
                session
                    .goal
                    .attempt
                    .as_ref()
                    .filter(|attempt| {
                        attempt.message == *message
                            && !attempt.admitted
                            && !attempt.cancelled
                            && session.activity.is_none()
                            && !session.inbox.has_pending()
                    })
                    .map(|attempt| (attempt.message.clone(), session.goal.activation))
            })
        };
        let Some((reserved, activation)) = candidate else {
            return Ok(false);
        };
        let Some(writer) = self.title_writer_locked(id).await? else {
            return Ok(false);
        };
        let writer = writer.lock().unwrap();
        Ok(goal_tools::valid_reservation(
            &writer.context.goals,
            activation,
            &reserved,
            std::slice::from_ref(message),
        ))
    }

    /// A restored lifecycle has no reservation; drop only its stale automatic inbox messages.
    pub(super) async fn discard_stale_goal_prompts_locked(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
    ) -> io::Result<()> {
        loop {
            let splice = {
                let live = self.live.lock().unwrap();
                let session = live.get(id).expect("goal writer is attached");
                let pending: Vec<_> = session.inbox.pending().collect();
                pending.iter().find_map(|message| {
                    if message["source"]["kind"] != "goal" {
                        return None;
                    }
                    let valid = session.goal.attempt.as_ref().is_some_and(|attempt| {
                        !attempt.cancelled
                            && !attempt.admitted
                            && attempt.message == **message
                            && !pending.iter().any(|other| {
                                other["id"] != message["id"]
                                    && session
                                        .inbox
                                        .locate(other["id"].as_str().unwrap())
                                        .is_some_and(|(target, _, _)| target == Target::NextTurn)
                            })
                            && goal_tools::valid_reservation(
                                &writer.lock().unwrap().context.goals,
                                session.goal.activation,
                                &attempt.message,
                                std::slice::from_ref(*message),
                            )
                    });
                    if valid {
                        return None;
                    }
                    session.inbox.locate(message["id"].as_str().unwrap()).map(
                        |(target, index, _)| {
                            (
                                session.inbox.replace(target, index, None),
                                message["id"].clone(),
                            )
                        },
                    )
                })
            };
            let Some((splice, message_id)) = splice else {
                break;
            };
            self.commit_locked(id, writer, vec![inbox_row(&splice)])
                .await?;
            let mut live = self.live.lock().unwrap();
            let session = live.get_mut(id).expect("goal writer is attached");
            if session
                .goal
                .attempt
                .as_ref()
                .is_some_and(|attempt| attempt.message["id"] == message_id && !attempt.cancelled)
            {
                session.goal.attempt = None;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_cancel_fences_the_last_committed_goal_revision_until_settlement() {
        let state = goals::State::default();
        let prepared = state
            .prepare(
                goals::Mutation::Create {
                    objective: "Finish the authorized work".into(),
                    max_goal_rounds: Some(4),
                },
                &goals::Config::default(),
                goals::Activation::Disarmed,
                1,
            )
            .unwrap();
        let mut live = LiveGoal::default();
        live.observe(&[json!({"type":"goal/change","data":prepared.data()})]);
        live.activation = prepared.activation_effect().unwrap();
        live.request_cancel();
        assert_eq!(live.activation, goals::Activation::Disarmed);
        assert_eq!(live.cancel_request, Some(prepared.reference()));
        assert_ne!(live.requested, live.settled);
        let revision = live.requested;
        live.request_cancel();
        assert_eq!(live.requested, revision);
        live.disarm();
        assert!(live.cancel_request.is_none());
    }
}
