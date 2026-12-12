//! Session-local stream observations and validation of their durable references.

use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, io, sync::Arc, time::Instant};

use super::{model::Model, session_log::invalid, usage::Usage};

type Row = (&'static str, Value, Value);

pub(super) enum Purpose {
    Conversation { turn: u64, step: u64 },
    Compaction,
    SessionTitle,
    SuggestedPrompts,
    BrowserPageAgent,
}

pub(super) enum End {
    Finished(&'static str),
    Error(String),
    Cancelled,
    Exception,
}
impl End {
    pub fn provider_error(error: &io::Error) -> Self {
        Self::Error(
            super::model_failure::facts(error)["code"]
                .as_str()
                .unwrap()
                .into(),
        )
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Requested {
    call_id: String,
    name: String,
}

#[derive(Clone)]
pub(super) struct Record {
    route: Arc<(String, String)>,
    seq: u64,
    started: Instant,
    first_output: Option<f64>,
    first_text: Option<f64>,
    calls: Vec<Requested>,
}

impl Record {
    pub fn start(
        model: &Model,
        purpose: Purpose,
        messages: usize,
        tools: &[Value],
        system: Option<&str>,
        seq: u64,
    ) -> (Self, Row) {
        let record = Self {
            route: Arc::new((model.provider.clone(), model.id.clone())),
            seq,
            started: Instant::now(),
            first_output: None,
            first_text: None,
            calls: Vec::new(),
        };
        let mut data = json!({"provider":model.provider,"model":model.id,
            "messageCount":messages,"systemChars":system.map_or(0,|text|text.encode_utf16().count()),
            "tools":tools.iter().map(|tool|tool["name"].clone()).collect::<Vec<_>>()});
        match purpose {
            Purpose::Conversation { turn, step } => {
                data["purpose"] = json!("conversation");
                data["turn"] = json!(turn);
                data["step"] = json!(step);
            }
            Purpose::Compaction => data["purpose"] = json!("compaction"),
            Purpose::SessionTitle => data["purpose"] = json!("session-title"),
            Purpose::SuggestedPrompts => data["purpose"] = json!("auxiliary"),
            Purpose::BrowserPageAgent => data["purpose"] = json!("browser-page-agent"),
        }
        let header = model.header(&[], None);
        if let Some(cap) = model.requested_output_cap() {
            data["maxTokens"] = json!(cap);
        }
        if let Some(value) = header["config"].get("reasoningEffort") {
            data["reasoningEffort"] = value.clone();
        }
        if let Some(projection) = model.image_projection {
            data["imageProjection"] = json!(projection);
        }
        if model.normalized_image_access {
            data["normalizedImageAccess"] = json!(super::image_access::LOCAL);
        }
        (record, ("llm/call-start", data, Value::Null))
    }

    /// Observe normalized provider chunks, excluding the consumer's terminal repair rows.
    pub fn observe(&mut self, rows: &[Row]) -> Option<Row> {
        let mut first = None;
        for (_, data, _) in rows {
            let chunk = &data["chunk"];
            let kind = match chunk["type"].as_str() {
                Some("text-delta")
                    if chunk["text"].as_str().is_some_and(|text| !text.is_empty()) =>
                {
                    Some("text")
                }
                Some("reasoning-delta")
                    if chunk["text"].as_str().is_some_and(|text| !text.is_empty()) =>
                {
                    Some("reasoning")
                }
                Some("tool-call-delta")
                    if chunk.get("name").is_some()
                        || chunk["argumentsDelta"]
                            .as_str()
                            .is_some_and(|text| !text.is_empty()) =>
                {
                    Some("tool-call")
                }
                _ => None,
            };
            if let Some(kind) = kind {
                let elapsed = self.elapsed();
                if self.first_output.is_none() {
                    self.first_output = Some(elapsed);
                    let mut data = self.reference();
                    data["kind"] = json!(kind);
                    data["elapsedMs"] = json!(elapsed);
                    first = Some(("llm/call-first-output", data, Value::Null));
                }
                if kind == "text" && self.first_text.is_none() {
                    self.first_text = Some(elapsed);
                }
            }
            if chunk["type"] == "block-end" && chunk["block"]["type"] == "tool-call" {
                self.calls.push(Requested {
                    call_id: chunk["block"]["id"]
                        .as_str()
                        .expect("normalized tool id")
                        .into(),
                    name: chunk["block"]["name"]
                        .as_str()
                        .expect("normalized tool name")
                        .into(),
                });
            }
        }
        first
    }

    pub fn end(self, end: End, usage: Option<&Usage>) -> Row {
        let (outcome, code) = match end {
            End::Finished(reason) => (reason, None),
            End::Error(code) => ("error", Some(code)),
            End::Cancelled => ("aborted", Some("ABORTED".into())),
            End::Exception => ("exception", None),
        };
        let mut data = self.reference();
        data["outcome"] = json!(outcome);
        data["elapsedMs"] = json!(self.elapsed());
        data["toolCalls"] = json!(self.calls);
        if let Some(value) = self.first_output {
            data["firstOutputMs"] = json!(value);
        }
        if let Some(value) = self.first_text {
            data["firstTextMs"] = json!(value);
        }
        if let Some(value) = usage {
            data["usage"] = json!(value);
        }
        if let Some(value) = code {
            data["errorCode"] = json!(value);
        }
        ("llm/call-end", data, Value::Null)
    }
    fn elapsed(&self) -> f64 {
        (self.started.elapsed().as_secs_f64() * 1000.0).round()
    }
    fn reference(&self) -> Value {
        json!({"provider":self.route.0,"model":self.route.1,"callSeq":self.seq})
    }
}

#[derive(Clone, Default)]
pub(super) struct History {
    open: BTreeMap<u64, Open>,
}
#[derive(Clone)]
struct Open {
    route: Arc<(String, String)>,
    first: Option<f64>,
}
impl History {
    pub fn replay(events: &[Value]) -> io::Result<Self> {
        let mut history = Self::default();
        for event in events {
            history.fold(event)?;
        }
        Ok(history)
    }
    pub fn fold(&mut self, event: &Value) -> io::Result<()> {
        let kind = event["type"].as_str().unwrap_or("");
        if !matches!(
            kind,
            "llm/call-start" | "llm/call-first-output" | "llm/call-end"
        ) {
            return Ok(());
        }
        let data = &event["data"];
        let route = (text(data, "provider")?, text(data, "model")?);
        if kind == "llm/call-start" {
            if !matches!(
                text(data, "purpose")?,
                "conversation"
                    | "compaction"
                    | "session-title"
                    | "auxiliary"
                    | "browser-page-agent"
            ) {
                return Err(invalid("invalid model-call purpose"));
            }
            let turn = optional_count(data, "turn")?;
            let step = optional_count(data, "step")?;
            if turn.is_some() != step.is_some()
                || turn.is_some() && data["purpose"] != "conversation"
            {
                return Err(invalid(
                    "model-call coordinates require a conversation step",
                ));
            }
            count(data, "messageCount")?;
            count(data, "systemChars")?;
            optional_count(data, "maxTokens")?;
            if data.get("reasoningEffort").is_some() {
                text(data, "reasoningEffort")?;
            }
            if !data["tools"]
                .as_array()
                .is_some_and(|tools| tools.iter().all(Value::is_string))
            {
                return Err(invalid("model-call tools must be names"));
            }
            self.open.insert(
                count(event, "seq")?,
                Open {
                    route: Arc::new((route.0.into(), route.1.into())),
                    first: None,
                },
            );
            return Ok(());
        }
        let seq = count(data, "callSeq")?;
        let opened = self
            .open
            .get_mut(&seq)
            .filter(|opened| opened.route.0 == route.0 && opened.route.1 == route.1)
            .ok_or_else(|| invalid("model-call record has no open start with its route"))?;
        if seq >= count(event, "seq")? {
            return Err(invalid("model-call reference must precede its output"));
        }
        let elapsed = time(&data["elapsedMs"])?;
        if kind == "llm/call-first-output" {
            if opened.first.is_some()
                || !matches!(text(data, "kind")?, "text" | "reasoning" | "tool-call")
            {
                return Err(invalid(
                    "model-call first output repeats or has an invalid kind",
                ));
            }
            opened.first = Some(elapsed);
            return Ok(());
        }
        if !matches!(
            text(data, "outcome")?,
            "stop" | "tool-calls" | "max-tokens" | "error" | "aborted" | "closed" | "exception"
        ) {
            return Err(invalid("invalid model-call outcome"));
        }
        let first = optional_time(data, "firstOutputMs")?;
        let first_text = optional_time(data, "firstTextMs")?;
        if first != opened.first
            || first.is_some_and(|first| first > elapsed)
            || first_text
                .is_some_and(|text| first.is_none_or(|first| text < first) || text > elapsed)
        {
            return Err(invalid(
                "model-call completion timing disagrees with its first output",
            ));
        }
        if let Some(usage) = data.get("usage") {
            Usage::parse(usage)?;
        }
        if data.get("errorCode").is_some() {
            text(data, "errorCode")?;
        }
        let calls = data["toolCalls"]
            .as_array()
            .ok_or_else(|| invalid("model-call requested tools must be a list"))?;
        for call in calls {
            text(call, "callId")?;
            text(call, "name")?;
        }
        self.open.remove(&seq);
        Ok(())
    }
}
fn text<'a>(value: &'a Value, key: &str) -> io::Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| invalid("model-call field must be a string"))
}
fn count(value: &Value, key: &str) -> io::Result<u64> {
    super::usage::number(value.get(key))?.ok_or_else(|| invalid("model-call count is missing"))
}
fn optional_count(value: &Value, key: &str) -> io::Result<Option<u64>> {
    value.get(key).map(|_| count(value, key)).transpose()
}
fn time(value: &Value) -> io::Result<f64> {
    value
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0)
        .ok_or_else(|| invalid("model-call timing must be finite and nonnegative"))
}
fn optional_time(value: &Value, key: &str) -> io::Result<Option<f64>> {
    value.get(key).map(time).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_page_agent_calls_replay_without_conversation_step_coordinates() {
        let start = json!({"seq":1,"type":"llm/call-start","data":{"purpose":"browser-page-agent",
            "provider":"fixture","model":"same-model","messageCount":1,"systemChars":12,"tools":["AgentOutput"]}});
        let end = json!({"seq":2,"type":"llm/call-end","data":{"provider":"fixture","model":"same-model",
            "callSeq":1,"elapsedMs":50.0,"outcome":"tool-calls","toolCalls":[]}});
        assert!(History::replay(&[start.clone(), end]).is_ok());
        let mut invalid = start;
        invalid["data"]["turn"] = 1.into();
        invalid["data"]["step"] = 2.into();
        assert!(History::replay(&[invalid]).is_err());
    }
}
