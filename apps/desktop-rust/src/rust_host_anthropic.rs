//! Anthropic Messages projection, signed replay and bounded native streaming.

use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io};
use tokio::sync::mpsc::Sender;

use super::model::{Model, Part, Update};

fn invalid() -> io::Error {
    io::Error::other("invalid Anthropic model event")
}

fn arguments(call: &Value) -> Value {
    call["function"]["arguments"]
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn image(part: &Value) -> io::Result<Value> {
    let (mime, data) = part["image_url"]["url"]
        .as_str()
        .and_then(|url| url.strip_prefix("data:"))
        .and_then(|value| value.split_once(";base64,"))
        .filter(|(mime, data)| {
            ["image/png", "image/jpeg", "image/webp", "image/gif"].contains(mime)
                && !data.is_empty()
        })
        .ok_or_else(invalid)?;
    Ok(json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}}))
}

fn tool_content(
    content: &Value,
    error: bool,
    id: &str,
    name: &str,
    images: bool,
) -> io::Result<(Value, Vec<Value>)> {
    let Some(parts) = content.as_array() else {
        return content
            .as_str()
            .map(|_| (content.clone(), Vec::new()))
            .ok_or_else(invalid);
    };
    let placeholder = if images {
        "(image attached after the tool results)"
    } else {
        "(tool image omitted: model does not support images)"
    };
    let split = error && images && parts.iter().any(|part| part["type"] == "image_url");
    let mut blocks = Vec::new();
    let mut deferred = Vec::new();
    let mut previous_placeholder = false;
    for part in parts {
        match part["type"].as_str() {
            Some("text") => {
                let text = part["text"].as_str().ok_or_else(invalid)?;
                blocks.push(json!({"type":"text","text":text}));
                previous_placeholder = text == placeholder;
            }
            Some("image_url") if split || !images => {
                if !previous_placeholder {
                    blocks.push(json!({"type":"text","text":placeholder}));
                }
                previous_placeholder = true;
                if split {
                    deferred.push(image(part)?);
                }
            }
            Some("image_url") => {
                blocks.push(image(part)?);
                previous_placeholder = false;
            }
            _ => return Err(invalid()),
        }
    }
    if !deferred.is_empty() {
        deferred.insert(0,json!({"type":"text","text":format!("Images from the error result of tool call {id} ({name}):")}));
    }
    if blocks.iter().all(|block| block["type"] == "text") {
        return Ok((
            json!(blocks
                .iter()
                .map(|block| block["text"].as_str().unwrap())
                .collect::<Vec<_>>()
                .join("\n")),
            deferred,
        ));
    }
    if !blocks.iter().any(|block| block["type"] == "text") {
        blocks.insert(0, json!({"type":"text","text":"(see attached image)"}));
    }
    Ok((json!(blocks), deferred))
}

fn append_error_images(messages: &mut [Value], pending: &mut Vec<Value>) {
    if !pending.is_empty() {
        let message = messages
            .last_mut()
            .filter(|message| message["role"] == "user")
            .expect("error images follow their user tool results");
        message["content"]
            .as_array_mut()
            .expect("tool result content blocks")
            .append(pending);
    }
}

#[derive(Serialize)]
struct PrefixContext<'a, S: ?Sized, T: ?Sized> {
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<&'a S>,
    tools: &'a T,
}

