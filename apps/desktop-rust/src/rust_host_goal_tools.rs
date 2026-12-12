//! Goal tool parsing and authority over admitted session messages; no scheduling or persistence.

use super::goals::{self, Activation, BlockReason, Mutation, Ref, State};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::fmt;
use uuid::Uuid;

const MAX_SAFE: u64 = 9_007_199_254_740_991;
pub(super) const NAMESPACE: &str = "tool-goal";

#[derive(Clone, Copy)]
pub(super) struct Config {
    pub blocked_after_consecutive_rounds: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            blocked_after_consecutive_rounds: 3,
        }
    }
}

impl Config {
    pub fn defaults() -> Value {
        json!({"blockedAfterConsecutiveRounds":Self::default().blocked_after_consecutive_rounds})
    }

    pub fn schema() -> Value {
        json!({"blockedAfterConsecutiveRounds":{"type":"number","min":1,"max":MAX_SAFE,"step":1}})
    }

    pub fn parse(value: &Value) -> Result<Self, Error> {
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("goal-tool settings must be a mapping"))?;
        if fields
            .keys()
            .any(|key| key != "blockedAfterConsecutiveRounds")
        {
            return Err(invalid("unknown goal-tool setting"));
        }
        let value = match fields.get("blockedAfterConsecutiveRounds") {
            Some(value) => positive_number(value).ok_or_else(|| {
                invalid("blockedAfterConsecutiveRounds must be a positive safe integer")
            })?,
            None => Self::default().blocked_after_consecutive_rounds,
        };
        Ok(Self {
            blocked_after_consecutive_rounds: value,
        })
    }

    pub fn guidance(&self) -> String {
        format!("Use goal tools for one long-running completion objective in the current session. \
create_goal may infer goal intent from a direct human request in any language; do not \
create a goal for routine single-turn work. Call get_goal before update_goal and copy its \
exact goal_id and revision. After session resume or fork, an active goal is disarmed: when \
a human asks to continue or resume in any wording or language, use update_goal action \
resume to rearm it. Mark complete only when the objective is actually achieved. Mark \
blocked only after the same blocking condition persists for at least {} \
consecutive goal rounds, and report that concrete condition in blocked_reason; difficulty, uncertainty, \
or useful remaining work is not blocked.", self.blocked_after_consecutive_rounds)
    }
}

/// Chat attests the exact live/running agent and current driver identity, never model arguments.
pub(super) struct Execution<'a> {
    pub live_driver: bool,
    pub runtime_root: bool,
    /// Full admitted log, including steering admitted after the current turn/start.
    pub events: &'a [Value],
}

pub(super) enum Plan {
    Read,
    Mutation {
        mutation: Mutation,
        /// Defer these blocks only after commit as a plugin/tool-goal notice, never human input.
        wrapup: Option<Vec<Value>>,
    },
}

#[derive(Clone, Copy)]
pub(super) enum Tool {
    Get,
    Create,
    Update,
}

impl Tool {
    pub const ALL: [Self; 3] = [Self::Get, Self::Create, Self::Update];

