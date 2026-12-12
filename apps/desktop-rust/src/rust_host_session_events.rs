//! Lossless packed events and the visible path of a persisted transcript.

use serde::Deserialize;
use serde_json::{json, Number, Value};
use std::{collections::HashMap, io};

use super::session_log::{invalid, MAX_SAFE_INTEGER};

const ORIGINAL: &str = "original";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Packed<T> {
    #[serde(rename = "type")]
    _kind: String,
    seq0: u64,
    time0: i64,
    data: T,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextRun {
    turn: Number,
    step: Number,
    index: Number,
    dt: Vec<i64>,
    texts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallRun {
    turn: Number,
    step: Number,
    index: Number,
    dt: Vec<i64>,
    args: Vec<String>,
    id: String,
    name: Option<String>,
}

/// Append a normal event or expand one packed storage record without losing chunk boundaries.
pub(super) fn append_record(record: Value, events: &mut Vec<Value>) -> io::Result<()> {
    let kind = record["type"]
        .as_str()
        .ok_or_else(|| invalid("session event has no type"))?;
    match kind {
        "text-chunks" | "reasoning-chunks" => {
            let chunk_type = if kind == "text-chunks" {
                "text-delta"
            } else {
                "reasoning-delta"
            };
            let run: Packed<TextRun> = serde_json::from_value(record)?;
            let data = run.data;
            append_run(
                events,
                run.seq0,
                run.time0,
                &data.dt,
                data.texts,
                |text| json!({"turn":data.turn,"step":data.step,"chunk":{"type":chunk_type,"index":data.index,"text":text}}),
            )
        }
        "tool-call-chunks" => {
            if record["data"].get("name") == Some(&Value::Null) {
                return Err(invalid("packed tool name must be a string when present"));
            }
            let run: Packed<CallRun> = serde_json::from_value(record)?;
            let data = run.data;
            append_run(
                events,
                run.seq0,
                run.time0,
                &data.dt,
                data.args,
                |arguments_delta| {
                    let mut chunk = json!({"type":"tool-call-delta","index":data.index,"id":data.id,"argumentsDelta":arguments_delta});
                    if let Some(name) = &data.name {
                        chunk["name"] = json!(name)
                    }
                    json!({"turn":data.turn,"step":data.step,"chunk":chunk})
                },
            )
        }
        _ => {
            if kind == "request/header-delta"
                || (kind == "request/header" && record["data"]["reason"] == "fallback")
            {
                return Err(invalid("unsupported legacy request header"));
            }
            let ignorable = record.get("ignorable");
            if ignorable.is_some_and(|flag| flag != &Value::Bool(true)) {
                return Err(invalid("invalid ignorable session event marker"));
            }
            if ignorable.is_none()
                && super::vocabulary::SESSION_EVENT_TYPES
                    .binary_search(&kind)
                    .is_err()
            {
                return Err(invalid("unknown required session event type"));
            }
            if record["seq"].as_u64() != Some(events.len() as u64)
                || !record["time"]
                    .as_i64()
                    .is_some_and(|time| time.unsigned_abs() <= MAX_SAFE_INTEGER)
                || record.get("data").is_none()
            {
                return Err(invalid("invalid or non-contiguous session event"));
            }
            super::retry::validate(events, &record)?;
            super::subagents::validate_admission_event(&record)?;
            events.push(record);
            Ok(())
        }
    }
}

fn append_run(
    events: &mut Vec<Value>,
    seq: u64,
    mut time: i64,
    gaps: &[i64],
    fragments: Vec<String>,
    make_data: impl Fn(String) -> Value,
) -> io::Result<()> {
    if seq != events.len() as u64
        || fragments.is_empty()
        || gaps.len() != fragments.len() - 1
        || seq
            .checked_add(gaps.len() as u64)
            .is_none_or(|last| last > MAX_SAFE_INTEGER)
    {
        return Err(invalid("invalid packed session chunk range"));
    }
    for (index, text) in fragments.into_iter().enumerate() {
        let gap = index.checked_sub(1).map_or(0, |previous| gaps[previous]);
        if gap.unsigned_abs() > MAX_SAFE_INTEGER {
            return Err(invalid("invalid packed session chunk gap"));
        }
        time = time
            .checked_add(gap)
            .filter(|time| time.unsigned_abs() <= MAX_SAFE_INTEGER)
            .ok_or_else(|| invalid("invalid packed session chunk time"))?;
        events.push(json!({"type":"assistant/chunk","seq":seq + index as u64,"time":time,"data":make_data(text)}));
    }
    Ok(())
}

struct Version {
    current: String,
    versioned: bool,
    visible: Vec<bool>,
}

fn version_path(events: &[Value]) -> io::Result<Version> {
    version_path_requested(events, None)
}

fn version_path_requested(events: &[Value], requested: Option<&str>) -> io::Result<Version> {
    let mut heads = HashMap::<&str, Option<usize>>::from([(ORIGINAL, None)]);
    let mut previous: Vec<Option<usize>> = vec![None; events.len()];
    let mut selected = ORIGINAL;
    for (seq, event) in events.iter().enumerate() {
        match event["type"].as_str() {
            Some("session/version") => {
                let data = &event["data"];
                let id = data["versionId"]
                    .as_str()
                    .filter(|id| !id.is_empty() && !heads.contains_key(id))
                    .ok_or_else(|| invalid("session version identifier is not new"))?;
                let mut head = *data["parentVersionId"]
                    .as_str()
                    .and_then(|id| heads.get(id))
                    .ok_or_else(|| invalid("session version parent does not exist"))?;
                let before = data["beforeSeq"]
                    .as_u64()
                    .filter(|prefix| *prefix <= seq as u64)
                    .ok_or_else(|| invalid("invalid session version prefix"))?
                    as usize;
                while head.is_some_and(|n| n > before) {
                    head = head.and_then(|n| previous[n])
                }
                if before > 0 && before < seq && head != Some(before) {
                    return Err(invalid(
                        "session version prefix is outside its parent transcript",
                    ));
                }
                if head == Some(before) {
                    head = previous[before]
                }
                heads.insert(id, head);
                selected = id;
            }
            Some("session/version-selected") => {
                selected = event["data"]["versionId"]
                    .as_str()
                    .filter(|id| heads.contains_key(id))
                    .ok_or_else(|| invalid("selected session version does not exist"))?;
            }
            _ => {
                previous[seq] = heads.insert(selected, Some(seq)).flatten();
            }
        }
    }
    if let Some(id) = requested {
        selected = *heads
            .get_key_value(id)
            .ok_or_else(|| invalid("requested session version does not exist"))?
            .0;
    }
    let versioned = heads.len() > 1;
    let mut visible = vec![!versioned; events.len()];
    if versioned {
        let mut current = heads[selected];
        while let Some(seq) = current {
            visible[seq] = true;
            current = previous[seq];
        }
        for (seq, event) in events.iter().enumerate() {
            if matches!(
                event["type"].as_str(),
                Some("session/version" | "session/version-selected")
            ) {
                visible[seq] = true;
            }
        }
    }
    Ok(Version {
        current: selected.into(),
        versioned,
        visible,
    })
}

/// The selected version keeps immutable prefix events in their original sequence order.
pub(super) fn selected(events: &[Value]) -> io::Result<Vec<&Value>> {
    let version = version_path(events)?;
    Ok(events
        .iter()
        .enumerate()
        .filter_map(|(seq, event)| version.visible[seq].then_some(event))
        .collect())
}

pub(super) fn current_version(events: &[Value]) -> io::Result<String> {
    Ok(version_path(events)?.current)
}

pub(super) fn selected_version<'a>(events: &'a [Value], id: &str) -> io::Result<Vec<&'a Value>> {
    let version = version_path_requested(events, Some(id))?;
    Ok(events
        .iter()
        .enumerate()
        .filter_map(|(seq, event)| version.visible[seq].then_some(event))
        .collect())
}