#[derive(Clone)]
struct PrefixHash(Sha256);
impl io::Write for PrefixHash {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Stable rows are immutable; only the final merged message can receive new blocks.
struct PrefixAccumulator {
    stable: PrefixHash,
    rows: usize,
    cached: Option<String>,
    #[cfg(test)]
    serialized_rows: usize,
}
impl PrefixAccumulator {
    fn new<S: Serialize + ?Sized, T: Serialize + ?Sized>(system: Option<&S>, tools: &T) -> Self {
        let mut stable = PrefixHash(Sha256::new());
        stable.0.update(b"[");
        serde_json::to_writer(&mut stable, &PrefixContext { system, tools })
            .expect("Anthropic prefix context contains JSON values");
        stable.0.update(b",[");
        Self {
            stable,
            rows: 0,
            cached: None,
            #[cfg(test)]
            serialized_rows: 0,
        }
    }
    fn changed(&mut self) {
        self.cached = None;
    }
    fn digest(&mut self, messages: &[Value]) -> String {
        if let Some(digest) = &self.cached {
            return digest.clone();
        }
        while self.rows < messages.len().saturating_sub(1) {
            if self.rows > 0 {
                self.stable.0.update(b",");
            }
            serde_json::to_writer(&mut self.stable, &messages[self.rows])
                .expect("Anthropic wire message contains JSON values");
            self.rows += 1;
            #[cfg(test)]
            {
                self.serialized_rows += 1;
            }
        }
        let mut current = self.stable.clone();
        if let Some(last) = messages.last() {
            if self.rows > 0 {
                current.0.update(b",");
            }
            serde_json::to_writer(&mut current, last)
                .expect("Anthropic wire message contains JSON values");
            #[cfg(test)]
            {
                self.serialized_rows += 1;
            }
        }
        current.0.update(b"]]");
        let digest: String = current
            .0
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.cached = Some(digest.clone());
        digest
    }
}

#[derive(Default)]
struct LegacyImages {
    rows: usize,
    found: bool,
}
impl LegacyImages {
    fn present(&mut self, messages: &[Value]) -> bool {
        if !self.found {
            self.found = image_prefix(&messages[self.rows..]);
            self.rows = messages.len().saturating_sub(1);
        }
        self.found
    }
}

/// Bind signed replay to the actual wire images, tools and system of its original request.
pub(super) fn prefix_digest(body: &Value) -> String {
    PrefixAccumulator::new(body.get("system"), &body["tools"]).digest(
        body["messages"]
            .as_array()
            .expect("Anthropic request contains message rows"),
    )
}

fn image_prefix(messages: &[Value]) -> bool {
    let mut pending: Vec<_> = messages.iter().collect();
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(fields)=>{
                if fields.get("type").is_some_and(|value|value=="image") {return true;}
                pending.extend(fields.values());
            },
            Value::Array(items)=>pending.extend(items),
            Value::String(text) if text.contains("[image omitted to fit request image limits;")
                || text.contains(super::context::TEXT_ONLY_IMAGE_PLACEHOLDER)
                || text.contains("; request preview ")&&text.contains("px. It may be resized or re-encoded; source dimensions, format, and byte size may differ.")=>return true,
            _=>{},
        }
    }
    false
}

fn matches_prefix(state: &Value, digest: Option<&str>, requires_digest: bool) -> bool {
    let Some(digest) = digest else {
        return true;
    };
    match state.get("prefixDigest") {
        Some(Value::String(stored)) => stored == digest,
        Some(_) => false,
        None => !requires_digest,
    }
}

