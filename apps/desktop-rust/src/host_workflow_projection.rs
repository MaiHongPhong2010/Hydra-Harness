//! Required log-only Workflow records and replay of their committed lifecycle.
//!
//! Payload reference: https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/workflow/tool-workflow/src/types.ts

use super::session_log::{invalid, MAX_SAFE_INTEGER};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashMap, io};

pub(super) const RUN_START: &str = "tool-workflow/run-start";
pub(super) const AGENT_START: &str = "tool-workflow/agent-start";
pub(super) const AGENT_END: &str = "tool-workflow/agent-end";
pub(super) const RUN_END: &str = "tool-workflow/run-end";
pub(super) const EVENT_TYPES: [&str; 4] = [RUN_START, AGENT_START, AGENT_END, RUN_END];

pub(super) fn is_type(kind: &str) -> bool {
    EVENT_TYPES.contains(&kind)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Outcome {
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum StopReason {
    Completed,
    Cancelled,
    Error,
}

/// Workflow lifecycle payloads remain outside the model surface.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "type", content = "data", deny_unknown_fields)]
pub(super) enum Record {
    #[serde(rename = "tool-workflow/run-start")]
    RunStart {
        #[serde(rename = "runId")]
        run_id: String,
        name: String,
    },
    #[serde(rename = "tool-workflow/agent-start")]
    AgentStart {
        #[serde(rename = "runId")]
        run_id: String,
        seq: u64,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        phase: Option<String>,
        #[serde(rename = "childId")]
        child_id: String,
    },
    #[serde(rename = "tool-workflow/agent-end")]
    AgentEnd {
        #[serde(rename = "runId")]
        run_id: String,
        seq: u64,
        outcome: Outcome,
    },
    #[serde(rename = "tool-workflow/run-end")]
    RunEnd {
        #[serde(rename = "runId")]
        run_id: String,
        #[serde(rename = "stopReason")]
        stop_reason: StopReason,
    },
}

impl Record {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::RunStart { .. } => RUN_START,
            Self::AgentStart { .. } => AGENT_START,
            Self::AgentEnd { .. } => AGENT_END,
            Self::RunEnd { .. } => RUN_END,
        }
    }

    fn run_id(&self) -> &str {
        match self {
            Self::RunStart { run_id, .. }
            | Self::AgentStart { run_id, .. }
            | Self::AgentEnd { run_id, .. }
            | Self::RunEnd { run_id, .. } => run_id,
        }
    }

    /// Only a root transport execution records these rows; the caller checks exec.parent presence.
    pub fn row(&self) -> (&'static str, Value, Value) {
        let encoded = serde_json::to_value(self).expect("Workflow record contains JSON fields");
        (self.kind(), encoded["data"].clone(), json!({}))
    }

    fn parse(event: &Value) -> io::Result<Option<Self>> {
        let Some(kind) = event["type"].as_str().filter(|kind| is_type(kind)) else {
            return Ok(None);
        };
        if event.get("surfaceOp").is_some() || event.get("ignorable").is_some() {
            return Err(invalid(
                "Workflow lifecycle records must be required and log-only",
            ));
        }
        let data = &event["data"];
        if data.get("phase").is_some_and(|phase| !phase.is_string()) {
            return Err(invalid(
                "Workflow member phase must be a string when present",
            ));
        }
        let record: Self = serde_json::from_value(json!({"type":kind,"data":data}))
            .map_err(|_| invalid("invalid Workflow lifecycle record"))?;
        if record.run_id().is_empty() {
            return Err(invalid("Workflow run identity must be nonempty"));
        }
        match &record {
            Self::RunStart { name, .. } if name.is_empty() => {
                return Err(invalid("Workflow run name must be nonempty"));
            }
            Self::AgentStart { seq, child_id, .. } => {
                sequence(*seq)?;
                if child_id.is_empty() {
                    return Err(invalid("Workflow child identity must be nonempty"));
                }
            }
            Self::AgentEnd { seq, .. } => sequence(*seq)?,
            _ => {}
        }
        Ok(Some(record))
    }
}

fn sequence(seq: u64) -> io::Result<()> {
    if seq == 0 || seq > MAX_SAFE_INTEGER {
        return Err(invalid(
            "Workflow member sequence must be a positive safe integer",
        ));
    }
    Ok(())
}

