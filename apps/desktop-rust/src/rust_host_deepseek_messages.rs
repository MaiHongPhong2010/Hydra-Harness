//! DeepSeek Messages dispatch, image variants and durable thinking replay.

use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{header::HeaderMap, Client, Response};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::Arc,
};

use super::{
    deepseek::Call,
    deepseek_api_extensions::{Request, RequestIdentity},
    deepseek_files, image_offload,
    model::Model,
    model_failure,
    request_image::{self, image_parts, Representation, RequestImage},
};

const REPLAY: &str = "deepseek-messages";
const TOOL_CHANGES_BETA: &str = "mid-conversation-tool-changes-2026-07-01";

#[cfg(test)]
#[path = "rust_host_deepseek_extension_transport_tests.rs"]
mod extension_transport_tests;

pub(super) async fn send(
    model: &Model,
    client: &Client,
    auth: &HeaderMap,
    scope: &str,
    profile: &Path,
    identity: RequestIdentity<'_>,
    messages: &[Value],
    tools: &[Value],
    system: Option<&str>,
) -> io::Result<Response> {
    let call = model
        .deepseek
        .as_ref()
        .expect("dedicated DeepSeek Messages route");
    let (versions, sources) =
        prepare(profile, call, messages, model.normalized_image_access).await?;
    let base = call
        .files_base(model.endpoint_url())
        .map_err(io::Error::other)?;
    let connection = deepseek_files::Connection::new(client.clone(), base.as_str(), auth.clone())?;
    let mut files = deepseek_files::Request::new(
        Arc::clone(&call.runtime.files),
        connection,
        call.config.files_policy.clone(),
    );
    let runtime = Arc::clone(&call.runtime);
    let user = tokio::task::spawn_blocking(move || runtime.identity().as_str().to_owned()).await?;
    let mut inline = false;
    loop {
        files.begin_attempt();
        let ids = if inline {
            require_fit(messages, &versions, call.config.image_budgets().inline)?;
            None
        } else {
            match files.resolve(&versions).await {
                Ok(ids) => Some(ids),
                Err(error) if error.inline_fallback() => {
                    inline = true;
                    continue;
                }
                Err(error) => return Err(files_error(model, error)),
            }
        };
        let mut body = request(
            model,
            scope,
            messages,
            tools,
            system,
            &versions,
            ids.as_ref(),
            &sources,
        )?;
        let extensions = &call.runtime.extensions;
        let mut prepared = tokio::time::timeout(
            call.idle(),
            extensions.prepare(Request {
                identity,
                hostname: model
                    .endpoint_url()
                    .host_str()
                    .expect("configured DeepSeek Messages host"),
                body: body.as_object().expect("Messages request object"),
            }),
        )
        .await
        .map_err(|_| model_failure::new("TIMEOUT", "DeepSeek request preparation timed out"))?
        .map_err(|error| model_failure::new("REQUEST_EXTENSION", error.to_string()))?;
        let betas = request_betas(&body, ids.as_ref().is_some_and(|ids| !ids.is_empty()));
        body.as_object_mut()
            .expect("Messages request object")
            .extend(prepared.take_fields());
        let mut request = client
            .post(model.endpoint_url().clone())
            .headers(auth.clone())
            .headers(extensions.headers(&identity))
            .header("accept", "text/event-stream")
            .header("anthropic-version", "2023-06-01")
            .header("x-deepseek-harness-user-id", &user)
            .json(&body);
        if let Some(session) = identity.session_id {
            request = request.header("x-deepseek-harness-session-id", session);
        }
        if let Some(betas) = betas {
            request = request.header("anthropic-beta", betas);
        }
        if model.compaction {
            request = request.header("x-deepseek-harness-compact", "1");
        }
        let response = tokio::time::timeout(call.idle(), request.send())
            .await
            .map_err(|_| model_failure::new("TIMEOUT", "DeepSeek Messages request timed out"))?
            .map_err(model_failure::transport)?;
        if response.status().is_success() {
            if prepared.accept().await.is_err() {
                eprintln!("hydra: a DeepSeek request extension could not record acceptance");
            }
            return Ok(response);
        }
        let status = response.status().as_u16();
        let (error, detail) = model_failure::deepseek_http_with_detail(response, call.idle()).await;
        if !inline
            && files
                .retry(&detail)
                .await
                .map_err(|error| files_error(model, error))?
        {
            continue;
        }
        if status == 400 {
            if let Some(description) = ids
                .as_ref()
                .and_then(|ids| image_diagnostic(&versions, ids, &detail))
            {
                return Err(model_failure::with_public_message(&error, description));
            }
        }
        return Err(error);
    }
}

