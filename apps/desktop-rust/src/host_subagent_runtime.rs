//! Child-agent ownership, durable delegation and the public subagent control plane.

use super::super::subagents::{self, Descriptor, Mode, Output, Rpc, Tool as SubagentTool};
use super::*;
use futures_util::FutureExt;
use goal_runtime::CallError;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Address {
    parent_session_id: String,
    child_session_id: String,
    mode: Mode,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delegation {
    description: String,
    prompt: String,
    name: Option<String>,
    run_in_background: Option<bool>,
}

struct NamedDelegation<'a> {
    driver: &'a Driver,
    cancel: &'a watch::Receiver<bool>,
    requested: Option<&'a str>,
}

struct StartedSubagent {
    id: String,
    name: Option<String>,
}

pub(super) struct SharedSubagentTree {
    pub(super) root: String,
    pub(super) sender_name: String,
    cancel: watch::Sender<bool>,
    entries: Vec<(String, u64, Value)>,
    running: HashSet<String>,
}

struct NamedDelivery {
    cancel: watch::Sender<bool>,
    name: String,
    creator: String,
}

struct Delivery<'a> {
    runtime: &'a subagents::Runtime,
    id: String,
    epoch: String,
}
impl Drop for Delivery<'_> {
    fn drop(&mut self) {
        self.runtime.end_delivery(&self.id, &self.epoch);
    }
}

struct Capacity<'a> {
    runtime: &'a subagents::Runtime,
    id: String,
    transferred: bool,
}

#[derive(Clone, Copy)]
struct DelegationHost {
    limits: subagents::Limits,
    provider: subagents::ProviderKind,
}

#[derive(Clone)]
pub(super) struct WorkflowOwner {
    parent: String,
    cwd: String,
    policy: Policy,
    preset: Option<String>,
    preset_pin: Option<agent_presets::Resolved>,
    selection: Option<Selection>,
    spec: subagents::DelegationConfig,
    host: DelegationHost,
    creator: bool,
    creator_cancel: Option<watch::Receiver<bool>>,
}

impl WorkflowOwner {
    /// A Browser child uses its parent's selected model and the owning tool's cancellation.
    pub(super) fn browser_child(mut self, cancel: &watch::Receiver<bool>) -> Self {
        self.creator_cancel = Some(cancel.clone());
        self.spec.options.provider = None;
        self.spec.options.model = None;
        self.spec.max_depth = Some(1);
        self
    }
}

pub(super) struct WorkflowMember<'a> {
    pub owner: &'a WorkflowOwner,
    pub run: &'a str,
    pub schema: Option<Value>,
}
impl Capacity<'_> {
    fn transfer(mut self) {
        self.transferred = true;
    }
}
impl Drop for Capacity<'_> {
    fn drop(&mut self) {
        if !self.transferred {
            self.runtime.release_capacity(&self.id);
        }
    }
}

impl Chat {
    pub(super) fn workflow_owner(
        &self,
        parent: &str,
        preset_pin: Option<agent_presets::Resolved>,
        config: &subagents::Config,
        provider: &str,
    ) -> Result<WorkflowOwner, CallError> {
        let host = self.subagent_host(provider, "NO_PROVIDER")?;
        let mut spec = match host.provider {
            subagents::ProviderKind::Spawn => config.spawn.clone(),
            subagents::ProviderKind::Fork => config.fork.clone(),
        };
        spec.provider = provider.to_owned();
        let selection = self.selected(parent);
        let live = self.live.lock().unwrap();
        let owner = live.get(parent).ok_or_else(|| {
            control_error("UNAUTHORIZED", "the exact workflow owner is no longer live")
        })?;
        Ok(WorkflowOwner {
            parent: parent.to_owned(),
            cwd: owner.cwd.clone(),
            policy: owner.policy,
            preset: owner.agent_preset.clone(),
            preset_pin,
            selection,
            spec,
            host,
            creator: false,
            creator_cancel: None,
        })
    }

    pub(super) async fn start_workflow_member(
        self: &Arc<Self>,
        member: WorkflowMember<'_>,
        id: String,
        label: &str,
        prompt: &str,
        provider: Option<String>,
        model: Option<String>,
    ) -> Result<String, CallError> {
        let owner = member.owner;
        let mut spec = owner.spec.clone();
        if provider.is_some() {
            spec.options.provider = provider;
        }
        if model.is_some() {
            spec.options.model = model;
        }
        self.start_subagent(
            &owner.parent,
            owner.preset_pin.clone(),
            id,
            &spec,
            owner.host,
            Mode::OneShot,
            label,
            prompt,
            None,
            Some(member),
        )
        .await
        .map(|started| started.id)
    }

