//! Stateless Responses requests and bounded, typed streaming with durable replay.

use serde_json::{json, Value};
use std::{collections::BTreeMap, io};
use tokio::sync::mpsc::Sender;

use super::model::{Model, Part, Update};

fn invalid() -> io::Error {
    super::model_failure::new("PROTOCOL", "invalid Responses model event or replay state")
}

fn tool_output(content: &Value, images: bool) -> io::Result<Value> {
    let Some(parts) = content.as_array() else {
        return content
            .as_str()
            .map(|_| content.clone())
            .ok_or_else(invalid);
    };
    let mut text = Vec::new();
    let mut pictures = Vec::new();
    let mut previous_placeholder = false;
    for part in parts {
        match part["type"].as_str() {
            Some("text") => {
                let value = part["text"].as_str().ok_or_else(invalid)?;
                text.push(value);
                previous_placeholder =
                    value == "(tool image omitted: model does not support images)";
            }
            Some("image_url") if images => {
                pictures.push(json!({"type":"input_image","detail":"auto","image_url":part["image_url"]["url"].as_str().ok_or_else(invalid)?}));
            }
            Some("image_url") => {
                if !previous_placeholder {
                    text.push("(tool image omitted: model does not support images)");
                }
                previous_placeholder = true;
            }
            _ => return Err(invalid()),
        }
    }
    let text = text.join("\n");
    let has_text = !text.trim().is_empty();
    if pictures.is_empty() {
        return Ok(json!(if has_text {
            text
        } else {
            "(no tool output)".into()
        }));
    }
    if has_text {
        pictures.insert(0, json!({"type":"input_text","text":text}));
    }
    Ok(json!(pictures))
}

/// Build a request without remote conversation storage or a previous-response cursor.
pub(super) fn request(
    model: &Model,
    messages: &[Value],
    tools: &[Value],
    system: Option<&str>,
    scope: &str,
) -> io::Result<Value> {
    let mut input = Vec::new();
    let mut call_ids = BTreeMap::new();
    for message in messages {
        match message["role"].as_str() {
            Some("tool") => {
                let id = message["tool_call_id"].as_str().ok_or_else(invalid)?;
                input.push(json!({"type":"function_call_output","call_id":call_ids.get(id).map_or(id, String::as_str),
                    "output":tool_output(&message["content"],model.images)?}));
            }
            Some("assistant") => {
                let calls = message["tool_calls"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                if let Some(items) = replay_items(model, message, scope) {
                    let native_calls = items.iter().filter(|item| item["type"] == "function_call");
                    for (native, call) in native_calls.zip(calls) {
                        call_ids.insert(
                            call["id"].as_str().ok_or_else(invalid)?.to_owned(),
                            native["call_id"].as_str().ok_or_else(invalid)?.to_owned(),
                        );
                    }
                    input.extend(items.iter().cloned());
                } else {
                    if let Some(text) = message["content"].as_str().filter(|text| !text.is_empty())
                    {
                        input.push(json!({"role":"assistant","content":text}));
                    }
                    for call in calls {
                        input.push(json!({"type":"function_call","call_id":call["id"],
                            "name":call["function"]["name"],"arguments":call["function"]["arguments"]}));
                    }
                }
            }
            Some("user") => {
                let content = if let Some(parts) = message["content"].as_array() {
                    let mut content = Vec::new();
                    for part in parts {
                        content.push(match part["type"].as_str() {
                            Some("text") => json!({"type":"input_text","text":part["text"]}),
                            Some("image_url") => {
                                let mut image=json!({"type":"input_image","image_url":part["image_url"]["url"]});
                                if model.pi_ai_images.is_some() {image["detail"]=json!("auto");}
                                image
                            }
                            _ => return Err(invalid()),
                        });
                    }
                    json!(content)
                } else {
                    message["content"].clone()
                };
                input.push(json!({"role":"user","content":content}));
            }
            _ => return Err(invalid()),
        }
    }
    let functions: Vec<_> = tools
        .iter()
        .map(|tool| {
            json!({"type":"function","name":tool["name"],
        "description":tool["description"],"parameters":tool["parameters"],"strict":false})
        })
        .collect();
    let mut body = json!({"model":model.id,"input":input,"stream":true,"store":false,
        "include":["reasoning.encrypted_content"],"tools":functions});
    if let Some(system) = system {
        body["instructions"] = json!(system);
    }
    if let Some(cap) = model.max_tokens {
        body["max_output_tokens"] = json!(cap);
    }
    if let Some(tier) = model.tier.effective {
        body["service_tier"] = json!(tier.wire());
    }
    Ok(body)
}

/// Opaque state never replaces canonical content or prevents a foreign-history continuation.
fn replay_items<'a>(model: &Model, message: &'a Value, scope: &str) -> Option<&'a [Value]> {
    let source = &message["hydraSource"];
    let state = &source["replayState"]["response"];
    if source["provider"] != model.provider
        || source["model"] != model.id
        || state["kind"] != "rust-responses"
        || state["scope"] != scope
        || state["version"] != 1
        || state["provider"] != model.provider
        || state["model"] != model.id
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
    let mut native_calls = Vec::new();
    for item in items {
        item["id"].as_str().filter(|id| !id.is_empty())?;
        match item["type"].as_str()? {
            "message" if item["role"] == "assistant" => text.push_str(&item_text(item).ok()?),
            "function_call" => native_calls.push(item),
            "reasoning" => {}
            _ => return None,
        }
    }
    if text != message["content"].as_str().unwrap_or_default()
        || native_calls.len() != calls.len()
        || native_calls.iter().zip(calls).any(|(native, call)| {
            native["name"] != call["function"]["name"]
                || native["arguments"] != call["function"]["arguments"]
                || native["call_id"].as_str().is_none()
        })
    {
        return None;
    }
    Some(items)
}

