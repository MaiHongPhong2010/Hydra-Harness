//! DeepSeek Messages event translation with optional thinking signatures and ordered replay.

use serde_json::{json, Value};
use std::{collections::BTreeMap, io};
use tokio::sync::mpsc::Sender;

use super::{
    model::{Part, Update},
    model_failure,
    usage::Usage,
};

const MAX_STREAM_BYTES: usize = 8 * 1024 * 1024;
const MAX_SAFE: u64 = 9_007_199_254_740_991;

#[derive(Default)]
pub(super) struct Stream {
    started: bool,
    settled: bool,
    blocks: Vec<Block>,
    indexes: BTreeMap<u64, usize>,
    usage: Usage,
    reason: Option<&'static str>,
    refusal: Option<String>,
    bytes: usize,
}

struct Block {
    native: Value,
    closed: bool,
    arguments: String,
}

pub(super) fn stream_closed() -> io::Error {
    model_failure::new(
        "STREAM_CLOSED",
        "DeepSeek Messages stream ended before message_stop",
    )
}

impl Stream {
    /// Translate one decoded SSE event; only message_stop settles the model request.
    pub async fn event(
        &mut self,
        event: Value,
        updates: &Sender<Update>,
    ) -> io::Result<Option<(&'static str, Vec<Value>)>> {
        self.bytes = self
            .bytes
            .checked_add(event.to_string().len())
            .filter(|bytes| *bytes <= MAX_STREAM_BYTES)
            .ok_or_else(|| malformed("stream exceeds the size limit"))?;
        if self.settled {
            return Err(malformed("event follows message_stop"));
        }
        let kind = string(&event["type"])?;
        if kind == "error" {
            return Err(model_failure::event(&event));
        }
        if kind == "message_start" {
            if self.started {
                return Err(malformed("duplicate message_start"));
            }
            object(&event["message"])?;
            update_usage(&mut self.usage, &event["message"]["usage"])?;
            self.started = true;
            return Ok(None);
        }
        if !matches!(
            kind,
            "content_block_start"
                | "content_block_delta"
                | "content_block_stop"
                | "message_delta"
                | "message_stop"
        ) {
            return Ok(None);
        }
        if !self.started {
            return Err(malformed("event precedes message_start"));
        }
        match kind {
            "content_block_start" => {
                let wire_index = index(&event)?;
                if self.indexes.contains_key(&wire_index) || self.reason.is_some() {
                    return Err(malformed(
                        "block starts after settlement or repeats an index",
                    ));
                }
                let native = &event["content_block"];
                object(native)?;
                let slot = self.blocks.len() as u64;
                let native = match string(&native["type"])? {
                    "text" => {
                        let text = string(&native["text"])?;
                        send(updates, Update::TextAt(slot, Part::Text, text.into())).await?;
                        json!({"type":"text","text":text})
                    }
                    "thinking" => {
                        let text = string(&native["thinking"])?;
                        let mut block = json!({"type":"thinking","thinking":text});
                        if let Some(signature) = native.get("signature") {
                            block["signature"] = json!(string(signature)?);
                        }
                        send(updates, Update::TextAt(slot, Part::Reasoning, text.into())).await?;
                        block
                    }
                    "tool_use" => {
                        let id = string(&native["id"])?;
                        let name = string(&native["name"])?;
                        if id.is_empty() || name.is_empty() {
                            return Err(malformed("empty tool identity"));
                        }
                        object(&native["input"])?;
                        send(
                            updates,
                            Update::Tool {
                                index: slot,
                                id: Some(id.into()),
                                name: Some(name.into()),
                                arguments: String::new(),
                            },
                        )
                        .await?;
                        json!({"type":"tool_use","id":id,"name":name,"input":native["input"]})
                    }
                    _ => {
                        return Err(model_failure::new(
                            "UNSUPPORTED_CONTENT",
                            "DeepSeek Messages does not support this response block",
                        ))
                    }
                };
                self.indexes.insert(wire_index, slot as usize);
                self.blocks.push(Block {
                    native,
                    closed: false,
                    arguments: String::new(),
                });
            }
            "content_block_delta" | "content_block_stop" => {
                let slot = *self
                    .indexes
                    .get(&index(&event)?)
                    .ok_or_else(|| malformed("delta/stop without an open block"))?;
                let block = self
                    .blocks
                    .get_mut(slot)
                    .filter(|block| !block.closed)
                    .ok_or_else(|| malformed("delta/stop without an open block"))?;
                if kind == "content_block_stop" {
                    if block.native["type"] == "tool_use" {
                        if block.arguments.is_empty() {
                            send(
                                updates,
                                Update::Tool {
                                    index: slot as u64,
                                    id: None,
                                    name: None,
                                    arguments: block.native["input"].to_string(),
                                },
                            )
                            .await?;
                        }
                        send(updates, Update::ToolComplete { index: slot as u64 }).await?;
                    }
                    block.closed = true;
                } else {
                    let delta = &event["delta"];
                    object(delta)?;
                    match (block.native["type"].as_str(), string(&delta["type"])?) {
                        (Some("text"), "text_delta") => {
                            let text = string(&delta["text"])?;
                            append(&mut block.native["text"], text)?;
                            send(
                                updates,
                                Update::TextAt(slot as u64, Part::Text, text.into()),
                            )
                            .await?;
                        }
                        (Some("thinking"), "thinking_delta") => {
                            let text = string(&delta["thinking"])?;
                            append(&mut block.native["thinking"], text)?;
                            send(
                                updates,
                                Update::TextAt(slot as u64, Part::Reasoning, text.into()),
                            )
                            .await?;
                        }
                        (Some("thinking"), "signature_delta") => {
                            let signature = string(&delta["signature"])?;
                            if block.native.get("signature").is_none() {
                                block.native["signature"] = json!("");
                            }
                            append(&mut block.native["signature"], signature)?;
                        }
                        (Some("tool_use"), "input_json_delta") => {
                            let partial = string(&delta["partial_json"])?;
                            block.arguments.push_str(partial);
                            send(
                                updates,
                                Update::Tool {
                                    index: slot as u64,
                                    id: None,
                                    name: None,
                                    arguments: partial.into(),
                                },
                            )
                            .await?;
                        }
                        _ => return Err(malformed("unsupported delta for response block")),
                    }
                }
            }
            "message_delta" => {
                let delta = &event["delta"];
                object(delta)?;
                if delta["stop_reason"] == "refusal" {
                    let explanation = delta["stop_details"]["explanation"]
                        .as_str()
                        .filter(|text| !text.is_empty());
                    self.refusal = Some(format!(
                        "DeepSeek refused to answer under its content safety review{}",
                        explanation
                            .map(|text| format!(": {text}"))
                            .unwrap_or_default()
                    ));
                } else if !delta["stop_reason"].is_null() {
                    self.reason = Some(match string(&delta["stop_reason"])? {
                        "end_turn" | "stop_sequence" => "stop",
                        "tool_use" => "tool-calls",
                        "max_tokens" => "max-tokens",
                        _ => return Err(malformed("unsupported stop reason")),
                    });
                }
                if let Some(raw) = event.get("usage") {
                    update_usage(&mut self.usage, raw)?;
                }
            }
            "message_stop" => {
                self.settled = true;
                if let Some(message) = self.refusal.take() {
                    send(updates, Update::Usage(self.usage.clone())).await?;
                    return Err(model_failure::new("CONTENT_REFUSED", message));
                }
                let reason = self
                    .reason
                    .filter(|_| self.blocks.iter().all(|block| block.closed))
                    .ok_or_else(|| {
                        malformed("message_stop without settled blocks and stop reason")
                    })?;
                if self.blocks.is_empty() && reason == "stop" {
                    return Err(model_failure::new(
                        "EMPTY_RESPONSE",
                        "DeepSeek Messages returned no content",
                    ));
                }
                let mut replay = Vec::with_capacity(self.blocks.len());
                for block in &mut self.blocks {
                    if block.native["type"] == "tool_use" {
                        if reason == "max-tokens" {
                            continue;
                        }
                        if !block.arguments.is_empty() {
                            block.native["input"] = serde_json::from_str::<Value>(&block.arguments)
                                .ok()
                                .filter(Value::is_object)
                                .ok_or_else(|| {
                                    model_failure::new(
                                        "INVALID_TOOL_ARGUMENTS",
                                        "DeepSeek Messages tool arguments must be one JSON object",
                                    )
                                })?;
                        }
                    }
                    replay.push(block.native.clone());
                }
                send(updates, Update::Usage(self.usage.clone())).await?;
                return Ok(Some((reason, replay)));
            }
            _ => unreachable!("known message event"),
        }
        Ok(None)
    }
}