fn request_betas(body: &Value, files: bool) -> Option<String> {
    let mut betas = Vec::new();
    if files {
        betas.push(deepseek_files::BETA);
    }
    if body["messages"].as_array().is_some_and(|messages| {
        messages.iter().any(|message| {
            message["content"].as_array().is_some_and(|parts| {
                parts.iter().any(|part| {
                    matches!(
                        part["type"].as_str(),
                        Some("tool_addition" | "tool_removal")
                    )
                })
            })
        })
    }) {
        betas.push(TOOL_CHANGES_BETA);
    }
    (!betas.is_empty()).then(|| betas.join(","))
}

fn files_error(model: &Model, error: deepseek_files::Error) -> io::Error {
    if model.provider == super::deepseek::ACCOUNT_PROVIDER {
        error.into_account_io_error()
    } else {
        error.into_io_error()
    }
}

fn image_diagnostic(
    versions: &[Arc<RequestImage>],
    ids: &HashMap<String, String>,
    detail: &str,
) -> Option<String> {
    let lower = detail.to_ascii_lowercase();
    if ![
        "invalid image",
        "unsupported image",
        "cannot read image",
        "failed to decode image",
        "failed to process image",
        "image cannot be decoded",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
    {
        return None;
    }
    let exact = versions
        .iter()
        .find(|image| {
            ids.get(&image.attachment_id).is_some_and(|file_id| {
                detail
                    .split(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '-'))
                    .any(|word| word == file_id)
            })
        })
        .or_else(|| (versions.len() == 1).then(|| &versions[0]));
    if let Some(image) = exact {
        let color = if image.has_alpha { "sRGBA" } else { "sRGB" };
        return Some(format!(
            "DeepSeek rejected normalized image {} ({}x{}px, {}, 8-bit {color}).",
            image.attachment_id, image.width, image.height, image.media_type
        ));
    }
    (!versions.is_empty()).then(|| "DeepSeek rejected a normalized request image.".to_owned())
}

async fn prepare(
    profile: &Path,
    call: &Call,
    messages: &[Value],
    normalized_image_access: bool,
) -> io::Result<(Vec<Arc<RequestImage>>, HashMap<String, String>)> {
    let references: Vec<_> = image_parts(messages)
        .map(|part| part["attachment"].clone())
        .collect();
    if references.is_empty() {
        return Ok((Vec::new(), HashMap::new()));
    }
    let call = call.clone();
    let profile = profile.to_owned();
    tokio::task::spawn_blocking(move || {
        let versions = request_image::prepare_batch(
            &profile,
            &references,
            |reference| call.image_target(reference),
            call.preparation,
            call.config.image_budgets().files,
            Representation::Files,
        )?;
        let mut sources = HashMap::new();
        if normalized_image_access {
            for reference in &references {
                let id = text(&reference["attachmentId"])?;
                if !sources.contains_key(id) {
                    if let Some(source) = super::image_access::normalized_text(&profile, reference)
                    {
                        sources.insert(id.to_owned(), source);
                    }
                }
            }
        }
        Ok((versions, sources))
    })
    .await?
}

fn require_fit(
    messages: &[Value],
    images: &[Arc<RequestImage>],
    budget: image_offload::Budget,
) -> io::Result<()> {
    let by_id: HashMap<_, _> = images
        .iter()
        .map(|image| (image.attachment_id.as_str(), image.encoded_bytes()))
        .collect();
    let lengths = image_parts(messages)
        .map(|part| {
            by_id
                .get(text(&part["attachment"]["attachmentId"])?)
                .copied()
                .ok_or_else(|| invalid("missing request image"))
        })
        .collect::<io::Result<Vec<_>>>()?;
    request_image::check_budget(&lengths, budget, Representation::Inline)
}

