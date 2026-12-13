//! Immutable transcript prefixes, revision receipts, and bounded version references.

use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io;

use super::{context, session_events, session_log::MAX_SAFE_INTEGER};

#[path = "host_session_worktrees.rs"]
mod worktrees;
pub(super) use worktrees::checkout;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    pub max_reference_bytes: usize,
}

impl Config {
    pub fn parse(value: &Value) -> io::Result<Self> {
        let mut complete = defaults();
        let fields = value
            .as_object()
            .ok_or_else(|| problem("Expected session-versions settings."))?;
        complete.as_object_mut().unwrap().extend(fields.clone());
        let config: Self = serde_json::from_value(complete)
            .map_err(|_| problem("Invalid session-versions settings."))?;
        if !(256..=super::attachments::MAX_TEXT_BODY).contains(&config.max_reference_bytes) {
            return Err(problem("Invalid session version reference byte limit."));
        }
        Ok(config)
    }
}

pub(super) fn defaults() -> Value {
    json!({"maxReferenceBytes":65_536})
}
pub(super) fn schema() -> Value {
    json!({
        "maxReferenceBytes":{"type":"number","min":256,"max":super::attachments::MAX_TEXT_BODY,"step":1,"default":65_536}
    })
}
pub(super) fn validate(value: &Value) -> io::Result<()> {
    Config::parse(value).map(|_| ())
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ForkRequest {
    pub session_id: String,
    pub at_seq: Option<u64>,
    pub before_seq: Option<u64>,
    pub worktree: Option<bool>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Edit {
    pub message_seq: u64,
    pub text: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RevisionRequest {
    pub session_id: String,
    pub workspace_id: Option<String>,
    pub idempotency_key: String,
    pub edit: Option<Edit>,
}

impl RevisionRequest {
    pub fn fingerprint(&self) -> String {
        digest(&json!([
            self.session_id,
            self.workspace_id,
            self.edit
                .as_ref()
                .map(|edit| json!({"messageSeq":edit.message_seq,"text":edit.text}))
        ]))
    }

    pub fn version_id(&self) -> String {
        format!(
            "version-{}",
            digest(&json!([self.session_id, self.idempotency_key]))
        )
    }
}

fn digest(value: &Value) -> String {
    Sha256::digest(serde_json::to_vec(value).expect("JSON values serialize"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) struct ForkPlan {
    pub cut: usize,
    pub turn: Option<u64>,
}

/// Resolve a completed-turn anchor or the first human message of an excluded turn.
pub(super) fn fork_plan(events: &[Value], request: &ForkRequest) -> io::Result<ForkPlan> {
    if request.at_seq.is_some_and(|seq| seq > MAX_SAFE_INTEGER)
        || request.before_seq.is_some_and(|seq| seq > MAX_SAFE_INTEGER)
        || request.at_seq.is_some() && request.before_seq.is_some()
    {
        return Err(problem("Expected one safe turn boundary."));
    }
    let path = session_events::selected(events)?;
    if let Some(before) = request.before_seq {
        let original = path
            .iter()
            .copied()
            .find(|event| event["seq"] == before)
            .ok_or_else(|| problem("The selected message is outside this version."))?;
        if original["type"] != "user/message" || original["data"]["source"]["kind"] != "user" {
            return Err(problem(
                "beforeSeq must identify a turn-opening user message.",
            ));
        }
        let opening = path
            .iter()
            .copied()
            .rev()
            .find(|event| {
                event["seq"].as_u64().is_some_and(|seq| seq < before)
                    && event["type"] == "turn/start"
            })
            .ok_or_else(|| problem("The selected message has no owning turn."))?;
        let start = opening["seq"].as_u64().unwrap();
        if path.iter().any(|event| {
            event["seq"]
                .as_u64()
                .is_some_and(|seq| start < seq && seq < before)
                && (event["type"] == "turn/end"
                    || event["type"] == "user/message" && event["data"]["source"]["kind"] == "user")
        }) {
            return Err(problem(
                "beforeSeq must identify the first human message of its turn.",
            ));
        }
        return Ok(ForkPlan {
            cut: start as usize,
            turn: opening["data"]["turn"].as_u64(),
        });
    }
    let boundary = request
        .at_seq
        .and_then(|at| {
            path.iter().copied().find(|event| {
                event["type"] == "turn/end" && event["seq"].as_u64().is_some_and(|seq| seq >= at)
            })
        })
        .or_else(|| {
            (request.at_seq.is_none() || request.at_seq.is_some_and(|at| at >= events.len() as u64))
                .then(|| {
                    path.iter()
                        .copied()
                        .rev()
                        .find(|event| event["type"] == "turn/end")
                })
                .flatten()
        })
        .ok_or_else(|| problem("The selected turn has not completed."))?;
    let mut cut = boundary["seq"].as_u64().unwrap() as usize + 1;
    while cut < events.len() && events[cut]["type"] != "turn/start" {
        cut += 1;
    }
    Ok(ForkPlan { cut, turn: None })
}

pub(super) struct RevisionPlan {
    pub message: Value,
    pub before_seq: u64,
    pub turn: u64,
    pub steering: bool,
    pub previous: Option<Value>,
}

/// Retain image descriptors and identify the immutable prefix for an edit or failed retry.
pub(super) fn revision_plan(
    events: &[Value],
    request: &RevisionRequest,
    running: bool,
) -> io::Result<RevisionPlan> {
    let path = session_events::selected(events)?;
    let previous_event = path
        .iter()
        .copied()
        .rev()
        .find(|event| event["type"] == "session/revision");
    if let Some(edit) = &request.edit {
        if edit.message_seq > MAX_SAFE_INTEGER
            || edit.text.len() > super::attachments::MAX_TEXT_BODY
        {
            return Err(problem("The edited prompt exceeds the supported size."));
        }
        let original = path
            .iter()
            .copied()
            .find(|event| event["seq"] == edit.message_seq)
            .filter(|event| {
                event["type"] == "user/message" && event["data"]["source"]["kind"] == "user"
            })
            .ok_or_else(|| problem("The selected event is not a user message in this version."))?;
        let opening = path
            .iter()
            .copied()
            .rev()
            .find(|event| {
                event["type"] == "turn/start"
                    && event["seq"]
                        .as_u64()
                        .is_some_and(|seq| seq < edit.message_seq)
            })
            .ok_or_else(|| problem("The selected user prompt has no owning turn."))?;
        let start = opening["seq"].as_u64().unwrap();
        if path.iter().any(|event| {
            event["type"] == "turn/end"
                && event["seq"]
                    .as_u64()
                    .is_some_and(|seq| start < seq && seq < edit.message_seq)
        }) {
            return Err(problem("The selected user prompt has no owning turn."));
        }
        let content = original["data"]["content"]
            .as_array()
            .ok_or_else(|| problem("The original prompt has no supported content."))?;
        if content
            .iter()
            .any(|part| !matches!(part["type"].as_str(), Some("text" | "image")))
        {
            return Err(problem(
                "This prompt contains content that the editor cannot preserve.",
            ));
        }
        let mut retained: Vec<_> = content
            .iter()
            .filter(|part| part["type"] == "image")
            .cloned()
            .collect();
        if edit.text.trim().is_empty() && retained.is_empty() {
            return Err(problem("Enter a message."));
        }
        retained.push(json!({"type":"text","text":edit.text}));
        let steering = path.iter().any(|event| {
            event["seq"]
                .as_u64()
                .is_some_and(|seq| start < seq && seq < edit.message_seq)
                && event["type"] == "user/message"
                && event["data"]["source"]["kind"] == "user"
        });
        return Ok(RevisionPlan {
            message: json!({"id":uuid::Uuid::new_v4().to_string(),"role":"user","content":retained,
                "source":{"kind":"user","rpcId":request.version_id()}}),
            before_seq: if steering { edit.message_seq } else { start },
            turn: opening["data"]["turn"]
                .as_u64()
                .ok_or_else(|| problem("The original turn is invalid."))?
                + u64::from(steering),
            steering,
            previous: None,
        });
    }
    let previous_event = previous_event
        .ok_or_else(|| problem("This version has no admitted prompt revision to retry."))?;
    let previous = &previous_event["data"];
    let message = previous["admission"]["message"].clone();
    if !previous["versionId"].is_string()
        || !message.is_object()
        || message["source"]["kind"] != "user"
    {
        return Err(problem(
            "This version has no admitted prompt revision to retry.",
        ));
    }
    let after = previous_event["seq"].as_u64().unwrap();
    let latest = path.iter().copied().rev().find(|event| {
        event["seq"].as_u64().is_some_and(|seq| seq > after)
            && event["type"] == "user/message"
            && event["data"]["source"]["kind"] == "user"
    });
    if latest.is_some_and(|event| event["data"]["id"] != message["id"]) {
        return Err(problem(
            "A later user prompt has already continued this revision.",
        ));
    }
    let tail = path.iter().copied().rev().find(|event| {
        event["seq"].as_u64().is_some_and(|seq| seq > after) && event["type"] == "turn/end"
    });
    if running
        || tail.is_some_and(|event| {
            !matches!(
                event["data"]["reason"]["kind"].as_str(),
                Some("error" | "aborted" | "interrupted" | "blocked")
            )
        })
    {
        return Err(problem(
            "Only a failed or interrupted revision can be retried.",
        ));
    }
    Ok(RevisionPlan {
        message,
        before_seq: after,
        turn: previous["turn"]
            .as_u64()
            .ok_or_else(|| problem("The prior revision has no turn."))?,
        steering: false,
        previous: Some(previous.clone()),
    })
}

/// The reference is logged context, includes citations, and never decodes image contents.
pub(super) fn reference(events: &[&Value], version: &str, max_bytes: usize) -> io::Result<String> {
    reference_at(events, version, max_bytes, 0)
}

/// Page reference text using UTF-16 continuation offsets without splitting Unicode code points.
pub(super) fn reference_at(
    events: &[&Value],
    version: &str,
    max_bytes: usize,
    offset: usize,
) -> io::Result<String> {
    let lines: Vec<_> = events
        .iter()
        .filter(|event| event["surfaceOp"] == "append")
        .filter_map(|event| {
            context::event_message(event).map(|message| {
                format!(
                    "{{\"seq\":{},\"role\":{},\"content\":{}}}",
                    event["seq"], message["role"], message["content"]
                )
            })
        })
        .collect();
    let content = lines.join("\n");
    let length = content.encode_utf16().count();
    if offset > length {
        return Err(problem("Invalid version reference offset."));
    }
    let mut start = 0;
    let mut units = 0;
    for (index, point) in content.char_indices() {
        if units == offset {
            start = index;
            break;
        }
        units += point.len_utf16();
        if units > offset {
            return Err(problem(
                "Version reference offset splits a Unicode code point.",
            ));
        }
        start = index + point.len_utf8();
    }
    let header = format!("Referenced session version {version}\nOffset {offset}\n");
    let overhead = header.len()
        + format!("\nNext offset: {length}")
            .len()
            .max("\nNext offset: end".len());
    if max_bytes < overhead + 4 {
        return Err(problem("Version reference byte limit is too small."));
    }
    let mut end = start;
    let mut units = offset;
    for point in content[start..].chars() {
        if overhead + end - start + point.len_utf8() > max_bytes {
            break;
        }
        end += point.len_utf8();
        units += point.len_utf16();
    }
    let next = if end == content.len() {
        "end".into()
    } else {
        units.to_string()
    };
    Ok(format!(
        "{header}{}\nNext offset: {next}",
        &content[start..end]
    ))
}

fn problem(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: u64, kind: &str, data: Value) -> Value {
        json!({"seq":seq,"time":seq,"type":kind,"data":data})
    }

    #[test]
    fn fork_anchor_never_clips_an_open_turn_backward() {
        let events = vec![
            event(0, "turn/start", json!({"turn":1})),
            event(1, "turn/end", json!({})),
            event(2, "session/title", json!({"title":"Title"})),
            event(3, "turn/start", json!({"turn":2})),
            event(4, "user/message", json!({"source":{"kind":"user"}})),
        ];
        let mut request = ForkRequest {
            session_id: "s".into(),
            at_seq: Some(4),
            before_seq: None,
            worktree: None,
        };
        assert!(fork_plan(&events, &request).is_err());
        request.at_seq = Some(100);
        assert_eq!(fork_plan(&events, &request).unwrap().cut, 3);
        request.at_seq = None;
        request.before_seq = Some(4);
        assert_eq!(fork_plan(&events, &request).unwrap().cut, 3);
    }

    #[test]
    fn revision_replaces_text_preserves_images_and_distinguishes_steering() {
        let image = json!({"type":"image","attachment":{"attachmentId":"retained"}});
        let mut events = vec![
            event(0, "turn/start", json!({"turn":1})),
            event(
                1,
                "user/message",
                json!({
            "id":"old","source":{"kind":"user"},"content":[image,{"type":"text","text":"old"}]}),
            ),
        ];
        let mut request = RevisionRequest {
            session_id: "s".into(),
            workspace_id: None,
            idempotency_key: "key".into(),
            edit: Some(Edit {
                message_seq: 1,
                text: "new".into(),
            }),
        };
        let plan = revision_plan(&events, &request, false).unwrap();
        assert_eq!(plan.message["content"][0], image);
        assert_eq!(plan.before_seq, 0);
        assert!(!plan.steering);
        events.push(event(
            2,
            "user/message",
            json!({"source":{"kind":"user"},"content":[{"type":"text","text":"steer"}]}),
        ));
        request.edit.as_mut().unwrap().message_seq = 2;
        let plan = revision_plan(&events, &request, false).unwrap();
        assert_eq!(plan.before_seq, 2);
        assert_eq!(plan.turn, 2);
        assert!(plan.steering);
    }

    #[test]
    fn version_reference_pages_keep_utf16_offsets_and_image_descriptors() {
        let mut user = event(
            7,
            "user/message",
            json!({"role":"user","content":[
                {"type":"text","text":"A😀B".repeat(50)},
                {"type":"image","attachment":{"attachmentId":"retained-image"}}
            ]}),
        );
        user["surfaceOp"] = json!("append");
        let events = [&user];
        let full = reference(&events, "original", 65_536).unwrap();
        assert_eq!(full, reference_at(&events, "original", 65_536, 0).unwrap());
        let body = full
            .strip_prefix("Referenced session version original\nOffset 0\n")
            .unwrap()
            .strip_suffix("\nNext offset: end")
            .unwrap();
        assert!(body.contains("retained-image"));
        let split = body[..body.find('😀').unwrap()].encode_utf16().count() + 1;
        assert_eq!(
            reference_at(&events, "original", 256, split)
                .unwrap_err()
                .to_string(),
            "Version reference offset splits a Unicode code point."
        );
        assert!(reference_at(&events, "original", 256, body.encode_utf16().count() + 1).is_err());
        let mut offset = 0;
        let mut assembled = String::new();
        let mut pages = 0;
        loop {
            let page = reference_at(&events, "original", 256, offset).unwrap();
            assert!(page.len() <= 256);
            let header = format!("Referenced session version original\nOffset {offset}\n");
            let (content, next) = page
                .strip_prefix(&header)
                .unwrap()
                .rsplit_once("\nNext offset: ")
                .unwrap();
            assembled.push_str(content);
            pages += 1;
            if next == "end" {
                break;
            }
            let next: usize = next.parse().unwrap();
            assert!(next > offset);
            offset = next;
        }
        assert!(pages > 1);
        assert_eq!(assembled, body);
    }
}