    pub fn name(self) -> &'static str {
        match self {
            Self::Get => "get_goal",
            Self::Create => "create_goal",
            Self::Update => "update_goal",
        }
    }

    pub fn schema(self) -> Value {
        let (description, properties, required) = match self {
            Self::Get => (
                "Read the current same-session goal, including its exact id/revision, objective, phase, completed continuation rounds, round limit, blocker reason when present, and whether another continuation is armed. Call this before updating a goal.",
                json!({}), json!([])),
            Self::Create => (
                "Create one persisted same-session completion goal when the current direct human request is a long-running objective that should continue across autonomous goal rounds. You may infer that intent without requiring the user to say \"create a goal\". Do not use this for trivial single-turn work. Execution rejects non-human and subagent authority.",
                json!({
                    "objective":{"type":"string","description":"The concrete completion objective inferred from the direct human request."},
                    "max_goal_rounds":{"type":"number","description":"Optional positive safe-integer limit on automatic continuation rounds."}
                }), json!(["objective"])),
            Self::Update => (
                "Update the exact current goal revision. edit, pause, and resume require a direct top-level human request. During an automatic continuation of the current goal, complete and blocked are also allowed. blocked is rejected before the configured minimum round count; the model remains responsible for judging that the same condition persisted across those rounds and must explain it in blocked_reason.",
                json!({
                    "goal_id":{"type":"string","description":"Exact id returned by get_goal."},
                    "revision":{"type":"number","description":"Exact positive revision returned by get_goal."},
                    "action":{"type":"string","enum":["edit","pause","resume","complete","blocked"],"description":"edit | pause | resume | complete | blocked"},
                    "objective":{"type":"string","description":"Replacement objective; valid only with action edit."},
                    "max_goal_rounds":{"type":"number","description":"Replacement cap; valid only with action edit."},
                    "blocked_reason":{"type":"string","description":"Concrete blocking condition; required only with action blocked."}
                }), json!(["goal_id","revision","action"])),
        };
        json!({"name":self.name(),"description":description,"parameters":{
            "type":"object","additionalProperties":false,"properties":properties,"required":required}})
    }

    pub fn plan(
        self,
        arguments: &str,
        execution: Option<Execution<'_>>,
        state: &State,
        activation: Activation,
        config: &Config,
    ) -> Result<Plan, Error> {
        let value: Value = serde_json::from_str(arguments)
            .map_err(|_| invalid("goal tool arguments must be JSON"))?;
        let args = value
            .as_object()
            .ok_or_else(|| invalid("goal tool arguments must be an object"))?;
        let allowed: &[&str] = match self {
            Self::Get => &[],
            Self::Create => &["objective", "max_goal_rounds"],
            Self::Update => &[
                "goal_id",
                "revision",
                "action",
                "objective",
                "max_goal_rounds",
                "blocked_reason",
            ],
        };
        if args.keys().any(|key| !allowed.contains(&key.as_str())) {
            return Err(invalid("unknown goal tool argument"));
        }
        let execution = execution.ok_or_else(|| {
            Error::new(
                "GOAL_TOOL_AGENT_REQUIRED",
                "goal tools require a calling agent",
            )
        })?;
        if !execution.live_driver {
            return Err(Error::new(
                "GOAL_TOOL_DRIVER_REQUIRED",
                "goal tools require the exact live calling agent inside its active driver",
            ));
        }
        let turn = open_turn(execution.events)?;
        let human = execution.runtime_root
            && turn.iter().any(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
            });
        if matches!(self, Self::Get) {
            return Ok(Plan::Read);
        }
        if matches!(self, Self::Create) {
            let objective = required_text(args, "objective")?.to_owned();
            let maximum = optional_number(args, "max_goal_rounds")?;
            require_human(human)?;
            return Ok(Plan::Mutation {
                mutation: Mutation::Create {
                    objective,
                    max_goal_rounds: maximum.map(round_cap).transpose()?,
                },
                wrapup: None,
            });
        }
        let id = required_text(args, "goal_id")?;
        let revision = args
            .get("revision")
            .ok_or_else(|| invalid("revision is required"))?;
        if id.is_empty() || trimmed(id) != id || positive_number(revision).is_none() {
            return Err(invalid(
                "goal_id must be non-empty and revision must be a positive safe integer",
            ));
        }
        let reference: Ref =
            serde_json::from_value(json!({"id":id,"revision":revision})).map_err(|_| {
                invalid("goal_id must be non-empty and revision must be a positive safe integer")
            })?;
        let action = required_text(args, "action")?;
        let objective = optional_text(args, "objective")?.filter(|value| !value.is_empty());
        let maximum =
            optional_number(args, "max_goal_rounds")?.filter(|value| value.as_f64() != Some(0.0));
        let reason = optional_text(args, "blocked_reason")?.filter(|value| !value.is_empty());
        match action {
            "edit" => {
                require_human(human)?;
                if reason.is_some() {
                    return Err(invalid("blocked_reason is valid only with action blocked"));
                }
                Ok(Plan::Mutation {
                    mutation: Mutation::Edit {
                        reference,
                        objective: objective.map(str::to_owned),
                        max_goal_rounds: maximum.map(round_cap).transpose()?,
                    },
                    wrapup: None,
                })
            }
            "pause" | "resume" => {
                require_human(human)?;
                if objective.is_some() || maximum.is_some() || reason.is_some() {
                    return Err(invalid("objective and max_goal_rounds are valid only with action edit; blocked_reason is valid only with action blocked"));
                }
                let mutation = if action == "pause" {
                    Mutation::Pause { reference }
                } else {
                    Mutation::Resume { reference }
                };
                Ok(Plan::Mutation {
                    mutation,
                    wrapup: None,
                })
            }
            "complete" | "blocked" => {
                let view = state.view(activation);
                let autonomous = if human {
                    false
                } else {
                    let current = view.as_ref().ok_or_else(completion_denied)?;
                    let mut matched = false;
                    for event in turn {
                        if event["type"] != "user/message" {
                            continue;
                        }
                        if let Some(source) = goals::decode_round_source(&event["data"]["source"])?
                        {
                            matched |= source.goal_id == current.goal.id
                                && source.revision == current.goal.revision
                                && source.round == current.rounds_started;
                        }
                    }
                    if !matched {
                        return Err(completion_denied());
                    }
                    true
                };
                if objective.is_some() || maximum.is_some() {
                    return Err(invalid(
                        "objective and max_goal_rounds are valid only with action edit",
                    ));
                }
                if action == "complete" && reason.is_some() {
                    return Err(invalid("blocked_reason is valid only with action blocked"));
                }
                if action == "blocked" && reason.is_none_or(|value| trimmed(value).is_empty()) {
                    return Err(invalid("blocked_reason is required with action blocked"));
                }
                if action == "blocked"
                    && autonomous
                    && view.as_ref().expect("authorized goal round").rounds_started
                        < config.blocked_after_consecutive_rounds
                {
                    return Err(Error::new("GOAL_TOOL_BLOCK_THRESHOLD", format!(
                        "blocked requires at least {} consecutive goal rounds; current round is {}",
                        config.blocked_after_consecutive_rounds, view.as_ref().expect("authorized goal round").rounds_started)));
                }
                let wrapup = if autonomous {
                    Some(wrapup_context(
                        &view.as_ref().expect("authorized goal round").goal.objective,
                        if action == "blocked" { reason } else { None },
                    ))
                } else {
                    None
                };
                let mutation = if action == "complete" {
                    Mutation::Complete { reference }
                } else {
                    Mutation::Block {
                        reference,
                        reason: BlockReason {
                            code: "model-reported".into(),
                            message: reason.expect("validated blocker").to_owned(),
                        },
                    }
                };
                Ok(Plan::Mutation { mutation, wrapup })
            }
            _ => Err(invalid("unknown goal update action")),
        }
    }
}

