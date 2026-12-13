//! Durable image occurrence selections, immutable message projection, and request budgets.

use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, io, sync::Arc};

pub(super) const TYPE: &str = "image/offload";
pub(super) const REQUIRED: &str = "IMAGE_OFFLOAD_REQUIRED";
const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Clone, Default)]
pub(super) struct State {
    messages: Arc<BTreeMap<u64, Arc<Value>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    targets: Vec<Target>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Target {
    seq: u64,
    image_indexes: Vec<u64>,
}

impl State {
    pub(super) fn has_offloads(&self) -> bool {
        !self.messages.is_empty()
    }

    /// Return the current message without changing the original event or its identity.
    pub fn message<'a>(&'a self, event: &'a Value) -> Option<&'a Value> {
        let raw = event_message(event)?;
        event["seq"]
            .as_u64()
            .and_then(|seq| self.messages.get(&seq))
            .map(Arc::as_ref)
            .or(Some(raw))
    }

    /// Validate every target before applying any projection; return exactly the changed seqs.
    pub fn fold(&mut self, event: &Value, surface: &[&Value]) -> io::Result<Vec<u64>> {
        if event["type"] != TYPE {
            return Ok(Vec::new());
        }
        let decision: Decision = serde_json::from_value(event["data"].clone())
            .map_err(|_| invalid("data must contain targets with seq and imageIndexes"))?;
        if decision.targets.is_empty() {
            return Err(invalid("targets must not be empty"));
        }
        let nodes: BTreeMap<_, _> = surface
            .iter()
            .filter_map(|event| event["seq"].as_u64().map(|seq| (seq, *event)))
            .collect();
        let mut projected = BTreeMap::new();
        let mut changed = Vec::with_capacity(decision.targets.len());
        for target in decision.targets {
            if target.seq > MAX_SAFE || projected.contains_key(&target.seq) {
                return Err(invalid(
                    "target seq must be a unique non-negative safe integer",
                ));
            }
            let source = nodes
                .get(&target.seq)
                .ok_or_else(|| invalid("target seq is not a current message node"))?;
            if !eligible(source) {
                return Err(invalid("target must be user/message or tool/result"));
            }
            validate_source(source)?;
            if target.image_indexes.is_empty()
                || target.image_indexes.iter().any(|index| *index > MAX_SAFE)
                || target
                    .image_indexes
                    .windows(2)
                    .any(|pair| pair[0] >= pair[1])
            {
                return Err(invalid(
                    "imageIndexes must be nonempty, strictly increasing safe integers",
                ));
            }
            let mut message = self
                .message(source)
                .ok_or_else(|| invalid("target has no message"))?
                .clone();
            let mut occurrence = 0;
            let mut selected = 0;
            mark(
                &mut message["content"],
                &target.image_indexes,
                &mut occurrence,
                &mut selected,
            )?;
            if selected != target.image_indexes.len() {
                return Err(invalid("selected image index does not exist"));
            }
            changed.push(target.seq);
            projected.insert(target.seq, Arc::new(message));
        }
        Arc::make_mut(&mut self.messages).extend(projected);
        Ok(changed)
    }

    /// Release projected messages after their nodes leave the current conversation.
    pub fn discard(&mut self, seqs: &[u64]) {
        if seqs.iter().any(|seq| self.messages.contains_key(seq)) {
            let messages = Arc::make_mut(&mut self.messages);
            for seq in seqs {
                messages.remove(seq);
            }
        }
    }

