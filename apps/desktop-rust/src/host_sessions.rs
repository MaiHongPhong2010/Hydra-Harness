//! Read-only session listings and history pages for the Rust Host.

use serde::Deserialize;
use serde_json::{json, Value};
use std::{cmp::Reverse, collections::BTreeSet, fs, io, num::NonZeroUsize, path::Path};

use super::{
    agent_presets,
    attachments::{self, MediaReference},
    session_events,
    session_log::{Header, Store, MAX_SAFE_INTEGER},
};

const DEFAULT_MAX_MESSAGES: usize = 50;
const BLANK_PROBE_BYTES: u64 = 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HistoryRequest {
    pub session_id: String,
    pub before_seq: Option<u64>,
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
    listing(profile, false, |header| header.cwd.is_some())
}

pub(super) fn list_owned(profile: &Path) -> io::Result<Value> {
    listing(profile, true, |header| header.cwd.is_some())
}

/// Read list metadata only for sessions selected by the calling scope.
pub(super) fn list_owned_for(profile: &Path, sessions: &BTreeSet<String>) -> io::Result<Value> {
    listing(profile, true, |header| sessions.contains(&header.id))
}

/// Include sessions with and without a workspace for the owner sharing picker.
pub(super) fn list_shareable(profile: &Path) -> io::Result<Value> {
    listing(profile, true, |_| true)
}

fn listing(profile: &Path, owned: bool, include: impl Fn(&Header) -> bool) -> io::Result<Value> {
    let store = Store::open(profile)?;
    let cache = projection_cache(profile);
    let mut summaries = Vec::new();
    for artifact in store.artifacts(None)? {
        let header = &artifact.header;
        if !include(header) {
            continue;
        }
        let cwd = header.cwd.as_deref();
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
        let probe = if owned {
            store.read_owned(&artifact).ok()
        } else if !proven_visible && artifact.size <= BLANK_PROBE_BYTES {
            store.read_only(&artifact).ok()
        } else {
            None
        };
        let probe_events = probe.as_ref().map(|log| log.events.as_slice());
        let probed = probe_events.map(|events| {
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
        let preset = match probe_events {
            Some(events) => agent_presets::effective(header, events).ok().flatten(),
            None => header.agent_preset.as_deref(),
        };
        if let Some(preset) = preset {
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
        if let Some(log) = probe.as_ref() {
            let versions = session_events::version_state(&log.events)?;
            if versions["versions"]
                .as_array()
                .is_some_and(|versions| versions.len() > 1)
            {
                item["versionState"] = versions;
            }
            if let Some(revision) = session_events::selected(&log.events)?
                .into_iter()
                .rev()
                .find(|event| {
                    event["type"] == "session/revision" && event["data"]["sessionId"] == header.id
                })
            {
                item["revision"] = revision["data"].clone();
            }
            let values = log.context.projections();
            item["projections"] = json!({"asOfSeq":log.events.len() as i64-1,"values":values});
        }
        summaries.push((updated, item));
    }
    summaries.sort_by_key(|(updated, _)| Reverse(*updated));
    let items: Vec<_> = summaries.into_iter().map(|(_, item)| item).collect();
    Ok(json!({"items":items}))
}

pub(super) fn history(
    profile: &Path,
    request: &HistoryRequest,
    owned: bool,
    preparation: super::request_image::Config,
    action_cards: bool,
) -> io::Result<Option<Value>> {
    let Some(log) = inspected(profile, &request.session_id, owned)? else {
        return Ok(None);
    };
    let events = &log.events;
    let mut history = session_events::page(
        &events,
        request.before_seq,
        request
            .max_messages
            .map_or(DEFAULT_MAX_MESSAGES, NonZeroUsize::get),
    )?;
    if request.before_seq.is_none() {
        if !history["projections"].is_object() {
            history["projections"] = json!({"asOfSeq":events.len() as i64-1,"values":{}});
        }
        history["projections"]["values"]
            .as_object_mut()
            .unwrap()
            .extend(log.context.projections().as_object().unwrap().clone());
        if action_cards {
            history["projections"]["values"]["actionCards"] = log.context.action_cards.projection();
        }
    }
    if owned && request.before_seq.is_none() {
        add_image_limits(&mut history, events.len() as i64 - 1, preparation);
        if !log.subagent {
            history["projections"]["values"]["fileUploads"] = json!(true);
            history["projections"]["values"]["imageUploads"] = json!(true);
        }
        history["projections"]["values"]["permissions"] =
            super::policy::Policy::fold(&events, super::policy::Preset::composition_default())
                .projection();
    }
    Ok(Some(history))
}

pub(super) fn add_image_limits(
    history: &mut Value,
    seq: i64,
    preparation: super::request_image::Config,
) {
    history["projections"]["asOfSeq"] = json!(seq);
    history["projections"]["values"]["imageLimits"] = attachments::limits(preparation);
}

pub(super) enum AttachmentRead {
    MissingSession,
    Unreferenced,
    Found(Result<MediaReference, attachments::Error>),
}

pub(super) fn attachment(
    profile: &Path,
    session: &str,
    attachment_id: &str,
    owned: bool,
) -> io::Result<AttachmentRead> {
    let Some(events) = transcript(profile, session, owned)? else {
        return Ok(AttachmentRead::MissingSession);
    };
    let Some(reference) = attachments::referenced_media(&events, attachment_id) else {
        return Ok(AttachmentRead::Unreferenced);
    };
    Ok(AttachmentRead::Found(MediaReference::from_value(reference)))
}

fn transcript(profile: &Path, session: &str, owned: bool) -> io::Result<Option<Vec<Value>>> {
    Ok(inspected(profile, session, owned)?.map(|log| log.events))
}

fn inspected(
    profile: &Path,
    session: &str,
    owned: bool,
) -> io::Result<Option<super::session_log::StoredTranscript>> {
    let store = Store::open(profile)?;
    let Some(artifact) = store
        .artifacts(Some(session))?
        .into_iter()
        .find(|log| log.header.cwd.is_some())
    else {
        return Ok(None);
    };
    let events = if owned {
        store.read_owned(&artifact)?
    } else {
        store.read_only(&artifact)?
    };
    Ok(Some(events))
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