fn update_usage(usage: &mut Usage, raw: &Value) -> io::Result<()> {
    object(raw)?;
    for (field, target) in [
        ("input_tokens", &mut usage.input_tokens),
        ("output_tokens", &mut usage.output_tokens),
    ] {
        if let Some(value) = raw.get(field) {
            *target = safe_number(value)?;
        }
    }
    for (field, target) in [
        ("cache_read_input_tokens", &mut usage.cache_read_tokens),
        ("cache_creation_input_tokens", &mut usage.cache_write_tokens),
    ] {
        if let Some(value) = raw.get(field) {
            *target = Some(safe_number(value)?);
        }
    }
    usage
        .total()
        .map_err(|_| malformed("invalid total token usage"))?;
    Ok(())
}

fn safe_number(value: &Value) -> io::Result<u64> {
    value
        .as_f64()
        .filter(|n| n.is_finite() && n.fract() == 0.0 && *n >= 0.0 && *n <= MAX_SAFE as f64)
        .map(|n| n as u64)
        .ok_or_else(|| malformed("invalid token count"))
}

fn index(event: &Value) -> io::Result<u64> {
    safe_number(&event["index"])
}

fn object(value: &Value) -> io::Result<()> {
    value
        .is_object()
        .then_some(())
        .ok_or_else(|| malformed("expected a JSON object"))
}