/// Project durable history into adjacent user tool results and signed assistant blocks.
pub(super) fn request(
    model: &Model,
    history: &[Value],
    tools: &[Value],
    system: Option<&str>,
    scope: &str,
    protect_image_prefix: bool,
) -> io::Result<Value> {
    let mut messages: Vec<Value> = Vec::new();
    let mut ids = BTreeMap::new();
    let mut names = BTreeMap::new();
    let mut error_images = Vec::new();
    let functions:Vec<_>=tools.iter().map(|tool|json!({"name":tool["name"],"description":tool["description"],"input_schema":tool["parameters"]})).collect();
    let recorded_prefix = history.iter().any(|message| {
        message["hydraSource"]["replayState"]["response"]
            .get("prefixDigest")
            .is_some()
    });
    let mut prefix = (protect_image_prefix || recorded_prefix)
        .then(|| PrefixAccumulator::new(system, &functions));
    let mut legacy_images = LegacyImages::default();
    for message in history {
        if message["role"] != "tool" {
            append_error_images(&mut messages, &mut error_images);
        }
        let (role, content) = match message["role"].as_str() {
            Some("assistant") => {
                let calls = message["tool_calls"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                for call in calls {
                    names.insert(
                        call["id"].as_str().ok_or_else(invalid)?.to_owned(),
                        call["function"]["name"]
                            .as_str()
                            .ok_or_else(invalid)?
                            .to_owned(),
                    );
                }
                let replay = replay_items(model, message, scope).filter(|_| {
                    let Some(prefix) = &mut prefix else {
                        return true;
                    };
                    let state = &message["hydraSource"]["replayState"]["response"];
                    if state.get("prefixDigest").is_some() {
                        matches_prefix(state, Some(&prefix.digest(&messages)), false)
                    } else {
                        !legacy_images.present(&messages)
                    }
                });
                let content = if let Some(items) = replay {
                    for (native, call) in items
                        .iter()
                        .filter(|item| item["type"] == "tool_use")
                        .zip(calls)
                    {
                        ids.insert(
                            call["id"].as_str().ok_or_else(invalid)?.to_owned(),
                            native["id"].as_str().ok_or_else(invalid)?.to_owned(),
                        );
                    }
                    items.to_vec()
                } else {
                    let mut content = Vec::new();
                    if let Some(text) = message["content"].as_str().filter(|text| !text.is_empty())
                    {
                        content.push(json!({"type":"text","text":text}));
                    }
                    for call in calls {
                        content.push(json!({"type":"tool_use","id":call["id"],"name":call["function"]["name"],"input":arguments(call)}));
                    }
                    content
                };
                ("assistant", content)
            }
            Some("tool") => {
                let id = message["tool_call_id"].as_str().ok_or_else(invalid)?;
                let native_id = ids.get(id).map_or(id, String::as_str);
                let (content, mut deferred) = tool_content(
                    &message["content"],
                    message["hydraError"] == true,
                    native_id,
                    names.get(id).map_or("unknown", String::as_str),
                    model.images,
                )?;
                error_images.append(&mut deferred);
                (
                    "user",
                    vec![json!({"type":"tool_result","tool_use_id":native_id,
                    "content":content,"is_error":message["hydraError"] == true})],
                )
            }
            Some("user") => {
                let content = if let Some(parts) = message["content"].as_array() {
                    let mut content = Vec::new();
                    for part in parts {
                        content.push(match part["type"].as_str() {
                            Some("text") => json!({"type":"text","text":part["text"]}),
                            Some("image_url") => {
                                let (mime,data) = part["image_url"]["url"].as_str().and_then(|url|url.strip_prefix("data:"))
                                    .and_then(|value|value.split_once(";base64,")).ok_or_else(invalid)?;
                                json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}})
                            }
                            _ => return Err(invalid()),
                        });
                    }
                    content
                } else {
                    vec![json!({"type":"text","text":message["content"]})]
                };
                ("user", content)
            }
            _ => return Err(invalid()),
        };
        if content.is_empty() {
            continue;
        }
        if let Some(last) = messages.last_mut().filter(|last| last["role"] == role) {
            last["content"]
                .as_array_mut()
                .expect("message content")
                .extend(content);
        } else {
            messages.push(json!({"role":role,"content":content}));
        }
        if let Some(prefix) = &mut prefix {
            prefix.changed();
        }
    }
    append_error_images(&mut messages, &mut error_images);
    let mut body = json!({"model":model.id,"max_tokens":model.max_tokens.ok_or_else(||io::Error::other("Anthropic requires maxTokens"))?,
        "messages":messages,"stream":true,"tools":functions});
    if let Some(system) = system {
        body["system"] = json!(system);
    }
    Ok(body)
}

fn allow_empty_signature(provider: &str, model: &str) -> bool {
    provider == "kimi-coding"
        && super::model_defaults::discovery_metadata(provider, model).is_some_and(|metadata| {
            metadata["api"] == "anthropic-messages"
                && metadata["compat"]["allowEmptySignature"] == true
        })
}