pub(super) struct Output {
    pub text: String,
    pub value: Value,
}

#[derive(Serialize)]
struct CompactValue {
    goal: Option<CompactGoal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    activation: Option<Activation>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CompactGoal {
    id: goals::GoalId,
    revision: u64,
    objective: String,
    phase: goals::Phase,
    rounds_started: u64,
    max_goal_rounds: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    blocked_reason: Option<BlockReason>,
}

pub(super) fn result(state: &State, activation: Activation) -> Output {
    let view = state.view(activation);
    let value = CompactValue {
        activation: view.as_ref().map(|view| view.activation),
        goal: view.map(|view| CompactGoal {
            id: view.goal.id,
            revision: view.goal.revision,
            objective: view.goal.objective,
            phase: view.goal.phase,
            rounds_started: view.rounds_started,
            max_goal_rounds: view.goal.max_goal_rounds,
            blocked_reason: view.goal.blocked_reason,
        }),
    };
    Output {
        text: serde_json::to_string(&value).expect("goal result is JSON-safe"),
        value: serde_json::to_value(value).expect("goal result is JSON-safe"),
    }
}

/// Build the terminal autonomous notice only after the goal mutation is durable.
pub(super) fn wrapup_notice(state: &State, content: Vec<Value>) -> Value {
    let goal = state
        .current()
        .expect("terminal goal remains current after commit");
    let action = if goal.phase == goals::Phase::Complete {
        "complete"
    } else {
        "blocked"
    };
    let summary = bounded_summary(&format!("{action}: {}", goal.objective));
    json!({"id":Uuid::new_v4().to_string(),"role":"user","content":content,
        "source":{"kind":"plugin","plugin":"tool-goal","form":"notice","summary":summary}})
}

fn bounded_summary(value: &str) -> String {
    if value.encode_utf16().count() <= 120 {
        return value.to_owned();
    }
    let mut result = String::new();
    let mut units = 0;
    for ch in value.chars() {
        if units + ch.len_utf16() > 119 {
            break;
        }
        result.push(ch);
        units += ch.len_utf16();
    }
    result.push('…');
    result
}

/// Build a reserved message only; it admits no round until the writer records user/message.
pub(super) fn round_message(state: &State, activation: Activation) -> Option<Value> {
    let source = state.next_round(activation)?;
    let goal = state.current()?;
    Some(json!({"id":Uuid::new_v4().to_string(),"role":"user",
        "content":round_prompt(goal, source.round),"source":source}))
}

pub(super) fn round_prompt(goal: &goals::Snapshot, round: u64) -> Vec<Value> {
    let objective = serde_json::to_string(&goal.objective).expect("goal objective is a string");
    vec![
        json!({"type":"text","text":format!("<goal_round>\nObjective: {objective}\nRound: {round}/{}\n\n\
Continue working toward the objective in this same session. Treat the current workspace, \
tool results, and durable session state as authoritative; inspect them instead of assuming \
earlier narration is still current. Make concrete progress and verify the result. Before \
claiming completion, gather evidence that the whole objective is achieved, read the current \
goal, and mark it complete. If work remains, leave the goal active for the next round. Follow \
the configured goal-tool policy before reporting a blocker.\n</goal_round>", goal.max_goal_rounds)}),
    ]
}

/// Run before and after awaited pre-step hooks; competing queued input is owned by the driver.
pub(super) fn valid_reservation(
    state: &State,
    activation: Activation,
    reserved: &Value,
    claimed: &[Value],
) -> bool {
    if reserved["id"].as_str().is_none_or(str::is_empty) || reserved["role"] != "user" {
        return false;
    }
    let Some(next) = state.next_round(activation) else {
        return false;
    };
    if reserved["source"] != serde_json::to_value(&next).expect("round source is JSON-safe") {
        return false;
    }
    if reserved["content"]
        != json!(round_prompt(
            state.current().expect("next round owns goal"),
            next.round
        ))
    {
        return false;
    }
    let mut matching = claimed
        .iter()
        .filter(|message| message["id"] == reserved["id"]);
    let Some(message) = matching.next() else {
        return false;
    };
    matching.next().is_none()
        && message["role"] == "user"
        && message["content"] == reserved["content"]
        && message["source"] == reserved["source"]
}

fn wrapup_context(objective: &str, reason: Option<&str>) -> Vec<Value> {
    let objective = serde_json::to_string(objective).expect("goal objective is a string");
    let grounding =
        "Report only what earlier rounds and tool results in this session actually establish; \
when a detail is not in the session, say so instead of inventing it. ";
    let text = if let Some(reason) = reason {
        let reason = serde_json::to_string(reason).expect("block reason is a string");
        format!("<goal_blocked>\nObjective: {objective}\nBlocked: {reason}\n\
The goal is marked blocked and this autonomous run is ending. Write the closing \
message to the user now: state what has been completed so far, describe the concrete \
blocking condition and what you tried, and say exactly what you need from the user to \
continue. {grounding}Address the user directly. Do not call any more tools in this run; further work \
waits for the user's next instruction.\n</goal_blocked>")
    } else {
        format!("<goal_complete>\nObjective: {objective}\n\
The goal is marked complete and this autonomous run is ending. Write the closing \
message to the user now: state the outcome, summarize what was done and how it was \
verified, and point to the concrete results (files, commits, or other artifacts). \
{grounding}Note anything the user should review or do next. Address the user directly. Do not \
call any more tools in this run; further work waits for the user's next instruction.\n</goal_complete>")
    };
    vec![json!({"type":"text","text":text})]
}

fn open_turn(events: &[Value]) -> Result<&[Value], Error> {
    for (index, event) in events.iter().enumerate().rev() {
        match event["type"].as_str() {
            Some("turn/start") => return Ok(&events[index + 1..]),
            Some("turn/end") => break,
            _ => {}
        }
    }
    Err(Error::new(
        "GOAL_TOOL_DRIVER_REQUIRED",
        "goal tools require an open model turn",
    ))
}

fn require_human(human: bool) -> Result<(), Error> {
    if human {
        Ok(())
    } else {
        Err(Error::new(
            "GOAL_TOOL_AUTHORITY_REQUIRED",
            "this goal operation requires a direct human turn on a top-level agent",
        ))
    }
}
fn completion_denied() -> Error {
    Error::new(
        "GOAL_TOOL_AUTHORITY_REQUIRED",
        "complete and blocked require a direct human turn or the current goal round",
    )
}
fn required_text<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, Error> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(format!("{key} must be a string")))
}
fn optional_text<'a>(args: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, Error> {
    args.get(key)
        .map(|value| {
            value
                .as_str()
                .ok_or_else(|| invalid(format!("{key} must be a string")))
        })
        .transpose()
}
fn optional_number<'a>(
    args: &'a Map<String, Value>,
    key: &str,
) -> Result<Option<&'a Value>, Error> {
    args.get(key)
        .map(|value| {
            if value.is_number() {
                Ok(value)
            } else {
                Err(invalid(format!("{key} must be a number")))
            }
        })
        .transpose()
}
fn positive_number(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .filter(|value| *value > 0 && *value <= MAX_SAFE)
        .or_else(|| {
            value
                .as_f64()
                .filter(|value| {
                    value.is_finite()
                        && value.fract() == 0.0
                        && *value > 0.0
                        && *value <= MAX_SAFE as f64
                })
                .map(|value| value as u64)
        })
}
fn round_cap(value: &Value) -> Result<u64, Error> {
    positive_number(value).ok_or_else(|| {
        Error::new(
            "GOAL_INVALID_MAX_ROUNDS",
            "maxGoalRounds must be a positive safe integer",
        )
    })
}
fn trimmed(value: &str) -> &str {
    value.trim_matches(|ch| {
        matches!(ch, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' |
        '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' |
        '\u{205f}' | '\u{3000}' | '\u{feff}')
    })
}
fn invalid(message: impl Into<String>) -> Error {
    Error::new("GOAL_TOOL_INVALID_UPDATE", message)
}