fn string(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .ok_or_else(|| malformed("expected a string field"))
}

fn append(value: &mut Value, text: &str) -> io::Result<()> {
    let Value::String(content) = value else {
        return Err(malformed("expected a string field"));
    };
    content.push_str(text);
    Ok(())
}

fn malformed(detail: &str) -> io::Error {
    model_failure::new(
        "MALFORMED_RESPONSE",
        format!("DeepSeek Messages stream: {detail}"),
    )
}

async fn send(updates: &Sender<Update>, update: Update) -> io::Result<()> {
    updates
        .send(update)
        .await
        .map_err(|_| io::Error::other("model turn closed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn start(stream: &mut Stream, send: &Sender<Update>) {
        stream.event(json!({"type":"message_start","message":{"usage":{"input_tokens":5,"cache_read_input_tokens":2,"cache_creation_input_tokens":1}}}), send).await.unwrap();
    }
    fn begin(index: u64, block: Value) -> Value {
        json!({"type":"content_block_start","index":index,"content_block":block})
    }
    fn end(index: u64) -> Value {
        json!({"type":"content_block_stop","index":index})
    }
    fn delta(index: u64, delta: Value) -> Value {
        json!({"type":"content_block_delta","index":index,"delta":delta})
    }
    async fn finish(
        stream: &mut Stream,
        send: &Sender<Update>,
        reason: &str,
    ) -> io::Result<(&'static str, Vec<Value>)> {
        stream.event(json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{"output_tokens":3}}),send).await?;
        stream
            .event(json!({"type":"message_stop"}), send)
            .await?
            .ok_or_else(|| malformed("missing completion"))
    }
    fn code(error: io::Error) -> String {
        model_failure::facts(&error)["code"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[tokio::test]
    async fn optional_signatures_sparse_indexes_and_empty_starts_preserve_arrival_order() {
        let (send, mut recv) = tokio::sync::mpsc::channel(32);
        let mut stream = Stream::default();
        start(&mut stream, &send).await;
        stream
            .event(begin(9, json!({"type":"thinking","thinking":""})), &send)
            .await
            .unwrap();
        stream
            .event(
                delta(9, json!({"type":"thinking_delta","thinking":"reason"})),
                &send,
            )
            .await
            .unwrap();
        stream.event(end(9), &send).await.unwrap();
        stream
            .event(begin(2, json!({"type":"text","text":"first"})), &send)
            .await
            .unwrap();
        stream.event(end(2), &send).await.unwrap();
        stream
            .event(begin(11, json!({"type":"text","text":"second"})), &send)
            .await
            .unwrap();
        stream.event(end(11), &send).await.unwrap();
        let (reason, replay) = finish(&mut stream, &send, "end_turn").await.unwrap();
        assert_eq!(reason, "stop");
        assert_eq!(replay,json!([{"type":"thinking","thinking":"reason"},{"type":"text","text":"first"},{"type":"text","text":"second"}]).as_array().unwrap().clone());
        assert!(
            matches!(recv.try_recv().unwrap(),Update::TextAt(0,Part::Reasoning,text) if text.is_empty())
        );
        assert!(
            matches!(recv.try_recv().unwrap(),Update::TextAt(0,Part::Reasoning,text) if text=="reason")
        );
        assert!(
            matches!(recv.try_recv().unwrap(),Update::TextAt(1,Part::Text,text) if text=="first")
        );
        assert!(
            matches!(recv.try_recv().unwrap(),Update::TextAt(2,Part::Text,text) if text=="second")
        );
        let Update::Usage(usage) = recv.try_recv().unwrap() else {
            panic!("usage missing")
        };
        assert_eq!(
            serde_json::to_value(usage).unwrap(),
            json!({"inputTokens":5,"outputTokens":3,"cacheReadTokens":2,"cacheWriteTokens":1})
        );
    }

    #[tokio::test]
    async fn signatures_and_tool_arguments_use_the_final_request_object() {
        let (send, mut recv) = tokio::sync::mpsc::channel(32);
        let mut stream = Stream::default();
        start(&mut stream, &send).await;
        stream
            .event(
                begin(
                    0,
                    json!({"type":"thinking","thinking":"reason","signature":"a"}),
                ),
                &send,
            )
            .await
            .unwrap();
        stream
            .event(
                delta(0, json!({"type":"signature_delta","signature":"b"})),
                &send,
            )
            .await
            .unwrap();
        stream.event(end(0), &send).await.unwrap();
        stream
            .event(
                begin(
                    1,
                    json!({"type":"tool_use","id":"one","name":"inspect","input":{"initial":true}}),
                ),
                &send,
            )
            .await
            .unwrap();
        stream.event(end(1), &send).await.unwrap();
        stream
            .event(
                begin(
                    2,
                    json!({"type":"tool_use","id":"two","name":"inspect","input":{"discard":true}}),
                ),
                &send,
            )
            .await
            .unwrap();
        stream
            .event(
                delta(
                    2,
                    json!({"type":"input_json_delta","partial_json":"{\"replacement\":"}),
                ),
                &send,
            )
            .await
            .unwrap();
        stream
            .event(
                delta(2, json!({"type":"input_json_delta","partial_json":"true}"})),
                &send,
            )
            .await
            .unwrap();
        stream.event(end(2), &send).await.unwrap();
        let (reason, replay) = finish(&mut stream, &send, "tool_use").await.unwrap();
        assert_eq!(reason, "tool-calls");
        assert_eq!(replay[0]["signature"], "ab");
        assert_eq!(replay[1]["input"], json!({"initial":true}));
        assert_eq!(replay[2]["input"], json!({"replacement":true}));
        let mut arguments = BTreeMap::<u64, String>::new();
        while let Ok(update) = recv.try_recv() {
            if let Update::Tool {
                index,
                arguments: part,
                ..
            } = update
            {
                arguments.entry(index).or_default().push_str(&part);
            }
        }
        assert_eq!(arguments[&1], "{\"initial\":true}");
        assert_eq!(arguments[&2], "{\"replacement\":true}");
    }

    #[tokio::test]
    async fn truncated_json_is_discarded_and_completed_invalid_arguments_are_typed() {
        for (reason, expected) in [
            ("max_tokens", None),
            ("tool_use", Some("INVALID_TOOL_ARGUMENTS")),
        ] {
            let (send, _recv) = tokio::sync::mpsc::channel(32);
            let mut stream = Stream::default();
            start(&mut stream, &send).await;
            stream
                .event(
                    begin(
                        0,
                        json!({"type":"tool_use","id":"call","name":"inspect","input":{}}),
                    ),
                    &send,
                )
                .await
                .unwrap();
            stream
                .event(
                    delta(0, json!({"type":"input_json_delta","partial_json":"[1"})),
                    &send,
                )
                .await
                .unwrap();
            stream.event(end(0), &send).await.unwrap();
            let result = finish(&mut stream, &send, reason).await;
            if let Some(expected) = expected {
                assert_eq!(code(result.err().unwrap()), expected);
            } else {
                let (reason, replay) = result.unwrap();
                assert_eq!(reason, "max-tokens");
                assert!(replay.is_empty());
            }
        }
        for arguments in ["[]", "null", "\"text\""] {
            let (send, _recv) = tokio::sync::mpsc::channel(32);
            let mut stream = Stream::default();
            start(&mut stream, &send).await;
            stream
                .event(
                    begin(
                        0,
                        json!({"type":"tool_use","id":"call","name":"inspect","input":{}}),
                    ),
                    &send,
                )
                .await
                .unwrap();
            stream
                .event(
                    delta(
                        0,
                        json!({"type":"input_json_delta","partial_json":arguments}),
                    ),
                    &send,
                )
                .await
                .unwrap();
            stream.event(end(0), &send).await.unwrap();
            assert_eq!(
                code(finish(&mut stream, &send, "tool_use").await.err().unwrap()),
                "INVALID_TOOL_ARGUMENTS"
            );
        }
    }

    #[tokio::test]
    async fn progress_events_and_partial_usage_keep_cumulative_zero_cache_counts() {
        let (send, mut recv) = tokio::sync::mpsc::channel(32);
        let mut stream = Stream::default();
        stream.event(json!({"type":"ping"}), &send).await.unwrap();
        start(&mut stream, &send).await;
        stream
            .event(begin(0, json!({"type":"text","text":"done"})), &send)
            .await
            .unwrap();
        stream.event(end(0), &send).await.unwrap();
        stream
            .event(
                json!({"type":"message_delta","delta":{},"usage":{"cache_read_input_tokens":0}}),
                &send,
            )
            .await
            .unwrap();
        assert_eq!(
            finish(&mut stream, &send, "stop_sequence").await.unwrap().0,
            "stop"
        );
        let _ = recv.try_recv().unwrap();
        let Update::Usage(usage) = recv.try_recv().unwrap() else {
            panic!("usage missing")
        };
        assert_eq!(usage.cache_read_tokens, Some(0));
        assert_eq!(usage.cache_write_tokens, Some(1));
        assert_eq!(usage.input_tokens, 5);
    }

    #[tokio::test]
    async fn refusal_reports_final_usage_before_the_typed_error() {
        let (send, mut recv) = tokio::sync::mpsc::channel(32);
        let mut stream = Stream::default();
        start(&mut stream, &send).await;
        stream.event(json!({"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"explanation":"blocked image"}},"usage":{"output_tokens":2}}),&send).await.unwrap();
        let error = stream
            .event(json!({"type":"message_stop"}), &send)
            .await
            .err()
            .unwrap();
        assert!(error.to_string().contains("blocked image"));
        assert_eq!(code(error), "CONTENT_REFUSED");
        assert!(matches!(recv.try_recv().unwrap(),Update::Usage(usage) if usage.output_tokens==2));
    }

    #[tokio::test]
    async fn malformed_events_and_empty_responses_keep_distinct_failure_codes() {
        let (send, _recv) = tokio::sync::mpsc::channel(64);
        let mut stream = Stream::default();
        assert_eq!(
            code(stream.event(end(0), &send).await.err().unwrap()),
            "MALFORMED_RESPONSE"
        );
        let mut stream = Stream::default();
        start(&mut stream, &send).await;
        assert_eq!(
            code(finish(&mut stream, &send, "end_turn").await.err().unwrap()),
            "EMPTY_RESPONSE"
        );
        let mut stream = Stream::default();
        start(&mut stream, &send).await;
        assert_eq!(
            code(
                stream
                    .event(
                        begin(0, json!({"type":"redacted_thinking","data":"x"})),
                        &send
                    )
                    .await
                    .err()
                    .unwrap()
            ),
            "UNSUPPORTED_CONTENT"
        );
        let mut stream = Stream::default();
        assert_eq!(
            code(
                stream
                    .event(
                        json!({"type":"message_start","message":{"usage":{"input_tokens":null}}}),
                        &send
                    )
                    .await
                    .err()
                    .unwrap()
            ),
            "MALFORMED_RESPONSE"
        );
        let mut stream = Stream::default();
        start(&mut stream, &send).await;
        stream
            .event(begin(0, json!({"type":"text","text":"x"})), &send)
            .await
            .unwrap();
        assert_eq!(
            code(
                stream
                    .event(begin(0, json!({"type":"text","text":"x"})), &send)
                    .await
                    .err()
                    .unwrap()
            ),
            "MALFORMED_RESPONSE"
        );
        assert_eq!(code(stream_closed()), "STREAM_CLOSED");
    }
}