fn replay_items<'a>(model: &Model, message: &'a Value, scope: &str) -> Option<&'a [Value]> {
    if model
        .reasoning_parameters()
        .is_some_and(|parameters| parameters["thinking"]["type"] == "disabled")
    {
        return None;
    }
    let source = &message["hydraSource"];
    let state = &source["replayState"]["response"];
    if source["provider"] != model.provider
        || source["model"] != model.id
        || state["provider"] != model.provider
        || state["model"] != model.id
        || state["kind"] != "rust-anthropic"
        || state["version"] != 1
        || state["scope"] != scope
    {
        return None;
    }
    let items = state["items"]
        .as_array()
        .filter(|items| items.len() <= 64)?;
    let calls = message["tool_calls"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut text = String::new();
    let mut thinking = String::new();
    let mut native_calls = Vec::new();
    for item in items {
        match item["type"].as_str()? {
            "text" => text.push_str(item["text"].as_str()?),
            "thinking" => {
                item["signature"].as_str().filter(|value| {
                    !value.is_empty() || allow_empty_signature(&model.provider, &model.id)
                })?;
                thinking.push_str(item["thinking"].as_str()?);
            }
            "redacted_thinking" => {
                item["data"].as_str().filter(|value| !value.is_empty())?;
            }
            "tool_use" => {
                item["id"].as_str()?;
                native_calls.push(item);
            }
            _ => return None,
        }
    }
    if text != message["content"].as_str().unwrap_or_default()
        || thinking != message["hydraReasoning"].as_str().unwrap_or_default()
        || native_calls.len() != calls.len()
        || native_calls.iter().zip(calls).any(|(native, call)| {
            native["name"] != call["function"]["name"] || native["input"] != arguments(call)
        })
    {
        return None;
    }
    Some(items)
}

#[derive(Default)]
pub(super) struct Stream {
    allow_empty_signature: bool,
    usage: Option<super::usage::Usage>,
    started: bool,
    blocks: BTreeMap<u64, Block>,
    functions: u64,
    finish: Option<&'static str>,
    bytes: usize,
}

struct Block {
    value: Value,
    slot: Option<u64>,
    arguments: String,
    closed: bool,
}

async fn send(updates: &Sender<Update>, update: Update) -> io::Result<()> {
    updates
        .send(update)
        .await
        .map_err(|_| io::Error::other("model turn closed"))
}

impl Stream {
    /// Apply the exact installed Messages model's unsigned-thinking compatibility setting.
    pub fn for_model(provider: &str, model: &str) -> Self {
        Self {
            allow_empty_signature: allow_empty_signature(provider, model),
            ..Self::default()
        }
    }