/// Check payloads even when no stateful projection is requested by a history reader.
#[cfg(test)]
pub(super) fn validate_event(event: &Value) -> io::Result<()> {
    Record::parse(event).map(|_| ())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Member {
    pub seq: u64,
    pub label: String,
    pub phase: Option<String>,
    pub child_id: String,
    pub outcome: Option<Outcome>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Run {
    pub name: String,
    pub members: Vec<Member>,
    pub stop_reason: Option<StopReason>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct State {
    runs: HashMap<String, Run>,
}

impl State {
    /// Use all committed envelopes, including records outside the currently selected version.
    pub fn replay<'a>(events: impl IntoIterator<Item = &'a Value>) -> io::Result<Self> {
        let mut state = Self::default();
        for event in events {
            state.fold(event)?;
        }
        Ok(state)
    }

    pub fn run(&self, run_id: &str) -> Option<&Run> {
        self.runs.get(run_id)
    }

    /// Stage the whole append without changing the committed projection on validation or write failure.
    pub fn prepare(&self, events: &[Value]) -> io::Result<Option<Self>> {
        if !events
            .iter()
            .any(|event| event["type"].as_str().is_some_and(is_type))
        {
            return Ok(None);
        }
        let mut staged = self.clone();
        for event in events {
            staged.fold(event)?;
        }
        Ok(Some(staged))
    }

    /// An unfinished run/member is a legal prefix after recording failure or process restart.
    pub fn fold(&mut self, event: &Value) -> io::Result<()> {
        let Some(record) = Record::parse(event)? else {
            return Ok(());
        };
        if let Record::RunStart { run_id, name } = record {
            if self.runs.contains_key(&run_id) {
                return Err(invalid("Workflow run identity was already recorded"));
            }
            self.runs.insert(
                run_id,
                Run {
                    name,
                    members: Vec::new(),
                    stop_reason: None,
                },
            );
            return Ok(());
        }
        let run = self
            .runs
            .get_mut(record.run_id())
            .ok_or_else(|| invalid("Workflow lifecycle update has no run start"))?;
        if run.stop_reason.is_some() {
            return Err(invalid("Workflow lifecycle update follows its run end"));
        }
        match record {
            Record::AgentStart {
                seq,
                label,
                phase,
                child_id,
                ..
            } => {
                if run
                    .members
                    .iter()
                    .any(|member| member.seq == seq || member.child_id == child_id)
                {
                    return Err(invalid("Workflow member identity was already recorded"));
                }
                run.members.push(Member {
                    seq,
                    label,
                    phase,
                    child_id,
                    outcome: None,
                });
            }
            Record::AgentEnd { seq, outcome, .. } => {
                let member = run
                    .members
                    .iter_mut()
                    .find(|member| member.seq == seq)
                    .ok_or_else(|| invalid("Workflow member end has no member start"))?;
                if member.outcome.is_some() {
                    return Err(invalid("Workflow member was already settled"));
                }
                member.outcome = Some(outcome);
            }
            Record::RunEnd { stop_reason, .. } => {
                if run.members.iter().any(|member| member.outcome.is_none()) {
                    return Err(invalid(
                        "Workflow run ended before its recorded members settled",
                    ));
                }
                run.stop_reason = Some(stop_reason);
            }
            Record::RunStart { .. } => unreachable!("run starts handled before updates"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(record: Record) -> Value {
        let (kind, data, extra) = record.row();
        assert_eq!(extra, json!({}));
        json!({"type":kind,"data":data})
    }

    fn start(id: &str) -> Value {
        event(Record::RunStart {
            run_id: id.into(),
            name: "audit".into(),
        })
    }

    fn member(id: &str, seq: u64, phase: Option<&str>) -> Value {
        event(Record::AgentStart {
            run_id: id.into(),
            seq,
            label: String::new(),
            phase: phase.map(String::from),
            child_id: format!("child-{seq}"),
        })
    }

    fn settled(id: &str, seq: u64, outcome: Outcome) -> Value {
        event(Record::AgentEnd {
            run_id: id.into(),
            seq,
            outcome,
        })
    }

    fn end(id: &str, stop_reason: StopReason) -> Value {
        event(Record::RunEnd {
            run_id: id.into(),
            stop_reason,
        })
    }

    #[test]
    fn rows_preserve_exact_required_deepseek_payloads() {
        assert_eq!(
            start("run"),
            json!({"type":RUN_START,"data":{"runId":"run","name":"audit"}})
        );
        assert_eq!(
            member("run", 1, None),
            json!({"type":AGENT_START,"data":{"runId":"run","seq":1,"label":"","childId":"child-1"}})
        );
        assert_eq!(member("run", 1, Some(""))["data"]["phase"], "");
        assert_eq!(
            settled("run", 1, Outcome::Failed),
            json!({"type":AGENT_END,"data":{"runId":"run","seq":1,"outcome":"failed"}})
        );
        assert_eq!(
            end("run", StopReason::Error),
            json!({"type":RUN_END,"data":{"runId":"run","stopReason":"error"}})
        );
        for kind in EVENT_TYPES {
            assert!(is_type(kind));
        }
        assert!(!is_type("workflow/phase"));
    }

    #[test]
    fn replay_accepts_every_legal_prefix_and_preserves_member_publication_order() {
        let events = vec![
            start("run"),
            member("run", 3, Some("")),
            member("run", 1, None),
            settled("run", 1, Outcome::Failed),
            settled("run", 3, Outcome::Completed),
            end("run", StopReason::Completed),
        ];
        let mut live = State::default();
        for (index, event) in events.iter().enumerate() {
            live.fold(event).unwrap();
            assert_eq!(live, State::replay(&events[..=index]).unwrap());
        }
        let run = live.run("run").unwrap();
        assert_eq!(
            run.members
                .iter()
                .map(|member| member.seq)
                .collect::<Vec<_>>(),
            [3, 1]
        );
        assert_eq!(run.members[0].phase.as_deref(), Some(""));
        assert_eq!(run.members[1].phase, None);
        assert_eq!(run.stop_reason, Some(StopReason::Completed));
    }

    #[test]
    fn replay_allows_background_settlement_after_turn_and_version_changes() {
        let events = vec![
            start("run"),
            member("run", 1, Some("Research")),
            json!({"type":"step/end","data":{}}),
            json!({"type":"turn/end","data":{}}),
            json!({"type":"session/version-selected","data":{"versionId":"other"}}),
            settled("run", 1, Outcome::Cancelled),
            end("run", StopReason::Cancelled),
        ];
        let prefix = State::replay(&events[..5]).unwrap();
        assert_eq!(prefix.run("run").unwrap().members[0].outcome, None);
        let resumed = prefix.prepare(&events[5..]).unwrap().unwrap();
        assert_eq!(resumed, State::replay(&events).unwrap());
        assert_eq!(prefix.run("run").unwrap().stop_reason, None);
    }

    #[test]
    fn independent_runs_and_zero_member_results_keep_exact_identity() {
        let state = State::replay(&[
            start("run"),
            start(" run "),
            member("run", 1, Some("phase ")),
            member(" run ", 1, Some("phase")),
            settled("run", 1, Outcome::Completed),
            end("run", StopReason::Completed),
            settled(" run ", 1, Outcome::Failed),
            end(" run ", StopReason::Error),
            start("zero"),
            end("zero", StopReason::Completed),
        ])
        .unwrap();
        assert_eq!(
            state.run("run").unwrap().members[0].phase.as_deref(),
            Some("phase ")
        );
        assert_eq!(
            state.run(" run ").unwrap().members[0].phase.as_deref(),
            Some("phase")
        );
        assert!(state.run("zero").unwrap().members.is_empty());
    }

    #[test]
    fn rejected_lifecycle_records_do_not_change_committed_state() {
        let mut state = State::replay(&[start("run"), member("run", 1, None)]).unwrap();
        let original = state.clone();
        let mut duplicate_child = member("run", 2, None);
        duplicate_child["data"]["childId"] = json!("child-1");
        for event in [
            start("run"),
            member("run", 1, None),
            duplicate_child,
            settled("absent", 1, Outcome::Completed),
            settled("run", 2, Outcome::Completed),
            end("run", StopReason::Cancelled),
        ] {
            assert!(state.fold(&event).is_err(), "{event}");
            assert_eq!(state, original);
        }
        state.fold(&settled("run", 1, Outcome::Completed)).unwrap();
        let settled_state = state.clone();
        assert!(state.fold(&settled("run", 1, Outcome::Failed)).is_err());
        assert_eq!(state, settled_state);
        state.fold(&end("run", StopReason::Completed)).unwrap();
        let ended = state.clone();
        for event in [
            start("run"),
            member("run", 2, None),
            settled("run", 1, Outcome::Completed),
            end("run", StopReason::Error),
        ] {
            assert!(state.fold(&event).is_err());
            assert_eq!(state, ended);
        }
    }

    #[test]
    fn append_validation_is_atomic_across_multiple_records() {
        let state = State::replay(&[start("run")]).unwrap();
        assert!(state
            .prepare(&[
                member("run", 1, None),
                settled("run", 2, Outcome::Completed)
            ])
            .is_err());
        assert!(state.run("run").unwrap().members.is_empty());
        assert_eq!(
            state
                .prepare(&[json!({"type":"workflow/log","data":{"message":"progress"}})])
                .unwrap(),
            None
        );
    }

    #[test]
    fn malformed_required_records_are_rejected_before_lifecycle_updates() {
        let valid = member("run", 1, None);
        let mut invalid_rows = Vec::new();
        for extra in [
            json!({"surfaceOp":"append"}),
            json!({"surfaceOp":null}),
            json!({"ignorable":true}),
        ] {
            let mut row = valid.clone();
            row.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            invalid_rows.push(row);
        }
        for (key, value) in [
            ("runId", json!("")),
            ("childId", json!("")),
            ("label", json!(null)),
            ("seq", json!(0)),
            ("seq", json!(-1)),
            ("seq", json!(1.5)),
            ("seq", json!(MAX_SAFE_INTEGER + 1)),
            ("phase", json!(null)),
            ("phase", json!(false)),
            ("parent", json!({"callId":"nested"})),
        ] {
            let mut row = valid.clone();
            row["data"][key] = value;
            invalid_rows.push(row);
        }
        let mut missing = valid.clone();
        missing["data"].as_object_mut().unwrap().remove("childId");
        invalid_rows.push(missing);
        invalid_rows.push(json!({"type":AGENT_START,"data":[]}));
        invalid_rows
            .push(json!({"type":AGENT_END,"data":{"runId":"run","seq":1,"outcome":"error"}}));
        invalid_rows.push(json!({"type":RUN_END,"data":{"runId":"run","stopReason":"failed"}}));
        for row in invalid_rows {
            assert!(validate_event(&row).is_err(), "{row}");
        }
        assert!(validate_event(&valid).is_ok());
    }
}