fn request(
    model: &Model,
    scope: &str,
    history: &[Value],
    tools: &[Value],
    system: Option<&str>,
    images: &[Arc<RequestImage>],
    ids: Option<&HashMap<String, String>>,
    sources: &HashMap<String, String>,
) -> io::Result<Value> {
    let images = images
        .iter()
        .map(|image| (image.attachment_id.as_str(), image.as_ref()))
        .collect::<HashMap<_, _>>();
    let mut messages: Vec<Value> = Vec::new();
    let mut updates = Vec::new();
    let mut system = system
        .filter(|system| !system.is_empty())
        .unwrap_or_default()
        .to_owned();
    for message in history {
        let role = text(&message["role"])?;
        let single;
        let parts = if let Some(parts) = message["content"].as_array() {
            parts.as_slice()
        } else {
            single = [json!({"type":"text","text":text(&message["content"])?})];
            &single
        };
        if role == "developer" {
            let mut content = Vec::new();
            for part in parts {
                match part["type"].as_str() {
                    Some("text") => {
                        let value = text(&part["text"])?;
                        if !value.is_empty() {
                            content.push(json!({"type":"text","text":value}));
                        }
                    }
                    Some("tool-addition" | "tool-removal") => {
                        content.push(json!({
                            "type":if part["type"] == "tool-addition" { "tool_addition" } else { "tool_removal" },
                            "tool":{"type":"tool_reference","name":text(&part["toolName"])?},
                        }));
                    }
                    _ => return Err(unsupported("developer content")),
                }
            }
            if !content.is_empty() {
                updates.push(json!({"role":"system","content":content}));
            }
            continue;
        }
        if parts.iter().any(|part| {
            matches!(
                part["type"].as_str(),
                Some("tool-addition" | "tool-removal")
            )
        }) {
            return Err(unsupported("tool-change blocks outside developer messages"));
        }
        if role == "system" {
            if model.system_prompt_update == Some("in-history") && !messages.is_empty() {
                let text = parts
                    .iter()
                    .map(|part| {
                        if part["type"] != "text" {
                            return Err(unsupported("non-text system message"));
                        }
                        text(&part["text"])
                    })
                    .collect::<io::Result<Vec<_>>>()?
                    .join("\n\n");
                let text = text.trim();
                if !text.is_empty() {
                    updates.push(json!({"role":"system","content":[{"type":"text","text":text}]}));
                }
                continue;
            }
            for part in parts {
                if part["type"] != "text" {
                    return Err(invalid("non-text system content"));
                }
                let text = text(&part["text"])?;
                if !text.is_empty() {
                    if !system.is_empty() {
                        system.push_str("\n\n");
                    }
                    system.push_str(text);
                }
            }
            continue;
        }
        let (role, blocks) = match role {
            "user" => ("user", input(parts, &images, ids, sources)?),
            "assistant" => ("assistant", assistant(model, scope, message, parts)?),
            "tool" => {
                let mut result = json!({
                    "type":"tool_result","tool_use_id":text(&message["tool_call_id"])?,
                    "content":input(parts, &images, ids, sources)?,
                });
                if let Some(error) = message["hydraError"].as_bool() {
                    result["is_error"] = json!(error);
                }
                ("user", vec![result])
            }
            _ => return Err(invalid("unsupported message role")),
        };
        if !blocks.is_empty() {
            if role == "assistant" {
                flush_updates(&mut messages, &mut updates)?;
            }
            if let Some(last) = messages.last_mut().filter(|last| last["role"] == role) {
                last["content"]
                    .as_array_mut()
                    .expect("wire message blocks")
                    .extend(blocks);
            } else {
                messages.push(json!({"role":role,"content":blocks}));
            }
        }
    }
    flush_updates(&mut messages, &mut updates)?;
    pair_tools(&mut messages)?;
    let max_tokens = model
        .max_tokens
        .ok_or_else(|| invalid("missing max_tokens"))?;
    let mut body =
        json!({"model":model.id,"max_tokens":max_tokens,"stream":true,"messages":messages});
    if !system.is_empty() {
        body["system"] = json!(system);
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools.iter().map(|tool| {
            let mut wire = json!({"name":tool["name"],"description":tool["description"],"input_schema":tool["parameters"]});
            if tool["deferLoading"] == true {
                wire["defer_loading"] = json!(true);
            }
            wire
        }).collect::<Vec<_>>());
    }
    if let Some(parameters) = model.reasoning_parameters().and_then(Value::as_object) {
        body.as_object_mut().unwrap().extend(parameters.clone());
    }
    Ok(body)
}