pub(super) fn version_state(events: &[Value]) -> io::Result<Value> {
    let current = current_version(events)?;
    let mut versions = vec![json!({"id":ORIGINAL})];
    for event in events {
        if event["type"] == "session/version" {
            versions.push(json!({"id":event["data"]["versionId"]}));
        }
        if event["type"] == "session/revision" {
            let id = event["data"]["versionId"].as_str().unwrap_or(ORIGINAL);
            if let Some(version) = versions.iter_mut().find(|version| version["id"] == id) {
                version["revision"] = event["data"].clone();
            }
        }
    }
    Ok(json!({"current":current,"versions":versions}))
}

pub(super) fn restore_inbox(events: &[Value], seed_length: u64) -> io::Result<super::inbox::Inbox> {
    let version = version_path(events)?;
    super::inbox::Inbox::replay(events.iter().enumerate().filter_map(|(seq, event)| {
        (seq as u64 >= seed_length && version.visible[seq]).then_some(event)
    }))
}

/// Page backward by appended messages while keeping their source chunks on the same page.
pub(super) fn page(
    events: &[Value],
    before_seq: Option<u64>,
    max_messages: usize,
) -> io::Result<Value> {
    let version = version_path(events)?;
    let tail = before_seq
        .unwrap_or(events.len() as u64)
        .min(events.len() as u64) as usize;
    let mut cut = 0;
    let mut count = 0;
    for seq in (0..tail).rev().filter(|&seq| version.visible[seq]) {
        let event = &events[seq];
        if !matches!(
            event["type"].as_str(),
            Some("user/message" | "assistant/message")
        ) || event["surfaceOp"] != "append"
        {
            continue;
        }
        count += 1;
        if count == max_messages {
            cut = seq;
            if let Some(sources) = event.get("sourceEventSeqs") {
                let sources = sources
                    .as_array()
                    .ok_or_else(|| invalid("invalid message source range"))?;
                for source in sources {
                    let source = source
                        .as_u64()
                        .filter(|source| *source <= seq as u64)
                        .ok_or_else(|| invalid("invalid message source sequence"))?;
                    cut = cut.min(source as usize);
                }
            }
            break;
        }
    }
    let mut rows = Vec::new();
    let mut calls = HashMap::new();
    for seq in (0..tail).filter(|&seq| version.visible[seq]) {
        let event = &events[seq];
        let mut entry = json!({"event":event});
        if let Some(view) = super::web::call_view(event)
            .or_else(|| super::shell_presentation::call(event))
            .or_else(|| super::media_presentation::call(event))
            .or_else(|| crate::schedule_tools::call_view(event))
            .or_else(|| crate::session_control::call_view(event))
        {
            if let Some(id) = event["data"]["callId"].as_str() {
                calls.insert(id, event);
            }
            entry["view"] = view;
        } else if let Some(call) = event["data"]["message"]["source"]["callId"]
            .as_str()
            .and_then(|id| calls.remove(id))
        {
            if let Some(view) = super::web::result_view(event, call)
                .or_else(|| super::shell_presentation::result(event, call))
                .or_else(|| super::media_presentation::result(event, call))
            {
                entry["view"] = view;
            }
        }
        if event["type"] == "turn/end" {
            calls.clear();
        }
        if seq >= cut {
            rows.push(entry);
        }
    }
    let mut result = json!({"events":rows,"hasMore":cut > 0});
    if version.versioned {
        result["versionId"] = json!(version.current)
    }
    if before_seq.is_none() {
        let title = events
            .iter()
            .rev()
            .find(|event| event["type"] == "session/title")
            .map(|event| &event["data"]["title"])
            .unwrap_or(&Value::Null);
        if title.is_null() || title.as_str().is_some_and(|title| !title.is_empty()) {
            result["projections"] =
                json!({"asOfSeq":events.len() as i64 - 1,"values":{"title":title}});
        }
        if events.iter().any(|event| event["type"] == "todo/write") {
            let todos = events
                .iter()
                .enumerate()
                .rev()
                .filter(|(seq, _)| version.visible[*seq])
                .find_map(|(_, event)| match event["type"].as_str() {
                    Some("todo/write") => Some(&event["data"]["todos"]),
                    Some("turn/start") => Some(&Value::Null),
                    _ => None,
                })
                .unwrap_or(&Value::Null);
            result["projections"]["values"]["todos"] = todos.clone();
        }
    }
    Ok(result)
}