fn item_text(item: &Value) -> io::Result<String> {
    let mut text = String::new();
    for part in item["content"].as_array().ok_or_else(invalid)? {
        let field = match part["type"].as_str() {
            Some("output_text") => "text",
            Some("refusal") => "refusal",
            _ => return Err(invalid()),
        };
        text.push_str(part[field].as_str().ok_or_else(invalid)?);
    }
    Ok(text)
}

#[derive(Default)]
pub(super) struct Stream {
    pub service_tier: Option<String>,
    items: BTreeMap<u64, Item>,
    functions: u64,
    bytes: usize,
}

struct Item {
    added: Value,
    done: Option<Value>,
    slot: Option<u64>,
    arguments: String,
    parts: BTreeMap<(bool, u64), String>,
}

async fn send(updates: &Sender<Update>, update: Update) -> io::Result<()> {
    updates
        .send(update)
        .await
        .map_err(|_| io::Error::other("model turn closed"))
}

impl Stream {
    /// Admit complete SSE data records; terminal success requires consistent completed items.
    pub async fn event(
        &mut self,
        event: Value,
        updates: &Sender<Update>,
    ) -> io::Result<Option<(&'static str, Option<Vec<Value>>)>> {
        self.bytes += event.to_string().len();
        if self.bytes > 8 * 1024 * 1024 {
            return Err(io::Error::other("Responses stream exceeds the size limit"));
        }
        match event["type"].as_str().ok_or_else(invalid)? {
            "error" | "response.failed" => {
                if let Some(usage) = super::usage::Usage::openai(&event["response"]["usage"], true)?
                {
                    send(updates, Update::Usage(usage)).await?;
                }
                return Err(super::model_failure::event(&event));
            }
            "response.output_item.added" => {
                let index = event["output_index"]
                    .as_u64()
                    .filter(|index| *index < 64)
                    .ok_or_else(invalid)?;
                let added = event["item"].clone();
                let id = added["id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(invalid)?;
                if self.items.contains_key(&index)
                    || self.items.values().any(|item| item.added["id"] == id)
                {
                    return Err(invalid());
                }
                let slot = match added["type"].as_str() {
                    Some("message") if added["role"] == "assistant" => None,
                    Some("reasoning") => None,
                    Some("function_call") if self.functions < 8 => {
                        let slot = self.functions;
                        self.functions += 1;
                        let call = added["call_id"].as_str().ok_or_else(invalid)?;
                        let name = added["name"].as_str().ok_or_else(invalid)?;
                        if self
                            .items
                            .values()
                            .any(|item| item.slot.is_some() && item.added["call_id"] == call)
                        {
                            return Err(invalid());
                        }
                        send(
                            updates,
                            Update::Tool {
                                index: slot,
                                id: Some(call.into()),
                                name: Some(name.into()),
                                arguments: String::new(),
                            },
                        )
                        .await?;
                        Some(slot)
                    }
                    _ => return Err(invalid()),
                };
                let mut item = Item {
                    added,
                    done: None,
                    slot,
                    arguments: String::new(),
                    parts: BTreeMap::new(),
                };
                if item.slot.is_some() {
                    let initial = item.added["arguments"]
                        .as_str()
                        .ok_or_else(invalid)?
                        .to_owned();
                    item.arguments(&initial, updates).await?;
                }
                self.items.insert(index, item);
            }
            "response.output_text.delta"
            | "response.refusal.delta"
            | "response.reasoning_summary_text.delta"
            | "response.reasoning_text.delta" => {
                let item = self.item(&event)?;
                let reasoning = item.added["type"] == "reasoning";
                let summary = event["type"] == "response.reasoning_summary_text.delta";
                if reasoning != (summary || event["type"] == "response.reasoning_text.delta")
                    || item.slot.is_some()
                {
                    return Err(invalid());
                }
                let index = event[if summary {
                    "summary_index"
                } else {
                    "content_index"
                }]
                .as_u64()
                .filter(|index| *index < 64)
                .ok_or_else(invalid)?;
                let delta = event["delta"].as_str().ok_or_else(invalid)?;
                item.parts
                    .entry((summary, index))
                    .or_default()
                    .push_str(delta);
                send(
                    updates,
                    Update::Text(
                        if reasoning {
                            Part::Reasoning
                        } else {
                            Part::Text
                        },
                        delta.into(),
                    ),
                )
                .await?;
            }
            "response.function_call_arguments.delta" => {
                let item = self.item(&event)?;
                let delta = event["delta"].as_str().ok_or_else(invalid)?;
                item.arguments(delta, updates).await?;
            }
            "response.output_item.done" => {
                let index = event["output_index"].as_u64().ok_or_else(invalid)?;
                let item = self
                    .items
                    .get_mut(&index)
                    .filter(|item| item.done.is_none())
                    .ok_or_else(invalid)?;
                let done = event["item"].clone();
                if done["id"] != item.added["id"] || done["type"] != item.added["type"] {
                    return Err(invalid());
                }
                if item.slot.is_some() {
                    if done["call_id"] != item.added["call_id"]
                        || done["name"] != item.added["name"]
                    {
                        return Err(invalid());
                    }
                    let suffix = done["arguments"]
                        .as_str()
                        .and_then(|text| text.strip_prefix(&item.arguments))
                        .ok_or_else(invalid)?;
                    item.arguments(suffix, updates).await?;
                    send(
                        updates,
                        Update::ToolComplete {
                            index: item.slot.unwrap(),
                        },
                    )
                    .await?;
                } else {
                    let reasoning = done["type"] == "reasoning";
                    for (summary, field) in if reasoning {
                        vec![(true, "summary"), (false, "content")]
                    } else {
                        vec![(false, "content")]
                    } {
                        if let Some(parts) = done[field].as_array() {
                            for (index, part) in parts.iter().enumerate() {
                                let field = match part["type"].as_str() {
                                    Some("output_text" | "summary_text" | "reasoning_text") => {
                                        "text"
                                    }
                                    Some("refusal") => "refusal",
                                    _ => return Err(invalid()),
                                };
                                let text = part[field].as_str().ok_or_else(invalid)?;
                                let prior = item.parts.entry((summary, index as u64)).or_default();
                                let suffix =
                                    text.strip_prefix(prior.as_str()).ok_or_else(invalid)?;
                                if !suffix.is_empty() {
                                    send(
                                        updates,
                                        Update::Text(
                                            if reasoning {
                                                Part::Reasoning
                                            } else {
                                                Part::Text
                                            },
                                            suffix.into(),
                                        ),
                                    )
                                    .await?;
                                }
                                *prior = text.into();
                            }
                        } else if !reasoning {
                            return Err(invalid());
                        }
                        let count = done[field].as_array().map_or(0, Vec::len) as u64;
                        if item
                            .parts
                            .keys()
                            .any(|(is_summary, index)| *is_summary == summary && *index >= count)
                        {
                            return Err(invalid());
                        }
                    }
                }
                item.done = Some(done);
            }
            "response.completed" | "response.incomplete" => {
                let response = &event["response"];
                self.service_tier = match response.get("service_tier") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(tier)) => Some(tier.clone()),
                    Some(_) => return Err(invalid()),
                };
                let incomplete = event["type"] == "response.incomplete";
                if response["status"]
                    != if incomplete {
                        "incomplete"
                    } else {
                        "completed"
                    }
                    || incomplete && response["incomplete_details"]["reason"] != "max_output_tokens"
                {
                    return Err(invalid());
                }
                let output = response["output"].as_array().ok_or_else(invalid)?;
                if !incomplete
                    && output.iter().any(|item| {
                        item.get("status")
                            .is_some_and(|status| status != "completed")
                    })
                {
                    return Err(invalid());
                }
                if output.len() != self.items.len()
                    || output.iter().enumerate().any(|(index, item)| {
                        self.items
                            .get(&(index as u64))
                            .and_then(|item| item.done.as_ref())
                            != Some(item)
                    })
                {
                    return Err(invalid());
                }
                if let Some(usage) = super::usage::Usage::openai(&response["usage"], true)? {
                    send(updates, Update::Usage(usage)).await?;
                }
                return Ok(Some(if incomplete {
                    ("max-tokens", None)
                } else {
                    (
                        if self.functions > 0 {
                            "tool-calls"
                        } else {
                            "stop"
                        },
                        Some(output.clone()),
                    )
                }));
            }
            _ => { /* Item completion validates the supported output independently of progress metadata. */
            }
        }
        Ok(None)
    }

    fn item(&mut self, event: &Value) -> io::Result<&mut Item> {
        self.items
            .get_mut(&event["output_index"].as_u64().ok_or_else(invalid)?)
            .filter(|item| item.done.is_none() && item.added["id"] == event["item_id"])
            .ok_or_else(invalid)
    }
}