    /// Preserve occurrence omissions when pruning replaces a message without changing its images.
    pub fn inherit(&mut self, source_seq: u64, replacement: &Value) -> io::Result<()> {
        fn images<'a>(content: &'a Value, found: &mut Vec<&'a Value>) -> io::Result<()> {
            let blocks = content
                .as_array()
                .ok_or_else(|| invalid("message content must be an array"))?;
            for block in blocks {
                if block["type"] == "image" {
                    found.push(block);
                } else if block["type"] == "tool-result" {
                    images(&block["content"], found)?;
                }
            }
            Ok(())
        }
        let Some(source) = self.messages.get(&source_seq) else {
            return Ok(());
        };
        if replacement["type"] != "tool/result" {
            return Err(invalid("image-preserving replacement must be tool/result"));
        }
        validate_source(replacement)?;
        let seq = replacement["seq"]
            .as_u64()
            .filter(|seq| *seq <= MAX_SAFE)
            .ok_or_else(|| invalid("replacement seq must be a non-negative safe integer"))?;
        let raw = event_message(replacement).unwrap();
        let mut original_images = Vec::new();
        let mut replacement_images = Vec::new();
        images(&source["content"], &mut original_images)?;
        images(&raw["content"], &mut replacement_images)?;
        if original_images
            .iter()
            .map(|block| &block["attachment"])
            .ne(replacement_images.iter().map(|block| &block["attachment"]))
        {
            return Err(invalid(
                "replacement changes the projected attachment sequence",
            ));
        }
        let indexes: Vec<_> = original_images
            .iter()
            .enumerate()
            .filter_map(|(index, block)| (block["offloaded"] == true).then_some(index as u64))
            .collect();
        let mut message = raw.clone();
        let mut occurrence = 0;
        let mut selected = 0;
        mark(
            &mut message["content"],
            &indexes,
            &mut occurrence,
            &mut selected,
        )?;
        Arc::make_mut(&mut self.messages).insert(seq, Arc::new(message));
        Ok(())
    }

    /// Select additional retained occurrences in the supplied request's message order.
    pub fn select(&self, surface: &[&Value], mut count: usize) -> io::Result<Option<Value>> {
        let mut targets = Vec::new();
        for event in surface {
            if count == 0 {
                break;
            }
            if !eligible(event) {
                continue;
            }
            validate_source(event)?;
            let seq = event["seq"]
                .as_u64()
                .filter(|seq| *seq <= MAX_SAFE)
                .ok_or_else(|| invalid("message seq must be a non-negative safe integer"))?;
            let message = self
                .message(event)
                .ok_or_else(|| invalid("input node has no message"))?;
            if !message["content"].is_array() {
                continue;
            }
            let mut indexes = Vec::new();
            let mut occurrence = 0;
            select_images(
                &message["content"],
                &mut occurrence,
                &mut count,
                &mut indexes,
            )?;
            if !indexes.is_empty() {
                targets.push(json!({"seq":seq,"imageIndexes":indexes}));
            }
        }
        Ok((!targets.is_empty()).then(|| json!({"targets":targets})))
    }
}

/// Raw input events cannot supply the markers reserved for accepted projections.
pub(super) fn validate_source(event: &Value) -> io::Result<()> {
    fn clean(content: &Value) -> io::Result<()> {
        let Some(blocks) = content.as_array() else {
            return Ok(());
        };
        for block in blocks {
            if block["type"] == "image"
                && (block.get("offloaded").is_some() || block.get("offloadPlaceholder").is_some())
            {
                return Err(invalid(
                    "raw image blocks cannot contain projection markers",
                ));
            }
            if block["type"] == "tool-result" {
                clean(&block["content"])?;
            }
        }
        Ok(())
    }
    if eligible(event) {
        clean(&event_message(event).unwrap()["content"])?;
    }
    Ok(())
}

fn eligible(event: &Value) -> bool {
    matches!(event["type"].as_str(), Some("user/message" | "tool/result"))
}

fn event_message(event: &Value) -> Option<&Value> {
    match event["type"].as_str()? {
        "user/message" => Some(&event["data"]),
        "assistant/message" => event["data"]["message"]["content"]
            .as_array()
            .filter(|blocks| !blocks.is_empty())
            .map(|_| &event["data"]["message"]),
        "tool/result" => Some(&event["data"]["message"]),
        _ => None,
    }
}

fn mark(
    content: &mut Value,
    indexes: &[u64],
    occurrence: &mut u64,
    selected: &mut usize,
) -> io::Result<()> {
    let blocks = content
        .as_array_mut()
        .ok_or_else(|| invalid("message content must be an array"))?;
    for block in blocks {
        if block["type"] == "image" {
            if indexes.get(*selected).copied() == Some(*occurrence) {
                if block["offloaded"] == true {
                    return Err(invalid("selected image is already offloaded"));
                }
                let text = placeholder(&block["attachment"])?;
                block["offloaded"] = json!(true);
                block["offloadPlaceholder"] = json!(text);
                *selected += 1;
            }
            *occurrence += 1;
        } else if block["type"] == "tool-result" {
            mark(&mut block["content"], indexes, occurrence, selected)?;
        }
    }
    Ok(())
}

