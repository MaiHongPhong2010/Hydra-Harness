//! Route detached CEF PageAgent planning through the owning session's pinned native model.

use super::*;

const MAX_REQUEST_BYTES: usize = 512 * 1024;
const MAX_PAGE_REPLY_BYTES: usize = 64 * 1024;

struct Input {
    call: u64,
    tab: u64,
    owner: String,
    system: String,
    messages: Vec<Value>,
    tools: Vec<Value>,
}

/// Capture the selected provider, model and effort before admitting a detached PageAgent run.
pub(super) async fn selection(chat: &Chat, session: &str) -> Result<Selection, String> {
    let catalog = chat.catalog().await.map_err(|error| error.to_string())?;
    let selected = chat
        .selected(session)
        .unwrap_or_else(|| catalog.default.clone());
    catalog
        .resolve(&selected)
        .map_err(|error| error.to_string())?
        .require_ready()
        .map_err(|error| error.to_string())?;
    Ok(selected)
}

/// Return callback arguments after recording the complete model input and its observed usage.
/// The caller authenticates the connection and PageAgent owner and cancels this future on revocation.
pub(super) async fn respond(
    chat: &Chat,
    session: &str,
    writer: &Arc<Mutex<Writer>>,
    selected: &Selection,
    event: &Value,
    cancel: &watch::Receiver<bool>,
) -> Result<Value, String> {
    let input = parse(event, selected)?;
    let result = run(chat, session, writer, selected, &input, cancel).await;
    Ok(match result {
        Ok(result) => {
            json!({"callId":input.call,"pageAgentOwner":input.owner,"ok":true,"result":result})
        }
        Err(error) => {
            json!({"callId":input.call,"pageAgentOwner":input.owner,"ok":false,"error":error})
        }
    })
}

fn parse(event: &Value, selected: &Selection) -> Result<Input, String> {
    let invalid = || "PageAgent sent an invalid model request".to_owned();
    if event["event"] != "page-agent:llm"
        || serde_json::to_vec(event).map_err(|_| invalid())?.len() > MAX_REQUEST_BYTES
    {
        return Err(invalid());
    }
    let call = event["id"]
        .as_u64()
        .filter(|id| *id > 0 && *id <= 9_007_199_254_740_991)
        .ok_or_else(invalid)?;
    let tab = event["tabId"]
        .as_u64()
        .filter(|id| *id > 0 && *id <= i32::MAX as u64)
        .ok_or_else(invalid)?;
    let owner = event["pageAgentOwner"]
        .as_str()
        .filter(|owner| !owner.is_empty() && owner.len() <= 160)
        .ok_or_else(invalid)?
        .to_owned();
    if event["modelSelection"] != serde_json::to_value(selected).map_err(|_| invalid())? {
        return Err("PageAgent attempted to change its owning model route".into());
    }
    let request = event["request"].as_object().ok_or_else(invalid)?;
    let raw = request
        .get("messages")
        .and_then(Value::as_array)
        .filter(|rows| (2..=16).contains(&rows.len()))
        .ok_or_else(invalid)?;
    let mut system = Vec::new();
    let mut messages = Vec::new();
    for row in raw {
        let content = row["content"]
            .as_str()
            .filter(|text| !text.is_empty())
            .ok_or_else(invalid)?;
        match row["role"].as_str() {
            Some("system") if messages.is_empty() => system.push(content.to_owned()),
            Some("user" | "assistant") => {
                messages.push(json!({"role":row["role"],"content":content}))
            }
            _ => return Err(invalid()),
        }
    }
    if system.is_empty() || messages.is_empty() || messages.last().unwrap()["role"] != "user" {
        return Err(invalid());
    }
    let [tool] = request
        .get("tools")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?
        .as_slice()
    else {
        return Err(invalid());
    };
    let function = &tool["function"];
    if tool["type"] != "function"
        || function["name"] != "AgentOutput"
        || function["description"].as_str().is_none()
        || !function["parameters"].is_object()
    {
        return Err(invalid());
    }
    Ok(Input {
        call,
        tab,
        owner,
        system: system.join("\n\n"),
        messages,
        tools: vec![function.clone()],
    })
}

