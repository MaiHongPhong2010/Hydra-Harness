//! Logged Plan mode, deferred step transitions and human review of a completed plan.

use super::*;
use serde::Deserialize;

pub(crate) const NAME: &str = "exit_plan_mode";
pub(crate) const NAMESPACE: &str = "plan-mode";

const DEFAULT_SECTION: &str = r#"You are in plan mode. Stay in plan mode until the user approves your plan through exit_plan_mode or switches the session mode. Imperative language to implement changes means plan the implementation, not execute it. A user's conversational agreement — including an answer confirming something you asked — approves nothing and does not end plan mode; fold the confirmed decision into the plan and submit it through exit_plan_mode.

Explore first. Use non-mutating reads, searches, static analysis, and checks to ground the plan in the actual repository. Do not edit or write files, change configuration, run formatters or code generation that rewrites tracked files, commit, or otherwise carry out the plan. Prefer existing functions and patterns over new machinery.

The tool catalog stays the same across modes for request-cache stability. These plan-mode rules override any later tool description or guidance that suggests using mutation tools; those tools remain listed to keep the tool catalog unchanged. Do not use todo_write to track this planning phase: it tracks implementation after an approved plan, while the plan itself belongs in exit_plan_mode.

Resolve discoverable facts by inspection. Use ask_user_question only for user-owned choices or material ambiguity that inspection cannot answer. Do not ask the user where code lives or how current behavior works when you can find out.

Make the plan decision-complete: state the goal and success criteria; group implementation changes by subsystem; identify public API, schema, and data-flow changes; cover edge cases, failure modes, tests, acceptance criteria, and explicit assumptions. Keep it concise enough to review but detailed enough that another engineer can implement it without making design decisions.

When ready, call exit_plan_mode with the complete plan markdown, starting with a # title. Make exit_plan_mode the only and final tool call in that assistant response: it presents the plan for approval, and implementation begins only in a later step after approval. Do not paste the final plan as a plain reply or ask "should I proceed?" through prose or ask_user_question. If review rejects it, incorporate the feedback and present again. If the review channel is unavailable or aborted, stay in plan mode and ask the user to switch modes manually; do not proceed with implementation."#;

#[derive(Clone)]
pub(crate) struct Config {
    pub section: String,
}

impl Config {
    pub fn defaults() -> Value {
        json!({"section":DEFAULT_SECTION})
    }

    pub fn schema() -> Value {
        json!({"section":{"type":"string","required":true}})
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let object = value
            .as_object()
            .ok_or_else(|| io::Error::other("plan-mode settings must be a mapping"))?;
        if object.keys().any(|key| key != "section") {
            return Err(io::Error::other("unknown plan-mode setting"));
        }
        let section = object
            .get("section")
            .and_then(Value::as_str)
            .filter(|section| !section.trim().is_empty())
            .ok_or_else(|| io::Error::other("plan-mode needs a non-empty section"))?;
        Ok(Self {
            section: section.into(),
        })
    }
}

#[derive(Clone, Default)]
pub(crate) struct State {
    pub active: bool,
    pub entered: bool,
    wanted: Option<bool>,
    running: Option<(String, bool)>,
    revision: u64,
    observed: bool,
}