fn select_images(
    content: &Value,
    occurrence: &mut u64,
    count: &mut usize,
    indexes: &mut Vec<u64>,
) -> io::Result<()> {
    let blocks = content
        .as_array()
        .ok_or_else(|| invalid("message content must be an array"))?;
    for block in blocks {
        if *count == 0 {
            break;
        }
        if block["type"] == "image" {
            if block["offloaded"] != true {
                indexes.push(*occurrence);
                *count -= 1;
            }
            *occurrence += 1;
        } else if block["type"] == "tool-result" {
            select_images(&block["content"], occurrence, count, indexes)?;
        }
    }
    Ok(())
}

/// Limits apply to represented lengths, including base64 padding for inline requests.
#[derive(Clone, Copy)]
pub(super) struct Budget {
    pub max_images: Option<usize>,
    pub max_bytes: Option<u64>,
    pub count_quantum: usize,
    pub byte_quantum: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_images: None,
            max_bytes: None,
            count_quantum: 1,
            byte_quantum: 1,
        }
    }
}

/// Count oldest retained occurrences needed to satisfy both rounded removal targets.
pub(super) fn required_prefix(lengths: &[u64], budget: Budget) -> io::Result<usize> {
    if budget.count_quantum == 0 || budget.byte_quantum == 0 {
        return Err(invalid("image removal quanta must be positive"));
    }
    let total = lengths.iter().try_fold(0u64, |sum, bytes| {
        sum.checked_add(*bytes)
            .ok_or_else(|| invalid("represented image bytes overflow"))
    })?;
    let excess_count = budget
        .max_images
        .map_or(0, |limit| lengths.len().saturating_sub(limit));
    let excess_bytes = budget
        .max_bytes
        .map_or(0, |limit| total.saturating_sub(limit));
    if excess_count == 0 && excess_bytes == 0 {
        return Ok(0);
    }
    let remove_count = excess_count
        .div_ceil(budget.count_quantum)
        .checked_mul(budget.count_quantum)
        .ok_or_else(|| invalid("image removal count overflow"))?;
    let remove_bytes = excess_bytes
        .div_ceil(budget.byte_quantum)
        .checked_mul(budget.byte_quantum)
        .ok_or_else(|| invalid("image removal bytes overflow"))?;
    let mut count = 0;
    let mut removed_bytes = 0;
    for bytes in lengths {
        let bytes_met = remove_bytes == 0
            || if budget.byte_quantum == 1 {
                removed_bytes >= remove_bytes
            } else {
                removed_bytes > remove_bytes
            };
        if count >= remove_count && bytes_met {
            break;
        }
        removed_bytes += bytes;
        count += 1;
    }
    Ok(count)
}

fn placeholder(attachment: &Value) -> io::Result<String> {
    let reference =
        super::attachments::Reference::from_value(attachment).map_err(io::Error::other)?;
    reference.encoded_bytes().map_err(io::Error::other)?;
    let id = attachment["attachmentId"].as_str().unwrap();
    let identity = super::image_access::identity(attachment, id);
    Ok(format!("[image omitted to fit request image limits; {identity}. No local normalized image path is available; ask the user to attach it again if needed.]"))
}

pub(super) fn mapped_placeholder(profile: &std::path::Path, attachment: &Value) -> Option<String> {
    let source = super::image_access::normalized_text(profile, attachment)?;
    mapped_placeholder_with_source(attachment, &source)
}