#[derive(Debug)]
pub(super) struct Error {
    pub code: &'static str,
    message: String,
}
impl Error {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
impl From<goals::Error> for Error {
    fn from(error: goals::Error) -> Self {
        Self::new(error.code, error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        state: State,
        activation: Activation,
        events: Vec<Value>,
    }

    impl Fixture {
        fn human() -> Self {
            Self {
                state: State::default(),
                activation: Activation::Disarmed,
                events: vec![
                    json!({"type":"turn/start"}),
                    json!({"type":"user/message","data":{"source":{"kind":"user"}}}),
                ],
            }
        }

        fn goal(rounds: u64) -> Self {
            let mut fixture = Self {
                state: State::default(),
                activation: Activation::Disarmed,
                events: Vec::new(),
            };
            fixture.apply(Mutation::Create {
                objective: "finish safely".into(),
                max_goal_rounds: Some(8),
            });
            for round in 1..=rounds {
                fixture.events.push(json!({"type":"turn/start"}));
                let message = round_message(&fixture.state, fixture.activation).unwrap();
                let event = json!({"type":"user/message","data":message});
                fixture.state.apply_event(&event).unwrap();
                fixture.events.push(event);
                if round < rounds {
                    fixture.events.push(json!({"type":"turn/end"}));
                }
            }
            if rounds == 0 {
                fixture.events.push(json!({"type":"turn/start"}));
            }
            fixture
        }

        fn apply(&mut self, mutation: Mutation) {
            let prepared = self
                .state
                .prepare(mutation, &goals::Config::default(), self.activation, 100)
                .unwrap();
            let event = json!({"type":"goal/change","data":prepared.data()});
            self.state.apply_event(&event).unwrap();
            if let Some(effect) = prepared.activation_effect() {
                self.activation = effect;
            }
            self.events.push(event);
        }

        fn execution(&self, root: bool) -> Execution<'_> {
            Execution {
                live_driver: true,
                runtime_root: root,
                events: &self.events,
            }
        }

        fn args(&self, action: &str) -> Value {
            let reference = self.state.current().unwrap().reference();
            json!({"goal_id":reference.id,"revision":reference.revision,"action":action})
        }

        fn plan(&self, tool: Tool, args: Value, root: bool) -> Result<Plan, Error> {
            tool.plan(
                &args.to_string(),
                Some(self.execution(root)),
                &self.state,
                self.activation,
                &Config::default(),
            )
        }
    }

