//! Durable title state and raw-source attribution outside the conversation's model surface.

use super::session_log::{invalid, MAX_SAFE_INTEGER};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io,
    sync::{Arc, OnceLock},
};

pub(super) const NAMESPACE: &str = "session-title";

#[cfg(test)]
#[path = "rust_host_titles_inherited_tests.rs"]
mod inherited_tests;

#[derive(Clone)]
pub(super) struct Config {
    words: usize,
    fallback_bytes: usize,
    pub max_bytes: usize,
}
impl Config {
    pub fn defaults() -> Value {
        json!({"fallbackMaxWords":5,"fallbackMaxBytes":40,"maxTitleBytes":80})
    }
    pub fn schema() -> Value {
        let n = json!({"type":"number","min":1,"max":MAX_SAFE_INTEGER,"step":1});
        json!({"fallbackMaxWords":n,"fallbackMaxBytes":n,"maxTitleBytes":n})
    }
    pub fn parse(value: &Value) -> io::Result<Self> {
        let fields = value
            .as_object()
            .ok_or_else(|| invalid("session-title settings must be a mapping"))?;
        if fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "fallbackMaxWords" | "fallbackMaxBytes" | "maxTitleBytes"
            )
        }) {
            return Err(invalid("unknown session-title setting"));
        }
        let defaults = Self::defaults();
        let count = |key: &str| {
            super::usage::number(value.get(key).or_else(|| defaults.get(key)))?
                .filter(|n| *n > 0)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| invalid("session-title limits must be positive safe integers"))
        };
        let config = Self {
            words: count("fallbackMaxWords")?,
            fallback_bytes: count("fallbackMaxBytes")?,
            max_bytes: count("maxTitleBytes")?,
        };
        if config.fallback_bytes > config.max_bytes {
            return Err(invalid("fallbackMaxBytes exceeds maxTitleBytes"));
        }
        Ok(config)
    }
}

