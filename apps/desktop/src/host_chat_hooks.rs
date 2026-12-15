//! Run explicitly enabled profile commands and digest-trusted plugin hooks outside the session lock.

use super::*;
use crate::{
    hooks::{self, Hook},
    user_hooks,
};

/// A turn snapshots available handlers. A fresh check immediately precedes each launch.
#[derive(Default)]
pub(super) struct Turn {
    records: Vec<user_hooks::Active>,
    bundles: Vec<imported::HookBundle>,
    start: Option<&'static str>,
    child: bool,
    continued: bool,
    pending: Option<Vec<Value>>,
}

impl Turn {
    pub(super) fn start(&mut self, first: bool, child: bool, turn: u64) {
        self.child = child;
        self.start = first.then_some(if turn == 1 { "startup" } else { "resume" });
    }

    fn listens(&self, point: &str) -> bool {
        self.records
            .iter()
            .flat_map(|r| &r.hooks)
            .chain(self.bundles.iter().flat_map(|b| &b.definitions))
            .any(|hook| hook.event == point)
    }

    /// Commit inbox consumption before releasing the disk lock. Only accepted input
    /// becomes a user/message, so a rejected prompt cannot enter a later model request.
    pub(super) fn step_rows(
        &mut self,
        turn: u64,
        step: u64,
        mut claim: (Vec<Splice>, Vec<Value>),
    ) -> Vec<Row> {
        if (self.start.is_some()
            && (self.listens("SessionStart") || (self.child && self.listens("SubagentStart"))))
            || (self.listens("UserPromptSubmit")
                && claim.1.iter().any(|m| m["source"]["kind"] == "user"))
        {
            self.pending = Some(std::mem::take(&mut claim.1));
        }
        step_rows(turn, step, claim)
    }
}

enum Owner<'a> {
    User(&'a user_hooks::Active),
    Imported(&'a imported::HookBundle),
}

impl Owner<'_> {
    fn label(&self) -> &str {
        match self {
            Self::User(record) => &record.name,
            Self::Imported(bundle) => &bundle.identity,
        }
    }

    fn definitions(&self) -> &[Hook] {
        match self {
            Self::User(record) => &record.hooks,
            Self::Imported(bundle) => &bundle.definitions,
        }
    }

    fn environment(&self) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        if let Self::Imported(bundle) = self {
            for prefix in ["PLUGIN", "CLAUDE_PLUGIN"] {
                env.insert(
                    format!("{prefix}_ROOT"),
                    bundle.plugin_root.to_string_lossy().into_owned(),
                );
                env.insert(
                    format!("{prefix}_DATA"),
                    bundle.data_path.to_string_lossy().into_owned(),
                );
            }
        }
        env
    }

    async fn current(&self, chat: &Chat, index: usize) -> io::Result<bool> {
        let current = match self {
            Self::User(record) => {
                let profile = chat.profile.clone();
                let name = record.name.clone();
                let hook = record.hooks[index].clone();
                tokio::task::spawn_blocking(move || {
                    user_hooks::active(&profile).map(|records| {
                        records.iter().any(|record| {
                            record.name == name
                                && record
                                    .hooks
                                    .get(index)
                                    .is_some_and(|h| h.same_definition(&hook))
                        })
                    })
                })
                .await?
            }
            Self::Imported(bundle) => {
                let imported = Arc::clone(&chat.imported);
                let (identity, revision, digest) = (
                    bundle.identity.clone(),
                    bundle.revision.clone(),
                    bundle.digest.clone(),
                );
                tokio::task::spawn_blocking(move || {
                    imported.active_hook_bundle(&identity, &revision, &digest)
                })
                .await?
            }
        };
        // Disappearing, broken or concurrently replaced sources have no execution authority.
        Ok(current.unwrap_or(false))
    }
}

#[derive(Default)]
struct Effects {
    denied: Option<String>,
    ask: Option<String>,
    contexts: Vec<Value>,
    halt: bool,
}