    #[test]
    fn canonical_names_schemas_and_config_are_explicit() {
        assert_eq!(
            Tool::ALL.map(Tool::name),
            ["get_goal", "create_goal", "update_goal"]
        );
        assert_eq!(Tool::Get.schema()["parameters"]["required"], json!([]));
        assert_eq!(
            Tool::Create.schema()["parameters"]["required"],
            json!(["objective"])
        );
        assert_eq!(
            Tool::Update.schema()["parameters"]["required"],
            json!(["goal_id", "revision", "action"])
        );
        assert_eq!(
            Tool::Update.schema()["parameters"]["properties"]["action"]["enum"],
            json!(["edit", "pause", "resume", "complete", "blocked"])
        );
        assert_eq!(
            Config::defaults(),
            json!({"blockedAfterConsecutiveRounds":3})
        );
        assert_eq!(Config::schema()["blockedAfterConsecutiveRounds"]["step"], 1);
        assert_eq!(
            Config::parse(&json!({}))
                .unwrap()
                .blocked_after_consecutive_rounds,
            3
        );
        assert!(Config::parse(&json!({"blockedAfterConsecutiveRounds":5}))
            .unwrap()
            .guidance()
            .contains("at least 5 consecutive goal rounds"));
        for value in [
            json!(0),
            json!(1.5),
            json!(-1),
            json!("3"),
            json!(MAX_SAFE + 1),
            Value::Null,
        ] {
            assert!(Config::parse(&json!({"blockedAfterConsecutiveRounds":value})).is_err());
        }
        assert!(Config::parse(&json!({"unknown":1})).is_err());
    }