fn strip_osc(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut out = String::with_capacity(text.len());
    while let Some(ch) = chars.next() {
        if ch == '\u{9d}' || ch == '\u{1b}' && chars.peek() == Some(&']') {
            if ch == '\u{1b}' {
                chars.next();
            }
            while let Some(ch) = chars.next() {
                if ch == '\u{7}' {
                    break;
                }
                if ch == '\u{1b}' && chars.peek() == Some(&'\\') {
                    chars.next();
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn normalize(text: &str, bytes: usize) -> String {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    let patterns=PATTERNS.get_or_init(||[
        r"(?:\x1b\[|\x{009b})[0-?]*[ -/]*[@-~]",r"\x1b[@-_]",
        r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x{009f}]",
        r"[\x{200b}\x{200e}\x{200f}\x{202a}-\x{202e}\x{2060}-\x{2064}\x{2066}-\x{206f}\x{feff}]",
    ].into_iter().map(|pattern|Regex::new(pattern).expect("constant title normalization pattern")).collect());
    let mut text = strip_osc(text);
    for pattern in patterns {
        text = pattern.replace_all(&text, "").into_owned();
    }
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut end = clean.len().min(bytes);
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    clean[..end].trim_end().to_owned()
}

/// Return exact newline-joined human text when its normalized form is visible.
pub(super) fn human(event: &Value) -> Option<String> {
    if event["type"] != "user/message" || event["data"]["source"]["kind"] != "user" {
        return None;
    }
    let text = event["data"]["content"]
        .as_array()?
        .iter()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (!normalize(&text, usize::MAX).is_empty()).then_some(text)
}

fn text_digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

fn safe_seq(value: &Value) -> io::Result<u64> {
    value
        .as_u64()
        .filter(|seq| *seq <= MAX_SAFE_INTEGER)
        .ok_or_else(|| invalid("title provenance requires a nonnegative safe integer sequence"))
}

fn safe_parent(parent: &str) -> bool {
    let upper = parent.to_ascii_uppercase();
    parent.len() <= 96
        && parent
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && parent
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        && !["CON", "PRN", "AUX", "NUL"].contains(&upper.as_str())
        && !upper
            .strip_prefix("COM")
            .or_else(|| upper.strip_prefix("LPT"))
            .is_some_and(|suffix| suffix.len() == 1 && matches!(suffix.as_bytes()[0], b'1'..=b'9'))
}

/// Foreign citations are ordered in their original log; they never become local human message ids.
fn foreign_title(data: &Value, source_seq: u64) -> io::Result<()> {
    let fields = data
        .as_object()
        .ok_or_else(|| invalid("invalid inherited title data"))?;
    if fields.len() != 3
        || !["title", "messageSeqs", "source"]
            .iter()
            .all(|key| fields.contains_key(*key))
    {
        return Err(invalid(
            "inherited title data requires exactly title, messageSeqs and source",
        ));
    }
    let title = data["title"]
        .as_str()
        .filter(|title| !title.is_empty() && normalize(title, usize::MAX) == *title)
        .ok_or_else(|| invalid("inherited session title must be normalized and nonempty"))?;
    let _ = title;
    let source = data["source"]
        .as_object()
        .ok_or_else(|| invalid("invalid inherited title source"))?;
    let kind = source
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("invalid inherited title source kind"))?;
    match kind {
        "user" | "fallback" if source.len() == 1 => {}
        "provider"
            if (source.len() == 2 || source.len() == 3)
                && source
                    .get("provider")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty())
                && source
                    .keys()
                    .all(|key| ["kind", "provider", "model"].contains(&key.as_str())) =>
        {
            if let Some(model) = source.get("model") {
                if !model.as_object().is_some_and(|model| model.len() == 2)
                    || !["provider", "model"]
                        .iter()
                        .all(|key| model[*key].as_str().is_some_and(|id| !id.is_empty()))
                {
                    return Err(invalid("invalid inherited title model provenance"));
                }
            }
        }
        _ => return Err(invalid("invalid inherited title source metadata")),
    }
    let seqs = data["messageSeqs"]
        .as_array()
        .ok_or_else(|| invalid("inherited title must identify its original human sources"))?;
    if seqs.is_empty() != (kind == "user") {
        return Err(invalid(
            "only an inherited user title has no human source sequences",
        ));
    }
    let mut prior = None;
    for value in seqs {
        let seq = safe_seq(value)?;
        if seq >= source_seq || prior.is_some_and(|prior| seq <= prior) {
            return Err(invalid(
                "inherited title sources must be ordered before their original title event",
            ));
        }
        prior = Some(seq);
    }
    Ok(())
}

fn inherited_data(event: &Value) -> io::Result<&Value> {
    if event["type"] != "session/title-inherited"
        || event["ignorable"] != true
        || event.get("surfaceOp").is_some()
    {
        return Err(invalid(
            "inherited title must be an ignorable log-only event",
        ));
    }
    safe_seq(&event["seq"])?;
    let data = &event["data"];
    if !data.as_object().is_some_and(|data| data.len() == 3)
        || !data["parentSessionId"].as_str().is_some_and(safe_parent)
    {
        return Err(invalid("invalid inherited title provenance"));
    }
    let source_seq = safe_seq(&data["sourceEventSeq"])?;
    foreign_title(&data["title"], source_seq)?;
    Ok(data)
}

/// Export only an actual title record; a previously inherited title keeps its original ancestor provenance.
pub(super) fn inherited(parent: &str, event: &Value) -> io::Result<Value> {
    if !safe_parent(parent) {
        return Err(invalid("invalid parent session id for inherited title"));
    }
    if event["type"] == "session/title-inherited" {
        return Ok(inherited_data(event)?.clone());
    }
    if event["type"] != "session/title" || event.get("surfaceOp").is_some() {
        return Err(invalid("only a log-only session title can be inherited"));
    }
    let seq = safe_seq(&event["seq"])?;
    foreign_title(&event["data"], seq)?;
    Ok(json!({"parentSessionId":parent,"sourceEventSeq":seq,"title":event["data"]}))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FramedMessage {
    seq: u64,
    text: String,
}

#[derive(Clone, Default)]
pub(super) struct State {
    first: Option<(u64, Arc<str>)>,
    human_seqs: Arc<BTreeMap<u64, [u8; 32]>>,
    pub latest: Option<Value>,
}
impl State {
    pub fn replay(events: &[Value]) -> io::Result<Self> {
        let mut state = Self::default();
        for event in events {
            state.fold(event)?;
        }
        Ok(state)
    }
    pub fn fold(&mut self, event: &Value) -> io::Result<()> {
        if let Some(text) = human(event) {
            let seq = event["seq"]
                .as_u64()
                .ok_or_else(|| invalid("invalid human message sequence"))?;
            Arc::make_mut(&mut self.human_seqs).insert(seq, text_digest(&text));
            if self.first.is_none() && self.latest.is_none() {
                self.first = Some((seq, Arc::from(text)));
            }
        }
        if event["type"] == "session/title-llm-request" {
            self.validate_request(event)?;
        }
        if event["type"] == "session/title" {
            let data = &event["data"];
            let title = data["title"]
                .as_str()
                .ok_or_else(|| invalid("invalid session title text"))?;
            if title.is_empty() || normalize(title, usize::MAX) != title {
                return Err(invalid(
                    "session title text must be normalized and nonempty",
                ));
            }
            let kind = data["source"]["kind"]
                .as_str()
                .filter(|kind| matches!(*kind, "user" | "fallback" | "provider"))
                .ok_or_else(|| invalid("invalid session title source"))?;
            let seqs = data["messageSeqs"]
                .as_array()
                .ok_or_else(|| invalid("session title must identify its human sources"))?;
            if seqs.is_empty() != (kind == "user") {
                return Err(invalid("only a user title has no human source sequences"));
            }
            self.source_seqs(event)?;
            if kind == "provider" {
                if !data["source"]["provider"]
                    .as_str()
                    .is_some_and(|name| !name.is_empty())
                {
                    return Err(invalid("title provider identity is missing"));
                }
                if let Some(model) = data["source"].get("model") {
                    if !["provider", "model"]
                        .into_iter()
                        .all(|key| model[key].as_str().is_some_and(|id| !id.is_empty()))
                    {
                        return Err(invalid("invalid title model provenance"));
                    }
                }
            }
            self.latest = Some(data.clone());
            self.first = None;
        }
        if event["type"] == "session/title-inherited" {
            let data = inherited_data(event)?;
            self.latest = Some(data["title"].clone());
            self.first = None;
        }
        Ok(())
    }

    /// Count eligible human messages in the raw log, including hidden versions.
    pub fn first_human_seq(&self) -> Option<u64> {
        self.human_seqs.first_key_value().map(|(seq, _)| *seq)
    }

    fn source_seqs(&self, event: &Value) -> io::Result<Vec<u64>> {
        let seqs = event["data"]["messageSeqs"]
            .as_array()
            .ok_or_else(|| invalid("session title must identify its human sources"))?;
        let event_seq = event["seq"]
            .as_u64()
            .ok_or_else(|| invalid("invalid session title event sequence"))?;
        let mut prior = None;
        seqs.iter()
            .map(|seq| {
                let seq = seq
                    .as_u64()
                    .filter(|seq| {
                        *seq < event_seq
                            && self.human_seqs.contains_key(seq)
                            && prior.is_none_or(|last| *seq > last)
                    })
                    .ok_or_else(|| {
                        invalid("title source sequences must be ordered human messages")
                    })?;
                prior = Some(seq);
                Ok(seq)
            })
            .collect()
    }

    fn validate_request(&self, event: &Value) -> io::Result<()> {
        let data = &event["data"];
        let text = |value: &Value| value.as_str().is_some_and(|text| !text.is_empty());
        if event.get("surfaceOp").is_some()
            || !text(&data["titleProvider"])
            || !text(&data["system"])
            || !["provider", "model"]
                .into_iter()
                .all(|key| text(&data["route"][key]))
            || !super::usage::number(data.get("maxTokens"))?.is_some_and(|tokens| tokens > 0)
        {
            return Err(invalid("invalid log-only session title request"));
        }
        let seqs = self.source_seqs(event)?;
        if seqs.is_empty() {
            return Err(invalid("session title request needs a human source"));
        }
        let message = data["messages"]
            .as_array()
            .filter(|messages| messages.len() == 1)
            .map(|messages| &messages[0])
            .ok_or_else(|| invalid("session title request requires one user message"))?;
        let content = message["content"]
            .as_array()
            .filter(|blocks| blocks.len() == 1)
            .map(|blocks| &blocks[0])
            .ok_or_else(|| invalid("session title request requires one text block"))?;
        if !message
            .as_object()
            .is_some_and(|message| message.len() == 4)
            || !text(&message["id"])
            || message["role"] != "user"
            || !message["source"]
                .as_object()
                .is_some_and(|source| source.len() == 2)
            || message["source"]["kind"] != "plugin"
            || message["source"]["plugin"] != "hydra-session-title-llm"
            || !content.as_object().is_some_and(|block| block.len() == 2)
            || content["type"] != "text"
        {
            return Err(invalid("invalid session title request message"));
        }
        let framed = content["text"]
            .as_str()
            .and_then(|text| {
                text.strip_prefix(
                    "Generate the session title from this JSON array of human messages:\n",
                )
            })
            .ok_or_else(|| invalid("invalid session title request framing"))?;
        let inputs: Vec<FramedMessage> = serde_json::from_str(framed)
            .map_err(|_| invalid("invalid session title source messages"))?;
        if serde_json::to_string(&inputs)? != framed
            || inputs.len() != seqs.len()
            || inputs.iter().zip(seqs).any(|(input, seq)| {
                input.seq != seq || self.human_seqs.get(&seq) != Some(&text_digest(&input.text))
            })
        {
            return Err(invalid(
                "session title request differs from its human sources",
            ));
        }
        Ok(())
    }
    pub fn fallback(&self, config: &Config) -> Option<Value> {
        if self.latest.is_some() {
            return None;
        }
        let (seq, text) = self.first.as_ref()?;
        let text = normalize(text, usize::MAX)
            .split(' ')
            .take(config.words)
            .collect::<Vec<_>>()
            .join(" ");
        let title = normalize(&text, config.fallback_bytes);
        (!title.is_empty())
            .then(|| json!({"title":title,"messageSeqs":[seq],"source":{"kind":"fallback"}}))
    }
    pub fn title(&self) -> Value {
        self.latest
            .as_ref()
            .map_or(Value::Null, |data| data["title"].clone())
    }
}