    /// Run one caller-owned Creator with a fresh workspace and no parent transcript.
    pub(super) async fn run_creator_member(
        self: &Arc<Self>,
        parent: &str,
        child: String,
        cwd: String,
        label: &str,
        prompt: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, CallError> {
        if *cancel.borrow() {
            return Err(control_error("ABORTED", "Creator run was cancelled"));
        }
        let environment = self.composition_environment().map_err(|_| {
            control_error("PROVIDER_UNAVAILABLE", "Creator composition is unavailable")
        })?;
        let config = environment.host_settings().subagents();
        let mut owner = self.workflow_owner(parent, None, &config, &config.providers.spawn)?;
        if owner.policy.sandbox() == Preset::ReadOnly {
            return Err(control_error(
                "READ_ONLY",
                "A read-only Session cannot start a Creator",
            ));
        }
        if owner.host.provider != subagents::ProviderKind::Spawn {
            return Err(control_error(
                "PROVIDER_UNAVAILABLE",
                "Creator requires the spawn provider",
            ));
        }
        let profile = self.profile.clone();
        let pinned = tokio::task::spawn_blocking(move || {
            agent_presets::Catalog::open(&profile, None, false)
                .map(|catalog| catalog.with_environment(environment))?
                .resolve("standard")
        })
        .await
        .map_err(|_| control_error("PROVIDER_UNAVAILABLE", "Creator preset resolution failed"))?
        .map_err(|_| control_error("PROVIDER_UNAVAILABLE", "Creator preset is unavailable"))?;
        if !pinned.builtin {
            return Err(control_error(
                "PROVIDER_UNAVAILABLE",
                "Creator requires the built-in standard preset",
            ));
        }
        owner.cwd = cwd;
        owner.policy = Policy::initial(Preset::WorkspaceWrite);
        owner.preset = Some("standard".into());
        owner.preset_pin = Some(pinned);
        owner.spec.provider = config.providers.spawn;
        owner.spec.options.provider = None;
        owner.spec.options.model = None;
        owner.creator = true;
        owner.creator_cancel = Some(cancel.clone());
        let schema = json!({"type":"object","properties":{"ready":{"type":"boolean"}},
            "required":["ready"],"additionalProperties":false});
        if *cancel.borrow() {
            return Err(control_error("ABORTED", "Creator run was cancelled"));
        }
        let run = child.clone();
        let id = self
            .start_workflow_member(
                WorkflowMember {
                    owner: &owner,
                    run: &run,
                    schema: Some(schema.clone()),
                },
                child,
                label,
                prompt,
                None,
                None,
            )
            .await?;
        let result = self
            .workflow_member_result(&id, Some(&schema), cancel)
            .await;
        self.drain_subagent_sessions(&HashSet::from([id]))
            .await
            .map_err(|_| {
                control_error("PERSISTENCE_UNAVAILABLE", "Creator cleanup did not finish")
            })?;
        if *cancel.borrow() {
            return Err(control_error("ABORTED", "Creator run was cancelled"));
        }
        result
    }

    fn subagent_host(&self, alias: &str, missing_code: &str) -> Result<DelegationHost, CallError> {
        let environment = self.composition_environment().map_err(|_| {
            control_error(
                "CONTINUATION_UNAVAILABLE",
                "native subagent Host composition is unavailable",
            )
        })?;
        let provider = environment
            .host_plan()
            .subagent_providers
            .get(alias)
            .copied()
            .ok_or_else(|| {
                control_error(
                    missing_code,
                    "native subagent provider is not declared by this Host",
                )
            })?;
        Ok(DelegationHost {
            limits: environment.host_settings().subagents().limits,
            provider,
        })
    }
    fn subagent_tree_root(&self, parent: &str, capped: bool) -> Result<String, CallError> {
        if let Some(root) = self.subagents.tree_root(parent) {
            return Ok(root);
        }
        let live = self.live.lock().unwrap();
        let mut current = parent;
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current) {
                return Err(control_error(
                    "BUDGET_ANCESTRY_UNAVAILABLE",
                    "cyclic delegation ancestry",
                ));
            }
            let Some(session) = live.get(current) else {
                return if capped {
                    Err(control_error(
                        "BUDGET_ANCESTRY_UNAVAILABLE",
                        "delegation budget requires the live parent session",
                    ))
                } else {
                    Ok(parent.into())
                };
            };
            let Some(header) = session.header.as_ref() else {
                return Ok(current.into());
            };
            if header.origin.as_deref() != Some("subagent") {
                return Ok(current.into());
            }
            let Some(ancestor) = header.parent_session.as_deref() else {
                return Err(control_error(
                    "BUDGET_ANCESTRY_UNAVAILABLE",
                    "delegation budget requires the live parent session",
                ));
            };
            current = ancestor;
        }
    }
    async fn reserve_subagent_capacity_locked(
        &self,
        root: &str,
        parent: &str,
        id: &str,
        limits: subagents::Limits,
        creating: bool,
    ) -> Result<Capacity<'_>, CallError> {
        if self.deleting.lock().unwrap().contains(root) || self.versions.busy(root) {
            return Err(control_error(
                "DRAINING",
                "delegation root is being changed",
            ));
        }
        self.subagents
            .reserve_capacity(id, root, limits.max_active_per_tree)
            .map_err(|error| control_error(error.code(), error.message()))?;
        let capacity = Capacity {
            runtime: &self.subagents,
            id: id.into(),
            transferred: false,
        };
        if let Some(limit) = limits.max_children_per_tree.filter(|_| creating) {
            let profile = self.profile.clone();
            let root_id = root.to_owned();
            let owner = Arc::clone(&self.owner);
            let used = tokio::task::spawn_blocking(move || -> io::Result<u64> {
                let _owner = owner;
                let store = Store::open(&profile)?;
                let artifact = store
                    .artifacts(Some(&root_id))?
                    .pop()
                    .ok_or_else(|| subagents::invalid("delegation root transcript is missing"))?;
                subagents::admission_count(&store.read_owned(&artifact)?.events)
            })
            .await
            .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?
            .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?;
            if used >= limit {
                return Err(control_error(
                    "SUBAGENT_BUDGET_EXHAUSTED",
                    "delegation tree exhausted its child creation budget",
                ));
            }
            let writer = self.live.lock().unwrap().get(root).and_then(|live| {
                live.activity
                    .as_ref()
                    .map(|activity| Arc::clone(&activity.writer))
            });
            let writer = match writer {
                Some(writer) => writer,
                None => self
                    .title_writer_locked(root)
                    .await
                    .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?
                    .ok_or_else(|| {
                        control_error(
                            "PERSISTENCE_UNAVAILABLE",
                            "delegation root writer is unavailable",
                        )
                    })?,
            };
            self.commit_locked(
                root,
                &writer,
                vec![row("subagent/admission", json!({"parentId":parent}))],
            )
            .await
            .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?;
        }
        Ok(capacity)
    }
    pub(super) fn subagent_notice(
        self: &Arc<Self>,
        id: String,
        incoming: Value,
        target: Target,
        wake: bool,
    ) -> std::pin::Pin<Box<dyn Future<Output = Value> + Send + 'static>> {
        let chat = Arc::clone(self);
        Box::pin(async move {
            let epoch = match chat.subagents.begin_delivery(&id) {
                Ok(epoch) => epoch,
                Err(_) => return internal("subagent activation is no longer available"),
            };
            let delivery = Delivery {
                runtime: &chat.subagents,
                id: id.clone(),
                epoch,
            };
            let reply = if wake {
                chat.subagent_admit(id.clone(), target, incoming, Objects::default())
                    .await
            } else {
                chat.enqueue_subagent_notice(&id, target, incoming).await
            };
            drop(delivery);
            if chat.settle_subagent_tree(&id).await.is_err() {
                return internal("could not settle subagent notification");
            }
            reply
        })
    }
    pub(super) async fn subagent_tool(
        self: &Arc<Self>,
        step: &Step<'_>,
        driver: &Driver,
        tool: SubagentTool,
        root_call: &str,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, CallError> {
        if tool == SubagentTool::Wait {
            return self
                .wait_agent(step, driver, root_call, arguments, cancel)
                .await;
        }
        if *cancel.borrow() {
            return Err(control_error("ABORTED", "subagent call was cancelled"));
        }
        let config = driver
            .settings
            .as_ref()
            .expect("step settings are compiled before tool dispatch")
            .subagents();
        let args: Value = serde_json::from_str(arguments)
            .map_err(|_| control_error("INVALID_REQUEST", "invalid subagent arguments"))?;
        match tool {
            SubagentTool::Wait => unreachable!("the inbox wait uses the raw call arguments"),
            SubagentTool::Spawn | SubagentTool::Fork => {
                if args.get("name").is_some_and(|name| !name.is_string()) {
                    return Err(control_error("INVALID_AGENT_NAME", "name must be a string"));
                }
                let args: Delegation = serde_json::from_value(args).map_err(|_| {
                    control_error("INVALID_REQUEST", "invalid delegation arguments")
                })?;
                if args.description.trim().is_empty() || args.prompt.trim().is_empty() {
                    return Err(control_error(
                        "INVALID_REQUEST",
                        "description and prompt must be nonempty",
                    ));
                }
                let spec = if tool == SubagentTool::Spawn {
                    &config.spawn
                } else {
                    &config.fork
                };
                let host = self.subagent_host(&spec.provider, "NO_PROVIDER")?;
                let named = args.run_in_background.is_none();
                if !named && args.name.is_some() {
                    return Err(control_error(
                        "INVALID_REQUEST",
                        "name cannot be used with run_in_background",
                    ));
                }
                let background = if named {
                    false
                } else if spec.enable_background {
                    args.run_in_background
                        .unwrap_or(spec.background == Mode::Continuable)
                } else {
                    false
                };
                if background && spec.background == Mode::OneShot {
                    if !self.native_plugins.enabled(NativePlugin::Jobs) {
                        return Err(control_error(
                            "PROVIDER_UNAVAILABLE",
                            "background job registry is disabled",
                        ));
                    }
                    self.jobs.configure(self.settings.snapshot().jobs());
                    let chat = Arc::clone(self);
                    let parent = step.session.to_owned();
                    let pin = driver.agent_preset.clone();
                    let spec = spec.clone();
                    let label = args.description.clone();
                    let limit = self.settings.snapshot().jobs().max_output_bytes;
                    let job = self
                        .jobs
                        .start_agent(
                            step.session,
                            "subagent",
                            &label,
                            limit,
                            move |cancel| async move {
                                chat.run_subagent_job(
                                    parent,
                                    pin,
                                    spec,
                                    host,
                                    args.description,
                                    args.prompt,
                                    cancel,
                                )
                                .await
                            },
                        )
                        .map_err(|error| {
                            control_error("PROVIDER_UNAVAILABLE", error.to_string())
                        })?;
                    return Ok(Output {
                        text: format!("started background subagent job {job}"),
                        value: json!({"kind":"background","jobId":job.to_string()}),
                    });
                }
                let mode = if named || background {
                    Mode::Continuable
                } else {
                    Mode::OneShot
                };
                let started = self
                    .start_subagent(
                        step.session,
                        driver.agent_preset.clone(),
                        format!("session-{}", Uuid::new_v4()),
                        spec,
                        host,
                        mode,
                        &args.description,
                        &args.prompt,
                        named.then_some(NamedDelegation {
                            driver,
                            cancel,
                            requested: args.name.as_deref(),
                        }),
                        None,
                    )
                    .await?;
                if let Some(name) = started.name {
                    return Ok(Output {
                        text: format!("started subagent {name}"),
                        value: json!({"kind":"activation","name":name}),
                    });
                }
                let id = started.id;
                if mode == Mode::Continuable {
                    return Ok(Output{text:format!("started continuable subagent {id}; not a background job — wait for the runtime notice, do not call job_output or job_kill"),value:json!({"kind":"continuable","subagentId":id})});
                }
                self.wait_subagent(&id, cancel).await
            }
            SubagentTool::Send => {
                if args.get("agent").is_some() {
                    return self.send_shared_subagent(step, driver, cancel, &args).await;
                }
                let Some(id) = args["subagent_id"].as_str().filter(|id| valid_id(id)) else {
                    return Err(control_error(
                        "INVALID_REQUEST",
                        "send_message requires subagent_id",
                    ));
                };
                let Some(text) = args["message"]
                    .as_str()
                    .filter(|text| !text.trim().is_empty())
                else {
                    return Err(control_error(
                        "INVALID_REQUEST",
                        "send_message requires message",
                    ));
                };
                check_fields(&args, &["subagent_id", "message"])?;
                let address = Address {
                    parent_session_id: step.session.into(),
                    child_session_id: id.into(),
                    mode: Mode::Continuable,
                };
                let child = self
                    .verified_subagent(&address, false)
                    .await
                    .map_err(delivery_error)?;
                let incoming = text_message(
                    text,
                    json!({"kind":"coordinator","form":"relay","senderSessionId":step.session}),
                );
                let message_id = incoming["id"].clone();
                self.deliver_subagent(step.session, child, incoming, Objects::default())
                    .await?;
                Ok(Output {
                    text: format!("message queued as the next turn for subagent {id}"),
                    value: json!({"messageId":message_id}),
                })
            }
            SubagentTool::Interrupt => {
                if args.get("agent").is_some() {
                    return self
                        .interrupt_shared_subagent(step, driver, cancel, &args)
                        .await;
                }
                let Some(id) = args["agent_id"].as_str().filter(|id| valid_id(id)) else {
                    return Err(control_error(
                        "INVALID_REQUEST",
                        "interrupt_agent requires agent_id",
                    ));
                };
                check_fields(&args, &["agent_id"])?;
                self.authorize_subagent_descendant(step.session, id).await?;
                let owner = self.subagents.resident(id).map(|resident| resident.parent);
                if let Some(parent) = owner {
                    self.interrupt_subagent(&parent, id).await?;
                }
                Ok(Output {
                    text: format!("interrupt requested for agent {id}"),
                    value: json!({"accepted":true}),
                })
            }
            SubagentTool::List => {
                check_fields(&args, &["scope"])?;
                if args.get("scope").is_none() {
                    return self.list_shared_subagents(step, driver, cancel).await;
                }
                let scope = args
                    .get("scope")
                    .map_or(Some("children"), Value::as_str)
                    .filter(|scope| matches!(*scope, "children" | "descendants"))
                    .ok_or_else(|| control_error("INVALID_REQUEST", "invalid list_agents scope"))?;
                let entries = self
                    .list_subagent_tools(step.session, scope == "descendants")
                    .await?;
                let text = if entries.is_empty() {
                    "(no subagents)".into()
                } else {
                    entries
                        .iter()
                        .map(|entry| {
                            let at = if scope == "descendants" {
                                format!(
                                    " parent={} depth={}",
                                    entry["parent"].as_str().unwrap(),
                                    entry["depth"]
                                )
                            } else {
                                String::new()
                            };
                            if entry["kind"] == "child" {
                                format!(
                                    "{} [{}]{at} — {}",
                                    entry["id"].as_str().unwrap(),
                                    entry["status"].as_str().unwrap(),
                                    entry["label"].as_str().unwrap()
                                )
                            } else {
                                format!(
                                    "{} [diagnostic: {}]{at}",
                                    entry["id"].as_str().unwrap(),
                                    entry["reason"].as_str().unwrap()
                                )
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                Ok(Output {
                    text,
                    value: json!(entries),
                })
            }
            SubagentTool::Report => {
                check_fields(&args, &["output"])?;
                let Some(text) = args["output"].as_str() else {
                    return Err(control_error("INVALID_REQUEST", "report requires output"));
                };
                let Some(resident) = self
                    .subagents
                    .resident(step.session)
                    .filter(|resident| resident.descriptor.mode == Mode::Continuable)
                else {
                    return Err(control_error(
                        "UNAUTHORIZED",
                        "report is available only to a continuable subagent",
                    ));
                };
                if !self.subagent_parent_available(&resident.parent) {
                    return Err(control_error(
                        "UNAUTHORIZED",
                        "the originating parent agent is no longer live",
                    ));
                }
                let incoming = text_message(
                    text,
                    json!({"kind":"subagent-report","form":"relay","senderSessionId":step.session}),
                );
                let message_id = incoming["id"].clone();
                let target = if config.report_delivery == subagents::Delivery::NextStep {
                    Target::NextStep
                } else {
                    Target::NextTurn
                };
                let reply = if config.report_delivery == subagents::Delivery::Quiet {
                    self.enqueue_subagent_notice(&resident.parent, Target::NextTurn, incoming)
                        .await
                } else {
                    self.subagent_admit(resident.parent, target, incoming, Objects::default())
                        .await
                };
                if reply["ok"] != true {
                    return Err(delivery_error(reply));
                }
                Ok(Output {
                    text: format!(
                        "report accepted by the agent that started you as message {}",
                        message_id.as_str().unwrap()
                    ),
                    value: json!({"messageId":message_id}),
                })
            }
        }
    }

    async fn start_subagent(
        self: &Arc<Self>,
        parent: &str,
        preset_pin: Option<agent_presets::Resolved>,
        id: String,
        spec: &subagents::DelegationConfig,
        host: DelegationHost,
        mode: Mode,
        label: &str,
        prompt: &str,
        naming: Option<NamedDelegation<'_>>,
        workflow: Option<WorkflowMember<'_>>,
    ) -> Result<StartedSubagent, CallError> {
        let disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed)
            || !self.subagents.permits(parent)
            || self.deleting.lock().unwrap().contains(parent)
        {
            return Err(control_error("DRAINING", "subagent owner is draining"));
        }
        let (cwd, policy, preset, parent_creator) = self
            .live
            .lock()
            .unwrap()
            .get(parent)
            .map(|parent| {
                (
                    parent.cwd.clone(),
                    parent.policy,
                    parent.agent_preset.clone(),
                    parent.creator,
                )
            })
            .ok_or_else(|| {
                control_error("UNAUTHORIZED", "the exact parent agent is no longer live")
            })?;
        let creator =
            parent_creator || workflow.as_ref().is_some_and(|member| member.owner.creator);
        let creator_cancel = workflow
            .as_ref()
            .and_then(|member| member.owner.creator_cancel.clone());
        if creator && policy.sandbox() == Preset::ReadOnly {
            return Err(control_error(
                "READ_ONLY",
                "A read-only Session cannot start a Creator",
            ));
        }
        if creator_cancel
            .as_ref()
            .is_some_and(|signal| *signal.borrow())
        {
            return Err(control_error("ABORTED", "Creator run was cancelled"));
        }
        let (cwd, policy, preset) = workflow.as_ref().map_or((cwd, policy, preset), |member| {
            (
                member.owner.cwd.clone(),
                member.owner.policy,
                member.owner.preset.clone(),
            )
        });
        let tree = match &naming {
            Some(naming) => Some(
                self.shared_subagent_tree_locked(parent, naming.driver, naming.cancel)
                    .await?,
            ),
            None => None,
        };
        let reservation = if let (Some(tree), Some(naming)) = (&tree, &naming) {
            let committed = tree
                .entries
                .iter()
                .filter(|(creator, _, _)| creator == parent)
                .filter_map(|(_, _, row)| row["name"].as_str().map(str::to_owned))
                .collect();
            Some(
                self.subagents
                    .reserve_name(parent, &id, &committed, naming.requested)
                    .map_err(|error| control_error(error.code(), error.message()))?,
            )
        } else {
            None
        };
        let root = match &tree {
            Some(tree) => tree.root.clone(),
            None => self.subagent_tree_root(parent, host.limits.capped())?,
        };
        let capacity = self
            .reserve_subagent_capacity_locked(&root, parent, &id, host.limits, true)
            .await?;
        let profile = self.profile.clone();
        let source_parent = parent.to_owned();
        let owner = Arc::clone(&self.owner);
        let fork = host.provider == subagents::ProviderKind::Fork;
        let source = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let artifact = store
                .artifacts(Some(&source_parent))?
                .pop()
                .ok_or_else(|| subagents::invalid("parent transcript is unavailable"))?;
            let transcript = store.read_owned(&artifact)?;
            let depth = artifact
                .header
                .delegation_depth()
                .checked_add(1)
                .filter(|n| *n <= super::super::session_log::MAX_SAFE_INTEGER)
                .ok_or_else(|| subagents::invalid("delegation depth exceeds safe integer"))?;
            let end = if fork {
                transcript
                    .events
                    .iter()
                    .rposition(|event| event["type"] == "turn/end")
                    .map_or(0, |index| index + 1)
            } else {
                0
            };
            Ok((depth, transcript.events[..end].to_vec()))
        })
        .await
        .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?
        .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?;
        let (depth, seed) = source;
        if spec.max_depth.is_some_and(|limit| depth > limit) {
            return Err(control_error(
                "DEPTH_EXCEEDED",
                format!("subagent depth {depth} exceeds configured maximum"),
            ));
        }
        let catalog = self
            .catalog()
            .await
            .map_err(|error| control_error("PROVIDER_UNAVAILABLE", error.to_string()))?;
        let mut selection = match &workflow {
            Some(member) => member.owner.selection.clone(),
            None => self.selected(parent),
        }
        .unwrap_or_else(|| catalog.default.clone());
        if let Some(provider) = &spec.options.provider {
            selection.provider = provider.clone()
        }
        if let Some(model) = &spec.options.model {
            selection.model = model.clone()
        }
        catalog
            .resolve(&selection)
            .map_err(|error| control_error("PROVIDER_UNAVAILABLE", error.to_string()))?;
        let descriptor = Descriptor {
            version: 2,
            mode,
            provider: spec.provider.clone(),
            label: Some(label.into()),
            name: reservation.as_ref().map(|name| name.name().to_owned()),
            agent_provider: if mode == Mode::Continuable {
                spec.options.provider.clone()
            } else {
                None
            },
            agent_model: if mode == Mode::Continuable {
                spec.options.model.clone()
            } else {
                None
            },
            persona: None,
            tool_filter: None,
        };
        let full_name = descriptor
            .name
            .as_ref()
            .zip(tree.as_ref())
            .map(|(name, tree)| {
                if parent == tree.root {
                    name.clone()
                } else {
                    let creator = tree.entries.iter().find(|(_, _, row)| row["id"] == parent);
                    creator
                        .and_then(|(_, _, row)| row["path"].as_str())
                        .map_or_else(|| id.clone(), |path| format!("{path}/{name}"))
                }
            });
        self.subagents
            .establish(&id, parent, descriptor, true, seed.len() as u64)
            .map_err(|error| control_error("DRAINING", error.to_string()))?;
        if let Some((name, tree)) = full_name.as_deref().zip(tree.as_ref()) {
            self.subagents.set_addresses(&id, name, &tree.sender_name);
        }
        let epoch = match self.subagents.begin_delivery(&id) {
            Ok(epoch) => epoch,
            Err(error) => {
                self.subagents.release(&id);
                return Err(control_error("DRAINING", error.to_string()));
            }
        };
        capacity.transfer();
        let delivery = Delivery {
            runtime: &self.subagents,
            id: id.clone(),
            epoch,
        };
        let header = Header::child(
            id.clone(),
            cwd.clone(),
            now(),
            parent.into(),
            preset,
            depth,
            seed.len() as u64,
            Some("subagent".into()),
        );
        let profile = self.profile.clone();
        let workspace_parent = parent.to_owned();
        let owner = Arc::clone(&self.owner);
        let output_schema = workflow.as_ref().and_then(|member| member.schema.clone());
        let workflow_row = workflow.map(|member| {
            let mut data = json!({"runId":member.run});
            if let Some(schema) = member.schema {
                data["outputSchema"] = schema;
            }
            (subagents::WORKFLOW_MEMBER, data, json!({"ignorable":true}))
        });
        let created = tokio::task::spawn_blocking(move || -> io::Result<SessionState> {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let mut rows = vec![
                row(
                    "sandbox/mode",
                    json!({"mode":policy.sandbox(),"source":"delegation"}),
                ),
                row(
                    "approval/policy",
                    json!({"policy":"never","source":"delegation"}),
                ),
            ];
            rows.extend(workflow_row);
            let (_, events) = store.create_seeded(&header, now(), &seed, &rows)?;
            let attach = (|| -> io::Result<()> {
                let mut registry = workspace::Owned::open(&profile)?;
                if registry.session_root(&workspace_parent, &cwd).is_some() {
                    let workspace = registry
                        .orders()
                        .iter()
                        .filter_map(|id| registry.select(id))
                        .find(|item| item.path() == cwd)
                        .ok_or_else(|| subagents::invalid("parent workspace disappeared"))?;
                    registry.attach(&workspace.workspace_id, &header.id, &cwd)?;
                }
                Ok(())
            })();
            if let Err(error) = attach {
                store.delete_session(&profile, &header.id)?;
                return Err(error);
            }
            let mut all = seed;
            all.extend(events);
            SessionState::recover(&header, &all)
        })
        .await;
        let mut state = match created {
            Ok(Ok(state)) => state,
            _ => {
                drop(delivery);
                self.subagents.release(&id);
                return Err(control_error(
                    "PERSISTENCE_UNAVAILABLE",
                    "could not create delegated session",
                ));
            }
        };
        state.seed.preset_composition = preset_pin;
        self.attach(&id, state);
        self.selections
            .lock()
            .unwrap()
            .insert(id.clone(), selection);
        if let Some(live) = self.live.lock().unwrap().get_mut(&id) {
            live.output_cap = spec.options.max_tokens;
            live.workflow_output = output_schema;
            live.creator = creator;
        }
        if creator_cancel
            .as_ref()
            .is_some_and(|signal| *signal.borrow())
        {
            drop(delivery);
            drop(disk);
            self.rollback_subagent(&id).await;
            return Err(control_error("ABORTED", "Creator run was cancelled"));
        }
        let incoming = tree.as_ref().map_or_else(
            || {
                text_message(
                    prompt,
                    json!({"kind":"coordinator","form":"relay","senderSessionId":parent}),
                )
            },
            |tree| shared_message(parent, &tree.sender_name, prompt),
        );
        let reply = self
            .subagent_admit_locked(
                id.clone(),
                Target::NextTurn,
                incoming,
                Objects::default(),
                tree.map(|tree| tree.cancel),
                true,
            )
            .await;
        drop(disk);
        if reply["ok"] != true {
            drop(delivery);
            self.rollback_subagent(&id).await;
            return Err(delivery_error(reply));
        }
        self.subagents.announce(&id);
        drop(delivery);
        if let Err(error) = self.settle_subagent_tree(&id).await {
            if creator {
                self.drain_subagent_sessions(&HashSet::from([id.clone()]))
                    .await
                    .map_err(|_| {
                        control_error("PERSISTENCE_UNAVAILABLE", "Creator cleanup did not finish")
                    })?;
            }
            return Err(control_error("PERSISTENCE_UNAVAILABLE", error.to_string()));
        }
        Ok(StartedSubagent {
            id,
            name: full_name,
        })
    }
    async fn rollback_subagent(&self, id: &str) {
        let _disk = self.disk.lock().await;
        self.subagents.release(id);
        self.live.lock().unwrap().remove(id);
        self.selections.lock().unwrap().remove(id);
        let profile = self.profile.clone();
        let id = id.to_owned();
        let owner = Arc::clone(&self.owner);
        let _ = tokio::task::spawn_blocking(move || -> io::Result<()> {
            let _owner = owner;
            let store = Store::open(&profile)?;
            store.delete_session(&profile, &id)?;
            workspace::Owned::open(&profile)?.remove_session(&id)?;
            Ok(())
        })
        .await;
    }
}

fn check_fields(args: &Value, allowed: &[&str]) -> Result<(), CallError> {
    if args
        .as_object()
        .is_none_or(|fields| fields.keys().any(|key| !allowed.contains(&key.as_str())))
    {
        return Err(control_error(
            "INVALID_REQUEST",
            "invalid subagent argument fields",
        ));
    }
    Ok(())
}

impl Chat {
    async fn wait_subagent_completion(
        self: &Arc<Self>,
        id: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<subagents::Child, CallError> {
        let mut cancel = cancel.clone();
        loop {
            let changed = self.subagents.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.subagents.resident(id).is_none()
                && !self
                    .live
                    .lock()
                    .unwrap()
                    .get(id)
                    .is_some_and(|live| live.activity.is_some())
            {
                break;
            }
            if *cancel.borrow() {
                self.drain_subagent_sessions(&HashSet::from([id.to_owned()]))
                    .await
                    .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?;
                return Err(control_error("ABORTED", "subagent run was cancelled"));
            }
            tokio::select! {_=changed=>{},_=cancel.changed()=>{}}
        }
        let _disk = self.disk.lock().await;
        let profile = self.profile.clone();
        let id = id.to_owned();
        let owner = Arc::clone(&self.owner);
        tokio::task::spawn_blocking(move || {
            let _owner = owner;
            subagents::child(&profile, &id)
        })
        .await
        .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?
        .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?
        .ok_or_else(|| control_error("PERSISTENCE_UNAVAILABLE", "subagent transcript disappeared"))
    }

    pub(super) async fn workflow_member_result(
        self: &Arc<Self>,
        id: &str,
        schema: Option<&Value>,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, CallError> {
        let child = self.wait_subagent_completion(id, cancel).await?;
        let suffix = &child.events[child.header.seed_length() as usize..];
        let reason = subagents::stop_reason(&child.events);
        let mut result = json!({"output":subagents::final_output(suffix),"stopReason":reason});
        if let Some(schema) = schema.filter(|_| reason == "completed") {
            if let Some(value) = super::super::workflow_structured::captured(suffix, schema)
                .map_err(|error| control_error("RUN_FAILED", error.to_string()))?
            {
                result["structured"] = value;
            } else {
                result["stopReason"] = json!("error");
            }
        }
        Ok(result)
    }

    async fn wait_subagent(
        self: &Arc<Self>,
        id: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, CallError> {
        let child = self.wait_subagent_completion(id, cancel).await?;
        let output = subagents::final_output(&child.events[child.header.seed_length() as usize..]);
        let reason = subagents::stop_reason(&child.events);
        let text = output
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if reason != "completed" {
            let ending = match reason.as_str() {
                "aborted" => "subagent run was cancelled",
                "max-tokens" => "subagent run hit its token limit before finishing",
                "refusal" => "subagent declined the task",
                _ => "subagent run failed",
            };
            return Err(control_error(
                if reason == "aborted" {
                    "ABORTED"
                } else {
                    "RUN_FAILED"
                },
                if text.is_empty() {
                    ending.into()
                } else {
                    format!("{ending}\n\n{text}")
                },
            ));
        }
        Ok(Output {
            text,
            value: json!({"kind":"foreground","runId":child.header.id,"output":output}),
        })
    }
    pub(super) async fn subagent_settled(self: &Arc<Self>, id: &str) -> io::Result<()> {
        self.subagents.changed.notify_waiters();
        self.settle_subagent_tree(id).await?;
        self.retry_subagent_settlements().await
    }
    pub(super) async fn settle_subagent_tree(self: &Arc<Self>, first: &str) -> io::Result<()> {
        let mut next = Some(first.to_owned());
        while let Some(id) = next.take() {
            let disk = self.disk.lock().await;
            if self
                .live
                .lock()
                .unwrap()
                .get(&id)
                .is_some_and(|live| live.activity.is_some())
                || self.jobs.has_pending(&id)
            {
                return Ok(());
            }
            let Some(resident) = self.subagents.resident(&id) else {
                return Ok(());
            };
            if resident.admissions != 0
                || resident.settling
                || !resident.announced
                || !self.subagents.children(&id).is_empty()
            {
                return Ok(());
            }
            let profile = self.profile.clone();
            let session = id.clone();
            let owner = Arc::clone(&self.owner);
            let child = tokio::task::spawn_blocking(move || {
                let _owner = owner;
                subagents::child(&profile, &session)
            })
            .await
            .map_err(io::Error::from)??
            .ok_or_else(|| subagents::invalid("settled child transcript is missing"))?;
            let reason = subagents::stop_reason(&child.events);
            let summary = settlement_summary(&id, &reason);
            let mut content = vec![json!({"type":"text","text":summary})];
            if !resident.sent_result_to_parent {
                let output = subagents::final_output(&child.events[resident.boundary as usize..]);
                if output.is_empty() {
                    content.push(json!({"type":"text","text":"It left no closing message."}));
                } else {
                    content.push(json!({"type":"text","text":"Its closing message:"}));
                    content.extend(output);
                }
            }
            let mut incoming = message(
                content,
                json!({"kind":"subagent-settled","form":"notice","summary":summary,"senderSessionId":id}),
            );
            // The immutable outcome address keeps a retry stable across process reconstruction.
            let terminal = child
                .events
                .iter()
                .rev()
                .find(|event| event["type"] == "turn/end")
                .and_then(|event| event["seq"].as_u64())
                .ok_or_else(|| subagents::invalid("settled child has no durable turn ending"))?;
            incoming["id"] = json!(format!("subagent-settlement:{id}:{terminal}"));
            let Some(resident) = self.subagents.claim_settlement(&id, incoming) else {
                return Ok(());
            };
            let settlement = Settlement {
                runtime: &self.subagents,
                id: id.clone(),
                epoch: resident.epoch.clone(),
                acknowledged: false,
            };
            let deliver = resident.descriptor.mode == Mode::Continuable
                && !self.closing.load(Ordering::Relaxed)
                && !self.deleting.lock().unwrap().contains(&resident.parent)
                && self.subagent_parent_available(&resident.parent);
            let incoming = resident
                .pending_notice
                .clone()
                .expect("claimed settlement has one stable notice");
            let delivered = if deliver {
                self.subagent_message_recorded_locked(
                    &resident.parent,
                    incoming["id"].as_str().unwrap(),
                )
                .await?
            } else {
                false
            };
            next = Some(resident.parent.clone());
            drop(disk);
            if deliver && !delivered {
                let target = if self
                    .live
                    .lock()
                    .unwrap()
                    .get(&resident.parent)
                    .is_some_and(|live| live.activity.is_some())
                {
                    Target::NextStep
                } else {
                    Target::NextTurn
                };
                let reply = self
                    .subagent_admit(
                        resident.parent.clone(),
                        target,
                        incoming,
                        Objects::default(),
                    )
                    .await;
                if reply["ok"] != true {
                    return Err(subagents::invalid(
                        "could not durably admit subagent settlement notice",
                    ));
                }
            }
            settlement.acknowledge();
            if let Some(live) = self.live.lock().unwrap().get_mut(&id) {
                live.output_cap = None;
            }
        }
        Ok(())
    }
    async fn subagent_message_recorded_locked(
        &self,
        parent: &str,
        message_id: &str,
    ) -> io::Result<bool> {
        let profile = self.profile.clone();
        let parent = parent.to_owned();
        let message_id = message_id.to_owned();
        let owner = Arc::clone(&self.owner);
        tokio::task::spawn_blocking(move || -> io::Result<bool> {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let artifact = store
                .artifacts(Some(&parent))?
                .pop()
                .ok_or_else(|| subagents::invalid("settlement parent transcript is missing"))?;
            let events = store.read_owned(&artifact)?.events;
            Ok(events.iter().any(|event| {
                event["type"] == "user/message" && event["data"]["id"] == message_id
                    || event["type"] == super::super::inbox::EVENT
                        && event["data"]["inserted"]
                            .as_array()
                            .is_some_and(|messages| {
                                messages.iter().any(|message| message["id"] == message_id)
                            })
            }))
        })
        .await
        .map_err(io::Error::from)?
    }
    pub(super) async fn retry_subagent_settlements(self: &Arc<Self>) -> io::Result<()> {
        for id in self.subagents.pending_settlements() {
            self.settle_subagent_tree(&id).await?;
        }
        Ok(())
    }
    pub(super) async fn drain_subagent_sessions(&self, ids: &HashSet<String>) -> io::Result<()> {
        let mut forest = ids.clone();
        loop {
            let children = forest
                .iter()
                .flat_map(|id| self.subagents.children(id))
                .collect::<Vec<_>>();
            let previous = forest.len();
            forest.extend(children);
            if forest.len() == previous {
                break;
            }
        }
        self.subagents.retire(&forest);
        {
            let mut live = self.live.lock().unwrap();
            for id in &forest {
                if let Some(activity) = live.get_mut(id).and_then(|live| live.activity.as_mut()) {
                    activity.wake_after_cancel = false;
                    activity.cancel.send_replace(true);
                }
            }
        }
        let mut cleanup_failure = None;
        for id in &forest {
            if let Err(error) = self.retire_persistent_shell(id).await {
                cleanup_failure.get_or_insert(error);
            }
            if let Err(error) = self.jobs.retire_owner(id).await {
                cleanup_failure.get_or_insert(error);
            }
        }
        loop {
            let changed = self.subagents.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let running = {
                let live = self.live.lock().unwrap();
                let mut running = false;
                for id in &forest {
                    if let Some(activity) = live.get(id).and_then(|live| live.activity.as_ref()) {
                        activity.cancel.send_replace(true);
                        running = true;
                    }
                    if self
                        .subagents
                        .resident(id)
                        .is_some_and(|resident| resident.admissions != 0)
                    {
                        running = true;
                    }
                }
                running
            };
            if !running {
                break;
            }
            changed.await;
        }
        for id in &forest {
            self.subagents.release(id);
        }
        match cleanup_failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
    async fn list_subagent_tools(
        &self,
        parent: &str,
        descendants: bool,
    ) -> Result<Vec<Value>, CallError> {
        let _disk = self.disk.lock().await;
        let running = self
            .live
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, live)| live.activity.is_some())
            .map(|(id, _)| id.clone())
            .collect::<HashSet<_>>();
        let profile = self.profile.clone();
        let parent = parent.to_owned();
        let owner = Arc::clone(&self.owner);
        let rows = tokio::task::spawn_blocking(move || -> io::Result<Vec<(String, u64, Value)>> {
            let _owner = owner;
            let mut result = Vec::new();
            collect_descendants(
                &profile,
                &parent,
                Some(""),
                1,
                descendants,
                &running,
                &mut HashSet::new(),
                &mut result,
            )?;
            Ok(result)
        })
        .await
        .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?
        .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?;
        Ok(rows
            .into_iter()
            .filter_map(|(parent, depth, mut row)| {
                if row["kind"] == "child" && row["mode"] != "continuable" {
                    return None;
                }
                if row["kind"]=="child"{
                    let id=row["id"].as_str().unwrap();
                    row=json!({"kind":"child","id":id,"label":row["label"],"status":if row["activity"]=="running"{"running"}else if self.subagents.resident(id).is_some(){"idle"}else{"ready"}});
                }
                if descendants{row["parent"]=json!(parent);row["depth"]=json!(depth);}
                Some(row)
            })
            .collect())
    }

    /// Snapshot one public tree while the caller's exact activity owns the tool invocation.
    pub(super) async fn shared_subagent_tree_locked(
        &self,
        sender: &str,
        driver: &Driver,
        cancel: &watch::Receiver<bool>,
    ) -> Result<SharedSubagentTree, CallError> {
        let resident_root = self.subagents.tree_root(sender);
        let (root, owner_cancel, running) = {
            let live = self.live.lock().unwrap();
            let source = live.get(sender).ok_or_else(unavailable_caller)?;
            let activity = source
                .activity
                .as_ref()
                .filter(|activity| {
                    !activity.maintenance && Arc::ptr_eq(&activity.writer, &driver.writer)
                })
                .ok_or_else(unavailable_caller)?;
            let root = match resident_root {
                Some(root) => root,
                None if source
                    .header
                    .as_ref()
                    .is_some_and(|header| header.origin.as_deref() == Some("subagent")) =>
                {
                    return Err(unavailable_caller());
                }
                None => sender.to_owned(),
            };
            if !live.contains_key(&root) {
                return Err(unavailable_caller());
            }
            let running = live
                .iter()
                .filter(|(_, node)| {
                    node.activity
                        .as_ref()
                        .is_some_and(|activity| !activity.maintenance)
                })
                .map(|(id, _)| id.clone())
                .collect::<HashSet<_>>();
            (root, activity.cancel.clone(), running)
        };
        self.check_shared_participants(&root, sender, sender, cancel)?;
        let profile = self.profile.clone();
        let root_id = root.clone();
        let owner = Arc::clone(&self.owner);
        let (entries, running) = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            let mut entries = Vec::new();
            collect_descendants(
                &profile,
                &root_id,
                Some(""),
                1,
                true,
                &running,
                &mut HashSet::new(),
                &mut entries,
            )?;
            Ok::<_, io::Error>((entries, running))
        })
        .await
        .map_err(subagent_persistence_error)?
        .map_err(subagent_persistence_error)?;
        self.check_shared_participants(&root, sender, sender, cancel)?;
        let sender_name = if sender == root {
            subagents::ROOT_AGENT_NAME.to_owned()
        } else {
            let (_, _, row) = entries
                .iter()
                .find(|(_, _, row)| row["kind"] == "child" && row["id"] == sender)
                .ok_or_else(unavailable_caller)?;
            subagents::agent_address(row["path"].as_str(), sender)
        };
        Ok(SharedSubagentTree {
            root,
            sender_name,
            cancel: owner_cancel,
            entries,
            running,
        })
    }

    pub(super) fn check_shared_participants(
        &self,
        root: &str,
        sender: &str,
        target: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), CallError> {
        if *cancel.borrow() {
            return Err(control_error("ABORTED", "subagent call was cancelled"));
        }
        let deleting = self.deleting.lock().unwrap();
        if self.closing.load(Ordering::Relaxed)
            || [root, sender, target].iter().any(|id| {
                deleting.contains(*id) || self.versions.busy(id) || !self.subagents.permits(id)
            })
        {
            return Err(control_error("DRAINING", "subagent tree is being changed"));
        }
        Ok(())
    }

    async fn list_shared_subagents(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, CallError> {
        let _disk = self.disk.lock().await;
        let tree = self
            .shared_subagent_tree_locked(step.session, driver, cancel)
            .await?;
        let count = self.subagents.active_in_tree(&tree.root);
        let limit = self
            .composition_environment()
            .map_err(subagent_persistence_error)?
            .host_settings()
            .subagents()
            .limits
            .max_active_per_tree
            .ok_or_else(|| {
                control_error(
                    "CONTINUATION_UNAVAILABLE",
                    "the tree capacity is not configured",
                )
            })?;
        let root_status = if tree.running.contains(&tree.root) {
            "running"
        } else {
            "inactive"
        };
        let mut agents = vec![
            json!({"name":subagents::ROOT_AGENT_NAME,"status":root_status,"description":"root agent"}),
        ];
        for (_, _, row) in tree.entries {
            let name = row["path"]
                .as_str()
                .unwrap_or_else(|| row["id"].as_str().expect("catalog id"));
            if row["kind"] == "diagnostic" {
                agents.push(json!({"name":name,"status":row["reason"]}));
            } else if row["mode"] == "continuable" {
                agents
                    .push(json!({"name":name,"status":row["activity"],"description":row["label"]}));
            }
        }
        let mut lines = vec![format!("Subagent capacity: running={count}, limit={limit}")];
        for entry in &agents {
            let name = entry["name"].as_str().expect("roster name");
            let status = entry["status"].as_str().expect("roster status");
            let description = entry["description"]
                .as_str()
                .map_or_else(String::new, |description| format!(" — {description}"));
            lines.push(format!("{name} [{status}]{description}"));
        }
        Ok(Output {
            text: lines.join("\n"),
            value: json!({"running":count,"limit":limit,"agents":agents}),
        })
    }

    async fn send_shared_subagent(
        self: &Arc<Self>,
        step: &Step<'_>,
        driver: &Driver,
        cancel: &watch::Receiver<bool>,
        args: &Value,
    ) -> Result<Output, CallError> {
        check_fields(args, &["agent", "message"])?;
        let name = shared_agent_argument(args)?;
        let text = args["message"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| control_error("INVALID_REQUEST", "send_message requires message"))?;
        let disk = self.disk.lock().await;
        let tree = self
            .shared_subagent_tree_locked(step.session, driver, cancel)
            .await?;
        let id = tree.resolve(name)?;
        if id == step.session {
            return Err(control_error(
                "UNAUTHORIZED",
                "send_message requires another agent in the subagent tree",
            ));
        }
        let incoming = shared_message(step.session, &tree.sender_name, text);
        let message_id = incoming["id"].clone();
        let child = if id == tree.root {
            None
        } else {
            let profile = self.profile.clone();
            let target = id.to_owned();
            let owner = Arc::clone(&self.owner);
            let child = tokio::task::spawn_blocking(move || {
                let _owner = owner;
                subagents::child(&profile, &target)
            })
            .await
            .map_err(subagent_persistence_error)?
            .map_err(subagent_persistence_error)?;
            Some(child.ok_or_else(|| unknown_agent(name))?)
        };
        self.check_shared_participants(&tree.root, step.session, id, cancel)?;
        if let Some(child) = child {
            let creator_id = child
                .header
                .parent_session
                .as_deref()
                .ok_or_else(unavailable_caller)?;
            let delivery = NamedDelivery {
                cancel: tree.cancel.clone(),
                name: tree.member_name(id),
                creator: tree.member_name(creator_id),
            };
            self.deliver_subagent_locked(
                &tree.root,
                child,
                Target::NextStep,
                incoming,
                Objects::default(),
                Some(delivery),
            )
            .await?;
        } else {
            let reply = self
                .subagent_admit_locked(
                    id.to_owned(),
                    Target::NextStep,
                    incoming,
                    Objects::default(),
                    Some(tree.cancel.clone()),
                    false,
                )
                .await;
            check_delivery_reply(reply)?;
        }
        self.subagents.record_parent_message(step.session, id);
        drop(disk);
        // Acceptance is durable. A later settlement error cannot undo the message.
        if let Err(error) = self.settle_subagent_tree(id).await {
            eprintln!("hydra: subagent settlement after delivery: {error}");
        }
        Ok(Output {
            text: format!("message delivered to agent {name}"),
            value: json!({"messageId":message_id}),
        })
    }

    async fn interrupt_shared_subagent(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        cancel: &watch::Receiver<bool>,
        args: &Value,
    ) -> Result<Output, CallError> {
        check_fields(args, &["agent"])?;
        let name = shared_agent_argument(args)?;
        let _disk = self.disk.lock().await;
        let tree = self
            .shared_subagent_tree_locked(step.session, driver, cancel)
            .await?;
        let id = tree.resolve(name)?;
        let mut current = id;
        let mut authorized = false;
        while let Some((parent, _, _)) = tree
            .entries
            .iter()
            .find(|(_, _, row)| row["kind"] == "child" && row["id"] == current)
        {
            if parent == step.session {
                authorized = true;
                break;
            }
            current = parent;
        }
        if !authorized {
            return Err(control_error(
                "UNAUTHORIZED",
                "agent is not an owned descendant",
            ));
        }
        self.check_shared_participants(&tree.root, step.session, id, cancel)?;
        if let Some(active) = self
            .live
            .lock()
            .unwrap()
            .get(id)
            .and_then(|node| node.activity.as_ref())
        {
            active.cancel.send_replace(true);
        }
        Ok(Output {
            text: format!("interrupt requested for agent {name}"),
            value: json!({"accepted":true}),
        })
    }
}

impl SharedSubagentTree {
    pub(super) fn member_name(&self, id: &str) -> String {
        if id == self.root {
            return subagents::ROOT_AGENT_NAME.to_owned();
        }
        let row = self.entries.iter().find(|(_, _, row)| row["id"] == id);
        subagents::agent_address(row.and_then(|(_, _, row)| row["path"].as_str()), id)
    }

    pub(super) fn resolve(&self, name: &str) -> Result<&str, CallError> {
        if name == subagents::ROOT_AGENT_NAME || name == self.root {
            return Ok(&self.root);
        }
        let mut children = self.entries.iter();
        let exact = children
            .clone()
            .find(|(_, _, row)| row["path"] == name)
            .or_else(|| children.find(|(_, _, row)| row["id"] == name));
        exact
            .and_then(|(_, _, row)| row["id"].as_str())
            .ok_or_else(|| unknown_agent(name))
    }

    pub(super) fn can_own_task(&self, id: &str) -> bool {
        id == self.root
            || self.entries.iter().any(|(_, _, row)| {
                row["kind"] == "child" && row["id"] == id && row["mode"] == "continuable"
            })
    }
}

fn shared_agent_argument(args: &Value) -> Result<&str, CallError> {
    args["agent"]
        .as_str()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| control_error("INVALID_REQUEST", "agent must be a name from list_agents"))
}

fn unavailable_caller() -> CallError {
    control_error(
        "UNAUTHORIZED",
        "subagent tree access requires an exact live caller with a live root",
    )
}

fn unknown_agent(name: &str) -> CallError {
    control_error(
        "AGENT_NOT_FOUND",
        format!("agent {name:?} is not in this subagent tree"),
    )
}

fn subagent_persistence_error(error: impl std::fmt::Display) -> CallError {
    control_error("PERSISTENCE_UNAVAILABLE", error.to_string())
}

fn shared_message(sender: &str, name: &str, text: &str) -> Value {
    message(
        [
            json!({"type":"text","text":format!("Agent {name} sent a message: ")}),
            json!({"type":"text","text":text}),
        ],
        json!({"kind":"agent-message","form":"relay","senderSessionId":sender}),
    )
}

fn check_delivery_reply(reply: Value) -> Result<(), CallError> {
    if reply["ok"] == true {
        Ok(())
    } else if reply["error"]["code"] == "cancelled" {
        Err(control_error("ABORTED", "subagent call was cancelled"))
    } else {
        Err(delivery_error(reply))
    }
}

fn settlement_summary(id: &str, reason: &str) -> String {
    let subject = format!("Background subagent {id}");
    match reason {
        "completed" => {
            format!("{subject} finished and will do no further work unless you send it more.")
        }
        "aborted" => format!("{subject} was stopped before it finished."),
        "max-tokens" => format!("{subject} ran out of room before it finished."),
        "refusal" => format!("{subject} declined the task."),
        "error" => format!("{subject} failed before it finished."),
        _ => format!("{subject} ended abnormally ({reason}) before it finished."),
    }
}
fn control_error(code: &str, message: impl Into<String>) -> CallError {
    CallError {
        message: message.into(),
        info: json!({"name":"SubagentError","code":code}),
    }
}
fn delivery_error(reply: Value) -> CallError {
    control_error(
        "CONTINUATION_UNAVAILABLE",
        reply["error"]["message"]
            .as_str()
            .unwrap_or("subagent delivery failed"),
    )
}
fn message(content: impl serde::Serialize, source: Value) -> Value {
    json!({"id":Uuid::new_v4().to_string(),"role":"user","content":content,"source":source})
}
fn text_message(text: &str, source: Value) -> Value {
    message(vec![json!({"type":"text","text":text})], source)
}
fn address_error(address: &Address, code: &str, message: &str) -> Value {
    failure(
        code,
        message,
        json!({"parentSessionId":address.parent_session_id,"childSessionId":address.child_session_id}),
    )
}

impl Chat {
    pub(super) fn subagent_initial_rows(&self, id: &str) -> Vec<(&'static str, Value)> {
        self.subagents
            .resident(id)
            .filter(|resident| resident.initial)
            .map(|resident| vec![("subagent/descriptor", resident.descriptor.row())])
            .unwrap_or_default()
    }
    pub(super) fn subagent_instruction(&self, id: &str, report: bool) -> Option<&'static str> {
        self.subagents.descriptor(id).map(|descriptor|match descriptor.mode {
            Mode::OneShot=>"Your permissions are fixed by the agent that delegated this task. Do not request broader access. If the assigned work exceeds these permissions, explain the limitation in your final answer.",
            Mode::Continuable if report=>"Your permissions are fixed by the agent that delegated this task. Do not request broader access. Use report to send findings to that agent while working; your final answer is delivered when you finish. If the assigned work exceeds these permissions, report the limitation.",
            Mode::Continuable=>"Your permissions are fixed by the agent that delegated this task. Do not request broader access. Your final answer is delivered to the agent that delegated this task when you finish. If the assigned work exceeds these permissions, explain the limitation in your final answer.",
        })
    }

    pub(super) fn subagent_identity(&self, id: &str, team: bool) -> Option<String> {
        let identity = match self.subagents.resident(id) {
            Some(resident) => {
                let (name, parent) = resident.addresses?;
                let result_guidance = if team {
                    ""
                } else {
                    " When you finish, use send_message to send a self-contained result to your creator."
                };
                format!("You are a subagent delegated by {parent:?}. Your name is {name:?}. The root agent of your collaboration tree is \"lead\".{result_guidance}")
            }
            None => format!(
                "You are the root agent. Your name is {:?}.",
                subagents::ROOT_AGENT_NAME
            ),
        };
        Some(format!("{identity}\n\nUse list_agents to discover collaborators. To message another agent in your tree, use send_message with its name in the agent field."))
    }
    fn subagent_admit(
        self: &Arc<Self>,
        id: String,
        target: Target,
        message: Value,
        objects: Objects,
    ) -> std::pin::Pin<Box<dyn Future<Output = Value> + Send + 'static>> {
        let chat = Arc::clone(self);
        Box::pin(async move {
            let child = chat.subagents.descriptor(&id).is_some();
            chat.admit_owned_prompt(id, target, message, objects, None, None, child)
                .await
        })
    }

    fn subagent_admit_locked(
        self: &Arc<Self>,
        id: String,
        target: Target,
        message: Value,
        objects: Objects,
        cancel: Option<watch::Sender<bool>>,
        child: bool,
    ) -> std::pin::Pin<Box<dyn Future<Output = Value> + Send + '_>> {
        Box::pin(self.admit_owned_prompt_locked(id, target, message, objects, cancel, None, child))
    }

    pub async fn subagent_rpc(
        self: &Arc<Self>,
        operation: Rpc,
        payload: &Value,
        rpc_id: &str,
    ) -> Value {
        if !self.native_plugins.enabled(NativePlugin::Subagents) {
            return failure(
                "method-not-found",
                "Native subagents plugin is disabled",
                json!({}),
            );
        }
        if matches!(operation, Rpc::List) {
            let Some(parent) = payload["parentSessionId"]
                .as_str()
                .filter(|id| valid_id(id))
            else {
                return bad_request("subagent.list requires a parentSessionId");
            };
            if payload
                .as_object()
                .is_none_or(|fields| fields.keys().any(|key| key != "parentSessionId"))
            {
                return bad_request("invalid subagent.list fields");
            }
            let disk = self.disk.lock().await;
            let running = self
                .live
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, live)| live.activity.is_some())
                .map(|(id, _)| id.clone())
                .collect();
            let profile = self.profile.clone();
            let parent = parent.to_owned();
            let owner = Arc::clone(&self.owner);
            let entries = tokio::task::spawn_blocking(move || {
                let _owner = owner;
                subagents::catalog(&profile, &parent, &running)
            })
            .await;
            drop(disk);
            return match entries {
                Ok(Ok(entries)) => ok(
                    json!({"entries":entries,"parentAvailable":self.subagent_parent_available(payload["parentSessionId"].as_str().unwrap())}),
                ),
                _ => internal("subagent catalog read failed"),
            };
        }
        let mut base = payload.clone();
        let Some(fields) = base.as_object_mut() else {
            return bad_request("invalid subagent request");
        };
        for key in ["beforeSeq", "maxMessages", "content", "clientTimeZone"] {
            fields.remove(key);
        }
        let Ok(address) = serde_json::from_value::<Address>(base) else {
            return bad_request("invalid subagent address");
        };
        if !valid_id(&address.parent_session_id) || !valid_id(&address.child_session_id) {
            return bad_request("invalid subagent session ID");
        }
        if matches!(operation, Rpc::Interrupt) {
            if address.mode != Mode::Continuable {
                return bad_request("subagent.interrupt requires continuable mode");
            }
            return match self
                .interrupt_subagent(&address.parent_session_id, &address.child_session_id)
                .await
            {
                Ok(()) => ok(json!({"accepted":true})),
                Err(error) => failure(
                    "subagent-unauthorized",
                    &error.message,
                    json!({"childSessionId":address.child_session_id}),
                ),
            };
        }
        let history = matches!(operation, Rpc::History);
        let child = match self.verified_subagent(&address, history).await {
            Ok(child) => child,
            Err(error) => return error,
        };
        if history {
            let mut request = payload.clone();
            request["sessionId"] = json!(address.child_session_id);
            let Some(request) = super::super::sessions::HistoryRequest::parse(&request) else {
                return bad_request("invalid subagent history page");
            };
            let _disk = self.disk.lock().await;
            let profile = self.profile.clone();
            let owner = Arc::clone(&self.owner);
            let preparation = self.attachment_config();
            let action_cards = self.action_cards_available();
            return match tokio::task::spawn_blocking(move || {
                let _owner = owner;
                super::super::sessions::history(&profile, &request, true, preparation, action_cards)
            })
            .await
            {
                Ok(Ok(Some(history))) => ok(history),
                Ok(Ok(None)) => address_error(
                    &address,
                    "subagent-not-found",
                    "subagent disappeared during history read",
                ),
                _ => internal("subagent history read failed"),
            };
        }
        if address.mode != Mode::Continuable {
            return bad_request("subagent.prompt requires continuable mode");
        }
        if !self.subagent_parent_available(&address.parent_session_id) {
            return failure(
                "subagent-parent-unavailable",
                "parent session is not live",
                json!({"parentSessionId":address.parent_session_id}),
            );
        }
        let Ok(parts) = serde_json::from_value::<Vec<PromptPart>>(payload["content"].clone())
        else {
            return bad_request("invalid subagent prompt content");
        };
        if parts.is_empty()
            || parts
                .iter()
                .all(|part| matches!(part,PromptPart::Text{text} if text.trim().is_empty()))
        {
            return bad_request("subagent prompt content is empty");
        }
        if parts
            .iter()
            .filter_map(|part| match part {
                PromptPart::Text { text } => Some(text.len()),
                _ => None,
            })
            .sum::<usize>()
            > attachments::MAX_TEXT_BODY
        {
            return bad_request("subagent prompt text is too large");
        }
        let zone = if let Some(value) = payload.get("clientTimeZone") {
            let Some(zone) = value
                .as_str()
                .and_then(|zone| crate::time_context::canonical_browser_zone(zone).ok())
            else {
                return failure(
                    "invalid-time-zone",
                    "clientTimeZone must be UTC or a valid IANA Area/Location name",
                    json!({"value":value}),
                );
            };
            Some(zone)
        } else {
            None
        };
        let config = parts
            .iter()
            .any(|part| matches!(part, PromptPart::Image { .. }))
            .then(|| self.settings.snapshot().request_image());
        let prepared = match tokio::task::spawn_blocking(move || match config {
            Some(config) => Prepared::with_config(parts, config),
            None => Prepared::new(parts),
        })
        .await
        {
            Ok(Ok(prepared)) => prepared,
            Ok(Err(error)) => return media_error(error),
            Err(_) => return internal("could not prepare subagent prompt"),
        };
        let mut source = json!({"kind":"user","rpcId":rpc_id});
        if let Some(zone) = zone {
            source["clientTimeZone"] = json!(zone);
        }
        let mut incoming = message(prepared.content, source);
        if let Some(saved) = child
            .events
            .iter()
            .flat_map(|event| {
                if event["type"] == "user/message" {
                    vec![&event["data"]]
                } else {
                    event["data"]["inserted"]
                        .as_array()
                        .map(|items| items.iter().collect::<Vec<_>>())
                        .unwrap_or_default()
                }
            })
            .find(|entry| entry["source"]["kind"] == "user" && entry["source"]["rpcId"] == rpc_id)
        {
            incoming["id"] = saved["id"].clone();
        }
        let message_id = incoming["id"].clone();
        let chat = Arc::clone(self);
        self.managed(async move {
            match chat
                .deliver_subagent(
                    &address.parent_session_id,
                    child,
                    incoming,
                    prepared.objects,
                )
                .await
            {
                Ok(()) => ok(json!({"messageId":message_id})),
                Err(error)
                    if matches!(
                        error.info["code"].as_str(),
                        Some(
                            "SUBAGENT_CAPACITY"
                                | "SUBAGENT_BUDGET_EXHAUSTED"
                                | "BUDGET_ANCESTRY_UNAVAILABLE"
                        )
                    ) =>
                {
                    failure("internal",&error.message,json!({"childSessionId":address.child_session_id,"subagentCode":error.info["code"]}))
                }
                Err(error) => failure(
                    match error.info["code"].as_str() {
                        Some("NOT_RESUMABLE") => "subagent-not-resumable",
                        Some("UNAUTHORIZED") => "subagent-unauthorized",
                        _ => "subagent-delivery-unavailable",
                    },
                    &error.message,
                    json!({"childSessionId":address.child_session_id}),
                ),
            }
        })
        .await
    }

    async fn verified_subagent(
        &self,
        address: &Address,
        history: bool,
    ) -> Result<subagents::Child, Value> {
        let _disk = self.disk.lock().await;
        let profile = self.profile.clone();
        let parent = address.parent_session_id.clone();
        let id = address.child_session_id.clone();
        let mode = address.mode;
        let owner = Arc::clone(&self.owner);
        let checked =
            tokio::task::spawn_blocking(move || -> io::Result<Option<subagents::Child>> {
                let _owner = owner;
                let entries = subagents::catalog(&profile, &parent, &HashSet::new())?;
                let Some(entry) = entries.iter().find(|entry| entry["id"] == id) else {
                    if history && mode == Mode::OneShot {
                        return workflow_history_member(&profile, &parent, &id);
                    }
                    return Ok(None);
                };
                if entry["kind"] == "diagnostic" {
                    return Err(subagents::invalid(
                        entry["reason"].as_str().unwrap_or("corrupt"),
                    ));
                }
                if entry["mode"] != serde_json::to_value(mode).unwrap() {
                    return Ok(None);
                }
                subagents::child(&profile, &id)
            })
            .await;
        match checked {
            Ok(Ok(Some(child)))
                if child.header.parent_session.as_deref()
                    == Some(address.parent_session_id.as_str()) =>
            {
                Ok(child)
            }
            Ok(Ok(_)) => Err(address_error(
                address,
                "subagent-not-found",
                "child does not belong to this parent in the requested mode",
            )),
            Ok(Err(error))
                if matches!(
                    error.to_string().as_str(),
                    "corrupt" | "unavailable" | "unsupported"
                ) =>
            {
                Err(failure(
                    "subagent-catalog-diagnostic",
                    "subagent catalog cannot serve this child",
                    json!({"parentSessionId":address.parent_session_id,"childSessionId":address.child_session_id,"reason":error.to_string()}),
                ))
            }
            _ => Err(internal("subagent catalog read failed")),
        }
    }

    async fn deliver_subagent(
        self: &Arc<Self>,
        parent: &str,
        child: subagents::Child,
        incoming: Value,
        objects: Objects,
    ) -> Result<(), CallError> {
        let id = child.header.id.clone();
        self.settle_subagent_tree(&id)
            .await
            .map_err(|error| control_error("PERSISTENCE_UNAVAILABLE", error.to_string()))?;
        let disk = self.disk.lock().await;
        if child.header.parent_session.as_deref() != Some(parent) {
            return Err(control_error(
                "UNAUTHORIZED",
                "subagent does not belong to this parent",
            ));
        }
        if child.descriptor.mode != Mode::Continuable {
            return Err(control_error(
                "NOT_RESUMABLE",
                "subagent is not continuable",
            ));
        }
        if !self.subagent_parent_available(parent) {
            return Err(control_error(
                "UNAUTHORIZED",
                "the exact parent agent is no longer live",
            ));
        }
        let root =
            self.subagent_tree_root(parent, self.settings.snapshot().subagents().limits.capped())?;
        self.deliver_subagent_locked(&root, child, Target::NextTurn, incoming, objects, None)
            .await?;
        drop(disk);
        self.settle_subagent_tree(&id)
            .await
            .map_err(subagent_persistence_error)?;
        Ok(())
    }

    /// Admit to a catalog-verified target with the Host disk lock held by the caller.
    async fn deliver_subagent_locked(
        self: &Arc<Self>,
        root: &str,
        child: subagents::Child,
        target: Target,
        incoming: Value,
        objects: Objects,
        named: Option<NamedDelivery>,
    ) -> Result<(), CallError> {
        let id = child.header.id.clone();
        let parent = child
            .header
            .parent_session
            .as_deref()
            .ok_or_else(unavailable_caller)?;
        if child.descriptor.mode != Mode::Continuable {
            return Err(control_error(
                "NOT_RESUMABLE",
                "subagent is not continuable",
            ));
        }
        if self.closing.load(Ordering::Relaxed) || {
            let deleting = self.deleting.lock().unwrap();
            deleting.contains(parent) || deleting.contains(&id)
        } {
            return Err(control_error("DRAINING", "subagent owner is draining"));
        }
        let fresh = self.subagents.resident(&id).is_none();
        let capacity = if fresh {
            let host = self.subagent_host(&child.descriptor.provider, "NOT_RESUMABLE")?;
            Some(
                self.reserve_subagent_capacity_locked(root, parent, &id, host.limits, false)
                    .await?,
            )
        } else {
            None
        };
        self.subagents
            .establish(
                &id,
                parent,
                child.descriptor.clone(),
                false,
                child.events.len() as u64,
            )
            .map_err(|error| control_error("DRAINING", error.to_string()))?;
        if let Some(named) = &named {
            self.subagents
                .set_addresses(&id, &named.name, &named.creator);
        }
        let epoch = match self.subagents.begin_delivery(&id) {
            Ok(epoch) => epoch,
            Err(error) => {
                if fresh {
                    self.subagents.release(&id);
                }
                return Err(control_error("DRAINING", error.to_string()));
            }
        };
        if let Some(capacity) = capacity {
            capacity.transfer();
        }
        let delivery = Delivery {
            runtime: &self.subagents,
            id: id.clone(),
            epoch,
        };
        if fresh {
            let selected = async {
                let catalog = self.catalog().await?;
                if named.is_some() {
                    if let Some(saved) = saved_model(&child.events) {
                        catalog.resolve(&saved)?;
                        return Ok(saved);
                    }
                }
                let mut selection = catalog.default.clone();
                if let Some(provider) = &child.descriptor.agent_provider {
                    selection.provider = provider.clone()
                }
                if let Some(model) = &child.descriptor.agent_model {
                    selection.model = model.clone()
                }
                catalog.resolve(&selection)?;
                Ok::<_, io::Error>(selection)
            }
            .await;
            match selected {
                Ok(selection) => {
                    self.selections
                        .lock()
                        .unwrap()
                        .insert(id.clone(), selection);
                }
                Err(error) => {
                    drop(delivery);
                    self.subagents.release(&id);
                    return Err(control_error("CONTINUATION_UNAVAILABLE", error.to_string()));
                }
            }
        }
        let reply = self
            .subagent_admit_locked(
                id.clone(),
                target,
                incoming,
                objects,
                named.map(|named| named.cancel),
                true,
            )
            .await;
        if let Err(error) = check_delivery_reply(reply) {
            drop(delivery);
            if fresh {
                self.subagents.release(&id);
            }
            return Err(error);
        }
        self.subagents.announce(&id);
        drop(delivery);
        Ok(())
    }

    async fn interrupt_subagent(&self, parent: &str, id: &str) -> Result<(), CallError> {
        if let Some(resident) = self.subagents.resident(id) {
            if resident.parent != parent || resident.descriptor.mode != Mode::Continuable {
                return Err(control_error(
                    "UNAUTHORIZED",
                    "subagent does not belong to this parent",
                ));
            }
            if let Some(activity) = self
                .live
                .lock()
                .unwrap()
                .get(id)
                .and_then(|live| live.activity.as_ref())
            {
                activity.cancel.send_replace(true);
            }
            return Ok(());
        }
        let _disk = self.disk.lock().await;
        let profile = self.profile.clone();
        let id = id.to_owned();
        let owner = Arc::clone(&self.owner);
        let header = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            Store::open(&profile)?
                .artifacts(Some(&id))
                .map(|mut entries| entries.pop().map(|entry| entry.header))
        })
        .await;
        if let Ok(Ok(Some(header))) = header {
            if header.parent_session.as_deref() != Some(parent)
                || header.origin.as_deref() != Some("subagent")
            {
                return Err(control_error(
                    "UNAUTHORIZED",
                    "subagent does not belong to this parent",
                ));
            }
        }
        Ok(())
    }
}