    #[test]
    fn all_tools_require_exact_live_driver_and_an_open_turn() {
        let fixture = Fixture::human();
        assert_eq!(
            Tool::Get
                .plan(
                    "{}",
                    None,
                    &fixture.state,
                    fixture.activation,
                    &Config::default()
                )
                .err()
                .unwrap()
                .code,
            "GOAL_TOOL_AGENT_REQUIRED"
        );
        let execution = Execution {
            live_driver: false,
            ..fixture.execution(true)
        };
        assert_eq!(
            Tool::Get
                .plan(
                    "{}",
                    Some(execution),
                    &fixture.state,
                    fixture.activation,
                    &Config::default()
                )
                .err()
                .unwrap()
                .code,
            "GOAL_TOOL_DRIVER_REQUIRED"
        );
        let ended = [json!({"type":"turn/start"}), json!({"type":"turn/end"})];
        let execution = Execution {
            live_driver: true,
            runtime_root: true,
            events: &ended,
        };
        assert_eq!(
            Tool::Get
                .plan(
                    "{}",
                    Some(execution),
                    &fixture.state,
                    fixture.activation,
                    &Config::default()
                )
                .err()
                .unwrap()
                .code,
            "GOAL_TOOL_DRIVER_REQUIRED"
        );
        assert!(matches!(
            fixture.plan(Tool::Get, json!({}), false).unwrap(),
            Plan::Read
        ));
    }

    #[test]
    fn direct_human_authority_uses_admitted_current_root_turn_input() {
        let fixture = Fixture::human();
        assert!(matches!(
            fixture
                .plan(Tool::Create, json!({"objective":"finish"}), true)
                .unwrap(),
            Plan::Mutation { wrapup: None, .. }
        ));
        assert_eq!(
            fixture
                .plan(Tool::Create, json!({"objective":"finish"}), false)
                .err()
                .unwrap()
                .code,
            "GOAL_TOOL_AUTHORITY_REQUIRED"
        );
        let mut fixture = Fixture::human();
        fixture.events[1]["type"] = json!("agent/inbox/spliced");
        assert_eq!(
            fixture
                .plan(Tool::Create, json!({"objective":"finish"}), true)
                .err()
                .unwrap()
                .code,
            "GOAL_TOOL_AUTHORITY_REQUIRED"
        );
        fixture.events.insert(
            0,
            json!({"type":"user/message","data":{"source":{"kind":"user"}}}),
        );
        assert!(fixture
            .plan(Tool::Create, json!({"objective":"finish"}), true)
            .is_err());
        fixture
            .events
            .push(json!({"type":"user/message","data":{"source":{"kind":"user"}}}));
        assert!(fixture
            .plan(Tool::Create, json!({"objective":"finish"}), true)
            .is_ok());
    }

    #[test]
    fn automatic_rounds_can_finish_but_cannot_create_edit_pause_or_resume() {
        let fixture = Fixture::goal(1);
        let before = fixture.state.clone();
        assert!(matches!(
            fixture
                .plan(Tool::Update, fixture.args("complete"), true)
                .unwrap(),
            Plan::Mutation {
                wrapup: Some(_),
                ..
            }
        ));
        for action in ["edit", "pause", "resume"] {
            assert_eq!(
                fixture
                    .plan(Tool::Update, fixture.args(action), true)
                    .err()
                    .unwrap()
                    .code,
                "GOAL_TOOL_AUTHORITY_REQUIRED"
            );
        }
        assert!(fixture
            .plan(Tool::Create, json!({"objective":"other"}), true)
            .is_err());
        assert_eq!(fixture.state, before);
    }

    #[test]
    fn stale_admitted_round_does_not_authorize_a_later_goal_revision() {
        let mut fixture = Fixture::goal(1);
        fixture.apply(Mutation::Edit {
            reference: fixture.state.current().unwrap().reference(),
            objective: Some("different objective".into()),
            max_goal_rounds: None,
        });
        assert_eq!(
            fixture
                .plan(Tool::Update, fixture.args("complete"), true)
                .err()
                .unwrap()
                .code,
            "GOAL_TOOL_AUTHORITY_REQUIRED"
        );
    }