async fn permitted(chat: &Chat, cancel: &watch::Receiver<bool>) -> Result<(), String> {
    if *cancel.borrow() {
        return Err("PageAgent model call canceled".into());
    }
    if !chat.native_plugins.enabled(NativePlugin::Browser)
        || matches!(
            chat.browser_permission().await,
            Ok(browser::Permission::Block) | Err(_)
        )
    {
        return Err("Browsing is blocked by Browser permissions.".into());
    }
    Ok(())
}

async fn run(
    chat: &Chat,
    session: &str,
    writer: &Arc<Mutex<Writer>>,
    selected: &Selection,
    input: &Input,
    cancel: &watch::Receiver<bool>,
) -> Result<Value, String> {
    permitted(chat, cancel).await?;
    let catalog = chat.catalog().await.map_err(|error| error.to_string())?;
    let model = catalog
        .resolve(selected)
        .map_err(|error| error.to_string())?;
    model.require_ready().map_err(|error| error.to_string())?;
    let mut data = json!({"tabId":input.tab,"callId":input.call,"pageAgentOwner":input.owner,
        "provider":selected.provider,"model":selected.model,"system":input.system,
        "messages":input.messages,"tools":input.tools});
    if let Some(effort) = &selected.reasoning_effort {
        data["reasoningEffort"] = effort.clone().into();
    }
    chat.commit(
        session,
        writer,
        vec![row("browser/page-agent-request", data)],
    )
    .await
    .map_err(|error| error.to_string())?;
    let mut record = chat
        .start_model_call(
            session,
            writer,
            &model,
            super::super::call_log::Purpose::BrowserPageAgent,
            input.messages.len(),
            &input.tools,
            Some(&input.system),
        )
        .await
        .map_err(|error| error.to_string())?;
    let (send, mut receive) = tokio::sync::mpsc::channel(8);
    let mut blocks = Vec::new();
    let mut bytes = 0;
    let mut ids = HashSet::new();
    let mut usage = None;
    let collect = async {
        while let Some(update) = receive.recv().await {
            let rows = append_delta(&mut blocks, update, 0, 0, &mut bytes, &mut ids, &mut usage)?;
            if bytes > MAX_PAGE_REPLY_BYTES {
                return Err(io::Error::other(
                    "PageAgent model reply exceeds its size limit",
                ));
            }
            chat.record_model_rows(session, writer, &mut record, rows, false)
                .await?;
        }
        Ok::<(), io::Error>(())
    };
    // Every planning step supplies its complete worker-generated input. Provider-private replay
    // belongs to that request and is never injected into the parent's conversation.
    let request_session = chat.model_request_session(session, Some("browser-page-agent"));
    let mut canceled = cancel.clone();
    let stream = async {
        Ok::<_, io::Error>(tokio::select! { biased;
            _ = canceled.wait_for(|value| *value) => None,
            response = model.stream(&chat.profile, &request_session, &input.messages, &input.tools, Some(&input.system), send) => Some(response),
        })
    };
    let finished = match tokio::try_join!(stream, collect) {
        Ok((response, ())) => response.transpose(),
        Err(error) => {
            chat.end_model_call(
                session,
                writer,
                record,
                super::super::call_log::End::Exception,
                usage.as_ref(),
            )
            .await
            .map_err(|error| error.to_string())?;
            return Err(error.to_string());
        }
    };
    let end = match &finished {
        Ok(Some(completion)) => super::super::call_log::End::Finished(completion.reason),
        Ok(None) => super::super::call_log::End::Cancelled,
        Err(error) => super::super::call_log::End::provider_error(error),
    };
    chat.end_model_call(session, writer, record, end, usage.as_ref())
        .await
        .map_err(|error| error.to_string())?;
    let completion = finished
        .map_err(|error| error.to_string())?
        .ok_or("PageAgent model call canceled")?;
    if !matches!(completion.reason, "stop" | "tool-calls") {
        return Err("PageAgent model output did not complete".into());
    }
    permitted(chat, cancel).await?;
    response(&blocks, usage.as_ref())
}

