//! Durable goal mutations and strict replay, separate from live continuation authority.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use std::{collections::HashSet, fmt};
use uuid::Uuid;

const MAX_SAFE: u64 = 9_007_199_254_740_991;
pub(super) const NAMESPACE: &str = "goal";

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub(super) struct GoalId(String);

impl<'de> Deserialize<'de> for GoalId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        if id.is_empty() {
            return Err(serde::de::Error::custom("goal id must be non-empty"));
        }
        Ok(Self(id))
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Ref {
    pub id: GoalId,
    #[serde(deserialize_with = "positive")]
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Phase {
    Active,
    Paused,
    Blocked,
    Complete,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BlockReason {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Snapshot {
    pub id: GoalId,
    #[serde(deserialize_with = "positive")]
    pub revision: u64,
    pub objective: String,
    pub phase: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<BlockReason>,
    #[serde(deserialize_with = "positive")]
    pub max_goal_rounds: u64,
}

impl Snapshot {
    pub fn reference(&self) -> Ref {
        Ref {
            id: self.id.clone(),
            revision: self.revision,
        }
    }
}

/// Exact live-agent authority; every restored or forked lifecycle starts disarmed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Activation {
    Armed,
    #[default]
    Disarmed,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct View {
    #[serde(flatten)]
    pub goal: Snapshot,
    pub rounds_started: u64,
    pub created_at: u64,
    pub updated_at: u64,
    pub activation: Activation,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Projection {
    pub goal: Snapshot,
    pub rounds_started: u64,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Config {
    pub default_max_goal_rounds: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_max_goal_rounds: 256,
        }
    }
}

impl Config {
    pub fn defaults() -> Value {
        json!({"defaultMaxGoalRounds":Self::default().default_max_goal_rounds})
    }

    pub fn schema() -> Value {
        json!({"defaultMaxGoalRounds":{"type":"number","min":1,"max":MAX_SAFE,"step":1}})
    }

    pub fn parse(value: &Value) -> Result<Self, Error> {
        let object = value.as_object().ok_or_else(|| {
            Error::new("GOAL_INVALID_MAX_ROUNDS", "goal settings must be a mapping")
        })?;
        if object.keys().any(|key| key != "defaultMaxGoalRounds") {
            return Err(Error::new(
                "GOAL_INVALID_MAX_ROUNDS",
                "unknown goal setting",
            ));
        }
        let cap = match object.get("defaultMaxGoalRounds") {
            None => Self::default().default_max_goal_rounds,
            Some(value) => integer(value, false).map_err(|_| invalid_cap())?,
        };
        Ok(Self {
            default_max_goal_rounds: cap,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Operation {
    Create,
    Edit,
    Pause,
    Resume,
    Complete,
    Block,
    Clear,
}

pub(super) enum Mutation {
    Create {
        objective: String,
        max_goal_rounds: Option<u64>,
    },
    Edit {
        reference: Ref,
        objective: Option<String>,
        max_goal_rounds: Option<u64>,
    },
    Pause {
        reference: Ref,
    },
    Resume {
        reference: Ref,
    },
    Complete {
        reference: Ref,
    },
    Block {
        reference: Ref,
        reason: BlockReason,
    },
    Clear {
        reference: Ref,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Change {
    Snapshot {
        operation: Operation,
        goal: Snapshot,
        rounds_started: u64,
        created_at: u64,
        updated_at: u64,
    },
    Clear {
        cleared: Ref,
        cleared_at: u64,
    },
}

/// Prepared rows have no effect until the owning Chat writer commits them.
pub(super) struct Prepared {
    data: Value,
    change: Change,
    before: State,
    activation_before: Activation,
    effect: Option<Activation>,
}

impl Prepared {
    pub fn data(&self) -> &Value {
        &self.data
    }
    pub fn reference(&self) -> Ref {
        self.change.reference()
    }
    /// Apply this effect only to the exact live agent after durable append succeeds.
    pub fn activation_effect(&self) -> Option<Activation> {
        self.effect
    }
    /// Recheck after any awaited work, before appending the candidate row.
    pub fn check_before_append(&self, state: &State, activation: Activation) -> Result<(), Error> {
        if state != &self.before || activation != self.activation_before {
            return Err(Error::new(
                "GOAL_STALE_REVISION",
                "goal changed while preparing its mutation",
            ));
        }
        Ok(())
    }
}

/// Contains durable facts only; cloning a Writer/Context cannot arm continuation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct State {
    goal: Option<Snapshot>,
    rounds_started: u64,
    created_at: Option<u64>,
    updated_at: Option<u64>,
    last_ref: Option<Ref>,
    seen_ids: HashSet<GoalId>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RoundSource {
    kind: String,
    pub goal_id: GoalId,
    #[serde(deserialize_with = "positive")]
    pub revision: u64,
    #[serde(deserialize_with = "positive")]
    pub round: u64,
}

impl State {
    pub fn current(&self) -> Option<&Snapshot> {
        self.goal.as_ref()
    }

    pub fn projection(&self) -> Option<Projection> {
        Some(Projection {
            goal: self.goal.clone()?,
            rounds_started: self.rounds_started,
            created_at: self.created_at.expect("current goal has creation time"),
            updated_at: self.updated_at.expect("current goal has update time"),
        })
    }

    pub fn view(&self, activation: Activation) -> Option<View> {
        self.projection().map(|value| View {
            goal: value.goal,
            rounds_started: value.rounds_started,
            created_at: value.created_at,
            updated_at: value.updated_at,
            activation,
        })
    }

    /// Reservation data only; the driver must recheck competing input and commit user/message.
    pub fn next_round(&self, activation: Activation) -> Option<RoundSource> {
        let goal = self.goal.as_ref()?;
        if activation != Activation::Armed
            || goal.phase != Phase::Active
            || self.rounds_started >= goal.max_goal_rounds
        {
            return None;
        }
        Some(RoundSource {
            kind: "goal".into(),
            goal_id: goal.id.clone(),
            revision: goal.revision,
            round: self.rounds_started + 1,
        })
    }

    pub fn prepare(
        &self,
        mutation: Mutation,
        config: &Config,
        activation: Activation,
        now_ms: u64,
    ) -> Result<Prepared, Error> {
        if now_ms > MAX_SAFE {
            return Err(transition("goal timestamp exceeds the safe integer range"));
        }
        let (change, effect) = match mutation {
            Mutation::Create {
                objective,
                max_goal_rounds,
            } => {
                if self
                    .goal
                    .as_ref()
                    .is_some_and(|goal| goal.phase != Phase::Complete)
                {
                    return Err(Error::new(
                        "GOAL_ALREADY_EXISTS",
                        "an unfinished goal already exists; edit, resume or clear it",
                    ));
                }
                let goal = Snapshot {
                    id: GoalId(format!("goal-{}", Uuid::new_v4())),
                    revision: 1,
                    objective: objective_text(&objective)?,
                    phase: Phase::Active,
                    blocked_reason: None,
                    max_goal_rounds: cap(max_goal_rounds.unwrap_or(config.default_max_goal_rounds))?,
                };
                (
                    Change::Snapshot {
                        operation: Operation::Create,
                        goal,
                        rounds_started: 0,
                        created_at: now_ms,
                        updated_at: now_ms,
                    },
                    Some(Activation::Armed),
                )
            }
            mutation => {
                let reference = match &mutation {
                    Mutation::Edit { reference, .. }
                    | Mutation::Pause { reference }
                    | Mutation::Resume { reference }
                    | Mutation::Complete { reference }
                    | Mutation::Block { reference, .. }
                    | Mutation::Clear { reference } => reference,
                    Mutation::Create { .. } => unreachable!(),
                };
                let current = self.expect_current(reference)?;
                let revision = current
                    .revision
                    .checked_add(1)
                    .filter(|value| *value <= MAX_SAFE)
                    .ok_or_else(|| transition("goal revision exceeds the safe integer range"))?;
                let time = now_ms.max(self.updated_at.expect("current goal has update time"));
                if matches!(&mutation, Mutation::Clear { .. }) {
                    (
                        Change::Clear {
                            cleared: Ref {
                                id: current.id.clone(),
                                revision,
                            },
                            cleared_at: time,
                        },
                        Some(Activation::Disarmed),
                    )
                } else {
                    let mut goal = current.clone();
                    goal.revision = revision;
                    let (operation, effect) = match mutation {
                        Mutation::Edit {
                            objective,
                            max_goal_rounds,
                            ..
                        } => {
                            if objective.is_none() && max_goal_rounds.is_none() {
                                return Err(Error::new(
                                    "GOAL_INVALID_EDIT",
                                    "goal edit requires objective and/or maxGoalRounds",
                                ));
                            }
                            if let Some(objective) = objective {
                                goal.objective = objective_text(&objective)?;
                            }
                            if let Some(value) = max_goal_rounds {
                                goal.max_goal_rounds = cap(value)?;
                            }
                            (Operation::Edit, None)
                        }
                        Mutation::Pause { .. } => {
                            if current.phase != Phase::Active {
                                return Err(transition("only an active goal can be paused"));
                            }
                            goal.phase = Phase::Paused;
                            goal.blocked_reason = None;
                            (Operation::Pause, Some(Activation::Disarmed))
                        }
                        Mutation::Resume { .. } => {
                            if current.phase == Phase::Complete
                                || (current.phase == Phase::Active
                                    && activation == Activation::Armed)
                                || self.rounds_started >= current.max_goal_rounds
                            {
                                return Err(transition("goal cannot resume from its current phase, activation or exhausted round budget"));
                            }
                            goal.phase = Phase::Active;
                            goal.blocked_reason = None;
                            (Operation::Resume, Some(Activation::Armed))
                        }
                        Mutation::Complete { .. } => {
                            if current.phase == Phase::Complete {
                                return Err(transition("goal is already complete"));
                            }
                            goal.phase = Phase::Complete;
                            goal.blocked_reason = None;
                            (Operation::Complete, Some(Activation::Disarmed))
                        }
                        Mutation::Block { reason, .. } => {
                            if current.phase != Phase::Active {
                                return Err(transition("only an active goal can be blocked"));
                            }
                            goal.phase = Phase::Blocked;
                            goal.blocked_reason = Some(normalize_reason(reason)?);
                            (Operation::Block, Some(Activation::Disarmed))
                        }
                        Mutation::Create { .. } | Mutation::Clear { .. } => unreachable!(),
                    };
                    (
                        Change::Snapshot {
                            operation,
                            goal,
                            rounds_started: self.rounds_started,
                            created_at: self.created_at.expect("current goal has creation time"),
                            updated_at: time,
                        },
                        effect,
                    )
                }
            }
        };
        self.validate_change(&change)?;
        Ok(Prepared {
            data: change.data(),
            change,
            before: self.clone(),
            activation_before: activation,
            effect,
        })
    }

    fn expect_current(&self, reference: &Ref) -> Result<&Snapshot, Error> {
        let goal = self
            .goal
            .as_ref()
            .ok_or_else(|| Error::new("GOAL_NOT_FOUND", "no current goal"))?;
        if reference.id != goal.id || reference.revision != goal.revision {
            return Err(Error::new(
                "GOAL_STALE_REVISION",
                "goal id or revision is stale",
            ));
        }
        Ok(goal)
    }

    /// Validate a committed event before changing any durable goal facts.
    pub fn apply_event(&mut self, event: &Value) -> Result<(), Error> {
        match event["type"].as_str() {
            Some("goal/change") => {
                let change = Change::decode(&event["data"])?;
                self.validate_change(&change)?;
                self.last_ref = Some(change.reference());
                match change {
                    Change::Clear { .. } => {
                        self.goal = None;
                        self.rounds_started = 0;
                        self.created_at = None;
                        self.updated_at = None;
                    }
                    Change::Snapshot {
                        operation,
                        goal,
                        rounds_started,
                        created_at,
                        updated_at,
                    } => {
                        if operation == Operation::Create {
                            self.seen_ids.insert(goal.id.clone());
                        }
                        self.goal = Some(goal);
                        self.rounds_started = rounds_started;
                        self.created_at = Some(created_at);
                        self.updated_at = Some(updated_at);
                    }
                }
            }
            Some("user/message") => {
                if let Some(source) = decode_round_source(&event["data"]["source"])? {
                    let goal = self
                        .goal
                        .as_ref()
                        .ok_or_else(|| corrupt("goal round requires a current active goal"))?;
                    if goal.phase != Phase::Active
                        || source.goal_id != goal.id
                        || source.revision != goal.revision
                        || Some(source.round) != self.rounds_started.checked_add(1)
                        || source.round > goal.max_goal_rounds
                    {
                        return Err(corrupt(
                            "goal round is not the next admitted round of the active revision",
                        ));
                    }
                    self.rounds_started = source.round;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn validate_change(&self, change: &Change) -> Result<(), Error> {
        match change {
            Change::Clear {
                cleared,
                cleared_at,
            } => {
                let current = self
                    .goal
                    .as_ref()
                    .ok_or_else(|| corrupt("goal clear requires a current goal"))?;
                next_revision(current, cleared)?;
                if *cleared_at < self.updated_at.expect("current goal has update time") {
                    return Err(corrupt("goal clear timestamp regressed"));
                }
            }
            Change::Snapshot {
                operation: Operation::Create,
                goal,
                rounds_started,
                ..
            } => {
                if goal.revision != 1
                    || goal.phase != Phase::Active
                    || *rounds_started != 0
                    || self
                        .goal
                        .as_ref()
                        .is_some_and(|current| current.phase != Phase::Complete)
                    || self.seen_ids.contains(&goal.id)
                {
                    return Err(corrupt(
                        "goal create requires a fresh active revision-one goal with zero rounds",
                    ));
                }
            }
            Change::Snapshot {
                operation,
                goal,
                rounds_started,
                created_at,
                updated_at,
            } => {
                let current = self
                    .goal
                    .as_ref()
                    .ok_or_else(|| corrupt("goal mutation requires a current goal"))?;
                next_revision(current, &goal.reference())?;
                if Some(*created_at) != self.created_at
                    || Some(*updated_at) < self.updated_at
                    || *rounds_started != self.rounds_started
                {
                    return Err(corrupt(
                        "goal mutation changed counters or regressed timestamps",
                    ));
                }
                if *operation != Operation::Edit
                    && (goal.objective != current.objective
                        || goal.max_goal_rounds != current.max_goal_rounds)
                {
                    return Err(corrupt("only goal edit can change objective or round cap"));
                }
                let valid = match operation {
                    Operation::Edit => {
                        goal.phase == current.phase && goal.blocked_reason == current.blocked_reason
                    }
                    Operation::Pause => {
                        current.phase == Phase::Active && goal.phase == Phase::Paused
                    }
                    Operation::Resume => {
                        current.phase != Phase::Complete
                            && goal.phase == Phase::Active
                            && self.rounds_started < goal.max_goal_rounds
                    }
                    Operation::Complete => {
                        current.phase != Phase::Complete && goal.phase == Phase::Complete
                    }
                    Operation::Block => {
                        current.phase == Phase::Active && goal.phase == Phase::Blocked
                    }
                    Operation::Create | Operation::Clear => false,
                };
                if !valid {
                    return Err(corrupt("invalid goal lifecycle transition"));
                }
            }
        }
        Ok(())
    }
}

/// Incremental durable replay stops at the first corrupt event without advancing its cursor.
#[derive(Default)]
pub(super) struct Replay {
    pub state: State,
    pub projection: Option<Projection>,
    cursor: usize,
}

impl Replay {
    pub fn restore(events: &[Value]) -> Result<Self, Error> {
        let mut replay = Self::default();
        replay.sync(events)?;
        Ok(replay)
    }
    pub fn sync(&mut self, events: &[Value]) -> Result<(), Error> {
        if events.len() < self.cursor {
            return Err(corrupt("goal replay history was shortened"));
        }
        while self.cursor < events.len() {
            self.state.apply_event(&events[self.cursor])?;
            if events[self.cursor]["type"] == "goal/change" {
                self.projection = self.state.projection();
            }
            self.cursor += 1;
        }
        Ok(())
    }
}

pub(super) fn decode_round_source(value: &Value) -> Result<Option<RoundSource>, Error> {
    if value["kind"] != "goal" {
        return Ok(None);
    }
    serde_json::from_value(value.clone())
        .map(Some)
        .map_err(|error| corrupt(format!("invalid goal message source: {error}")))
}

impl Change {
    fn reference(&self) -> Ref {
        match self {
            Self::Snapshot { goal, .. } => goal.reference(),
            Self::Clear { cleared, .. } => cleared.clone(),
        }
    }
    fn data(&self) -> Value {
        match self {
            Self::Clear {
                cleared,
                cleared_at,
            } => {
                json!({"kind":"goal/change","version":1,"operation":"clear","cleared":cleared,"clearedAt":cleared_at})
            }
            Self::Snapshot {
                operation,
                goal,
                rounds_started,
                created_at,
                updated_at,
            } => json!({"kind":"goal/change","version":1,"operation":operation,
                "goal":goal,"roundsStarted":rounds_started,"createdAt":created_at,"updatedAt":updated_at}),
        }
    }

    fn decode(value: &Value) -> Result<Self, Error> {
        if value["kind"] != "goal/change" || integer(&value["version"], false)? != 1 {
            return Err(corrupt("unsupported goal change kind or version"));
        }
        let operation: Operation = serde_json::from_value(value["operation"].clone())
            .map_err(|_| corrupt("invalid goal operation"))?;
        if operation == Operation::Clear {
            exact_fields(
                value,
                &["kind", "version", "operation", "cleared", "clearedAt"],
            )?;
            return Ok(Self::Clear {
                cleared: serde_json::from_value(value["cleared"].clone())
                    .map_err(|error| corrupt(format!("invalid clear ref: {error}")))?,
                cleared_at: integer(&value["clearedAt"], true)?,
            });
        }
        exact_fields(
            value,
            &[
                "kind",
                "version",
                "operation",
                "goal",
                "roundsStarted",
                "createdAt",
                "updatedAt",
            ],
        )?;
        let mut fields = vec!["id", "revision", "objective", "phase", "maxGoalRounds"];
        if value["goal"]["phase"] == "blocked" {
            fields.push("blockedReason");
        }
        exact_fields(&value["goal"], &fields)?;
        let goal: Snapshot = serde_json::from_value(value["goal"].clone())
            .map_err(|error| corrupt(format!("invalid goal snapshot: {error}")))?;
        if trimmed(&goal.objective).is_empty() || trimmed(&goal.objective) != goal.objective {
            return Err(corrupt("goal objective is not normalized"));
        }
        if let Some(reason) = &goal.blocked_reason {
            if !valid_code(&reason.code)
                || trimmed(&reason.message).is_empty()
                || trimmed(&reason.message) != reason.message
            {
                return Err(corrupt("goal blocker reason is not canonical"));
            }
        } else if goal.phase == Phase::Blocked {
            return Err(corrupt("blocked goal lacks its reason"));
        }
        let created_at = integer(&value["createdAt"], true)?;
        let updated_at = integer(&value["updatedAt"], true)?;
        if updated_at < created_at {
            return Err(corrupt("goal update precedes creation"));
        }
        Ok(Self::Snapshot {
            operation,
            goal,
            rounds_started: integer(&value["roundsStarted"], true)?,
            created_at,
            updated_at,
        })
    }
}

fn exact_fields(value: &Value, fields: &[&str]) -> Result<(), Error> {
    let object = value
        .as_object()
        .ok_or_else(|| corrupt("goal payload must be a mapping"))?;
    if object.len() != fields.len() || object.keys().any(|key| !fields.contains(&key.as_str())) {
        return Err(corrupt("goal payload has unexpected or missing fields"));
    }
    Ok(())
}

fn integer(value: &Value, zero: bool) -> Result<u64, Error> {
    let number = value
        .as_u64()
        .filter(|value| *value <= MAX_SAFE)
        .or_else(|| {
            value
                .as_f64()
                .filter(|value| {
                    value.is_finite()
                        && value.fract() == 0.0
                        && *value >= 0.0
                        && *value <= MAX_SAFE as f64
                })
                .map(|value| value as u64)
        });
    number
        .filter(|value| zero || *value > 0)
        .ok_or_else(|| corrupt("goal number must be a safe integer in range"))
}

fn positive<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    integer(&Value::deserialize(deserializer)?, false).map_err(serde::de::Error::custom)
}

fn next_revision(current: &Snapshot, reference: &Ref) -> Result<(), Error> {
    if reference.id != current.id || Some(reference.revision) != current.revision.checked_add(1) {
        return Err(corrupt(
            "goal mutation must advance the current id by exactly one revision",
        ));
    }
    Ok(())
}

fn cap(value: u64) -> Result<u64, Error> {
    if value == 0 || value > MAX_SAFE {
        Err(invalid_cap())
    } else {
        Ok(value)
    }
}
fn invalid_cap() -> Error {
    Error::new(
        "GOAL_INVALID_MAX_ROUNDS",
        "maxGoalRounds must be a positive safe integer",
    )
}
fn objective_text(value: &str) -> Result<String, Error> {
    let objective = trimmed(value);
    if objective.is_empty() {
        return Err(Error::new(
            "GOAL_INVALID_OBJECTIVE",
            "goal objective must be non-empty",
        ));
    }
    Ok(objective.to_owned())
}

fn valid_code(value: &str) -> bool {
    value.split('-').enumerate().all(|(index, part)| {
        !part.is_empty()
            && (index != 0 || part.as_bytes()[0].is_ascii_lowercase())
            && part
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    })
}

fn normalize_reason(mut reason: BlockReason) -> Result<BlockReason, Error> {
    if !valid_code(&reason.code) || trimmed(&reason.message).is_empty() {
        return Err(Error::new(
            "GOAL_INVALID_BLOCK_REASON",
            "goal blocker requires a lower-kebab-case code and non-empty message",
        ));
    }
    reason.message = trimmed(&reason.message).to_owned();
    Ok(reason)
}

// JavaScript trim includes BOM and excludes NEL; Rust str::trim does the reverse.
fn trimmed(value: &str) -> &str {
    value.trim_matches(|ch| {
        matches!(ch,
        '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' |
        '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' |
        '\u{205f}' | '\u{3000}' | '\u{feff}')
    })
}

fn transition(message: impl Into<String>) -> Error {
    Error::new("GOAL_INVALID_TRANSITION", message)
}
fn corrupt(message: impl Into<String>) -> Error {
    Error::new("GOAL_CORRUPT_HISTORY", message)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn event(data: Value) -> Value {
        json!({"type":"goal/change","data":data})
    }
    fn create(objective: &str, cap: Option<u64>) -> Mutation {
        Mutation::Create {
            objective: objective.into(),
            max_goal_rounds: cap,
        }
    }
    fn reference(state: &State) -> Ref {
        state.current().unwrap().reference()
    }

    fn commit(
        state: &mut State,
        activation: &mut Activation,
        mutation: Mutation,
        time: u64,
    ) -> Prepared {
        let prepared = state
            .prepare(mutation, &Config::default(), *activation, time)
            .unwrap();
        prepared.check_before_append(state, *activation).unwrap();
        state.apply_event(&event(prepared.data().clone())).unwrap();
        if let Some(effect) = prepared.activation_effect() {
            *activation = effect;
        }
        prepared
    }

    fn started(cap: Option<u64>) -> (State, Activation, Prepared) {
        let mut state = State::default();
        let mut activation = Activation::default();
        let prepared = commit(
            &mut state,
            &mut activation,
            create("  finish safely  ", cap),
            100,
        );
        (state, activation, prepared)
    }

    #[test]
    fn creation_is_prepared_without_mutation_and_has_canonical_wire_fields() {
        let mut state = State::default();
        let prepared = state
            .prepare(
                create("  objective  ", None),
                &Config::default(),
                Activation::Disarmed,
                12,
            )
            .unwrap();
        assert!(state.current().is_none());
        assert_eq!(prepared.data()["operation"], "create");
        assert_eq!(prepared.reference().revision, 1);
        assert_eq!(prepared.activation_effect(), Some(Activation::Armed));
        let data = prepared.data();
        assert_eq!(data["kind"], "goal/change");
        assert_eq!(data["version"], 1);
        assert_eq!(data["goal"]["objective"], "objective");
        assert_eq!(data["goal"]["maxGoalRounds"], 256);
        assert_eq!(data["roundsStarted"], 0);
        assert!(data["goal"].get("activation").is_none());
        state.apply_event(&event(data.clone())).unwrap();
        assert_eq!(
            state.view(Activation::Disarmed).unwrap().activation,
            Activation::Disarmed
        );
        assert!(serde_json::to_value(state.projection())
            .unwrap()
            .get("activation")
            .is_none());
    }

    #[test]
    fn settings_and_requests_require_positive_safe_round_caps() {
        assert_eq!(objective_text("\u{feff} task \u{feff}").unwrap(), "task");
        assert_eq!(
            objective_text("\u{0085}task\u{0085}").unwrap(),
            "\u{0085}task\u{0085}"
        );
        assert_eq!(
            Config::parse(&json!({})).unwrap().default_max_goal_rounds,
            256
        );
        assert_eq!(
            Config::parse(&json!({"defaultMaxGoalRounds":1.0}))
                .unwrap()
                .default_max_goal_rounds,
            1
        );
        for value in [
            json!(0),
            json!(-1),
            json!(1.5),
            json!("2"),
            Value::Null,
            json!(MAX_SAFE + 1),
        ] {
            assert_eq!(
                Config::parse(&json!({"defaultMaxGoalRounds":value}))
                    .err()
                    .unwrap()
                    .code,
                "GOAL_INVALID_MAX_ROUNDS"
            );
        }
        assert!(Config::parse(&json!({"unknown":1})).is_err());
        let state = State::default();
        for value in [0, MAX_SAFE + 1] {
            assert_eq!(
                state
                    .prepare(
                        create("x", Some(value)),
                        &Config::default(),
                        Activation::Disarmed,
                        0
                    )
                    .err()
                    .unwrap()
                    .code,
                "GOAL_INVALID_MAX_ROUNDS"
            );
        }
        assert_eq!(
            state
                .prepare(
                    create(" \n ", None),
                    &Config::default(),
                    Activation::Disarmed,
                    0
                )
                .err()
                .unwrap()
                .code,
            "GOAL_INVALID_OBJECTIVE"
        );
    }

    #[test]
    fn lifecycle_mutations_preserve_identity_and_apply_only_post_commit_activation() {
        let (mut state, mut activation, _) = started(Some(8));
        let id = reference(&state).id;
        let edit = Mutation::Edit {
            reference: reference(&state),
            objective: Some("replacement".into()),
            max_goal_rounds: None,
        };
        assert_eq!(
            commit(&mut state, &mut activation, edit, 101).activation_effect(),
            None
        );
        let pause = Mutation::Pause {
            reference: reference(&state),
        };
        commit(&mut state, &mut activation, pause, 102);
        assert_eq!(state.current().unwrap().phase, Phase::Paused);
        assert_eq!(activation, Activation::Disarmed);
        let resume = Mutation::Resume {
            reference: reference(&state),
        };
        commit(&mut state, &mut activation, resume, 103);
        let block = Mutation::Block {
            reference: reference(&state),
            reason: BlockReason {
                code: "model-reported".into(),
                message: "  needs access  ".into(),
            },
        };
        commit(&mut state, &mut activation, block, 104);
        assert_eq!(
            state
                .current()
                .unwrap()
                .blocked_reason
                .as_ref()
                .unwrap()
                .message,
            "needs access"
        );
        let edit = Mutation::Edit {
            reference: reference(&state),
            objective: None,
            max_goal_rounds: Some(9),
        };
        commit(&mut state, &mut activation, edit, 105);
        assert_eq!(state.current().unwrap().phase, Phase::Blocked);
        assert!(state.current().unwrap().blocked_reason.is_some());
        assert_eq!(activation, Activation::Disarmed);
        let resume = Mutation::Resume {
            reference: reference(&state),
        };
        commit(&mut state, &mut activation, resume, 106);
        assert!(state.current().unwrap().blocked_reason.is_none());
        let complete = Mutation::Complete {
            reference: reference(&state),
        };
        commit(&mut state, &mut activation, complete, 107);
        assert_eq!(state.current().unwrap().phase, Phase::Complete);
        assert_eq!(activation, Activation::Disarmed);
        assert_eq!(reference(&state), Ref { id, revision: 8 });
    }

    #[test]
    fn stale_refs_and_prepared_round_or_activation_races_fail_before_append() {
        let (mut state, activation, _) = started(Some(3));
        let prepared = state
            .prepare(
                Mutation::Pause {
                    reference: reference(&state),
                },
                &Config::default(),
                activation,
                101,
            )
            .unwrap();
        assert_eq!(
            prepared
                .check_before_append(&state, Activation::Disarmed)
                .unwrap_err()
                .code,
            "GOAL_STALE_REVISION"
        );
        let source = state.next_round(activation).unwrap();
        state
            .apply_event(&json!({"type":"user/message","data":{"source":source}}))
            .unwrap();
        assert_eq!(
            prepared
                .check_before_append(&state, activation)
                .unwrap_err()
                .code,
            "GOAL_STALE_REVISION"
        );
        let mut stale = reference(&state);
        stale.revision += 1;
        assert_eq!(
            state
                .prepare(
                    Mutation::Clear { reference: stale },
                    &Config::default(),
                    activation,
                    102
                )
                .err()
                .unwrap()
                .code,
            "GOAL_STALE_REVISION"
        );
    }

    #[test]
    fn restore_retains_durable_state_and_requires_explicit_rearming() {
        let (state, activation, prepared) = started(Some(3));
        assert_eq!(activation, Activation::Armed);
        let replay = Replay::restore(&[event(prepared.data().clone())]).unwrap();
        assert_eq!(replay.state, state);
        let fresh_activation = Activation::default();
        assert!(replay.state.next_round(fresh_activation).is_none());
        let mutation = Mutation::Resume {
            reference: reference(&replay.state),
        };
        let rearm = replay
            .state
            .prepare(mutation, &Config::default(), fresh_activation, 101)
            .unwrap();
        assert_eq!(rearm.activation_effect(), Some(Activation::Armed));
        assert!(state
            .prepare(
                Mutation::Resume {
                    reference: reference(&state)
                },
                &Config::default(),
                activation,
                101
            )
            .is_err());
        let wire = serde_json::to_value(state.view(activation)).unwrap();
        assert!(wire.get("id").is_some());
        assert_eq!(wire["activation"], "armed");
        assert!(wire.get("goal").is_none());
    }

    #[test]
    fn round_count_changes_only_for_admitted_exact_sequential_goal_messages() {
        let (mut state, activation, _) = started(Some(2));
        let source = state.next_round(activation).unwrap();
        state
            .apply_event(&json!({"type":"agent/inbox/spliced","data":{"source":source}}))
            .unwrap();
        state
            .apply_event(&json!({"type":"user/message","data":{"source":{"kind":"user"}}}))
            .unwrap();
        assert_eq!(state.projection().unwrap().rounds_started, 0);
        let mut round_zero = json!({"type":"user/message","data":{"source":source}});
        round_zero["data"]["source"]["round"] = json!(0);
        assert!(state.apply_event(&round_zero).is_err());
        assert_eq!(state.projection().unwrap().rounds_started, 0);
        let round = json!({"type":"user/message","data":{"source":source}});
        state.apply_event(&round).unwrap();
        assert_eq!(state.projection().unwrap().rounds_started, 1);
        let before = state.clone();
        assert!(state.apply_event(&round).is_err());
        assert_eq!(state, before);
        let source = state.next_round(activation).unwrap();
        state
            .apply_event(&json!({"type":"user/message","data":{"source":source}}))
            .unwrap();
        assert!(state.next_round(activation).is_none());
        let mut over = round;
        over["data"]["source"]["round"] = json!(3);
        assert!(state.apply_event(&over).is_err());
    }

    #[test]
    fn stale_goal_rounds_do_not_advance_after_edit_pause_or_clear() {
        let (mut state, mut activation, _) = started(Some(3));
        let pending =
            json!({"type":"user/message","data":{"source":state.next_round(activation).unwrap()}});
        let edit = Mutation::Edit {
            reference: reference(&state),
            objective: Some("new".into()),
            max_goal_rounds: None,
        };
        commit(&mut state, &mut activation, edit, 101);
        assert!(state.apply_event(&pending).is_err());
        let pending =
            json!({"type":"user/message","data":{"source":state.next_round(activation).unwrap()}});
        let pause = Mutation::Pause {
            reference: reference(&state),
        };
        commit(&mut state, &mut activation, pause, 102);
        assert!(state.apply_event(&pending).is_err());
        let clear = Mutation::Clear {
            reference: reference(&state),
        };
        commit(&mut state, &mut activation, clear, 103);
        assert!(state.apply_event(&pending).is_err());
    }

    #[test]
    fn resume_requires_remaining_capacity_and_edit_can_raise_an_exhausted_cap() {
        let (mut state, mut activation, _) = started(Some(1));
        let round = state.next_round(activation).unwrap();
        state
            .apply_event(&json!({"type":"user/message","data":{"source":round}}))
            .unwrap();
        activation = Activation::Disarmed;
        assert!(state
            .prepare(
                Mutation::Resume {
                    reference: reference(&state)
                },
                &Config::default(),
                activation,
                101
            )
            .is_err());
        let edit = Mutation::Edit {
            reference: reference(&state),
            objective: None,
            max_goal_rounds: Some(2),
        };
        commit(&mut state, &mut activation, edit, 102);
        assert_eq!(state.projection().unwrap().rounds_started, 1);
        let resume = Mutation::Resume {
            reference: reference(&state),
        };
        commit(&mut state, &mut activation, resume, 103);
        assert_eq!(state.next_round(activation).unwrap().round, 2);
    }

    #[test]
    fn clear_retains_a_revisioned_tombstone_and_forbids_identity_reuse() {
        let (mut state, mut activation, original) = started(None);
        assert_eq!(
            state
                .prepare(create("other", None), &Config::default(), activation, 101)
                .err()
                .unwrap()
                .code,
            "GOAL_ALREADY_EXISTS"
        );
        let previous = reference(&state);
        let clear = Mutation::Clear {
            reference: previous.clone(),
        };
        let tombstone = commit(&mut state, &mut activation, clear, 101);
        assert!(state.projection().is_none());
        assert_eq!(state.last_ref.as_ref().unwrap().id, previous.id);
        assert_eq!(state.last_ref.as_ref().unwrap().revision, 2);
        assert_eq!(tombstone.data()["clearedAt"], 101);
        assert!(state.apply_event(&event(original.data().clone())).is_err());
        commit(&mut state, &mut activation, create("fresh", None), 102);
        assert_ne!(state.current().unwrap().id, previous.id);
    }

    #[test]
    fn completed_goal_can_be_replaced_without_reusing_its_history() {
        let (mut state, mut activation, _) = started(None);
        let old_id = reference(&state).id;
        let complete = Mutation::Complete {
            reference: reference(&state),
        };
        commit(&mut state, &mut activation, complete, 101);
        commit(
            &mut state,
            &mut activation,
            create("replacement", Some(5)),
            10,
        );
        assert_ne!(state.current().unwrap().id, old_id);
        let projection = state.projection().unwrap();
        assert_eq!(projection.created_at, 10);
        assert_eq!(projection.updated_at, 10);
        assert_eq!(projection.rounds_started, 0);
        assert_eq!(projection.goal.revision, 1);
    }

    #[test]
    fn mutation_times_clamp_backwards_wall_clocks_and_replay_rejects_regression() {
        let (mut state, mut activation, _) = started(None);
        let edit = Mutation::Edit {
            reference: reference(&state),
            objective: Some("edited".into()),
            max_goal_rounds: None,
        };
        commit(&mut state, &mut activation, edit, 90);
        assert_eq!(state.projection().unwrap().updated_at, 100);
        let clear = state
            .prepare(
                Mutation::Clear {
                    reference: reference(&state),
                },
                &Config::default(),
                activation,
                80,
            )
            .unwrap();
        assert_eq!(clear.data()["clearedAt"], 100);
        let mut bad = event(clear.data().clone());
        bad["data"]["clearedAt"] = json!(99);
        let before = state.clone();
        assert!(state.apply_event(&bad).is_err());
        assert_eq!(state, before);
    }

    #[test]
    fn strict_replay_rejects_malformed_snapshots_and_preserves_the_predecessor() {
        let (mut state, activation, _) = started(None);
        let prepared = state
            .prepare(
                Mutation::Pause {
                    reference: reference(&state),
                },
                &Config::default(),
                activation,
                101,
            )
            .unwrap();
        let valid = event(prepared.data().clone());
        let mut cases = Vec::new();
        for (field, value) in [
            ("version", json!(2)),
            ("roundsStarted", json!(1)),
            ("updatedAt", json!(99)),
            ("createdAt", json!(99)),
            ("extra", json!(true)),
        ] {
            let mut bad = valid.clone();
            bad["data"][field] = value;
            cases.push(bad);
        }
        for (field, value) in [
            ("revision", json!(3)),
            ("objective", json!("changed by pause")),
            ("maxGoalRounds", json!(0)),
            ("phase", json!("active")),
            ("blockedReason", Value::Null),
        ] {
            let mut bad = valid.clone();
            bad["data"]["goal"][field] = value;
            cases.push(bad);
        }
        for bad in cases {
            let before = state.clone();
            assert_eq!(
                state.apply_event(&bad).unwrap_err().code,
                "GOAL_CORRUPT_HISTORY"
            );
            assert_eq!(state, before);
        }
        state.apply_event(&valid).unwrap();
        assert_eq!(state.current().unwrap().phase, Phase::Paused);
    }

    #[test]
    fn blocker_reasons_are_normalized_and_cannot_be_forged_by_edit() {
        let (mut state, mut activation, _) = started(None);
        for code in ["", "Bad", "-bad", "bad-", "bad--code", "1bad", "bad_code"] {
            let mutation = Mutation::Block {
                reference: reference(&state),
                reason: BlockReason {
                    code: code.into(),
                    message: "reason".into(),
                },
            };
            assert_eq!(
                state
                    .prepare(mutation, &Config::default(), activation, 101)
                    .err()
                    .unwrap()
                    .code,
                "GOAL_INVALID_BLOCK_REASON"
            );
        }
        let block = Mutation::Block {
            reference: reference(&state),
            reason: BlockReason {
                code: "needs-access".into(),
                message: "  reason  ".into(),
            },
        };
        commit(&mut state, &mut activation, block, 101);
        let prepared = state
            .prepare(
                Mutation::Edit {
                    reference: reference(&state),
                    objective: Some("edited".into()),
                    max_goal_rounds: None,
                },
                &Config::default(),
                activation,
                102,
            )
            .unwrap();
        let mut forged = event(prepared.data().clone());
        forged["data"]["goal"]["blockedReason"]["message"] = json!("other reason");
        assert!(state.apply_event(&forged).is_err());
    }

    #[test]
    fn replay_cursor_stays_at_corruption_and_retries_that_same_event() {
        let (_, _, prepared) = started(Some(3));
        let mut events = vec![
            event(prepared.data().clone()),
            json!({"type":"user/message","data":{"source":{
            "kind":"goal","goalId":prepared.reference().id,"revision":1,"round":2}}}),
        ];
        let mut replay = Replay::default();
        assert!(replay.sync(&events).is_err());
        assert_eq!(replay.cursor, 1);
        assert_eq!(replay.state.projection().unwrap().rounds_started, 0);
        events[1]["data"]["source"]["round"] = json!(1);
        replay.sync(&events).unwrap();
        assert_eq!(replay.cursor, 2);
        assert_eq!(replay.state.projection().unwrap().rounds_started, 1);
        replay.sync(&events).unwrap();
        assert!(replay.sync(&events[..1]).is_err());
    }
}
