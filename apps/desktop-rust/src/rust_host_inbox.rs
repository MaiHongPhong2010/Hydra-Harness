//! Projection and mutation records for the durable Agent inbox.

use super::working_directory;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io,
};

pub(super) const EVENT: &str = "agent/inbox/spliced";

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Target {
    NextTurn,
    NextStep,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Splice {
    target: Target,
    start: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    removed_count: usize,
    inserted: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcome: Option<Outcome>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Canceled,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

impl Splice {
    pub fn data(&self) -> Value {
        json!(self)
    }
}

#[derive(Default)]
pub(super) struct Inbox {
    turns: Vec<Value>,
    steps: Vec<Value>,
    receipts: HashMap<String, Value>,
}

impl Inbox {
    pub fn replay<'a>(events: impl IntoIterator<Item = &'a Value>) -> io::Result<Self> {
        let mut inbox = Self::default();
        for event in events {
            inbox.apply_event(event)?;
        }
        Ok(inbox)
    }

    pub fn apply_event(&mut self, event: &Value) -> io::Result<bool> {
        match event["type"].as_str() {
            Some(EVENT) => {
                self.apply(serde_json::from_value(event["data"].clone())?)?;
                Ok(true)
            }
            Some("user/message") => {
                // Older native logs admitted input directly into a turn.
                self.remember(&event["data"]);
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    fn apply(&mut self, splice: Splice) -> io::Result<()> {
        let list = self.list(splice.target);
        let end = splice
            .start
            .checked_add(splice.removed_count)
            .filter(|&end| end <= list.len())
            .ok_or_else(invalid)?;
        let other = self.list(match splice.target {
            Target::NextTurn => Target::NextStep,
            Target::NextStep => Target::NextTurn,
        });
        let mut ids = HashSet::new();
        for msg in list[..splice.start]
            .iter()
            .chain(&list[end..])
            .chain(other)
            .chain(&splice.inserted)
        {
            let id = msg["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(invalid)?;
            if msg["role"] != "user"
                || !msg["source"]["kind"].is_string()
                || !msg["content"].is_array()
                || !ids.insert(id)
            {
                return Err(invalid());
            }
        }
        for message in &splice.inserted {
            self.remember(message);
        }
        self.list_mut(splice.target)
            .splice(splice.start..end, splice.inserted);
        Ok(())
    }

    fn remember(&mut self, message: &Value) {
        let source = &message["source"];
        if source["kind"] == "user" {
            if let Some(id) = source["rpcId"].as_str() {
                self.receipts
                    .entry(id.to_owned())
                    .or_insert_with(|| message["content"].clone());
            }
        }
    }

    pub fn receipt(&self, id: &str) -> Option<&Value> {
        self.receipts.get(id)
    }

    pub fn has_pending(&self) -> bool {
        self.has_steering() || !self.turns.is_empty()
    }

    pub fn has_pending_prompt(&self) -> bool {
        self.pending()
            .any(|message| !working_directory::is_notice(message))
    }

    pub fn pending(&self) -> impl Iterator<Item = &Value> {
        self.steps.iter().chain(&self.turns)
    }

    pub fn next_step(&self) -> impl Iterator<Item = &Value> {
        self.steps.iter()
    }

    pub fn has_steering(&self) -> bool {
        !self.steps.is_empty()
    }

    pub fn append(&self, target: Target, message: Value) -> Splice {
        Splice {
            target,
            start: self.list(target).len(),
            removed_count: 0,
            inserted: vec![message],
            outcome: None,
        }
    }

    pub fn replace(&self, target: Target, start: usize, message: Option<Value>) -> Splice {
        Splice {
            target,
            start,
            removed_count: 1,
            inserted: message.into_iter().collect(),
            outcome: Some(Outcome::Canceled),
        }
    }

    pub fn locate(&self, id: &str) -> Option<(Target, usize, &Value)> {
        [Target::NextTurn, Target::NextStep]
            .into_iter()
            .find_map(|target| {
                self.list(target)
                    .iter()
                    .enumerate()
                    .find(|(_, message)| message["id"] == id)
                    .map(|(index, message)| (target, index, message))
            })
    }

    pub fn claim(&self, next_turn: bool) -> (Vec<Splice>, Vec<Value>) {
        let mut splices = Vec::new();
        let mut messages = Vec::new();
        for (target, count) in [
            (Target::NextStep, self.steps.len()),
            (
                Target::NextTurn,
                usize::from(next_turn && !self.turns.is_empty()),
            ),
        ] {
            if count != 0 {
                splices.push(Splice {
                    target,
                    start: 0,
                    removed_count: count,
                    inserted: Vec::new(),
                    outcome: None,
                });
                messages.extend_from_slice(&self.list(target)[..count]);
            }
        }
        (splices, messages)
    }

    pub fn frame(&self, session: &str) -> Value {
        let mut items = Vec::new();
        for (target, messages) in [
            (Target::NextTurn, &self.turns),
            (Target::NextStep, &self.steps),
        ] {
            items.extend(messages.iter().map(|message| {
                let placement = match target {
                    Target::NextTurn => "queued",
                    Target::NextStep if message["source"]["kind"] == "user" => "steering",
                    Target::NextStep => "context",
                };
                json!({"id":message["id"],"placement":placement,"message":message})
            }));
        }
        json!({"type":"session/queue","sessionId":session,"items":items})
    }

    fn list(&self, lane: Target) -> &[Value] {
        match lane {
            Target::NextTurn => &self.turns,
            Target::NextStep => &self.steps,
        }
    }

    fn list_mut(&mut self, lane: Target) -> &mut Vec<Value> {
        match lane {
            Target::NextTurn => &mut self.turns,
            Target::NextStep => &mut self.steps,
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid persisted inbox splice")
}