fn text_content(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn context_message(source: &str, text: &str) -> Value {
    json!({"role":"user","id":Uuid::new_v4().to_string(),"source":{"kind":"plugin","plugin":source},
        "content":[{"type":"text","text":text}]})
}

fn result_code(output: &Value) -> &str {
    if output["cancelled"] == true {
        return "cancelled";
    }
    if output["timedOut"] == true {
        return "timeout";
    }
    if output["truncated"] == true {
        return "truncated";
    }
    if output["continue"] == false {
        return "stop";
    }
    output["decision"]
        .as_str()
        .unwrap_or(if output["exitCode"] == 0 {
            "pass"
        } else {
            "failed"
        })
}

impl Effects {
    fn fold(&mut self, hook: &Hook, source: &str, output: &Value) {
        let event = hook.event.as_str();
        let decision = result_code(output);
        let reason = || {
            output["stopReason"]
                .as_str()
                .or_else(|| output["reason"].as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Command hook blocked this action")
                .chars()
                .take(4096)
                .collect::<String>()
        };
        match decision {
            "stop" => {
                self.halt = true;
                self.denied.get_or_insert_with(reason);
            }
            "block" | "deny" => {
                self.denied.get_or_insert_with(reason);
            }
            "ask" if event == "PreToolUse" && hook.dialect == "claude-code" => {
                self.ask.get_or_insert_with(reason);
            }
            "timeout" | "failed" | "truncated" | "cancelled" => return,
            _ => {}
        }
        if matches!(
            event,
            "SessionStart" | "UserPromptSubmit" | "SubagentStart" | "PostToolUse"
        ) {
            let context = output["additionalContext"].as_str().or_else(|| {
                let stdout = output["stdout"].as_str()?;
                (matches!(event, "SessionStart" | "UserPromptSubmit")
                    && output["exitCode"] == 0
                    && serde_json::from_str::<Value>(stdout).is_err())
                .then_some(stdout)
            });
            if let Some(text) = context.filter(|text| !text.trim().is_empty()) {
                self.contexts.push(context_message(source, text));
            }
        }
    }
}

impl Chat {
    pub async fn configure_user_hooks(
        self: &Arc<Self>,
        operation: user_hooks::Operation,
        args: &Value,
    ) -> Value {
        let profile = self.profile.clone();
        let args = args.clone();
        self.managed(async move {
            match tokio::task::spawn_blocking(move || {
                user_hooks::execute(&profile, operation, &args)
            })
            .await
            {
                Ok(Ok(view)) => ok(view),
                Ok(Err(error)) => failure("hook-rejected", &error.to_string(), json!({})),
                Err(_) => internal("could not access hook records"),
            }
        })
        .await
    }

    pub(super) async fn load_command_hooks(&self, id: &str) -> io::Result<Turn> {
        let profile = self.profile.clone();
        let imported = Arc::clone(&self.imported);
        let (records, bundles) = tokio::task::spawn_blocking(move || {
            (user_hooks::active(&profile), imported.active_hooks())
        })
        .await?;
        if records.is_err() || bundles.is_err() {
            let _ = self.host.send(json!({"type":"host/agent-error","sessionId":id,
                "message":"Could not load one of the command hook catalogs. Check Settings → Plugins → Hooks."}));
        }
        Ok(Turn {
            records: records.unwrap_or_default(),
            bundles: bundles.unwrap_or_default(),
            ..Turn::default()
        })
    }

    async fn hook_point(
        &self,
        id: &str,
        driver: &Driver,
        point: &str,
        subject: &str,
        mut payload: Value,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<Effects> {
        let turn = &driver.command_hooks;
        let mut effects = Effects::default();
        if !turn.listens(point) || *cancel.borrow() {
            return Ok(effects);
        }
        let cwd = self.shell_root(id).await;
        let shell = self.settings.snapshot().shell();
        payload["hook_event_name"] = json!(point);
        payload["session_id"] = json!(id);
        payload["transcript_path"] = json!("");
        payload["permission_mode"] = json!("default");
        payload["model"] = json!(self.selected(id).map(|s| s.model).unwrap_or_default());
        payload["turn_id"] = json!(driver.turn.to_string());
        let owners = turn
            .records
            .iter()
            .map(Owner::User)
            .chain(turn.bundles.iter().map(Owner::Imported));
        for owner in owners {
            for (index, hook) in owner.definitions().iter().enumerate() {
                if hook.event != point
                    || !hook.matches(subject)
                    || *cancel.borrow()
                    || !owner.current(self, index).await?
                {
                    continue;
                }
                let source = format!(
                    "{}:{}",
                    match owner {
                        Owner::User(_) => "hooks",
                        Owner::Imported(_) => "plugin-hooks",
                    },
                    owner.label()
                );
                let handler = format!("{source}:{index}");
                let mut audit = json!({"turn":driver.turn,"point":point,"dialect":hook.dialect,"handlerId":handler});
                if let Some(matcher) = &hook.matcher {
                    audit["matcher"] = json!(matcher);
                }
                self.commit(
                    id,
                    &driver.writer,
                    vec![("hook/invoked", audit, json!({"ignorable":true}))],
                )
                .await?;
                let outcome = match &cwd {
                    Ok(cwd) => {
                        payload["cwd"] = json!(cwd);
                        hooks::run(
                            hook,
                            hooks::RunOptions {
                                payload: &payload,
                                cwd,
                                profile: &self.profile,
                                session: id,
                                env: &owner.environment(),
                                shell: &shell,
                                cancel,
                            },
                        )
                        .await
                    }
                    Err(_) => hooks::RunResult {
                        output: json!({"stderr":"No accessible session working directory"}),
                        duration_ms: 0,
                    },
                };
                let output = &outcome.output;
                let mut result = json!({"turn":driver.turn,"point":point,"handlerId":handler,
                    "durationMs":outcome.duration_ms,"decision":result_code(output)});
                for field in ["exitCode", "timedOut", "cancelled", "truncated", "signal"] {
                    if let Some(value) = output.get(field) {
                        result[field] = value.clone();
                    }
                }
                if let Some(stderr) = output["stderr"].as_str().filter(|s| !s.is_empty()) {
                    result["stderrSummary"] = json!(stderr.chars().take(500).collect::<String>());
                }
                self.commit(
                    id,
                    &driver.writer,
                    vec![("hook/result", result, json!({"ignorable":true}))],
                )
                .await?;
                effects.fold(hook, &source, output);
            }
        }
        Ok(effects)
    }

    pub(super) async fn prompt_hooks(
        &self,
        id: &str,
        driver: &mut Driver,
        step: u64,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<Option<StepEnd>> {
        let Some(mut messages) = driver.command_hooks.pending.take() else {
            return Ok(None);
        };
        let mut contexts = Vec::new();
        if let Some(source) = driver.command_hooks.start.take() {
            contexts.extend(
                self.hook_point(
                    id,
                    driver,
                    "SessionStart",
                    source,
                    json!({"source":source}),
                    cancel,
                )
                .await?
                .contexts,
            );
            if driver.command_hooks.child {
                contexts.extend(
                    self.hook_point(
                        id,
                        driver,
                        "SubagentStart",
                        "general-purpose",
                        json!({"agent_id":id,"agent_type":"general-purpose"}),
                        cancel,
                    )
                    .await?
                    .contexts,
                );
            }
        }
        let mut denied = None;
        for message in messages.iter().filter(|m| m["source"]["kind"] == "user") {
            let prompt = text_content(&message["content"]);
            let effects = self
                .hook_point(
                    id,
                    driver,
                    "UserPromptSubmit",
                    "",
                    json!({"prompt":prompt}),
                    cancel,
                )
                .await?;
            if effects.denied.is_some() {
                denied = effects.denied;
                break;
            }
            contexts.extend(effects.contexts);
        }
        if denied.is_some() || *cancel.borrow() {
            let reason = match denied {
                Some(message) => {
                    json!({"kind":"error","error":{"code":"HOOK_BLOCKED","message":message}})
                }
                None => aborted(),
            };
            self.commit(
                id,
                &driver.writer,
                vec![row("step/end", json!({"turn":driver.turn,"step":step}))],
            )
            .await?;
            return Ok(Some(StepEnd::Stopped(reason)));
        }
        messages.extend(contexts);
        let rows = messages
            .into_iter()
            .map(|message| ("user/message", message, json!({"surfaceOp":"append"})))
            .collect();
        let events = self.commit(id, &driver.writer, rows).await?;
        driver.skill_inputs = skill_inputs(&events);
        Ok(None)
    }

    pub(super) async fn stopping_hooks(
        &self,
        id: &str,
        driver: &mut Driver,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<()> {
        let turn = &driver.command_hooks;
        if (!turn.listens("Stop") && !(turn.child && turn.listens("SubagentStop")))
            || self.live.lock().unwrap()[id].inbox.has_steering()
        {
            return Ok(());
        }
        let last = driver
            .writer
            .lock()
            .unwrap()
            .context
            .nodes()
            .iter()
            .rev()
            .map(|node| &node.event)
            .find(|event| event["type"] == "assistant/message")
            .map(|event| text_content(&event["data"]["content"]));
        let mut payload = json!({"stop_hook_active":turn.continued,"last_assistant_message":last});
        let effects = self
            .hook_point(id, driver, "Stop", "", payload.clone(), cancel)
            .await?;
        if let Some(reason) = effects
            .denied
            .filter(|_| !turn.continued && !effects.halt && !*cancel.borrow())
        {
            let _disk = self.disk.lock().await;
            if !*cancel.borrow() {
                self.queue_additional_contexts_locked(
                    id,
                    &driver.writer,
                    vec![context_message("hooks:Stop", &reason)],
                )
                .await?;
                driver.command_hooks.continued = true;
            }
        } else if turn.child {
            payload["agent_type"] = json!("general-purpose");
            payload["agent_id"] = json!(id);
            self.hook_point(
                id,
                driver,
                "SubagentStop",
                "general-purpose",
                payload,
                cancel,
            )
            .await?;
        }
        Ok(())
    }

    pub(super) async fn pre_tool_hooks(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        invocation: &Invocation<'_>,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<Option<String>> {
        if !driver.command_hooks.listens("PreToolUse") {
            return Ok(None);
        }
        let effects = self
            .hook_point(
                step.session,
                driver,
                "PreToolUse",
                invocation.name,
                invocation.hook_payload(),
                cancel,
            )
            .await?;
        if *cancel.borrow() {
            return Ok(Some("Tool call canceled".into()));
        }
        if let Some(reason) = effects.denied {
            return Ok(Some(reason));
        }
        if let Some(reason) = effects.ask {
            let decision = self
                .approve_tool(
                    step.session,
                    &driver.writer,
                    invocation.name,
                    &reason,
                    invocation.call,
                    cancel,
                )
                .await?;
            if decision != Decision::Allowed {
                return Ok(Some(decision.refusal().to_owned()));
            }
        }
        Ok(None)
    }

    pub(super) async fn post_tool_hooks(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        invocation: &Invocation<'_>,
        row: &mut Row,
        contexts: &mut Vec<Value>,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<()> {
        if !driver.command_hooks.listens("PostToolUse") || *cancel.borrow() {
            return Ok(());
        }
        let mut payload = invocation.hook_payload();
        let block = &row.1["message"]["content"][0];
        payload["tool_response"] = json!(text_content(&block["content"]));
        payload["is_error"] = block["isError"].clone();
        let effects = self
            .hook_point(
                step.session,
                driver,
                "PostToolUse",
                invocation.name,
                payload,
                cancel,
            )
            .await?;
        if let Some(reason) = effects.denied {
            *row = invocation.refused(step, &reason);
        }
        contexts.extend(effects.contexts);
        Ok(())
    }
}

impl Invocation<'_> {
    fn hook_payload(&self) -> Value {
        let input = serde_json::from_str::<Value>(self.arguments).unwrap_or(Value::Null);
        json!({"tool_name":self.name,"tool_input":input,"tool_use_id":self.call})
    }
}