impl State {
    pub fn replay<'a>(events: impl IntoIterator<Item = &'a Value>) -> io::Result<Self> {
        let mut state = Self::default();
        for event in events {
            state.fold(event)?;
        }
        Ok(state)
    }

    pub fn fold(&mut self, event: &Value) -> io::Result<()> {
        let data = &event["data"];
        match event["type"].as_str() {
            Some("command/run") if data["name"] == "plan" => {
                if let Some(raw) = data.get("args") {
                    let raw = raw
                        .as_str()
                        .ok_or_else(|| io::Error::other("invalid Plan command arguments"))?;
                    let id = data["commandId"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| io::Error::other("invalid Plan command identity"))?;
                    self.running = Some((id.into(), raw.trim() != "off"));
                    self.revision = self.revision.saturating_add(1);
                    self.observed = true;
                }
            }
            Some("command/done")
                if self
                    .running
                    .as_ref()
                    .is_some_and(|(id, _)| data["commandId"] == *id) =>
            {
                let (_, wanted) = self.running.take().expect("matching Plan command");
                if data["kind"] == "success" {
                    self.wanted = (wanted != self.active).then_some(wanted);
                }
            }
            Some("plan/mode") => {
                let fields = data
                    .as_object()
                    .ok_or_else(|| io::Error::other("invalid Plan mode record"))?;
                if fields.len() != 1 {
                    return Err(io::Error::other("invalid Plan mode fields"));
                }
                self.active = data["active"]
                    .as_bool()
                    .ok_or_else(|| io::Error::other("invalid Plan mode state"))?;
                self.entered |= self.active;
                self.wanted = None;
                self.revision = self.revision.saturating_add(1);
                self.observed = true;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn projection(&self) -> Value {
        let wanted = self
            .running
            .as_ref()
            .map(|(_, wanted)| *wanted)
            .or(self.wanted);
        json!({"active":self.active,"pending":wanted.is_some_and(|wanted| wanted != self.active)})
    }

    pub fn relevant(&self) -> bool {
        self.observed
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Intent {
    active: bool,
    narrate: bool,
}

#[derive(Default)]
pub(super) struct Runtime {
    pending: Mutex<HashMap<String, Intent>>,
    concluded: Mutex<HashSet<String>>,
}

pub(super) struct Boundary {
    pub records: Vec<Row>,
    pub contexts: Vec<Value>,
    pending: Option<Intent>,
}

impl Runtime {
    fn intent(&self, id: &str, state: &State) -> Option<Intent> {
        self.pending.lock().unwrap().get(id).copied().or_else(|| {
            state.wanted.map(|active| Intent {
                active,
                narrate: true,
            })
        })
    }

    pub fn offered(&self, _id: &str, state: &State) -> bool {
        state.entered
    }

    pub fn instructions(&self, state: &State, config: &Config) -> Option<(String, String)> {
        let active = state.active;
        if !state.entered {
            return None;
        }
        let status = if active {
            "Plan mode is active. Follow the plan-mode instructions."
        } else {
            "Plan mode is inactive. The plan-mode instructions no longer apply."
        };
        let policy = format!(
            "The following instructions apply only while plan mode is active.\n\n{}",
            config.section
        );
        Some((policy, status.to_owned()))
    }

    pub fn boundary(&self, id: &str, state: &State) -> Boundary {
        let pending = self.intent(id, state);
        let changed = pending.filter(|intent| intent.active != state.active);
        Boundary {
            records: changed
                .map(|intent| row("plan/mode", json!({"active":intent.active})))
                .into_iter()
                .collect(),
            contexts: changed
                .filter(|intent| intent.narrate)
                .map(|intent| narration(intent.active))
                .into_iter()
                .collect(),
            pending,
        }
    }

    /// Finish only after the accepted step batch containing the prepared mode record commits.
    pub fn committed_boundary(&self, id: &str, boundary: &Boundary) {
        let mut pending = self.pending.lock().unwrap();
        if pending.get(id).copied() == boundary.pending {
            pending.remove(id);
        }
    }

    pub fn take_concluded(&self, id: &str) -> bool {
        self.concluded.lock().unwrap().remove(id)
    }

    pub fn forget(&self, id: &str) {
        self.pending.lock().unwrap().remove(id);
        self.concluded.lock().unwrap().remove(id);
    }
}

fn narration(active: bool) -> Value {
    let text = if active {
        "The user switched this session to plan mode."
    } else {
        "The user switched this session back to the default mode."
    };
    json!({"id":Uuid::new_v4().to_string(),"role":"user","content":[{"type":"text","text":text}],
        "source":{"kind":"plan-mode","form":"notice","summary":text}})
}

pub(crate) fn schema() -> Value {
    json!({"name":NAME,"description":"Use only in plan mode. Present your complete plan for the user's review and leave plan mode only on approval. When the user keeps planning, revise the plan using their feedback and present it again.",
        "parameters":{"type":"object","properties":{"plan":{"type":"string","description":"The complete plan as markdown, starting with a # heading that names it."}},"required":["plan"],"additionalProperties":false}})
}

pub(super) struct Output {
    pub text: String,
    pub value: Value,
}

pub(super) struct Error {
    pub code: &'static str,
    pub message: String,
}

impl From<super::questions::Error> for Error {
    fn from(error: super::questions::Error) -> Self {
        Self {
            code: error.code,
            message: error.message.into(),
        }
    }
}

impl Chat {
    pub(super) async fn plan_command(
        self: &Arc<Self>,
        id: &str,
        raw: &str,
        images: Value,
    ) -> Value {
        let mut parts = match images {
            Value::Null => Vec::new(),
            Value::Array(images) => images,
            _ => return bad_request("invalid Plan command image batch"),
        };
        let has_images = !parts.is_empty();
        for part in &mut parts {
            let Some(object) = part.as_object_mut() else {
                return bad_request("invalid Plan command image");
            };
            object.insert("type".into(), json!("image"));
        }
        let message = raw.trim();
        if !message.is_empty() && message != "off" {
            parts.push(json!({"type":"text","text":message}));
        }
        let input = if parts.is_empty() {
            Ok(None)
        } else {
            match serde_json::from_value::<Vec<PromptPart>>(json!(parts)) {
                Ok(parts) => {
                    let config = has_images.then(|| self.settings.snapshot().request_image());
                    match tokio::task::spawn_blocking(move || match config {
                        Some(config) => Prepared::with_config(parts, config),
                        None => Prepared::new(parts),
                    })
                    .await
                    {
                        Ok(prepared) => prepared.map(Some),
                        Err(_) => return internal("could not prepare the Plan command input"),
                    }
                }
                Err(_) => return bad_request("invalid Plan command input"),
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
        if !self.native_plan_command(preset.as_deref()) {
            return failure(
                "command-changed",
                "Plan mode is unavailable in the selected Agent preset",
                json!({}),
            );
        }
        let writer = match self.title_writer_locked(id).await {
            Ok(Some(writer)) => writer,
            Ok(None) => return session_not_found(id),
            Err(_) => return internal("could not open the Plan command session"),
        };
        let state = writer.lock().unwrap().context.plan.clone();
        let open_turn = writer.lock().unwrap().context.open_turn.is_some();
        let active = message != "off";
        let current = self
            .plan
            .intent(id, &state)
            .map_or(state.active, |intent| intent.active);
        let changed = current != active;
        let command = Uuid::new_v4().to_string();
        let mut rows = vec![row(
            "command/run",
            json!({"commandId":command,"name":"plan","args":raw,"source":{"kind":"user"}}),
        )];
        let result = match &input {
            Err(error) => json!({"kind":"error","text":error.1}),
            Ok(_) if has_images && !active => {
                json!({"kind":"error","text":"Attachments cannot accompany /plan off."})
            }
            Ok(_) => {
                if changed && !open_turn && active != state.active {
                    rows.push(row("plan/mode", json!({"active":active})));
                }
                let text = if active {
                    if changed && !open_turn {
                        "Plan mode on. Use /plan off to leave."
                    } else {
                        "Entering plan mode (applies from the next step). Use /plan off to leave."
                    }
                } else if changed && !open_turn {
                    "Plan mode off."
                } else if changed && state.active == active {
                    "Plan mode entry cancelled."
                } else if state.active {
                    "Leaving plan mode (applies from the next step)."
                } else {
                    "Plan mode is already inactive."
                };
                json!({"kind":"success","text":text})
            }
        };
        let success = result["kind"] == "success";
        let notice =
            (success && changed && !open_turn && active != state.active).then(|| narration(active));
        if let Ok(Some(Prepared { content, objects })) = input {
            if success && active {
                let incoming = json!({"id":Uuid::new_v4().to_string(),"role":"user","content":content,
                "source":{"kind":"user","rpcId":format!("command-plan-{command}")}});
                let submitted = self
                    .admit_owned_prompt_locked(
                        id.into(),
                        Target::NextStep,
                        incoming,
                        objects,
                        None,
                        Some(CommandSubmission::Plan {
                            before: rows.clone(),
                            done: command_done(&command, result.clone()),
                            notice,
                        }),
                        false,
                    )
                    .await;
                if submitted["ok"] == true {
                    self.finish_plan_selection(id, active, changed, open_turn);
                    return ok(json!({"commandId":command,"result":result}));
                }
                rows.truncate(1);
                rows.push(command_done(
                    &command,
                    json!({"kind":"error","text":submitted["error"]["message"]}),
                ));
                return self.finish_command(id, &writer, rows).await;
            }
        }
        if let Some(notice) = notice {
            let splice = self.live.lock().unwrap()[id]
                .inbox
                .append(Target::NextStep, notice);
            rows.push(inbox_row(&splice));
        }
        rows.push(command_done(&command, result));
        match self.commit_locked(id, &writer, rows).await {
            Ok(events) => {
                if success {
                    self.finish_plan_selection(id, active, changed, open_turn);
                }
                command_receipt(&events)
            }
            Err(_) => internal("could not durably save the Plan command"),
        }
    }

    fn finish_plan_selection(&self, id: &str, active: bool, changed: bool, open_turn: bool) {
        let mut pending = self.plan.pending.lock().unwrap();
        if changed && open_turn {
            pending.insert(
                id.into(),
                Intent {
                    active,
                    narrate: true,
                },
            );
        } else if !open_turn {
            pending.remove(id);
        }
    }

    pub(super) async fn plan_exit(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Output, Error> {
        use super::questions;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            plan: String,
        }
        let request: Request = serde_json::from_str(arguments).map_err(|_| Error {
            code: "INVALID_TOOL_ARGS",
            message: "exit_plan_mode requires a complete markdown plan".into(),
        })?;
        let plan = request.plan.trim();
        if !plan.strip_prefix('#').is_some_and(|rest| {
            rest.starts_with(char::is_whitespace) && !rest.trim_start().is_empty()
        }) {
            return Err(Error {
                code: "INVALID_TOOL_ARGS",
                message:
                    "exit_plan_mode requires a non-empty markdown plan starting with a # heading"
                        .into(),
            });
        }
        let state = driver.writer.lock().unwrap().context.plan.clone();
        if !state.active {
            return Err(Error {
                code: "PLAN_NOT_ACTIVE",
                message: "exit_plan_mode is only available in plan mode".into(),
            });
        }
        let answer = self
            .ask_question(
                step,
                driver,
                vec![questions::Item {
                    id: "plan-review".into(),
                    header: Some("Plan review".into()),
                    question: "Approve this plan and leave plan mode?".into(),
                    detail: Some(request.plan),
                    options: Some(vec![
                        questions::Choice {
                            label: "Approve".into(),
                            description: Some(
                                "Leave plan mode; the plan is carried out from the next step."
                                    .into(),
                            ),
                        },
                        questions::Choice {
                            label: "Keep planning".into(),
                            description: Some(
                                "Stay in plan mode; feedback goes back to the model.".into(),
                            ),
                        },
                    ]),
                    multi_select: None,
                    intent: Some(questions::Intent::PlanReview {
                        approve: "Approve".into(),
                    }),
                }],
                cancel,
            )
            .await;
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) if error.code == "ASK_CANCELLED" => {
                self.plan
                    .concluded
                    .lock()
                    .unwrap()
                    .insert(step.session.into());
                return Ok(Output { text:"The user dismissed the plan review to reply in their own words; plan mode remains active.".into(), value:json!({"approved":false}) });
            }
            Err(error) => return Err(error.into()),
        };
        let accepted = answer
            .answers
            .iter()
            .find(|answer| answer.id == "plan-review");
        if !accepted.is_some_and(|answer| answer.selected == ["Approve"] && answer.custom.is_none())
        {
            let feedback = accepted
                .and_then(|answer| answer.custom.as_deref())
                .unwrap_or("");
            return Err(Error {
                code: "PLAN_REVISION_REQUESTED",
                message: if feedback.is_empty() {
                    "The user chose to keep planning; revise the plan and present it again.".into()
                } else {
                    format!("The user chose to keep planning; their feedback: {feedback}")
                },
            });
        }
        let _disk = self.disk.lock().await;
        if *cancel.borrow() || self.closing.load(Ordering::Relaxed) {
            return Err(Error {
                code: "ASK_ABORTED",
                message: "Plan review was cancelled before the mode change".into(),
            });
        }
        let current = driver.writer.lock().unwrap().context.plan.clone();
        if !current.active || current.revision != state.revision {
            return Err(Error {
                code: "PLAN_REVIEW_INTERRUPTED",
                message: "Plan mode changed while this review was open; present the plan again if review is still required.".into(),
            });
        }
        self.plan.pending.lock().unwrap().insert(
            step.session.into(),
            Intent {
                active: false,
                narrate: false,
            },
        );
        Ok(Output {
            text:
                "Plan approved — plan mode exited; carry out the plan starting with your next step."
                    .into(),
            value: json!({"approved":true}),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_projection_commits_pending_commands_and_keeps_exit_disclosed() {
        let events = [
            json!({"type":"command/run","data":{"name":"plan","commandId":"p","args":" "}}),
            json!({"type":"command/done","data":{"commandId":"p","kind":"success"}}),
        ];
        let mut state = State::replay(&events).unwrap();
        assert_eq!(state.projection(), json!({"active":false,"pending":true}));
        let runtime = Runtime::default();
        assert!(!runtime.offered("session", &state));
        let boundary = runtime.boundary("session", &state);
        assert_eq!(boundary.records[0].1, json!({"active":true}));
        assert_eq!(boundary.contexts.len(), 1);
        state
            .fold(&json!({"type":"plan/mode","data":{"active":true}}))
            .unwrap();
        state
            .fold(&json!({"type":"plan/mode","data":{"active":false}}))
            .unwrap();
        assert!(runtime.offered("session", &state));
        assert_eq!(state.projection(), json!({"active":false,"pending":false}));
    }

    #[test]
    fn failed_commands_and_invalid_durable_mode_cannot_activate_plan() {
        let events = [
            json!({"type":"command/run","data":{"name":"plan","commandId":"p","args":" "}}),
            json!({"type":"command/done","data":{"commandId":"p","kind":"error"}}),
        ];
        let state = State::replay(&events).unwrap();
        assert_eq!(state.projection(), json!({"active":false,"pending":false}));
        assert!(!Runtime::default().offered("session", &state));
        let mut pending = State::replay([
            &json!({"type":"command/run","data":{"name":"plan","commandId":"first","args":" "}}),
            &json!({"type":"command/done","data":{"commandId":"first","kind":"success"}}),
            &json!({"type":"command/run","data":{"name":"plan","commandId":"failed-off","args":"off"}}),
            &json!({"type":"command/done","data":{"commandId":"failed-off","kind":"error"}}),
        ]).unwrap();
        assert_eq!(pending.projection(), json!({"active":false,"pending":true}));
        pending
            .fold(&json!({"type":"plan/mode","data":{"active":true}}))
            .unwrap();
        assert!(pending.active);
        for data in [
            json!({"active":"true"}),
            json!({"active":true,"other":false}),
            json!({}),
        ] {
            assert!(State::default()
                .fold(&json!({"type":"plan/mode","data":data}))
                .is_err());
        }
    }

    #[test]
    fn plan_guidance_is_required_and_accepts_only_its_owned_setting() {
        assert!(Config::parse(&Config::defaults()).is_ok());
        for value in [
            json!({}),
            json!({"section":" "}),
            json!({"section":false}),
            json!({"section":"Plan","tools":[]}),
        ] {
            assert!(Config::parse(&value).is_err());
        }
    }

    #[test]
    fn finishing_an_older_boundary_preserves_a_newer_selection_and_forget_clears_runtime() {
        let runtime = Runtime::default();
        let state = State::default();
        runtime.pending.lock().unwrap().insert(
            "session".into(),
            Intent {
                active: true,
                narrate: true,
            },
        );
        let boundary = runtime.boundary("session", &state);
        runtime.pending.lock().unwrap().insert(
            "session".into(),
            Intent {
                active: false,
                narrate: true,
            },
        );
        runtime.committed_boundary("session", &boundary);
        assert_eq!(
            runtime
                .intent("session", &state)
                .map(|intent| intent.active),
            Some(false)
        );
        runtime.concluded.lock().unwrap().insert("session".into());
        runtime.forget("session");
        assert!(runtime.intent("session", &state).is_none());
        assert!(!runtime.take_concluded("session"));
    }
}