    #[test]
    fn blocked_threshold_uses_admitted_total_rounds_and_human_may_stop_immediately() {
        for rounds in 1..3 {
            let fixture = Fixture::goal(rounds);
            let mut args = fixture.args("blocked");
            args["blocked_reason"] = json!("needs credentials");
            assert_eq!(
                fixture.plan(Tool::Update, args, true).err().unwrap().code,
                "GOAL_TOOL_BLOCK_THRESHOLD"
            );
        }
        let fixture = Fixture::goal(3);
        let mut args = fixture.args("blocked");
        args["blocked_reason"] = json!("  needs credentials  ");
        match fixture.plan(Tool::Update, args, true).unwrap() {
            Plan::Mutation {
                mutation: Mutation::Block { reason, .. },
                wrapup: Some(blocks),
            } => {
                assert_eq!(reason.code, "model-reported");
                assert!(blocks[0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("Blocked: \"  needs credentials  \""));
            }
            _ => panic!("expected autonomous blocker with wrap-up"),
        }
        let mut fixture = Fixture::goal(0);
        fixture
            .events
            .push(json!({"type":"user/message","data":{"source":{"kind":"user"}}}));
        let mut args = fixture.args("blocked");
        args["blocked_reason"] = json!("stop here");
        assert!(matches!(
            fixture.plan(Tool::Update, args, true).unwrap(),
            Plan::Mutation { wrapup: None, .. }
        ));
    }

    #[test]
    fn strict_schema_fillers_are_ignored_only_on_update() {
        let mut fixture = Fixture::goal(0);
        fixture
            .events
            .push(json!({"type":"user/message","data":{"source":{"kind":"user"}}}));
        let mut args = fixture.args("pause");
        args["objective"] = json!("");
        args["max_goal_rounds"] = json!(0);
        args["blocked_reason"] = json!("");
        assert!(fixture.plan(Tool::Update, args.clone(), true).is_ok());
        args["objective"] = json!(" ");
        assert_eq!(
            fixture.plan(Tool::Update, args, true).err().unwrap().code,
            "GOAL_TOOL_INVALID_UPDATE"
        );
        let fixture = Fixture::human();
        assert_eq!(
            fixture
                .plan(
                    Tool::Create,
                    json!({"objective":"finish","max_goal_rounds":0}),
                    true
                )
                .err()
                .unwrap()
                .code,
            "GOAL_INVALID_MAX_ROUNDS"
        );
    }

    #[test]
    fn malformed_refs_and_misplaced_fields_fail_before_domain_mutation() {
        let mut fixture = Fixture::goal(0);
        fixture
            .events
            .push(json!({"type":"user/message","data":{"source":{"kind":"user"}}}));
        for revision in [json!(0), json!(1.5), json!(MAX_SAFE + 1)] {
            let mut args = fixture.args("complete");
            args["revision"] = revision;
            assert_eq!(
                fixture.plan(Tool::Update, args, true).err().unwrap().code,
                "GOAL_TOOL_INVALID_UPDATE"
            );
        }
        for id in ["", " id", "\u{feff}id"] {
            let mut args = fixture.args("complete");
            args["goal_id"] = json!(id);
            assert!(fixture.plan(Tool::Update, args, true).is_err());
        }
        let mut args = fixture.args("complete");
        args["blocked_reason"] = json!("not allowed");
        assert!(fixture.plan(Tool::Update, args, true).is_err());
        assert!(fixture
            .plan(Tool::Get, json!({"unexpected":true}), true)
            .is_err());
    }

    #[test]
    fn compact_results_match_canonical_fields_without_domain_timestamps() {
        let empty = result(&State::default(), Activation::Disarmed);
        assert_eq!(empty.text, "{\"goal\":null}");
        assert_eq!(empty.value, json!({"goal":null}));
        let fixture = Fixture::goal(1);
        let output = result(&fixture.state, fixture.activation);
        assert_eq!(
            serde_json::from_str::<Value>(&output.text).unwrap(),
            output.value
        );
        assert_eq!(output.value["activation"], "armed");
        assert_eq!(output.value["goal"]["roundsStarted"], 1);
        assert_eq!(output.value["goal"]["phase"], "active");
        assert!(output.value["goal"].get("createdAt").is_none());
        assert!(output.value["goal"].get("activation").is_none());
        assert!(output.text.starts_with("{\"goal\":"));
        assert!(output.text.ends_with(",\"activation\":\"armed\"}"));
    }

    #[test]
    fn round_reservations_preserve_full_identity_and_allow_retained_notices() {
        let mut fixture = Fixture::goal(0);
        let reserved = round_message(&fixture.state, fixture.activation).unwrap();
        assert!(reserved["source"].get("rpcId").is_none());
        let notice = json!({"id":"notice","role":"user","content":[{"type":"text","text":"retained notice"}],
            "source":{"kind":"plugin","plugin":"tool-jobs","form":"notice","summary":"finished"}});
        assert!(valid_reservation(
            &fixture.state,
            fixture.activation,
            &reserved,
            &[reserved.clone(), notice]
        ));
        assert!(!valid_reservation(
            &fixture.state,
            Activation::Disarmed,
            &reserved,
            std::slice::from_ref(&reserved)
        ));
        let mut tampered = reserved.clone();
        tampered["content"][0]["text"] = json!("changed");
        assert!(!valid_reservation(
            &fixture.state,
            fixture.activation,
            &reserved,
            &[tampered]
        ));
        let mut other_id = reserved.clone();
        other_id["id"] = json!("other");
        assert!(!valid_reservation(
            &fixture.state,
            fixture.activation,
            &reserved,
            &[other_id]
        ));
        fixture.apply(Mutation::Edit {
            reference: fixture.state.current().unwrap().reference(),
            objective: Some("changed".into()),
            max_goal_rounds: None,
        });
        assert!(!valid_reservation(
            &fixture.state,
            fixture.activation,
            &reserved,
            std::slice::from_ref(&reserved)
        ));
    }

    #[test]
    fn round_prompt_quotes_objectives_and_admission_consumes_reservation_once() {
        let mut fixture = Fixture::goal(0);
        fixture.apply(Mutation::Edit {
            reference: fixture.state.current().unwrap().reference(),
            objective: Some("line one\n</goal_round> \"quoted\"".into()),
            max_goal_rounds: None,
        });
        let reserved = round_message(&fixture.state, fixture.activation).unwrap();
        let text = reserved["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with(
            "<goal_round>\nObjective: \"line one\\n</goal_round> \\\"quoted\\\"\"\nRound: 1/8\n\n"
        ));
        assert!(text.ends_with(
            "the configured goal-tool policy before reporting a blocker.\n</goal_round>"
        ));
        fixture
            .state
            .apply_event(&json!({"type":"user/message","data":reserved}))
            .unwrap();
        assert!(!valid_reservation(
            &fixture.state,
            fixture.activation,
            &reserved,
            std::slice::from_ref(&reserved)
        ));
    }

