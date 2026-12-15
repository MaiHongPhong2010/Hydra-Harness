//! Incremental Action Card proposals and decisions from the durable session transcript.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, sync::Arc};

use super::session_log::MAX_SAFE_INTEGER;

pub(super) const DECISION: &str = "action-cards/decision";
pub(super) const LEGACY_DECISION: &str = "plugin:action-cards/decision";

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Proposal {
    pub card_id: String,
    pub turn: u64,
    pub action: String,
    pub title: String,
    pub brief: String,
    pub details: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Decision {
    pub card_id: String,
    pub action: String,
    pub phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Map<String, Value>>,
}

impl Decision {
    pub fn parse(value: &Value) -> Option<Self> {
        if value.get("data").is_some_and(|data| !data.is_object()) {
            return None;
        }
        let value: Self = serde_json::from_value(value.clone()).ok()?;
        (!value.card_id.is_empty() && !value.action.is_empty() && !value.phase.is_empty())
            .then_some(value)
    }
}

#[derive(Clone)]
pub(super) struct PendingStatus {
    pub seq: u64,
    pub decision: Decision,
    pub proposal: Option<Proposal>,
}

#[derive(Clone, Default, Serialize)]
struct View {
    proposals: BTreeMap<String, Proposal>,
    decisions: BTreeMap<String, Decision>,
}

#[derive(Clone)]
pub(super) struct State {
    inherited_event_count: u64,
    offers: bool,
    admitted_turn: Option<u64>,
    last_seq: Option<u64>,
    revision: Option<u64>,
    view: Arc<View>,
    decision_order: Arc<Vec<String>>,
    pending_status: Arc<BTreeMap<String, u64>>,
}

impl Default for State {
    fn default() -> Self {
        Self::new(None, 0)
    }
}

impl State {
    pub fn new(origin: Option<&str>, inherited_event_count: u64) -> Self {
        Self {
            inherited_event_count,
            offers: origin != Some("subagent"),
            admitted_turn: None,
            last_seq: None,
            revision: None,
            view: Arc::default(),
            decision_order: Arc::default(),
            pending_status: Arc::default(),
        }
    }

    pub fn replay<'a>(
        origin: Option<&str>,
        inherited_event_count: u64,
        events: impl IntoIterator<Item = &'a Value>,
    ) -> Self {
        let mut state = Self::new(origin, inherited_event_count);
        for event in events {
            state.fold(event);
        }
        state
    }

    pub fn observes(event: &Value) -> bool {
        match event["type"].as_str() {
            Some("assistant/message" | DECISION) => true,
            Some(LEGACY_DECISION) => event["ignorable"] == true,
            Some("user/message") => event["data"]["source"]["kind"] == "action-cards",
            _ => false,
        }
    }

    pub fn empty_for_scope(&self) -> Self {
        Self {
            inherited_event_count: self.inherited_event_count,
            offers: self.offers,
            ..Self::default()
        }
    }

    pub fn revision(&self) -> Option<u64> {
        self.revision
    }

    /// Returns whether the client projection changed; acknowledgments update only pending status.
    pub fn fold(&mut self, event: &Value) -> bool {
        let Some(seq) = event["seq"].as_u64().filter(|seq| *seq <= MAX_SAFE_INTEGER) else {
            return false;
        };
        if self.last_seq.is_some_and(|last| seq <= last) {
            return false;
        }
        self.last_seq = Some(seq);
        if seq < self.inherited_event_count {
            return false;
        }
        let data = &event["data"];
        let changed = match event["type"].as_str() {
            Some("user/message") if data["source"]["kind"] == "action-cards" => {
                if let Some(through) = data["source"]["through"]
                    .as_u64()
                    .filter(|through| *through <= MAX_SAFE_INTEGER)
                {
                    if self.pending_status.values().any(|seq| *seq <= through) {
                        Arc::make_mut(&mut self.pending_status).retain(|_, seq| *seq > through);
                    }
                }
                false
            }
            Some("assistant/message") => {
                let Some(turn) = data["turn"]
                    .as_u64()
                    .filter(|turn| *turn <= MAX_SAFE_INTEGER)
                else {
                    return false;
                };
                if !self.offers
                    || data["interrupted"] == true
                    || self.admitted_turn == Some(turn)
                    || event
                        .get("surfaceOp")
                        .is_some_and(|operation| operation != "append")
                {
                    return false;
                }
                let message = &data["message"];
                let Some(card_id) = message["id"].as_str().filter(|id| !id.is_empty()) else {
                    return false;
                };
                let Some(content) = message["content"].as_array() else {
                    return false;
                };
                let fields = content
                    .iter()
                    .filter(|block| block["type"] == "text")
                    .filter_map(|block| block["text"].as_str())
                    .find_map(crate::action_card_fence::first);
                let Some(fields) = fields else { return false };
                let proposal = Proposal {
                    card_id: card_id.into(),
                    turn,
                    action: fields.action,
                    title: fields.title,
                    brief: fields.brief,
                    details: fields.details,
                };
                self.admitted_turn = Some(turn);
                let changed = self.view.proposals.get(card_id) != Some(&proposal);
                if changed {
                    Arc::make_mut(&mut self.view)
                        .proposals
                        .insert(card_id.into(), proposal);
                }
                changed
            }
            Some(DECISION) => self.decided(data, seq),
            Some(LEGACY_DECISION) if event["ignorable"] == true => self.decided(data, seq),
            _ => false,
        };
        if changed {
            self.revision = Some(seq);
        }
        changed
    }

    fn decided(&mut self, value: &Value, seq: u64) -> bool {
        let Some(decision) = Decision::parse(value) else {
            return false;
        };
        let card_id = decision.card_id.clone();
        let changed = self.view.decisions.get(&card_id) != Some(&decision);
        if !self.view.decisions.contains_key(&card_id) {
            Arc::make_mut(&mut self.decision_order).push(card_id.clone());
        }
        if changed {
            Arc::make_mut(&mut self.view)
                .decisions
                .insert(card_id.clone(), decision);
        }
        Arc::make_mut(&mut self.pending_status).insert(card_id, seq);
        changed
    }

    pub fn projection(&self) -> Value {
        serde_json::to_value(self.view.as_ref())
            .expect("Action Card view contains only JSON fields")
    }

    pub fn relevant(&self) -> bool {
        !self.view.proposals.is_empty() || !self.view.decisions.is_empty()
    }

    pub fn proposal(&self, card_id: &str) -> Option<&Proposal> {
        self.view.proposals.get(card_id)
    }

    pub fn decision(&self, card_id: &str) -> Option<&Decision> {
        self.view.decisions.get(card_id)
    }

    pub fn pending(&self) -> Vec<PendingStatus> {
        self.decision_order
            .iter()
            .filter_map(|card_id| {
                Some(PendingStatus {
                    seq: *self.pending_status.get(card_id)?,
                    decision: self.view.decisions.get(card_id)?.clone(),
                    proposal: self.view.proposals.get(card_id).cloned(),
                })
            })
            .collect()
    }

    pub fn through(&self) -> Option<u64> {
        self.pending_status.values().copied().max()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CARD: &str = "```action-card\n{\"action\":\"create-page\",\"title\":\" Page \",\"brief\":\" Create it \",\"details\":{\"topic\":\"Rust\"}}\n```";

    fn answer(seq: u64, turn: u64, id: &str, blocks: Value) -> Value {
        json!({"seq":seq,"type":"assistant/message","data":{"turn":turn,"step":1,"message":{"id":id,"role":"assistant","content":blocks}},"surfaceOp":"append"})
    }

    fn decision(seq: u64, id: &str, phase: &str) -> Value {
        json!({"seq":seq,"type":"action-cards/decision","data":{"cardId":id,"action":"create-page","phase":phase,"data":{"path":"page.md"}}})
    }

    #[test]
    fn finalized_text_admits_first_valid_card_per_turn_and_never_reads_streaming_or_reasoning() {
        let mut state = State::default();
        assert!(!state.fold(&json!({"seq":0,"type":"assistant/chunk","data":{"turn":1,"chunk":{"type":"text-delta","text":CARD}}})));
        assert!(!state.fold(&answer(1, 1, "reason", json!([{"type":"reasoning","text":CARD},{"type":"text","text":"```action-card\n{}\n```"}]))));
        assert!(state.fold(&answer(
            2,
            1,
            "first",
            json!([{"type":"text","text":"no card"},{"type":"text","text":CARD}])
        )));
        assert!(!state.fold(&answer(
            3,
            1,
            "second",
            json!([{"type":"text","text":CARD}])
        )));
        assert!(state.fold(&answer(4, 2, "next", json!([{"type":"text","text":CARD}]))));
        assert_eq!(
            state.projection()["proposals"].as_object().unwrap().len(),
            2
        );
        assert_eq!(state.proposal("first").unwrap().title, "Page");
        assert_eq!(state.proposal("first").unwrap().brief, "Create it");
        assert_eq!(state.proposal("first").unwrap().details["topic"], "Rust");
    }

    #[test]
    fn interrupted_subagent_and_inherited_answers_offer_nothing() {
        let valid = answer(1, 1, "parent", json!([{"type":"text","text":CARD}]));
        let mut interrupted = valid.clone();
        interrupted["data"]["interrupted"] = json!(true);
        assert!(!State::default().fold(&interrupted));
        assert!(!State::new(Some("subagent"), 0).fold(&valid));
        let mut fork = State::new(Some("fork"), 3);
        assert!(!fork.fold(&valid));
        assert!(!fork.fold(&decision(2, "parent", "dismissed")));
        assert!(!fork.relevant());
        assert!(fork.fold(&answer(3, 1, "local", json!([{"type":"text","text":CARD}]))));
        assert_eq!(fork.proposal("local").unwrap().turn, 1);
        assert!(fork.proposal("parent").is_none());
    }

    #[test]
    fn decisions_deduplicate_per_card_and_acknowledge_only_the_durable_through_position() {
        let mut state = State::default();
        assert_eq!(state.revision(), None);
        state.fold(&answer(0, 1, "card", json!([{"type":"text","text":CARD}])));
        assert!(state.fold(&decision(1, "card", "creating")));
        assert!(state.fold(&decision(2, "other", "dismissed")));
        assert!(state.fold(&decision(3, "card", "created")));
        let before_ack = state.projection();
        assert_eq!(
            state
                .pending()
                .iter()
                .map(|status| (status.decision.card_id.as_str(), status.seq))
                .collect::<Vec<_>>(),
            [("card", 3), ("other", 2)]
        );
        assert_eq!(state.pending()[0].proposal.as_ref().unwrap().title, "Page");
        assert_eq!(state.through(), Some(3));
        assert_eq!(state.revision(), Some(3));
        assert!(!state.fold(&json!({"seq":4,"type":"user/message","data":{"source":{"kind":"action-cards","through":2,"form":"snapshot"}}})));
        assert_eq!(state.pending().len(), 1);
        assert_eq!(state.projection(), before_ack);
        assert_eq!(state.revision(), Some(3));
        assert!(!state.fold(&json!({"seq":5,"type":"user/message","data":{"source":{"kind":"action-cards","through":3}}})));
        assert!(state.pending().is_empty());
        assert!(!state.fold(&decision(3, "card", "created")));
        assert!(state.pending().is_empty());
        assert!(!state.fold(&decision(6, "card", "created")));
        assert_eq!(state.through(), Some(6));
        assert_eq!(state.revision(), Some(3));
    }

    #[test]
    fn old_plugin_records_require_ignorable_and_malformed_decisions_do_not_break_replay() {
        let mut events = Vec::new();
        for (index, value) in [
            json!({"cardId":"card","action":"a","phase":"","data":{}}),
            json!({"cardId":"card","action":"a","phase":"x","data":null}),
            json!({"callId":"old","action":"a","phase":"x"}),
            json!({"cardId":"card","action":"a","phase":"x","newField":true}),
        ]
        .into_iter()
        .enumerate()
        {
            events.push(json!({"seq":index,"type":"action-cards/decision","data":value}));
        }
        let mut legacy = decision(4, "legacy", "dismissed");
        legacy["type"] = json!("plugin:action-cards/decision");
        events.push(legacy.clone());
        legacy["seq"] = json!(5);
        legacy["ignorable"] = json!(true);
        events.push(legacy);
        let state = State::replay(None, 0, &events);
        assert_eq!(
            state.projection()["decisions"].as_object().unwrap().len(),
            1
        );
        assert_eq!(state.decision("legacy").unwrap().phase, "dismissed");
        assert_eq!(state.through(), Some(5));
        let mut clone = state.clone();
        clone.fold(&decision(6, "legacy", "accepted"));
        assert_eq!(state.decision("legacy").unwrap().phase, "dismissed");
        assert_eq!(clone.decision("legacy").unwrap().phase, "accepted");
    }

    #[test]
    fn fences_split_across_text_blocks_and_replacement_assistants_do_not_offer_cards() {
        let mut state = State::default();
        let midpoint = CARD.len() / 2;
        assert!(!state.fold(&answer(0, 1, "split", json!([{"type":"text","text":&CARD[..midpoint]},{"type":"text","text":&CARD[midpoint..]}]))));
        let mut replacement = answer(1, 1, "replacement", json!([{"type":"text","text":CARD}]));
        replacement["surfaceOp"] = json!({"op":"replace","start":0,"end":0});
        assert!(!state.fold(&replacement));
        assert_eq!(state.projection(), json!({"proposals":{},"decisions":{}}));
    }

    #[test]
    fn fast_observation_ignores_chunks_and_scope_reset_keeps_fork_and_subagent_exclusions() {
        assert!(!State::observes(&json!({"type":"assistant/chunk"})));
        assert!(!State::observes(
            &json!({"type":"user/message","data":{"source":{"kind":"user"}}})
        ));
        assert!(State::observes(
            &json!({"type":"user/message","data":{"source":{"kind":"action-cards"}}})
        ));
        assert!(!State::observes(
            &json!({"type":"plugin:action-cards/decision"})
        ));
        assert!(State::observes(&decision(3, "card", "dismissed")));
        let mut state = State::new(Some("subagent"), 5);
        state.fold(&decision(6, "card", "dismissed"));
        let mut reset = state.empty_for_scope();
        assert!(!reset.relevant());
        assert_eq!(reset.revision(), None);
        assert!(!reset.fold(&decision(4, "inherited", "dismissed")));
        assert!(!reset.fold(&answer(
            5,
            1,
            "local-subagent",
            json!([{"type":"text","text":CARD}])
        )));
        assert!(!reset.relevant());
    }
}