fn workflow_history_member(
    profile: &Path,
    parent: &str,
    id: &str,
) -> io::Result<Option<subagents::Child>> {
    let Some(child) = subagents::child(profile, id)? else {
        return Ok(None);
    };
    if child.header.parent_session.as_deref() != Some(parent)
        || child.descriptor.mode != Mode::OneShot
    {
        return Ok(None);
    }
    let Some(run_id) = child.events[child.header.seed_length() as usize..]
        .iter()
        .find(|event| event["type"] == subagents::WORKFLOW_MEMBER)
        .and_then(|event| event["data"]["runId"].as_str())
    else {
        return Ok(None);
    };
    let store = Store::open(profile)?;
    let Some(owner) = store.artifacts(Some(parent))?.pop() else {
        return Ok(None);
    };
    let transcript = store.read_only(&owner)?;
    let runs = crate::workflow_projection::State::replay(&transcript.events)?;
    Ok(runs
        .run(run_id)
        .is_some_and(|run| run.members.iter().any(|member| member.child_id == id))
        .then_some(child))
}

fn collect_descendants(
    profile: &Path,
    parent: &str,
    parent_path: Option<&str>,
    depth: u64,
    descendants: bool,
    running: &HashSet<String>,
    visited: &mut HashSet<String>,
    result: &mut Vec<(String, u64, Value)>,
) -> io::Result<()> {
    if !visited.insert(parent.into()) {
        return Err(subagents::invalid("subagent lineage contains a cycle"));
    }
    for mut row in subagents::catalog(profile, parent, running)? {
        let child = row["id"].as_str().unwrap().to_owned();
        let traverse = descendants && (row["kind"] == "child" || row["reason"] == "unsupported");
        let path = subagents::join_agent_path(parent_path, row["name"].as_str());
        if let Some(path) = &path {
            row["path"] = json!(path);
        }
        result.push((parent.into(), depth, row));
        if traverse {
            collect_descendants(
                profile,
                &child,
                path.as_deref(),
                depth + 1,
                true,
                running,
                visited,
                result,
            )?;
        }
    }
    Ok(())
}
impl Chat {
    fn subagent_parent_available(&self, id: &str) -> bool {
        self.live.lock().unwrap().get(id).is_some_and(|live| {
            live.header
                .as_ref()
                .is_none_or(|header| header.origin.as_deref() != Some("subagent"))
                || self.subagents.resident(id).is_some()
        })
    }