fn response(blocks: &[Block], usage: Option<&super::super::usage::Usage>) -> Result<Value, String> {
    let text = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Text(Part::Text, value, _) => Some(value.as_str()),
            _ => None,
        })
        .collect::<String>();
    let calls = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Tool {
                id,
                name,
                arguments,
                ..
            } => Some(json!({"id":id,"type":"function",
            "function":{"name":name,"arguments":arguments}})),
            _ => None,
        })
        .collect::<Vec<_>>();
    if calls.len() > 1
        || calls
            .iter()
            .any(|call| call["function"]["name"] != "AgentOutput")
        || calls.is_empty() && text.trim().is_empty()
    {
        return Err("PageAgent requires one AgentOutput action".into());
    }
    let mut message = json!({"role":"assistant","content":if text.is_empty() { Value::Null } else { text.into() }});
    if !calls.is_empty() {
        message["tool_calls"] = json!(calls);
    }
    let input = usage.map_or(0, |usage| usage.input_tokens);
    let output = usage.map_or(0, |usage| usage.output_tokens);
    Ok(
        json!({"choices":[{"message":message,"finish_reason":if calls.is_empty(){"stop"}else{"tool_calls"}}],
        "usage":{"prompt_tokens":input,"completion_tokens":output,"total_tokens":input.saturating_add(output)}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event() -> Value {
        json!({"event":"page-agent:llm","id":8,"tabId":2,"pageAgentOwner":"session-owner",
            "modelSelection":{"provider":"fixture","model":"same-model"},"request":{
                "messages":[{"role":"system","content":"Use AgentOutput"},{"role":"user","content":"Click the observed control"}],
                "tools":[{"type":"function","function":{"name":"AgentOutput","description":"One page action","parameters":{"type":"object"}}}]}})
    }

    #[test]
    fn callback_normalization_retains_model_input_and_refuses_other_routes() {
        let selected = Selection::new("fixture", "same-model");
        let original = event();
        let input = parse(&original, &selected).ok().unwrap();
        assert_eq!(input.system, "Use AgentOutput");
        assert_eq!(
            input.messages,
            json!([{"role":"user","content":"Click the observed control"}])
                .as_array()
                .unwrap()
                .clone()
        );
        assert_eq!(input.tools[0]["name"], "AgentOutput");
        assert_eq!(input.call, 8);
        assert_eq!(input.tab, 2);
        assert!(parse(&original, &Selection::new("other-provider", "same-model")).is_err());
        for field in ["id", "tabId", "pageAgentOwner", "request"] {
            let mut invalid = original.clone();
            invalid.as_object_mut().unwrap().remove(field);
            assert!(parse(&invalid, &selected).is_err(), "{field}");
        }
        let mut invalid = original;
        invalid["request"]["tools"][0]["function"]["name"] = "browser_evaluate".into();
        assert!(parse(&invalid, &selected).is_err());
    }

    #[test]
    fn model_output_projects_only_visible_text_and_the_single_page_action() {
        let blocks = vec![
            Block::Text(Part::Reasoning, "private reasoning".into(), None),
            Block::Tool {
                slot: 0,
                closed: true,
                id: "action-1".into(),
                provider_id: "action-1".into(),
                name: "AgentOutput".into(),
                arguments: r#"{"action":{"done":{"text":"Verified"}}}"#.into(),
            },
        ];
        let value = response(
            &blocks,
            Some(&super::super::super::usage::Usage {
                input_tokens: 20,
                output_tokens: 7,
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!(value["choices"][0]["message"]["content"], Value::Null);
        assert_eq!(
            value["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "AgentOutput"
        );
        assert_eq!(value["usage"]["total_tokens"], 27);
        assert!(!value.to_string().contains("private reasoning"));
        assert!(response(&[], None).is_err());
        let tools = (0..2)
            .map(|slot| Block::Tool {
                slot,
                closed: true,
                id: format!("action-{slot}"),
                provider_id: format!("action-{slot}"),
                name: "AgentOutput".into(),
                arguments: "{}".into(),
            })
            .collect::<Vec<_>>();
        assert!(response(&tools, None).is_err());
    }
}