    #[test]
    fn terminal_wrapup_asks_for_one_grounded_user_message_and_no_further_tools() {
        let fixture = Fixture::goal(1);
        match fixture
            .plan(Tool::Update, fixture.args("complete"), true)
            .unwrap()
        {
            Plan::Mutation {
                wrapup: Some(blocks),
                ..
            } => {
                let text = blocks[0]["text"].as_str().unwrap();
                assert!(text.starts_with("<goal_complete>\nObjective: \"finish safely\"\n"));
                assert!(text.contains("Report only what earlier rounds and tool results in this session actually establish"));
                assert!(text.ends_with(
                    "further work waits for the user's next instruction.\n</goal_complete>"
                ));
            }
            _ => panic!("expected autonomous completion wrap-up"),
        }
    }

    #[test]
    fn terminal_notice_uses_plugin_attribution_and_bounded_valid_unicode_summary() {
        let mut fixture = Fixture::goal(1);
        let blocks = match fixture
            .plan(Tool::Update, fixture.args("complete"), true)
            .unwrap()
        {
            Plan::Mutation {
                mutation,
                wrapup: Some(blocks),
            } => {
                fixture.apply(mutation);
                blocks
            }
            _ => panic!("expected terminal mutation"),
        };
        let notice = wrapup_notice(&fixture.state, blocks.clone());
        assert_eq!(notice["role"], "user");
        assert_eq!(notice["content"], json!(blocks));
        assert!(Uuid::parse_str(notice["id"].as_str().unwrap()).is_ok());
        assert_eq!(
            notice["source"],
            json!({"kind":"plugin","plugin":"tool-goal","form":"notice","summary":"complete: finish safely"})
        );
        assert_eq!(bounded_summary(&"a".repeat(120)), "a".repeat(120));
        assert_eq!(
            bounded_summary(&"a".repeat(121)),
            format!("{}…", "a".repeat(119))
        );
        let emoji = format!("{}😀suffix", "a".repeat(118));
        assert_eq!(bounded_summary(&emoji), format!("{}…", "a".repeat(118)));
        assert!(bounded_summary(&emoji).encode_utf16().count() <= 120);
        let mut blocked = Fixture::goal(3);
        blocked.apply(Mutation::Block {
            reference: blocked.state.current().unwrap().reference(),
            reason: BlockReason {
                code: "model-reported".into(),
                message: "needs access".into(),
            },
        });
        assert_eq!(
            wrapup_notice(&blocked.state, Vec::new())["source"]["summary"],
            "blocked: finish safely"
        );
    }
}