    async fn enqueue_subagent_notice(&self, id: &str, target: Target, incoming: Value) -> Value {
        let _disk = self.disk.lock().await;
        if let Some(refusal) =
            self.mutation_refusal_internal(id, self.subagents.descriptor(id).is_some())
        {
            return refusal;
        }
        let Some((splice, writer)) = self.live.lock().unwrap().get(id).map(|live| {
            (
                live.inbox.append(target, incoming),
                live.activity
                    .as_ref()
                    .map(|activity| Arc::clone(&activity.writer)),
            )
        }) else {
            return session_not_found(id);
        };
        if let Some(writer) = writer {
            return match self
                .commit_locked(id, &writer, vec![inbox_row(&splice)])
                .await
            {
                Ok(_) => accepted(),
                Err(_) => internal("could not enqueue subagent report"),
            };
        }
        let profile = self.profile.clone();
        let session = id.to_owned();
        let owner = Arc::clone(&self.owner);
        match tokio::task::spawn_blocking(move || -> io::Result<Vec<Value>> {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let artifact = store
                .artifacts(Some(&session))?
                .pop()
                .ok_or_else(|| subagents::invalid("parent transcript is missing"))?;
            let transcript = store.read_owned(&artifact)?;
            store
                .resume_writer(&artifact, &transcript)?
                .append(now(), &[inbox_row(&splice)])
        })
        .await
        {
            Ok(Ok(events)) => {
                self.publish_committed(id, &events);
                accepted()
            }
            _ => internal("could not enqueue subagent report"),
        }
    }

