//! Read-only session listings and history pages for the Rust Host.

use serde::Deserialize;
use serde_json::{json, Value};
use std::{cmp::Reverse, fs, io, num::NonZeroUsize, path::Path};

use super::{
    session_events,
    session_log::{Header, Store, MAX_SAFE_INTEGER},
};

const DEFAULT_MAX_MESSAGES: usize = 50;
const BLANK_PROBE_BYTES: u64 = 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HistoryRequest {
    pub session_id: String,
    before_seq: Option<u64>,
    max_messages: Option<NonZeroUsize>,
}

impl HistoryRequest {
    pub fn parse(payload: &Value) -> Option<Self> {
        for key in ["beforeSeq", "maxMessages"] {
            if payload
                .get(key)
                .is_some_and(|value| !value.as_u64().is_some_and(|n| n <= MAX_SAFE_INTEGER))
            {
                return None;
            }
        }
        serde_json::from_value(payload.clone()).ok()
    }
}

pub(super) fn list(profile: &Path) -> io::Result<Value> {
    listing(profile, false)
}

pub(super) fn list_owned(profile: &Path) -> io::Result<Value> {
    listing(profile, true)
}

fn listing(profile: &Path, owned: bool) -> io::Result<Value> {
    let store = Store::open(profile)?;
    let cache = projection_cache(profile);
    let mut summaries = Vec::new();
    for artifact in store.artifacts(None)? {
        let header = &artifact.header;
        let Some(cwd) = header.cwd.as_deref() else {
            continue;
        };
        let checkpoint = checkpoint_for(&cache, header);
        let metadata = checkpoint
            .and_then(|record| cache_row(record, "sessionListMetadata", 2))
            .map(|row| &row["val"])
            .filter(|value| {
                value["blank"].is_boolean()
                    && (value["lastPromptAt"].is_null()
                        || value["lastPromptAt"]
                            .as_u64()
                            .is_some_and(|n| n <= MAX_SAFE_INTEGER))
            });
        let proven_visible = metadata.is_some_and(|value| value["blank"] == false);
        let probe = (owned || (!proven_visible && artifact.size <= BLANK_PROBE_BYTES))
            .then(|| store.read(&artifact).ok())
            .flatten();
        let probed = probe.as_deref().map(|events| {
            let blank = !events.iter().any(|event| event["type"] == "turn/start");
            let prompt = events
                .iter()
                .rev()
                .find(|event| {
                    event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
                })
                .and_then(|event| event["time"].as_u64());
            (blank, prompt)
        });
        let blank = probed.is_some_and(|(blank, _)| blank);
        let last_prompt_at = probed.map_or_else(
            || metadata.and_then(|value| value["lastPromptAt"].as_u64()),
            |(_, prompt)| prompt,
        );
        let updated = header.created_at.max(last_prompt_at.unwrap_or_default());
        let mut item = json!({"sessionId":header.id,"updatedAt":updated,"running":false,"blank":blank,"cwd":cwd});
        if let Some(parent) = &header.parent_session {
            item["parentSessionId"] = json!(parent)
        }
        if let Some(origin) = &header.origin {
            item["origin"] = json!(origin)
        }
        if let Some(preset) = &header.agent_preset {
            item["agentPreset"] = json!(preset)
        }
        if let Some(version) = metadata
            .and_then(|value| value.get("versionState"))
            .filter(|value| value.is_object())
        {
            item["versionState"] = version.clone();
        }
        if let Some(revision) = metadata
            .and_then(|value| value.get("revision"))
            .filter(|value| value["sessionId"] == header.id)
        {
            item["revision"] = revision.clone();
        }
        if let Some(title) = checkpoint
            .and_then(|record| cache_row(record, "title", 1))
            .filter(|row| {
                row["val"].is_null() || row["val"].as_str().is_some_and(|title| !title.is_empty())
            })
        {
            item["projections"] = json!({"asOfSeq":title["seq"],"values":{"title":title["val"]}});
        }
        summaries.push((updated, item));
    }
    summaries.sort_by_key(|(updated, _)| Reverse(*updated));
    let items: Vec<_> = summaries.into_iter().map(|(_, item)| item).collect();
    Ok(json!({"items":items}))
}

pub(super) fn history(profile: &Path, request: &HistoryRequest) -> io::Result<Option<Value>> {
    let store = Store::open(profile)?;
    let Some(artifact) = store
        .artifacts(Some(&request.session_id))?
        .into_iter()
        .find(|log| log.header.cwd.is_some())
    else {
        return Ok(None);
    };
    let events = store.read(&artifact)?;
    session_events::page(
        &events,
        request.before_seq,
        request
            .max_messages
            .map_or(DEFAULT_MAX_MESSAGES, NonZeroUsize::get),
    )
    .map(Some)
}

fn projection_cache(profile: &Path) -> Value {
    fs::read(profile.join("storages").join("session_projcache.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(|value| {
            value["unit"]["name"] == "session_projcache" && value["unit"]["version"] == 3
        })
        .unwrap_or(Value::Null)
}

fn checkpoint_for<'a>(cache: &'a Value, header: &Header) -> Option<&'a Value> {
    let record = cache["tables"]["sessions"].get(&header.id)?;
    let identity = &record["identity"];
    (identity["createdAt"].as_u64() == Some(header.created_at)
        && identity["cwd"].as_str() == header.cwd.as_deref())
    .then_some(record)
}

fn cache_row<'a>(record: &'a Value, key: &str, version: u64) -> Option<&'a Value> {
    let row = record["rows"].get(key)?;
    (row["ver"].as_u64() == Some(version)
        && row.get("val").is_some()
        && row["seq"]
            .as_i64()
            .is_some_and(|seq| seq >= -1 && seq.unsigned_abs() <= MAX_SAFE_INTEGER))
    .then_some(row)
}
