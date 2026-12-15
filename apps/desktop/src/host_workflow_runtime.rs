//! Own the Workflow worker, its admitted children, and its durable parent lifecycle.

use super::subagent_runtime::{WorkflowMember, WorkflowOwner};
use super::*;
use crate::{
    workflow_contract::{self as contract, Config, EngineConfig, Error, Output, Request},
    workflow_projection::{Outcome, Record, StopReason},
    workflow_structured,
    workflow_worker::{Event, Limits, Worker},
};
use futures_util::FutureExt;

fn failed(message: impl Into<String>) -> Error {
    Error {
        code: "RUN_FAILED",
        message: message.into(),
    }
}

fn cancelled() -> Error {
    Error {
        code: "ABORTED",
        message: "Workflow was cancelled".into(),
    }
}

struct Run {
    id: String,
    parent: String,
    owner: WorkflowOwner,
    record: bool,
    progress: Option<jobs::AgentProgress>,
    live: BTreeMap<u64, String>,
    members: BTreeMap<u64, Member>,
    limit: usize,
}

struct Member {
    child: String,
    schema: Option<Value>,
    disposed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChildArgs {
    prompt: String,
    provider: Option<String>,
    model: Option<String>,
    schema: Option<Value>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum Progress {
    Phase { title: String },
    Log { message: String },
    AgentStart { info: AgentInfo },
    AgentEnd { info: AgentEnd },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentInfo {
    seq: u64,
    child_id: String,
    label: String,
    phase: Option<String>,
}

#[derive(Deserialize)]
struct AgentEnd {
    #[serde(flatten)]
    agent: AgentInfo,
    outcome: Outcome,
}

struct Reply {
    id: String,
    result: Result<Value, String>,
    disposed: Option<u64>,
}

impl Chat {
    pub(super) async fn workflow_tool(
        self: &Arc<Self>,
        step: &Step<'_>,
        driver: &Driver,
        invoked: &Invocation<'_>,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, Error> {
        let snapshot = driver
            .settings
            .as_ref()
            .expect("compiled Workflow settings");
        let config: Config = snapshot.workflow_tool();
        let engine: EngineConfig = snapshot.workflow_engine();
        let request = Request::parse(invoked.arguments, &config)?;
        self.run_workflow(step, driver, invoked, cancel, request, config, engine)
            .await
    }

    pub(super) async fn ralph_tool(
        self: &Arc<Self>,
        step: &Step<'_>,
        driver: &Driver,
        invoked: &Invocation<'_>,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, Error> {
        let snapshot = driver.settings.as_ref().expect("compiled Ralph settings");
        let config = snapshot.ralph();
        let mut engine = snapshot.workflow_engine();
        if snapshot
            .subagents()
            .providers
            .resolve(&config.subagent_provider)
            != Some(crate::subagents::ProviderKind::Spawn)
        {
            return Err(failed(
                "Ralph requires a fresh structured-output spawn provider",
            ));
        }
        let call = crate::ralph::Call::parse(invoked.arguments, &config, engine.max_total_agents)?;
        engine.provider = config.subagent_provider.clone();
        engine.max_total_agents = call.max_rounds;
        engine.max_concurrent_agents = 1;
        let tool = Config {
            tool_name: crate::ralph::NAME.into(),
            max_result_chars: config.max_result_chars,
            enable_run_in_background: false,
        };
        let output = self
            .run_workflow(
                step,
                driver,
                invoked,
                cancel,
                call.request.clone(),
                tool,
                engine,
            )
            .await?;
        call.present(output, &config)
    }

    async fn run_workflow(
        self: &Arc<Self>,
        step: &Step<'_>,
        driver: &Driver,
        invoked: &Invocation<'_>,
        cancel: &watch::Receiver<bool>,
        request: Request,
        config: Config,
        engine: EngineConfig,
    ) -> Result<Output, Error> {
        let snapshot = driver
            .settings
            .as_ref()
            .expect("compiled Workflow settings");
        if *cancel.borrow() {
            return Err(cancelled());
        }
        if request.run_in_background && !self.native_plugins.enabled(NativePlugin::Jobs) {
            return Err(failed("Background Workflow requires the Jobs registry"));
        }
        let owner = self
            .workflow_owner(
                step.session,
                driver.agent_preset.clone(),
                &snapshot.subagents(),
                &engine.provider,
            )
            .map_err(|error| failed(error.message))?;
        let limits = engine.limits();
        let limit = limits.max_total_agents;
        let mut worker = Worker::spawn().map_err(|error| failed(error.to_string()))?;
        let mut cancel = cancel.clone();
        let start = worker
            .start(
                request.script.clone(),
                json!(request.meta),
                request.args.clone().unwrap_or(Value::Null),
                Limits {
                    max_concurrent_agents: limits.max_concurrent_agents,
                    max_total_agents: limits.max_total_agents,
                    max_items_per_call: limits.max_items_per_call,
                    sync_timeout_ms: limits.sync_timeout_ms,
                },
                &mut cancel,
            )
            .await;
        if let Err(error) = start {
            let _ = worker.stop().await;
            return Err(if *cancel.borrow() {
                cancelled()
            } else {
                Error {
                    code: "INVALID_ARGS",
                    message: error.to_string(),
                }
            });
        }
        if *cancel.borrow() {
            let _ = worker.stop().await;
            return Err(cancelled());
        }
        let run = Run {
            id: Uuid::new_v4().to_string(),
            parent: step.session.to_owned(),
            owner,
            record: invoked.call == invoked.root,
            progress: None,
            live: BTreeMap::new(),
            members: BTreeMap::new(),
            limit,
        };
        if !request.run_in_background {
            return run.execute(self, worker, &request, &config, cancel).await;
        }

        self.jobs.configure(self.settings.snapshot().jobs());
        let requested_run = run.id.clone();
        let label = request.meta.name.clone();
        let response_request = request.clone();
        let chat = Arc::clone(self);
        let workers = Arc::new(Mutex::new(Some(worker)));
        let admitted = Arc::clone(&workers);
        let job = self.jobs.start_agent_with_progress(
            step.session,
            "workflow",
            &label,
            snapshot.jobs().max_output_bytes,
            move |cancel, progress| async move {
                let worker = admitted
                    .lock()
                    .unwrap()
                    .take()
                    .expect("admitted Workflow worker");
                let mut run = run;
                run.progress = Some(progress);
                run.execute(&chat, worker, &request, &config, cancel)
                    .await
                    .map(|output| jobs::AgentOutput { text: output.text })
                    .map_err(|error| {
                        io::Error::new(
                            if error.code == "ABORTED" {
                                io::ErrorKind::Interrupted
                            } else {
                                io::ErrorKind::Other
                            },
                            error.message,
                        )
                    })
            },
        );
        match job {
            Ok(job) => Ok(contract::background(
                &job.to_string(),
                &requested_run,
                &response_request,
            )),
            Err(error) => {
                let worker = workers.lock().unwrap().take();
                if let Some(worker) = worker {
                    let _ = worker.stop().await;
                }
                Err(failed(error.to_string()))
            }
        }
    }

    async fn append_workflow_record(&self, session: &str, record: Record) -> io::Result<()> {
        let _disk = self.disk.lock().await;
        let writer = self
            .title_writer_locked(session)
            .await?
            .ok_or_else(|| io::Error::other("Workflow owner is unavailable"))?;
        self.commit_locked(session, &writer, vec![record.row()])
            .await?;
        Ok(())
    }
}

impl Run {
    async fn execute(
        mut self,
        chat: &Arc<Chat>,
        mut worker: Worker,
        request: &Request,
        config: &Config,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<Output, Error> {
        let run_id = self.id.clone();
        self.append(
            chat,
            Record::RunStart {
                run_id: run_id.clone(),
                name: request.meta.name.clone(),
            },
        )
        .await;
        let (stop_members, member_signal) = watch::channel(false);
        let mut pending = JoinSet::new();
        let result = std::panic::AssertUnwindSafe(self.drive(
            chat,
            &mut worker,
            &mut pending,
            &member_signal,
            &mut cancel,
        ))
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(failed("Workflow execution did not settle")));
        stop_members.send_replace(true);
        let stopped = worker.stop().await;
        let live_children = self
            .members
            .values()
            .filter(|member| !member.disposed)
            .map(|member| member.child.clone())
            .collect::<HashSet<_>>();
        let drained = if live_children.is_empty() {
            Ok(())
        } else {
            chat.drain_subagent_sessions(&live_children).await
        };
        while pending.join_next().await.is_some() {}

        for (seq, _) in std::mem::take(&mut self.live) {
            self.append(
                chat,
                Record::AgentEnd {
                    run_id: run_id.clone(),
                    seq,
                    outcome: Outcome::Cancelled,
                },
            )
            .await;
        }
        let result = result.and_then(|value| {
            stopped
                .and(drained)
                .map_err(|error| failed(error.to_string()))?;
            Ok(value)
        });
        let reason = match &result {
            Ok(_) => StopReason::Completed,
            Err(error) if matches!(error.code, "ABORTED" | "CANCELLED") => StopReason::Cancelled,
            Err(_) => StopReason::Error,
        };
        self.append(
            chat,
            Record::RunEnd {
                run_id: run_id.clone(),
                stop_reason: reason,
            },
        )
        .await;
        result
            .map(|(started, value)| contract::foreground(&run_id, started, value, request, config))
    }

    async fn drive(
        &mut self,
        chat: &Arc<Chat>,
        worker: &mut Worker,
        pending: &mut JoinSet<Reply>,
        member_signal: &watch::Receiver<bool>,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(usize, Value), Error> {
        loop {
            let event = tokio::select! {
                biased;
                reply = pending.join_next(), if !pending.is_empty() => {
                    let reply = reply.expect("available Workflow operation")
                        .map_err(|_| failed("Workflow child operation did not settle"))?;
                    if let Some(call) = reply.disposed {
                        self.members.get_mut(&call).expect("disposed Workflow member").disposed = true;
                    }
                    answer(worker, &reply.id, reply.result, cancel).await?;
                    continue;
                }
                event = worker.next(cancel) => {
                    event.map_err(|error| if *cancel.borrow() { cancelled() } else { failed(error.to_string()) })?
                }
            };
            match event {
                Event::Agent { id, args } => {
                    if let Err(error) =
                        self.dispatch(chat, id.clone(), args, pending, member_signal)
                    {
                        answer(worker, &id, Err(error), cancel).await?;
                    }
                }
                Event::Progress { id, events } => {
                    let mut applied = Ok(Value::Null);
                    for event in events {
                        if let Err(error) = self.on_progress(chat, event).await {
                            applied = Err(error);
                            break;
                        }
                    }
                    answer(worker, &id, applied, cancel).await?;
                }
                Event::Finish { value, error } => return self.result(value, error),
            }
        }
    }

    fn dispatch(
        &mut self,
        chat: &Arc<Chat>,
        id: String,
        envelope: Value,
        pending: &mut JoinSet<Reply>,
        signal: &watch::Receiver<bool>,
    ) -> Result<(), String> {
        let request = &envelope["request"];
        let operation = envelope["operation"].as_str().unwrap_or_default();
        if operation == "startChild" {
            let args =
                ChildArgs::deserialize(request).map_err(|_| "Invalid Workflow child request")?;
            if self.members.len() >= self.limit || args.prompt.trim().is_empty() {
                return Err("Workflow child limit or prompt validation failed".into());
            }
            if let Some(schema) = &args.schema {
                workflow_structured::validate_schema(schema).map_err(|error| error.to_string())?;
            }
            let call = self.members.len() as u64 + 1;
            let child = format!("session-{}", Uuid::new_v4());
            self.members.insert(
                call,
                Member {
                    child: child.clone(),
                    schema: args.schema.clone(),
                    disposed: false,
                },
            );
            let chat = Arc::clone(chat);
            let owner = self.owner.clone();
            let run = self.id.clone();
            pending.spawn(async move {
                let result = chat
                    .start_workflow_member(
                        WorkflowMember {
                            owner: &owner,
                            run: &run,
                            schema: args.schema,
                        },
                        child,
                        &format!("Workflow child {call}"),
                        &args.prompt,
                        args.provider,
                        args.model,
                    )
                    .await
                    .map(|child| json!({"callId":call,"childId":child}))
                    .map_err(|error| error.message);
                Reply {
                    id,
                    result,
                    disposed: None,
                }
            });
            return Ok(());
        }
        let call = request["callId"]
            .as_u64()
            .ok_or("Invalid Workflow child handle")?;
        let member = self
            .members
            .get(&call)
            .filter(|member| !member.disposed)
            .ok_or("Workflow child is unavailable")?;
        let child = member.child.clone();
        let chat = Arc::clone(chat);
        match operation {
            "childResult" => {
                let schema = member.schema.clone();
                let signal = signal.clone();
                pending.spawn(async move {
                    let result = chat
                        .workflow_member_result(&child, schema.as_ref(), &signal)
                        .await
                        .map_err(|error| error.message);
                    Reply {
                        id,
                        result,
                        disposed: None,
                    }
                });
            }
            "disposeChild" => {
                pending.spawn(async move {
                    let result = if chat.subagents.resident(&child).is_none() {
                        Ok(Value::Null)
                    } else {
                        chat.drain_subagent_sessions(&HashSet::from([child]))
                            .await
                            .map(|()| Value::Null)
                            .map_err(|error| error.to_string())
                    };
                    let disposed = result.is_ok().then_some(call);
                    Reply {
                        id,
                        result,
                        disposed,
                    }
                });
            }
            _ => return Err("Invalid Workflow worker operation".into()),
        }
        Ok(())
    }

    async fn on_progress(&mut self, chat: &Chat, event: Value) -> Result<(), String> {
        match serde_json::from_value(event).map_err(|_| "Invalid Workflow progress event")? {
            Progress::Phase { title } => {
                if let Some(progress) = &self.progress {
                    progress.update_progress(&title);
                    progress.append(&format!("Phase: {title}\n"));
                }
            }
            Progress::Log { message } => {
                if let Some(progress) = &self.progress {
                    progress.append(&format!("{message}\n"));
                }
            }
            Progress::AgentStart { info } => {
                if self.live.contains_key(&info.seq)
                    || !self
                        .members
                        .values()
                        .any(|member| member.child == info.child_id)
                {
                    return Err("Invalid Workflow member start".into());
                }
                self.live.insert(info.seq, info.child_id.clone());
                if let Some(progress) = &self.progress {
                    progress.append(&format!("Agent {} started: {}\n", info.seq, info.label));
                }
                self.append(
                    chat,
                    Record::AgentStart {
                        run_id: self.id.clone(),
                        seq: info.seq,
                        label: info.label,
                        phase: info.phase,
                        child_id: info.child_id,
                    },
                )
                .await;
            }
            Progress::AgentEnd { info } => {
                if self.live.get(&info.agent.seq) != Some(&info.agent.child_id) {
                    return Err("Invalid Workflow member ending".into());
                }
                self.live.remove(&info.agent.seq);
                if let Some(progress) = &self.progress {
                    progress.append(&format!("Agent {}: {:?}\n", info.agent.seq, info.outcome));
                }
                self.append(
                    chat,
                    Record::AgentEnd {
                        run_id: self.id.clone(),
                        seq: info.agent.seq,
                        outcome: info.outcome,
                    },
                )
                .await;
            }
        }
        Ok(())
    }

    fn result(&self, mut value: Value, worker_error: bool) -> Result<(usize, Value), Error> {
        if worker_error && !value.is_object() {
            return Err(failed(value.as_str().unwrap_or("Workflow worker failed")));
        }
        match value["stopReason"].as_str() {
            Some("completed") => {
                let started = value["agentsStarted"]
                    .as_u64()
                    .and_then(|count| usize::try_from(count).ok())
                    .filter(|count| *count <= self.limit)
                    .ok_or_else(|| failed("Invalid Workflow agent count"))?;
                let result = value
                    .get_mut("value")
                    .ok_or_else(|| failed("Workflow did not return JSON"))?
                    .take();
                Ok((started, result))
            }
            Some("cancelled") => Err(Error {
                code: "CANCELLED",
                message: "Workflow run was cancelled".into(),
            }),
            Some("error") => {
                let code = match value["errorCode"].as_str() {
                    Some("AGENT_CAP") => "AGENT_CAP",
                    Some("AGENT_START") => "AGENT_START",
                    Some("INVALID_ARGS") => "INVALID_ARGS",
                    _ => "RUN_FAILED",
                };
                Err(Error {
                    code,
                    message: format!(
                        "Workflow run failed: {}",
                        value["error"].as_str().unwrap_or("execution failed")
                    ),
                })
            }
            _ => Err(failed("Invalid Workflow completion record")),
        }
    }

    async fn append(&mut self, chat: &Chat, record: Record) {
        if self.record
            && chat
                .append_workflow_record(&self.parent, record)
                .await
                .is_err()
        {
            self.record = false;
            eprintln!(
                "hydra: Workflow lifecycle recording stopped for session {}",
                self.parent
            );
        }
    }
}

async fn answer(
    worker: &mut Worker,
    id: &str,
    result: Result<Value, String>,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), Error> {
    let (value, error) = match result {
        Ok(value) => (value, false),
        Err(error) => (json!(error), true),
    };
    worker
        .reply(id, value, error, cancel)
        .await
        .map_err(|error| {
            if *cancel.borrow() {
                cancelled()
            } else {
                failed(error.to_string())
            }
        })
}