pub(super) fn mapped_placeholder_with_source(attachment: &Value, source: &str) -> Option<String> {
    let id = attachment["attachmentId"].as_str()?;
    let identity = super::image_access::identity(attachment, id);
    Some(format!(
        "[image omitted to fit request image limits; {identity}.{source}]"
    ))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("image/offload: {message}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attachment() -> Value {
        json!({"attachmentId":format!("sha256:{}", "a".repeat(64)),"mediaType":"image/png","bytes":3,"width":10,"height":20,"name":"plot.png"})
    }
    fn image() -> Value {
        json!({"type":"image","attachment":attachment()})
    }
    fn user(seq: u64, images: usize) -> Value {
        json!({"seq":seq,"type":"user/message","data":{"id":"original","role":"user","content":(0..images).map(|_|image()).collect::<Vec<_>>()}})
    }
    fn decision(data: Value) -> Value {
        json!({"type":TYPE,"data":data})
    }

    #[test]
    fn consecutive_decisions_preserve_occurrence_indexes_raw_events_and_message_identity() {
        let raw = user(7, 3);
        let unchanged = raw.clone();
        let surface = [&raw];
        let mut state = State::default();
        let first = state.select(&surface, 1).unwrap().unwrap();
        assert_eq!(first, json!({"targets":[{"seq":7,"imageIndexes":[0]}]}));
        assert_eq!(state.fold(&decision(first), &surface).unwrap(), vec![7]);
        assert_eq!(
            state.message(&raw).unwrap()["content"][0]["offloadPlaceholder"],
            placeholder(&attachment()).unwrap()
        );
        let before_second = state.message(&raw).unwrap().clone();
        let second = state.select(&surface, 1).unwrap().unwrap();
        assert_eq!(second, json!({"targets":[{"seq":7,"imageIndexes":[1]}]}));
        state.fold(&decision(second), &surface).unwrap();
        assert_eq!(raw, unchanged);
        assert_eq!(state.message(&raw).unwrap()["id"], "original");
        assert!(before_second["content"][1].get("offloaded").is_none());
        assert_eq!(
            state.message(&raw).unwrap()["content"][1]["offloaded"],
            true
        );
        assert_eq!(state.message(&raw).unwrap()["content"][2], image());
    }

    #[test]
    fn tool_results_use_depth_first_indexes_and_supplied_surface_order() {
        let tool = json!({"seq":4,"type":"tool/result","data":{"message":{"id":"tool-message","source":{"kind":"tool"},"content":[{"type":"tool-result","toolCallId":"call","content":[image(),{"type":"tool-result","content":[image()]}]}]}}});
        let later = user(2, 1);
        let assistant =
            json!({"seq":1,"type":"assistant/message","data":{"message":{"content":[image()]}}});
        let surface = [&tool, &assistant, &later];
        let mut state = State::default();
        let data = state.select(&surface, 3).unwrap().unwrap();
        assert_eq!(
            data,
            json!({"targets":[{"seq":4,"imageIndexes":[0,1]},{"seq":2,"imageIndexes":[0]}]})
        );
        assert_eq!(
            state.fold(&decision(data.clone()), &surface).unwrap(),
            vec![4, 2]
        );
        assert_eq!(
            state.message(&tool).unwrap()["source"],
            tool["data"]["message"]["source"]
        );
        assert_eq!(
            state.message(&tool).unwrap()["content"][0]["content"][1]["content"][0]["offloaded"],
            true
        );
        assert!(state.select(&surface, 1).unwrap().is_none());
        let mut replay = State::default();
        replay.fold(&decision(data), &surface).unwrap();
        assert_eq!(replay.message(&tool), state.message(&tool));
    }

    #[test]
    fn invalid_later_target_leaves_all_projections_unchanged() {
        let first = user(1, 1);
        let second = user(2, 1);
        let surface = [&first, &second];
        let mut state = State::default();
        assert!(state
            .fold(
                &decision(
                    json!({"targets":[{"seq":1,"imageIndexes":[0]},{"seq":2,"imageIndexes":[1]}]})
                ),
                &surface
            )
            .is_err());
        assert!(state.messages.is_empty());
        assert_eq!(state.message(&first), Some(&first["data"]));
    }

    #[test]
    fn projection_clones_share_unchanged_messages_and_discard_only_shadowed_nodes() {
        let first = user(1, 1);
        let second = user(2, 1);
        let surface = [&first, &second];
        let mut state = State::default();
        let data = state.select(&surface, 2).unwrap().unwrap();
        state.fold(&decision(data), &surface).unwrap();
        let mut detached = state.clone();
        assert!(Arc::ptr_eq(&state.messages, &detached.messages));
        detached.discard(&[1]);
        assert!(state.messages.contains_key(&1));
        assert!(!detached.messages.contains_key(&1));
        assert!(Arc::ptr_eq(&state.messages[&2], &detached.messages[&2]));
        detached.discard(&[2]);
        assert!(detached.messages.is_empty());
    }

    #[test]
    fn pruning_inherits_nested_repeated_image_omissions_without_changing_raw_identity() {
        let source = json!({"seq":1,"type":"tool/result","data":{"message":{"id":"original","content":[{"type":"tool-result","content":[image(),{"type":"tool-result","content":[image(),image()]}]}]}}});
        let mut replacement = source.clone();
        replacement["seq"] = json!(3);
        replacement["data"]["message"]["id"] = json!("pruned");
        replacement["data"]["message"]["content"][0]["content"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!({"type":"text","text":"pruned output"}));
        let unchanged = replacement.clone();
        let mut state = State::default();
        state
            .fold(
                &decision(json!({"targets":[{"seq":1,"imageIndexes":[1]}]})),
                &[&source],
            )
            .unwrap();
        state.inherit(1, &replacement).unwrap();
        assert_eq!(replacement, unchanged);
        let projected = state.message(&replacement).unwrap();
        assert_eq!(projected["id"], "pruned");
        assert!(projected["content"][0]["content"][1]
            .get("offloaded")
            .is_none());
        assert_eq!(
            projected["content"][0]["content"][2]["content"][0]["offloaded"],
            true
        );
        assert_eq!(
            projected["content"][0]["content"][2]["content"][0]["offloadPlaceholder"],
            placeholder(&attachment()).unwrap()
        );
        assert!(projected["content"][0]["content"][2]["content"][1]
            .get("offloaded")
            .is_none());
        let mut wrong = replacement.clone();
        wrong["seq"] = json!(4);
        wrong["data"]["message"]["content"][0]["content"][2]["content"][1]["attachment"]
            ["attachmentId"] = json!(format!("sha256:{}", "b".repeat(64)));
        assert!(state.inherit(1, &wrong).is_err());
        assert!(!state.messages.contains_key(&4));
        assert_eq!(state.message(&wrong), Some(&wrong["data"]["message"]));
        state.discard(&[1]);
        assert_eq!(
            state.select(&[&replacement], 2).unwrap(),
            Some(json!({"targets":[{"seq":3,"imageIndexes":[0,2]}]}))
        );
        assert!(State::default().inherit(99, &wrong).is_ok());
    }

    #[test]
    fn raw_projection_markers_are_rejected_and_bad_references_do_not_commit() {
        for marker in ["offloaded", "offloadPlaceholder"] {
            let mut raw = user(1, 1);
            raw["data"]["content"][0][marker] = Value::Null;
            let mut state = State::default();
            assert!(validate_source(&raw).is_err());
            assert!(state.select(&[&raw], 1).is_err());
            assert!(state
                .fold(
                    &decision(json!({"targets":[{"seq":1,"imageIndexes":[0]}]})),
                    &[&raw]
                )
                .is_err());
            assert!(state.messages.is_empty());
        }
        let good = user(1, 1);
        let mut bad = user(2, 1);
        bad["data"]["content"][0]["attachment"] = json!({});
        let mut state = State::default();
        let data = state.select(&[&good, &bad], 2).unwrap().unwrap();
        assert!(state.fold(&decision(data), &[&good, &bad]).is_err());
        assert!(state.messages.is_empty());
        let nested = json!({"seq":3,"type":"tool/result","data":{"message":{"content":[{"type":"tool-result","content":[{"type":"image","attachment":attachment(),"offloaded":false}]}]}}});
        assert!(validate_source(&nested).is_err());
    }

    #[test]
    fn replay_rejects_invalid_selections_and_repeated_omissions() {
        let raw = user(1, 2);
        let assistant =
            json!({"seq":2,"type":"assistant/message","data":{"message":{"content":[image()]}}});
        let surface = [&raw, &assistant];
        for data in [
            json!({"targets":[]}),
            json!({"targets":[{"seq":1,"imageIndexes":[0]}],"extra":true}),
            json!({"targets":[{"seq":1,"imageIndexes":[0],"extra":true}]}),
            json!({"targets":[{"seq":1,"imageIndexes":[]}]}),
            json!({"targets":[{"seq":1,"imageIndexes":[0,0]}]}),
            json!({"targets":[{"seq":1,"imageIndexes":[1,0]}]}),
            json!({"targets":[{"seq":1,"imageIndexes":[2]}]}),
            json!({"targets":[{"seq":1,"imageIndexes":[-1]}]}),
            json!({"targets":[{"seq":1,"imageIndexes":[-0.0]}]}),
            json!({"targets":[{"seq":1,"imageIndexes":[MAX_SAFE+1]}]}),
            json!({"targets":[{"seq":-0.0,"imageIndexes":[0]}]}),
            json!({"targets":[{"seq":MAX_SAFE+1,"imageIndexes":[0]}]}),
            json!({"targets":[{"seq":3,"imageIndexes":[0]}]}),
            json!({"targets":[{"seq":2,"imageIndexes":[0]}]}),
            json!({"targets":[{"seq":1,"imageIndexes":[0]},{"seq":1,"imageIndexes":[1]}]}),
        ] {
            let mut state = State::default();
            assert!(
                state.fold(&decision(data.clone()), &surface).is_err(),
                "{data}"
            );
            assert!(state.messages.is_empty());
        }
        let mut state = State::default();
        let event = decision(json!({"targets":[{"seq":1,"imageIndexes":[0]}]}));
        state.fold(&event, &surface).unwrap();
        assert!(state.fold(&event, &surface).is_err());
        assert_eq!(state.select(&[&assistant], 1).unwrap(), None);
        assert_eq!(state.select(&surface, 0).unwrap(), None);
    }

    #[test]
    fn byte_and_count_targets_share_the_oldest_occurrence_prefix() {
        let bytes = Budget {
            max_bytes: Some(8),
            ..Budget::default()
        };
        assert_eq!(required_prefix(&[4, 4], bytes).unwrap(), 0);
        assert_eq!(required_prefix(&[4, 4, 4], bytes).unwrap(), 1);
        let quantum = Budget {
            max_bytes: Some(8),
            byte_quantum: 4,
            ..Budget::default()
        };
        assert_eq!(required_prefix(&[4, 4, 4], quantum).unwrap(), 2);
        let count = Budget {
            max_images: Some(3),
            count_quantum: 2,
            ..Budget::default()
        };
        assert_eq!(required_prefix(&[4, 4, 4, 4], count).unwrap(), 2);
        assert_eq!(
            required_prefix(
                &[1, 2, 10, 2],
                Budget {
                    max_images: Some(3),
                    max_bytes: Some(5),
                    count_quantum: 2,
                    byte_quantum: 1
                }
            )
            .unwrap(),
            3
        );
        assert_eq!(
            required_prefix(
                &[4],
                Budget {
                    max_bytes: Some(0),
                    byte_quantum: 10,
                    ..Budget::default()
                }
            )
            .unwrap(),
            1
        );
        assert_eq!(required_prefix(&[], Budget::default()).unwrap(), 0);
        assert!(required_prefix(&[u64::MAX, 1], Budget::default()).is_err());
        assert!(required_prefix(
            &[1],
            Budget {
                byte_quantum: 0,
                ..Budget::default()
            }
        )
        .is_err());
    }

    #[test]
    fn placeholders_keep_occurrence_identity_without_a_model_visible_path() {
        let reference = attachment();
        let identity = format!("\"plot.png\" (sha256:{})", "a".repeat(64));
        assert_eq!(placeholder(&reference).unwrap(), format!("[image omitted to fit request image limits; {identity}. No local normalized image path is available; ask the user to attach it again if needed.]"));
        let mut unnamed = reference.clone();
        unnamed.as_object_mut().unwrap().remove("name");
        assert!(placeholder(&unnamed)
            .unwrap()
            .contains(&format!("limits; sha256:{}.", "a".repeat(64))));
        assert!(placeholder(&json!({})).is_err());
        assert_eq!(
            super::super::attachments::Reference::from_value(&reference)
                .unwrap()
                .encoded_bytes()
                .unwrap(),
            4
        );
    }
}