    async fn authorize_subagent_descendant(&self, parent: &str, id: &str) -> Result<(), CallError> {
        let _disk = self.disk.lock().await;
        let profile = self.profile.clone();
        let parent = parent.to_owned();
        let id = id.to_owned();
        let owner = Arc::clone(&self.owner);
        let authorized = tokio::task::spawn_blocking(move || -> io::Result<bool> {
            let _owner = owner;
            let mut entries = Vec::new();
            collect_descendants(
                &profile,
                &parent,
                Some(""),
                1,
                true,
                &HashSet::new(),
                &mut HashSet::new(),
                &mut entries,
            )?;
            Ok(entries
                .iter()
                .any(|(_, _, row)| row["kind"] == "child" && row["id"] == id))
        })
        .await;
        match authorized {
            Ok(Ok(true)) => Ok(()),
            _ => Err(control_error(
                "UNAUTHORIZED",
                "agent is not an owned descendant",
            )),
        }
    }
}

struct Settlement<'a> {
    runtime: &'a subagents::Runtime,
    id: String,
    epoch: String,
    acknowledged: bool,
}
impl Settlement<'_> {
    fn acknowledge(mut self) {
        self.acknowledged = self.runtime.ack_settlement(&self.id, &self.epoch);
    }
}
impl Drop for Settlement<'_> {
    fn drop(&mut self) {
        if !self.acknowledged {
            self.runtime.release_settlement(&self.id, &self.epoch);
        }
    }
}