impl Item {
    async fn arguments(&mut self, delta: &str, updates: &Sender<Update>) -> io::Result<()> {
        let index = self.slot.ok_or_else(invalid)?;
        self.arguments.push_str(delta);
        if !delta.is_empty() {
            send(
                updates,
                Update::Tool {
                    index,
                    id: None,
                    name: None,
                    arguments: delta.into(),
                },
            )
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn picture(data: &str) -> Value {
        json!({"type":"image_url","image_url":{"url":format!("data:image/png;base64,{data}")}})
    }

    #[test]
    fn tool_images_use_native_nested_responses_output_with_text_then_images() {
        let content = json!([{"type":"text","text":"before"},picture("first"),{"type":"text","text":"after"},picture("second")]);
        assert_eq!(
            tool_output(&content, true).unwrap(),
            json!([{"type":"input_text","text":"before\nafter"},{"type":"input_image","detail":"auto","image_url":"data:image/png;base64,first"},{"type":"input_image","detail":"auto","image_url":"data:image/png;base64,second"}])
        );
        assert_eq!(
            tool_output(&json!([picture("only")]), true).unwrap(),
            json!([{"type":"input_image","detail":"auto","image_url":"data:image/png;base64,only"}])
        );
    }

    #[test]
    fn legacy_text_is_unchanged_and_nonvision_results_use_pinned_tool_image_placeholders() {
        assert_eq!(
            tool_output(&json!("\n text "), true).unwrap(),
            json!("\n text ")
        );
        assert_eq!(
            tool_output(
                &json!([{"type":"text","text":"one"},{"type":"text","text":"two"}]),
                true
            )
            .unwrap(),
            json!("one\ntwo")
        );
        assert_eq!(
            tool_output(&json!([]), true).unwrap(),
            json!("(no tool output)")
        );
        assert_eq!(tool_output(&json!([picture("one"),picture("two"),{"type":"text","text":"reason"},picture("three")]),false).unwrap(),json!("(tool image omitted: model does not support images)\nreason\n(tool image omitted: model does not support images)"));
    }
}