    /// Tool execution requires a complete message, closed blocks and a supported stop reason.
    pub async fn event(
        &mut self,
        event: Value,
        updates: &Sender<Update>,
    ) -> io::Result<Option<(&'static str, Option<Vec<Value>>)>> {
        self.bytes += event.to_string().len();
        if self.bytes > 8 * 1024 * 1024 {
            return Err(io::Error::other("Anthropic stream exceeds the size limit"));
        }
        match event["type"].as_str().ok_or_else(invalid)? {
            "error" => return Err(super::model_failure::event(&event)),
            "message_start" => {
                if self.started
                    || event["message"]["role"] != "assistant"
                    || event["message"]["type"] != "message"
                    || !event["message"]["content"]
                        .as_array()
                        .is_some_and(Vec::is_empty)
                {
                    return Err(invalid());
                }
                self.started = true;
                self.usage = super::usage::Usage::anthropic(None, &event["message"]["usage"])?;
                if let Some(usage) = &self.usage {
                    send(updates, Update::Usage(usage.clone())).await?;
                }
            }
            "content_block_start" => {
                let index = event["index"]
                    .as_u64()
                    .filter(|index| *index < 64 && *index == self.blocks.len() as u64)
                    .ok_or_else(invalid)?;
                if !self.started || self.finish.is_some() {
                    return Err(invalid());
                }
                let mut value = event["content_block"].clone();
                let mut arguments = String::new();
                let slot = match value["type"].as_str() {
                    Some("text") => {
                        send(
                            updates,
                            Update::Text(
                                Part::Text,
                                value["text"].as_str().ok_or_else(invalid)?.into(),
                            ),
                        )
                        .await?;
                        None
                    }
                    Some("thinking") => {
                        if self.allow_empty_signature && value.get("signature").is_none() {
                            value["signature"] = json!("");
                        }
                        value["signature"].as_str().ok_or_else(invalid)?;
                        send(
                            updates,
                            Update::Text(
                                Part::Reasoning,
                                value["thinking"].as_str().ok_or_else(invalid)?.into(),
                            ),
                        )
                        .await?;
                        None
                    }
                    Some("redacted_thinking") => {
                        value["data"]
                            .as_str()
                            .filter(|data| !data.is_empty())
                            .ok_or_else(invalid)?;
                        None
                    }
                    Some("tool_use") if self.functions < 8 => {
                        let id = value["id"].as_str().ok_or_else(invalid)?;
                        if self
                            .blocks
                            .values()
                            .any(|block| block.slot.is_some() && block.value["id"] == id)
                        {
                            return Err(invalid());
                        }
                        let input = value["input"].as_object().ok_or_else(invalid)?;
                        if !input.is_empty() {
                            arguments = value["input"].to_string();
                        }
                        let slot = self.functions;
                        self.functions += 1;
                        send(
                            updates,
                            Update::Tool {
                                index: slot,
                                id: Some(id.into()),
                                name: Some(value["name"].as_str().ok_or_else(invalid)?.into()),
                                arguments: arguments.clone(),
                            },
                        )
                        .await?;
                        Some(slot)
                    }
                    _ => return Err(invalid()),
                };
                self.blocks.insert(
                    index,
                    Block {
                        value,
                        slot,
                        arguments,
                        closed: false,
                    },
                );
            }
            "content_block_delta" => {
                if self.finish.is_some() {
                    return Err(invalid());
                }
                let block = self
                    .blocks
                    .get_mut(&event["index"].as_u64().ok_or_else(invalid)?)
                    .filter(|block| !block.closed)
                    .ok_or_else(invalid)?;
                let delta = &event["delta"];
                let (field, part) = match (block.value["type"].as_str(), delta["type"].as_str()) {
                    (Some("text"), Some("text_delta")) => ("text", Some(Part::Text)),
                    (Some("thinking"), Some("thinking_delta")) => {
                        ("thinking", Some(Part::Reasoning))
                    }
                    (Some("thinking"), Some("signature_delta")) => ("signature", None),
                    (Some("tool_use"), Some("input_json_delta")) => {
                        let text = delta["partial_json"].as_str().ok_or_else(invalid)?;
                        block.arguments.push_str(text);
                        send(
                            updates,
                            Update::Tool {
                                index: block.slot.expect("tool slot"),
                                id: None,
                                name: None,
                                arguments: text.into(),
                            },
                        )
                        .await?;
                        return Ok(None);
                    }
                    (Some("text"), Some("citations_delta")) => {
                        if block.value.get("citations").is_none() {
                            block.value["citations"] = json!([]);
                        }
                        block.value["citations"]
                            .as_array_mut()
                            .ok_or_else(invalid)?
                            .push(delta["citation"].clone());
                        return Ok(None);
                    }
                    _ => return Err(invalid()),
                };
                let text = delta[field].as_str().ok_or_else(invalid)?;
                let Value::String(content) = &mut block.value[field] else {
                    return Err(invalid());
                };
                content.push_str(text);
                if let Some(part) = part {
                    send(updates, Update::Text(part, text.into())).await?;
                }
            }
            "content_block_stop" => {
                if self.finish.is_some() {
                    return Err(invalid());
                }
                let block = self
                    .blocks
                    .get_mut(&event["index"].as_u64().ok_or_else(invalid)?)
                    .filter(|block| !block.closed)
                    .ok_or_else(invalid)?;
                if let Some(index) = block.slot {
                    if block.arguments.is_empty() {
                        block.arguments = "{}".into();
                        send(
                            updates,
                            Update::Tool {
                                index,
                                id: None,
                                name: None,
                                arguments: "{}".into(),
                            },
                        )
                        .await?;
                    }
                }
                block.closed = true;
                if let Some(index) = block.slot {
                    send(updates, Update::ToolComplete { index }).await?;
                }
            }
            "message_delta" => {
                if !self.started || self.blocks.values().any(|block| !block.closed) {
                    return Err(invalid());
                }
                self.usage = super::usage::Usage::anthropic(self.usage.as_ref(), &event["usage"])?;
                if !event["usage"].is_null() {
                    if let Some(usage) = &self.usage {
                        send(updates, Update::Usage(usage.clone())).await?;
                    }
                }
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    if self.finish.is_some() {
                        return Err(invalid());
                    }
                    self.finish = Some(match reason {
                        "end_turn" | "stop_sequence" | "refusal" => "stop",
                        "tool_use" => "tool-calls",
                        "max_tokens" | "model_context_window_exceeded" => "max-tokens",
                        _ => return Err(io::Error::other("unsupported Anthropic stop reason")),
                    });
                }
            }
            "message_stop" => {
                let reason = self
                    .finish
                    .filter(|_| self.started && self.blocks.values().all(|block| block.closed))
                    .ok_or_else(invalid)?;
                let mut output = Vec::new();
                let mut usable = true;
                for block in self.blocks.values_mut() {
                    if block.slot.is_some() {
                        if reason == "max-tokens" {
                            continue;
                        }
                        block.value["input"] = serde_json::from_str::<Value>(&block.arguments)
                            .ok()
                            .filter(Value::is_object)
                            .ok_or_else(invalid)?;
                    }
                    if block.value["type"] == "thinking"
                        && block.value["signature"].as_str().is_none_or(str::is_empty)
                        && !self.allow_empty_signature
                    {
                        if reason != "max-tokens" {
                            return Err(invalid());
                        }
                        usable = false;
                    }
                    output.push(block.value.clone());
                }
                return Ok(Some((reason, usable.then_some(output))));
            }
            _ => { /* Unknown progress events carry no executable content. */ }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unsigned_thinking_requires_the_exact_installed_kimi_messages_flag() {
        for (provider, model, allowed) in [
            ("kimi-coding", "k3", true),
            ("kimi-coding", "kimi-for-coding", true),
            ("kimi-coding", "k3-256k", false),
            ("kimi-coding", "kimi-for-coding-highspeed", false),
            ("kimi-coding", "custom-model", false),
            ("fixture", "k3", false),
            ("anthropic", "claude-sonnet-4-5", false),
        ] {
            assert_eq!(allow_empty_signature(provider, model), allowed);
            let mut stream = Stream::for_model(provider, model);
            let (send, _receive) = tokio::sync::mpsc::channel(16);
            for event in [
                json!({"type":"message_start","message":{"role":"assistant","type":"message","content":[]}}),
                json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"Check the task.","signature":""}}),
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
            ] {
                stream.event(event, &send).await.unwrap();
            }
            let result = stream.event(json!({"type":"message_stop"}), &send).await;
            if allowed {
                let (reason, items) = result.unwrap().unwrap();
                assert_eq!(reason, "stop");
                assert_eq!(
                    items.unwrap()[0],
                    json!({"type":"thinking","thinking":"Check the task.","signature":""})
                );
            } else {
                assert!(result.is_err(), "{provider}/{model}");
            }
        }
    }

    #[tokio::test]
    async fn kimi_unsigned_start_allows_absent_signature_and_refuses_malformed_signature() {
        for (signature, allowed) in [
            (None, true),
            (Some(json!(false)), false),
            (Some(Value::Null), false),
        ] {
            let mut stream = Stream::for_model("kimi-coding", "k3");
            let (send, _receive) = tokio::sync::mpsc::channel(16);
            stream.event(json!({"type":"message_start","message":{"role":"assistant","type":"message","content":[]}}), &send).await.unwrap();
            let mut block = json!({"type":"thinking","thinking":""});
            if let Some(signature) = signature {
                block["signature"] = signature;
            }
            let result = stream
                .event(
                    json!({"type":"content_block_start","index":0,"content_block":block}),
                    &send,
                )
                .await;
            assert_eq!(result.is_ok(), allowed);
            if allowed {
                assert_eq!(stream.blocks[&0].value["signature"], "");
            }
        }
    }

    #[test]
    fn unsigned_kimi_replay_keeps_provider_model_and_scope_isolation() {
        let make = |provider: &str, id: &str| {
            Model::route(
                &reqwest::Client::new(),
                "https://example.test/v1/messages".parse().unwrap(),
                provider.into(),
                id.into(),
                super::super::model::Auth::Anonymous,
                false,
                Some(128),
                super::super::model::Protocol::Anthropic,
            )
        };
        let source = json!({"provider":"kimi-coding","model":"k3","replayState":{"response":{
            "kind":"rust-anthropic","version":1,"provider":"kimi-coding","model":"k3","scope":"identity",
            "items":[{"type":"thinking","thinking":"Check the task.","signature":""},{"type":"text","text":"Done."}]
        }}});
        let mut message = json!({"role":"assistant","content":"Done.","hydraReasoning":"Check the task.","hydraSource":source});
        assert!(replay_items(&make("kimi-coding", "k3"), &message, "identity").is_some());
        assert!(replay_items(&make("kimi-coding", "k3"), &message, "other").is_none());
        assert!(replay_items(&make("fixture", "k3"), &message, "identity").is_none());
        assert!(replay_items(&make("kimi-coding", "k3-256k"), &message, "identity").is_none());
        message["hydraSource"]["model"] = json!("k3-256k");
        message["hydraSource"]["replayState"]["response"]["model"] = json!("k3-256k");
        assert!(replay_items(&make("kimi-coding", "k3-256k"), &message, "identity").is_none());
        message["hydraSource"]["replayState"]["response"]["items"][0]["signature"] =
            json!("signed");
        assert!(replay_items(&make("kimi-coding", "k3-256k"), &message, "identity").is_some());
    }
    fn picture() -> Value {
        json!({"type":"image_url","image_url":{"url":"data:image/png;base64,cGl4ZWw="}})
    }

    #[test]
    fn normal_tool_images_preserve_content_order_and_text_strings_remain_exact() {
        let content =
            json!([{"type":"text","text":"before"},picture(),{"type":"text","text":"after"}]);
        let (wire, deferred) = tool_content(&content, false, "call", "inspect", true).unwrap();
        assert_eq!(
            wire,
            json!([{"type":"text","text":"before"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"cGl4ZWw="}},{"type":"text","text":"after"}])
        );
        assert!(deferred.is_empty());
        assert_eq!(
            tool_content(&json!("unchanged\n text "), false, "call", "inspect", true)
                .unwrap()
                .0,
            json!("unchanged\n text ")
        );
        assert_eq!(
            tool_content(
                &json!([{"type":"text","text":"one"},{"type":"text","text":"two"}]),
                false,
                "call",
                "inspect",
                true
            )
            .unwrap()
            .0,
            json!("one\ntwo")
        );
        assert_eq!(
            tool_content(&json!([picture()]), false, "call", "inspect", true)
                .unwrap()
                .0[0],
            json!({"type":"text","text":"(see attached image)"})
        );
        assert!(tool_content(
            &json!([{"type":"image_url","image_url":{"url":"https://outside.invalid/image"}}]),
            false,
            "call",
            "inspect",
            true
        )
        .is_err());
    }

    #[test]
    fn error_tool_images_follow_all_tool_results_with_one_placeholder_per_image_run() {
        let content = json!([{"type":"text","text":"failed"},picture(),picture(),{"type":"text","text":"details"},picture()]);
        let (wire, mut deferred) =
            tool_content(&content, true, "native-call", "inspect", true).unwrap();
        assert_eq!(wire,json!("failed\n(image attached after the tool results)\ndetails\n(image attached after the tool results)"));
        let mut messages = vec![
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"native-call","content":wire,"is_error":true},{"type":"tool_result","tool_use_id":"other","content":"done","is_error":false}]}),
        ];
        append_error_images(&mut messages, &mut deferred);
        assert!(deferred.is_empty());
        let blocks = messages[0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 6);
        assert_eq!(blocks[0]["type"], "tool_result");
        assert_eq!(blocks[1]["type"], "tool_result");
        assert_eq!(
            blocks[2],
            json!({"type":"text","text":"Images from the error result of tool call native-call (inspect):"})
        );
        assert!(blocks[3..].iter().all(|block| block["type"] == "image"));
        assert_eq!(tool_content(&content,true,"call","inspect",false).unwrap().0,json!("failed\n(tool image omitted: model does not support images)\ndetails\n(tool image omitted: model does not support images)"));
    }

    #[test]
    fn replay_digest_uses_exact_wire_images_system_and_tools_and_detects_old_image_prefixes() {
        let body = json!({"messages":[{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"first"}}]}],"system":"instructions","tools":[{"name":"inspect","description":"Read","input_schema":{"type":"object"}}],"max_tokens":100});
        let digest = prefix_digest(&body);
        assert_eq!(
            digest,
            PrefixAccumulator::new(Some("instructions"), body["tools"].as_array().unwrap())
                .digest(body["messages"].as_array().unwrap())
        );
        let mut cap = body.clone();
        cap["max_tokens"] = json!(200);
        assert_eq!(prefix_digest(&cap), digest);
        for (field, value) in [
            (
                "messages",
                json!([{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"second"}}]}]),
            ),
            ("system", json!("changed")),
            ("tools", json!([])),
        ] {
            let mut changed = body.clone();
            changed[field] = value;
            assert_ne!(prefix_digest(&changed), digest);
        }
        assert!(matches_prefix(
            &json!({"prefixDigest":digest}),
            Some(&digest),
            true
        ));
        assert!(!matches_prefix(
            &json!({"prefixDigest":"other"}),
            Some(&digest),
            false
        ));
        assert!(matches_prefix(&json!({}), Some(&digest), false));
        assert!(!matches_prefix(&json!({}), Some(&digest), true));
        assert!(matches_prefix(&json!({}), None, true));
        assert!(image_prefix(body["messages"].as_array().unwrap()));
        assert!(image_prefix(&[
            json!({"role":"user","content":"[image omitted to fit request image limits; sha256:abc]"})
        ]));
        assert!(image_prefix(&[
            json!({"role":"user","content":"Image abc; request preview 128x128px. It may be resized or re-encoded; source dimensions, format, and byte size may differ."})
        ]));
        assert!(!image_prefix(&[
            json!({"role":"user","content":"A text-only conversation"})
        ]));
    }

    #[test]
    fn accumulated_digest_matches_final_wire_after_merged_user_and_error_tool_content() {
        let tools = json!([{"name":"inspect","input_schema":{"type":"object"}}]);
        let mut prefix = PrefixAccumulator::new(Some("instructions"), &tools);
        let mut messages = vec![json!({"role":"user","content":[{"type":"text","text":"first"}]})];
        let before = prefix.digest(&messages);
        messages[0]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"text","text":"merged"}));
        prefix.changed();
        assert_ne!(prefix.digest(&messages), before);
        messages.push(json!({"role":"assistant","content":[{"type":"tool_use","id":"call","name":"inspect","input":{}}]}));
        prefix.changed();
        prefix.digest(&messages);
        let (content, mut deferred) = tool_content(
            &json!([{"type":"text","text":"failed"},picture()]),
            true,
            "call",
            "inspect",
            true,
        )
        .unwrap();
        messages.push(json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"call","content":content,"is_error":true}]}));
        prefix.changed();
        prefix.digest(&messages);
        messages[2]["content"].as_array_mut().unwrap().push(
            json!({"type":"tool_result","tool_use_id":"other","content":"done","is_error":false}),
        );
        append_error_images(&mut messages, &mut deferred);
        prefix.changed();
        let final_wire = json!({"system":"instructions","messages":messages,"tools":tools});
        let accumulated = prefix.digest(final_wire["messages"].as_array().unwrap());
        assert_eq!(accumulated, prefix_digest(&final_wire));
        let exact = json!([{"system":"instructions","tools":tools},messages]);
        let expected: String = Sha256::digest(serde_json::to_vec(&exact).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(accumulated, expected);
        let serialized = prefix.serialized_rows;
        assert_eq!(
            prefix.digest(final_wire["messages"].as_array().unwrap()),
            accumulated
        );
        assert_eq!(prefix.serialized_rows, serialized);
    }

    #[test]
    fn large_stable_image_prefix_is_not_serialized_for_each_later_assistant_row() {
        let tools = json!([]);
        let mut prefix = PrefixAccumulator::new(None::<&str>, &tools);
        let mut messages = vec![
            json!({"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"a".repeat(1024*1024)}}]}),
        ];
        let mut legacy = LegacyImages::default();
        assert!(legacy.present(&messages));
        for index in 0..300 {
            prefix.digest(&messages);
            messages.push(json!({"role":"assistant","content":[{"type":"text","text":format!("row {index}")}]}));
            prefix.changed();
            assert!(legacy.present(&messages));
        }
        assert_eq!(
            prefix.digest(&messages),
            prefix_digest(&json!({"messages":messages,"tools":tools}))
        );
        assert!(prefix.serialized_rows <= 2 * messages.len());
        assert!(legacy.found);
    }
}