impl Chat {
    async fn run_subagent_job(
        self: &Arc<Self>,
        parent: String,
        pin: Option<agent_presets::Resolved>,
        spec: subagents::DelegationConfig,
        host: DelegationHost,
        label: String,
        prompt: String,
        cancel: watch::Receiver<bool>,
    ) -> io::Result<jobs::AgentOutput> {
        if *cancel.borrow() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "subagent job was cancelled before activation",
            ));
        }
        let id = format!("session-{}", Uuid::new_v4());
        let run = std::panic::AssertUnwindSafe(async {
            self.start_subagent(
                &parent,
                pin,
                id.clone(),
                &spec,
                host,
                Mode::OneShot,
                &label,
                &prompt,
                None,
                None,
            )
            .await?;
            self.wait_subagent(&id, &cancel).await
        })
        .catch_unwind()
        .await;
        match run {
            Ok(Ok(output)) => Ok(jobs::AgentOutput { text: output.text }),
            Ok(Err(error)) => {
                self.drain_subagent_sessions(&HashSet::from([id])).await?;
                Err(io::Error::new(
                    if error.info["code"] == "ABORTED" {
                        io::ErrorKind::Interrupted
                    } else {
                        io::ErrorKind::Other
                    },
                    error.message,
                ))
            }
            Err(_) => {
                self.drain_subagent_sessions(&HashSet::from([id])).await?;
                Err(io::Error::other(
                    "subagent job failed before producing a result",
                ))
            }
        }
    }
}