fn flush_updates(messages: &mut Vec<Value>, updates: &mut Vec<Value>) -> io::Result<()> {
    if updates.is_empty() {
        return Ok(());
    }
    if messages
        .last()
        .is_none_or(|message| message["role"] != "user")
    {
        return Err(unsupported(
            "system update without a preceding user or tool-result turn",
        ));
    }
    messages.append(updates);
    Ok(())
}

fn pair_tools(messages: &mut [Value]) -> io::Result<()> {
    let mut pending = HashSet::new();
    for message in messages {
        let assistant = message["role"] == "assistant";
        let user = message["role"] == "user";
        let parts = message["content"]
            .as_array_mut()
            .expect("wire message blocks");
        if assistant {
            if !pending.is_empty() {
                return Err(invalid("tool calls need immediate results"));
            }
            for part in parts.iter().filter(|part| part["type"] == "tool_use") {
                if !pending.insert(text(&part["id"])?.to_owned()) {
                    return Err(invalid("duplicate tool call id"));
                }
            }
        } else if user {
            for part in parts.iter().filter(|part| part["type"] == "tool_result") {
                if !pending.remove(text(&part["tool_use_id"])?) {
                    return Err(invalid("tool result has no matching call"));
                }
            }
            if !pending.is_empty() {
                return Err(invalid("tool calls need immediate results"));
            }
            parts.sort_by_key(|part| part["type"] != "tool_result");
        }
    }
    if !pending.is_empty() {
        return Err(invalid("history ends with unresolved tool calls"));
    }
    Ok(())
}

fn input(
    parts: &[Value],
    images: &HashMap<&str, &RequestImage>,
    ids: Option<&HashMap<String, String>>,
    sources: &HashMap<String, String>,
) -> io::Result<Vec<Value>> {
    let mut content = Vec::new();
    for part in parts {
        match part["type"].as_str() {
            Some("text") => {
                let value = text(&part["text"])?;
                if !value.is_empty() {
                    content.push(json!({"type":"text","text":value}));
                }
            }
            Some("image") => {
                let attachment = &part["attachment"];
                let id = text(&attachment["attachmentId"])?;
                let image = images
                    .get(id)
                    .ok_or_else(|| invalid("missing request image"))?;
                let preview = request_image::preview_text(
                    attachment,
                    image,
                    sources.get(id).map(String::as_str),
                );
                let source = if let Some(ids) = ids {
                    let file_id = ids
                        .get(id)
                        .ok_or_else(|| invalid("missing request file id"))?;
                    json!({"type":"file","file_id":file_id})
                } else {
                    json!({"type":"base64","media_type":image.media_type,"data":STANDARD.encode(&image.data)})
                };
                content.push(json!({"type":"text","text":preview}));
                content.push(json!({"type":"image","source":source}));
            }
            Some("reasoning" | "tool-call") => {}
            _ => return Err(invalid("unsupported user or tool content")),
        }
    }
    Ok(content)
}

fn assistant(
    model: &Model,
    scope: &str,
    message: &Value,
    parts: &[Value],
) -> io::Result<Vec<Value>> {
    let metadata = replay_blocks(model, scope, message, parts);
    let mut blocks = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let block = match part["type"].as_str() {
            Some("text") => {
                let value = text(&part["text"])?;
                if value.is_empty() {
                    continue;
                }
                json!({"type":"text","text":value})
            }
            Some("reasoning") => {
                let mut value = json!({"type":"thinking","thinking":text(&part["text"])?});
                if let Some(signature) =
                    metadata.and_then(|blocks| blocks[index]["signature"].as_str())
                {
                    value["signature"] = json!(signature);
                }
                value
            }
            Some("tool-call") => {
                let input = part["arguments"]
                    .as_str()
                    .and_then(|input| serde_json::from_str::<Value>(input).ok())
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                json!({"type":"tool_use","id":text(&part["id"])?,"name":text(&part["name"])?,"input":input})
            }
            _ => return Err(invalid("unsupported assistant content")),
        };
        blocks.push(block);
    }
    Ok(blocks)
}

fn replay_blocks<'a>(
    model: &Model,
    scope: &str,
    message: &'a Value,
    parts: &[Value],
) -> Option<&'a [Value]> {
    let source = &message["hydraSource"];
    let replay = &source["replayState"];
    let response = &replay["response"];
    if source["kind"] != "model"
        || source["provider"] != model.provider
        || source["model"] != model.id
        || response["kind"] != REPLAY
        || response["version"] != 1
        || response["model"] != model.id
        || response["scope"] != scope
    {
        return None;
    }
    let blocks = replay["blocks"].as_array()?;
    (blocks.len() == parts.len()
        && blocks.iter().zip(parts).all(|(block, part)| {
            block["type"] == part["type"]
                && block
                    .get("signature")
                    .is_none_or(|signature| block["type"] == "reasoning" && signature.is_string())
        }))
    .then_some(blocks.as_slice())
}

pub(super) fn replay(model: &Model, scope: &str, items: &[Value]) -> Value {
    let blocks: Vec<_> = items
        .iter()
        .map(|item| match item["type"].as_str() {
            Some("text") => json!({"type":"text"}),
            Some("tool_use") => json!({"type":"tool-call"}),
            Some("thinking") => {
                let mut value = json!({"type":"reasoning"});
                if let Some(signature) = item["signature"].as_str() {
                    value["signature"] = json!(signature);
                }
                value
            }
            _ => unreachable!("validated DeepSeek Messages block"),
        })
        .collect();
    json!({"response":{"kind":REPLAY,"version":1,"model":model.id,"scope":scope},"blocks":blocks})
}

fn text(value: &Value) -> io::Result<&str> {
    value
        .as_str()
        .ok_or_else(|| invalid("expected message text or identifier"))
}

fn invalid(message: &str) -> io::Error {
    model_failure::new("INVALID_REQUEST", format!("DeepSeek Messages: {message}"))
}

fn unsupported(message: &str) -> io::Error {
    model_failure::new(
        "UNSUPPORTED_CONTENT",
        format!("DeepSeek Messages cannot represent {message}"),
    )
}

#[cfg(test)]
mod serialization_tests {
    use super::*;

    fn model() -> Model {
        Model::route(
            &Client::new(),
            "https://example.test/anthropic/v1/messages"
                .parse()
                .unwrap(),
            "deepseek-official".into(),
            "model".into(),
            super::super::model::Auth::Anonymous,
            true,
            Some(64),
            super::super::model::Protocol::DeepSeekMessages,
        )
    }

    fn body(history: &[Value]) -> io::Result<Value> {
        request(
            &model(),
            "scope",
            history,
            &[],
            None,
            &[],
            None,
            &HashMap::new(),
        )
    }

    #[test]
    fn developer_updates_follow_grouped_tool_results_and_precede_assistant_replay() {
        let model = model();
        let native = replay(
            &model,
            "scope",
            &[
                json!({"type":"thinking","thinking":"reason","signature":"native-signature"}),
                json!({"type":"text","text":"answer"}),
            ],
        );
        let history = vec![
            json!({"role":"user","content":"first"}),
            json!({"role":"assistant","content":[
                {"type":"tool-call","id":"call-1","name":"one","arguments":"{}"},
                {"type":"tool-call","id":"call-2","name":"two","arguments":"{}"},
            ]}),
            json!({"role":"developer","content":[{"type":"text","text":"new system"}]}),
            json!({"role":"tool","tool_call_id":"call-2","content":"second result"}),
            json!({"role":"user","content":"interleaved user"}),
            json!({"role":"developer","content":[
                {"type":"tool-addition","toolName":"added"},
                {"type":"tool-removal","toolName":"removed"},
            ]}),
            json!({"role":"tool","tool_call_id":"call-1","content":"first result","hydraError":true}),
            json!({"role":"assistant","content":[
                {"type":"reasoning","text":"reason"},{"type":"text","text":"answer"},
            ],"hydraSource":{"kind":"model","provider":"deepseek-official","model":"model","replayState":native}}),
        ];
        let unchanged = history.clone();
        let body = request(
            &model,
            "scope",
            &history,
            &[],
            Some("leading"),
            &[],
            None,
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(history, unchanged);
        assert_eq!(body["system"], "leading");
        assert_eq!(
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|message| message["role"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["user", "assistant", "user", "system", "system", "assistant"]
        );
        assert_eq!(
            body["messages"][2]["content"],
            json!([
                {"type":"tool_result","tool_use_id":"call-2","content":[{"type":"text","text":"second result"}]},
                {"type":"tool_result","tool_use_id":"call-1","content":[{"type":"text","text":"first result"}],"is_error":true},
                {"type":"text","text":"interleaved user"},
            ])
        );
        assert_eq!(
            body["messages"][4]["content"],
            json!([
                {"type":"tool_addition","tool":{"type":"tool_reference","name":"added"}},
                {"type":"tool_removal","tool":{"type":"tool_reference","name":"removed"}},
            ])
        );
        assert_eq!(
            body["messages"][5]["content"][0]["signature"],
            "native-signature"
        );
    }

    #[test]
    fn capable_system_updates_follow_the_next_user_while_other_routes_keep_them_in_the_header() {
        let history = vec![
            json!({"role":"system","content":"leading"}),
            json!({"role":"user","content":"first"}),
            json!({"role":"assistant","content":"first answer"}),
            json!({"role":"system","content":[
                {"type":"text","text":" delta one"},{"type":"text","text":"delta two "},
            ]}),
            json!({"role":"developer","content":[{"type":"tool-addition","toolName":"new"}]}),
            json!({"role":"user","content":"second"}),
            json!({"role":"assistant","content":"second answer"}),
        ];
        let mut capable = model();
        capable.system_prompt_update = Some("in-history");
        let dynamic = request(
            &capable,
            "scope",
            &history,
            &[],
            Some("option system"),
            &[],
            None,
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(dynamic["system"], "option system\n\nleading");
        assert_eq!(
            dynamic["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|message| message["role"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["user", "assistant", "user", "system", "system", "assistant"]
        );
        assert_eq!(
            dynamic["messages"][3]["content"],
            json!([{"type":"text","text":"delta one\n\ndelta two"}])
        );
        assert_eq!(
            dynamic["messages"][4]["content"][0]["type"],
            "tool_addition"
        );
        let leading = body(&history).unwrap();
        assert_eq!(leading["system"], "leading\n\n delta one\n\ndelta two ");
        assert_eq!(
            leading["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|message| message["role"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["user", "assistant", "user", "system", "assistant"]
        );
    }

    #[test]
    fn trailing_updates_flush_after_user_without_merging_system_snapshots_or_empty_assistants() {
        let body = body(&[
            json!({"role":"system","content":[{"type":"text","text":"leading"}]}),
            json!({"role":"developer","content":[{"type":"text","text":"first update"}]}),
            json!({"role":"assistant","content":[{"type":"text","text":""}]}),
            json!({"role":"user","content":"input"}),
            json!({"role":"developer","content":[{"type":"text","text":"second update"}]}),
            json!({"role":"developer","content":[{"type":"text","text":""}]}),
        ])
        .unwrap();
        assert_eq!(body["system"], "leading");
        assert_eq!(
            body["messages"],
            json!([
                {"role":"user","content":[{"type":"text","text":"input"}]},
                {"role":"system","content":[{"type":"text","text":"first update"}]},
                {"role":"system","content":[{"type":"text","text":"second update"}]},
            ])
        );
    }

    #[test]
    fn malformed_update_placement_and_wrong_role_fail_closed() {
        for history in [
            vec![json!({"role":"developer","content":[{"type":"text","text":"update"}]})],
            vec![
                json!({"role":"developer","content":[{"type":"text","text":"update"}]}),
                json!({"role":"assistant","content":"answer"}),
            ],
            vec![json!({"role":"user","content":[{"type":"tool-addition","toolName":"wrong"}]})],
            vec![json!({"role":"developer","content":[{"type":"reasoning","text":"wrong"}]})],
        ] {
            assert_eq!(
                model_failure::facts(&body(&history).unwrap_err())["code"],
                "UNSUPPORTED_CONTENT"
            );
        }
    }

    #[test]
    fn tool_change_beta_composes_with_files_and_ignores_text_only_updates() {
        let updates = body(&[
            json!({"role":"user","content":"input"}),
            json!({"role":"developer","content":[{"type":"tool-removal","toolName":"old"}]}),
        ])
        .unwrap();
        assert_eq!(
            request_betas(&updates, false).as_deref(),
            Some(TOOL_CHANGES_BETA)
        );
        assert_eq!(
            request_betas(&updates, true).unwrap(),
            format!("{},{}", deepseek_files::BETA, TOOL_CHANGES_BETA)
        );
        let text_only = body(&[
            json!({"role":"user","content":"input"}),
            json!({"role":"developer","content":[{"type":"text","text":"update"}]}),
        ])
        .unwrap();
        assert!(request_betas(&text_only, false).is_none());
        assert_eq!(
            request_betas(&text_only, true).as_deref(),
            Some(deepseek_files::BETA)
        );
    }
}
