//! Expose the common chat driver over the Hydra SDK's newline-delimited stdio protocol.

use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::{
    sync::{broadcast, mpsc, oneshot, OwnedSemaphorePermit, Semaphore},
    task::JoinSet,
};
use uuid::Uuid;

use super::{
    attachments::{prompt_body_limit, Mime},
    chat::{Chat, Surface},
    profile::Selection,
    session_log::MAX_SAFE_INTEGER,
    stdio::{self, response, send, Transport},
    workspace,
};

#[path = "rust_host_sdk_query.rs"]
mod query_activity;

use query_activity::QueryActivity;

const QUESTION_RPC_PREFIX: &str = "sdk-question:";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Initialize {
    cwd: PathBuf,
    provider: Option<String>,
    model: Option<String>,
    max_tokens: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prompt {
    session_id: String,
    content_blocks: Vec<Value>,
    time_zone: Option<String>,
}

struct Setup {
    cwd: String,
    selection: Option<Selection>,
    output_cap: Option<u64>,
}

#[derive(Default)]
struct Peer {
    setup: Option<Setup>,
    sessions: HashSet<String>,
    commands: JoinSet<io::Result<()>>,
}

#[derive(Default)]
struct Delivered {
    markers: Mutex<HashMap<String, oneshot::Sender<()>>>,
}

impl Delivered {
    async fn flush(&self, chat: &Chat) -> io::Result<()> {
        let token = Uuid::new_v4().to_string();
        let (sender, received) = oneshot::channel();
        self.markers.lock().unwrap().insert(token.clone(), sender);
        if !chat.sdk_stream_marker(&token) {
            self.markers.lock().unwrap().remove(&token);
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "SDK event stream closed",
            ));
        }
        received.await.map_err(io::Error::other)
    }
}

pub(super) fn run() -> io::Result<()> {
    stdio::start(Surface::Sdk, serve)
}

async fn serve(chat: Arc<Chat>) -> io::Result<()> {
    let Transport {
        mut input,
        output,
        mut writer,
    } = Transport::open(prompt_body_limit(chat.attachment_config()).saturating_add(64 * 1024))?;
    let (_, events) = chat.subscribe(false);
    let delivered = Arc::new(Delivered::default());
    let mut observer = tokio::spawn(forward(events, output.clone(), Arc::clone(&delivered)));
    let command_input = Arc::new(Semaphore::new(1));
    let signal = tokio::signal::ctrl_c();
    tokio::pin!(signal);
    let mut peer = Peer::default();
    let mut writer_finished = false;
    let outcome = loop {
        let frame = tokio::select! {
            biased;
            result = &mut observer => break result.map_err(io::Error::other).and_then(|result| result),
            result = &mut writer => {
                writer_finished = true;
                break result.map_err(io::Error::other).and_then(|result| result);
            },
            result = &mut signal => break result,
            joined = peer.commands.join_next(), if !peer.commands.is_empty() => {
                if let Err(error) = joined.expect("SDK command task").map_err(io::Error::other).and_then(|result| result) {
                    break Err(error);
                }
                continue;
            }
            frame = input.recv() => frame,
        };
        match frame {
            Some(Ok(frame)) => match peer
                .dispatch(&chat, frame, &output, &delivered, &command_input)
                .await
            {
                Ok(None) => {}
                Ok(Some(shutdown_id)) => {
                    let shutdown = async {
                        if chat.cancel_sdk_user_questions() {
                            delivered.flush(&chat).await?;
                        }
                        send(
                            &output,
                            json!({"jsonrpc":"2.0","id":shutdown_id,"result":{}}),
                        )
                        .await
                    };
                    break tokio::select! {
                        result = &mut observer => result.map_err(io::Error::other).and_then(|result| result),
                        result = &mut writer => {
                            writer_finished = true;
                            result.map_err(io::Error::other).and_then(|result| result)
                        },
                        result = shutdown => result,
                    };
                }
                Err(error) => break Err(error),
            },
            Some(Err(error)) => break Err(error),
            None => break Ok(()),
        }
    };
    observer.abort();
    peer.commands.shutdown().await;
    drop(input);
    drop(output);
    chat.gracefully_shutdown().await;
    if !writer_finished {
        let flushed = writer.await?;
        outcome?;
        return flushed;
    }
    outcome
}

async fn forward(
    mut events: broadcast::Receiver<Value>,
    output: mpsc::Sender<Value>,
    delivered: Arc<Delivered>,
) -> io::Result<()> {
    loop {
        let mut event = events.recv().await.map_err(io::Error::other)?;
        let method = match event["type"].as_str() {
            Some("session/event") => "session.event",
            Some("session/status") => "session.status",
            Some("question/requested") => {
                let request_id = event["rpcId"]
                    .as_str()
                    .expect("SDK question request identifier");
                send(
                    &output,
                    json!({"jsonrpc":"2.0","id":format!("{QUESTION_RPC_PREFIX}{request_id}"),
                        "method":"user-question/ask","params":{"requestId":request_id,
                        "sessionId":event["sessionId"],"questions":event["questions"]}}),
                )
                .await?;
                continue;
            }
            Some("question/resolved") if event["sdkCancelled"] == true => {
                send(
                    &output,
                    json!({"jsonrpc":"2.0","method":"user-question.cancelled",
                        "params":{"requestId":event["questionRpcId"],"sessionId":event["sessionId"]}}),
                )
                .await?;
                continue;
            }
            Some("sdk/stream-marker") => {
                let token = event["token"].as_str().expect("SDK stream marker token");
                if let Some(sender) = delivered.markers.lock().unwrap().remove(token) {
                    let _ = sender.send(());
                }
                continue;
            }
            _ => continue,
        };
        event
            .as_object_mut()
            .expect("chat notification")
            .remove("type");
        send(
            &output,
            json!({"jsonrpc":"2.0","method":method,"params":event}),
        )
        .await?;
    }
}

impl Peer {
    async fn dispatch(
        &mut self,
        chat: &Arc<Chat>,
        mut frame: Value,
        output: &mpsc::Sender<Value>,
        delivered: &Arc<Delivered>,
        command_input: &Arc<Semaphore>,
    ) -> io::Result<Option<Value>> {
        let id = &frame["id"];
        if !id.is_string() && !id.is_number() {
            return Ok(None);
        }
        if let Some(request_id) = id
            .as_str()
            .and_then(|id| id.strip_prefix(QUESTION_RPC_PREFIX))
        {
            if frame.get("method").is_none() && frame["jsonrpc"] == "2.0" {
                chat.respond_sdk_question(request_id, &frame);
                return Ok(None);
            }
        }
        let id = id.clone();
        let params = frame["params"].take();
        let method = frame["method"].as_str().unwrap_or("");
        let result = match method {
            "initialize" => self
                .initialize(chat, params)
                .await
                .map_err(|error| error.to_string()),
            "session/prompt" => Box::pin(self.prompt(chat, params)).await,
            "session/query" => {
                match Box::pin(self.query(chat, params, &id, output, delivered, command_input))
                    .await
                {
                    Ok(Some(result)) => Ok(result),
                    Ok(None) => return Ok(None),
                    Err(error) => Err(error),
                }
            }
            "shutdown" => return Ok(Some(id)),
            "" => return Ok(None),
            unknown => Err(format!(
                "unknown Hydra harness SDK runtime method: {unknown}"
            )),
        };
        let frame = response(id, result.map_err(|message| (-32603, message)));
        send(output, frame).await?;
        Ok(None)
    }

    async fn initialize(&mut self, chat: &Chat, params: Value) -> io::Result<Value> {
        if params.get("maxTokens").is_some_and(|value| {
            !value
                .as_u64()
                .is_some_and(|limit| (1..=MAX_SAFE_INTEGER).contains(&limit))
        }) {
            return Err(io::Error::other(
                "initialize maxTokens must be a positive safe integer",
            ));
        }
        let query_requested = params
            .pointer("/capabilities/sessionQuery")
            .and_then(Value::as_bool)
            == Some(true);
        let questions_requested =
            params.pointer("/capabilities/userQuestions") == Some(&Value::Bool(true));
        let request: Initialize = serde_json::from_value(params)?;
        let selection = match (request.provider, request.model) {
            (None, None) => None,
            (Some(provider), Some(model)) => Some(Selection::new(&provider, &model)),
            _ => {
                return Err(io::Error::other(
                    "initialize provider and model must be supplied together",
                ))
            }
        };
        let cwd = workspace::canonical_directory(&request.cwd)?;
        chat.automation_selection(selection.as_ref()).await?;
        self.setup = Some(Setup {
            cwd,
            selection,
            output_cap: request.max_tokens,
        });
        let mut result =
            json!({"serverInfo":{"name":"hydra-harness-sdk-runtime","version":"0.0.1"}});
        if query_requested {
            result["capabilities"]["sessionQuery"] = true.into();
        }
        if questions_requested {
            result["capabilities"]["userQuestions"] = true.into();
        }
        chat.set_sdk_user_questions(questions_requested);
        Ok(result)
    }

    async fn prompt(&mut self, chat: &Arc<Chat>, params: Value) -> Result<Value, String> {
        let (id, content, time_zone) = self.input(chat, params, false).await?;
        let mut result = chat
            .automation_prompt_with_zone(&id, content, None, time_zone)
            .await;
        take_result(&mut result)
    }

    async fn input(
        &mut self,
        chat: &Arc<Chat>,
        params: Value,
        query: bool,
    ) -> Result<(String, Value, Option<String>), String> {
        let setup = self
            .setup
            .as_ref()
            .ok_or("initialize is required before SDK input")?;
        if params.get("timeZone").is_some_and(|zone| !zone.is_string()) {
            return Err("session/prompt timeZone must be a string".into());
        }
        let prompt: Prompt = serde_json::from_value(params).map_err(|error| error.to_string())?;
        let time_zone = match prompt.time_zone.as_deref() {
            Some(zone) => Some(
                crate::time_context::canonical_browser_zone(zone)
                    .map_err(|error| format!("invalid session/prompt timeZone: {error}"))?,
            ),
            None => crate::time_context::process_time_zone().ok(),
        };
        let content = prompt_content(prompt.content_blocks)?;
        if query {
            validate_query_content(content.as_array().expect("SDK prompt array"))?;
        }
        let id = &prompt.session_id;
        if !self.sessions.contains(id) {
            let mut created = chat
                .attach_automation_session(
                    id,
                    &setup.cwd,
                    setup.selection.as_ref(),
                    setup.output_cap,
                )
                .await;
            take_result(&mut created)?;
            self.sessions.insert(id.clone());
        }
        Ok((prompt.session_id, content, time_zone))
    }

    async fn query(
        &mut self,
        chat: &Arc<Chat>,
        params: Value,
        id: &Value,
        output: &mpsc::Sender<Value>,
        delivered: &Arc<Delivered>,
        command_input: &Arc<Semaphore>,
    ) -> Result<Option<Value>, String> {
        let (session, content, time_zone) = self.input(chat, params, true).await?;
        let blocks = content.as_array().expect("SDK prompt array");
        if let Some((name, line)) = blocks
            .iter()
            .find_map(|block| block["text"].as_str())
            .and_then(query_line)
        {
            if chat
                .sdk_command_enabled(&session, name)
                .await
                .map_err(|error| error_message(&error))?
            {
                if blocks
                    .iter()
                    .filter(|block| block["type"] == "text")
                    .count()
                    != 1
                {
                    return Err("Native SDK commands require one text block and optional encoded image blocks".into());
                }
                let Value::Array(blocks) = content else {
                    unreachable!("SDK prompt array")
                };
                let images = blocks
                    .into_iter()
                    .filter(|block| block["type"] == "image")
                    .collect::<Vec<_>>();
                let permit = Arc::clone(command_input)
                    .acquire_owned()
                    .await
                    .map_err(|error| error.to_string())?;
                let params = json!({"agentId":session,"line":line,"images":images});
                self.commands.spawn(run_command(
                    Arc::clone(chat),
                    session,
                    params,
                    permit,
                    id.clone(),
                    output.clone(),
                    Arc::clone(delivered),
                ));
                return Ok(None);
            }
        }
        let mut result = chat
            .automation_prompt_with_zone(&session, content, None, time_zone)
            .await;
        let receipt = take_result(&mut result)?;
        Ok(Some(
            json!({"kind":"prompt","messageId":receipt["messageId"]}),
        ))
    }
}

fn validate_query_content(blocks: &[Value]) -> Result<(), String> {
    let mut non_blank = false;
    for block in blocks {
        if block["type"] == "text" {
            let text = block["text"]
                .as_str()
                .ok_or("SDK text blocks require string text")?;
            if block.as_object().is_none_or(|object| object.len() != 2) {
                return Err("SDK text blocks require only type and string text".into());
            }
            non_blank |= !text.trim().is_empty();
        } else {
            let image = block.as_object().expect("typed SDK image block");
            if !block["data"].is_string()
                || block["mediaType"].as_str().and_then(Mime::parse).is_none()
                || image.get("name").is_some_and(|name| !name.is_string())
                || image
                    .keys()
                    .any(|key| !matches!(key.as_str(), "type" | "data" | "mediaType" | "name"))
            {
                return Err("SDK encoded images require string data, a supported mimeType and an optional string name".into());
            }
            non_blank = true;
        }
    }
    if !non_blank {
        return Err("session/query requires non-blank text or non-text content".into());
    }
    Ok(())
}

fn query_line(text: &str) -> Option<(&'static str, String)> {
    let trimmed = text.trim().strip_prefix('/')?;
    let separator = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let (name, raw) = trimmed.split_at(separator);
    let canonical = match name {
        "compact" | "压缩" if raw.is_empty() => "compact",
        "permission" | "权限" if !raw.is_empty() => "permission",
        "plan" | "计划" => "plan",
        "goal" | "目标" => "goal",
        _ => return None,
    };
    let raw = match raw.chars().next() {
        Some(first) if !matches!(first, ' ' | '\t' | '\r' | '\n') => {
            format!(" {}", &raw[first.len_utf8()..])
        }
        _ => raw.to_owned(),
    };
    Some((canonical, format!("/{canonical}{raw}")))
}

#[derive(Default)]
struct CommandEvents {
    events: Vec<Value>,
    seen: Option<u64>,
}

impl CommandEvents {
    fn observe(&mut self, session: &str, mut frame: Value) {
        if frame["type"] != "session/event" || frame["sessionId"] != session {
            return;
        }
        let event = frame["event"].take();
        self.seen = event["seq"].as_u64();
        if query_activity::retains(&event) {
            self.events.push(event);
        }
    }

    fn has_done(&self, command: &str) -> bool {
        self.events
            .iter()
            .any(|event| event["type"] == "command/done" && event["data"]["commandId"] == command)
    }
}

async fn run_command(
    chat: Arc<Chat>,
    session: String,
    params: Value,
    permit: OwnedSemaphorePermit,
    request: Value,
    output: mpsc::Sender<Value>,
    delivered: Arc<Delivered>,
) -> io::Result<()> {
    let (_, mut events) = chat.subscribe(false);
    let mut captured = CommandEvents::default();
    let execution = chat.execute_command(params, permit);
    tokio::pin!(execution);
    let mut result = loop {
        tokio::select! {
            result = &mut execution => break result,
            event = events.recv() => captured.observe(&session, event.map_err(io::Error::other)?),
        }
    };
    let mut execution = match take_result(&mut result) {
        Ok(execution) => execution,
        Err(error) => {
            delivered.flush(&chat).await?;
            return send(&output, response(request, Err((-32603, error)))).await;
        }
    };
    let Some(command) = execution["commandId"].as_str() else {
        return send(
            &output,
            response(
                request,
                Err((-32603, "The selected SDK command is unavailable".into())),
            ),
        )
        .await;
    };
    while !captured.has_done(command) {
        captured.observe(&session, events.recv().await.map_err(io::Error::other)?);
    }
    let activity = QueryActivity::from_command(&execution, &captured.events)?;
    if let Some(result) = execution["result"].as_object_mut() {
        if result.get("text").is_some_and(Value::is_null) {
            result.remove("text");
        }
    }
    let acknowledgement = response(request, Ok(json!({"kind":"command","execution":execution})));
    let done = activity.done_seq();
    delivered.flush(&chat).await?;
    if !activity.needs_idle() {
        send_completion(&output, activity, &session, &captured.events, done).await?;
        return send(&output, acknowledgement).await;
    }
    send(&output, acknowledgement).await?;
    let settled = chat.wait_for_automation_idle(&session);
    tokio::pin!(settled);
    let through = loop {
        tokio::select! {
            result = &mut settled => break result?.saturating_sub(1).max(done),
            event = events.recv() => captured.observe(&session, event.map_err(io::Error::other)?),
        }
    };
    while captured.seen.is_none_or(|seq| seq < through) {
        captured.observe(&session, events.recv().await.map_err(io::Error::other)?);
    }
    delivered.flush(&chat).await?;
    send_completion(&output, activity, &session, &captured.events, through).await
}

async fn send_completion(
    output: &mpsc::Sender<Value>,
    activity: QueryActivity,
    session: &str,
    events: &[Value],
    through: u64,
) -> io::Result<()> {
    let mut notification = activity.completion(session, events, through);
    notification["jsonrpc"] = json!("2.0");
    send(output, notification).await
}

fn prompt_content(mut blocks: Vec<Value>) -> Result<Value, String> {
    for block in &mut blocks {
        match block["type"].as_str() {
            Some("text") => {}
            Some("image") => {
                let image = block.as_object_mut().expect("typed SDK image block");
                if image.contains_key("attachment") || image.contains_key("mediaType") {
                    return Err("SDK images require inline data and mimeType".into());
                }
                let mime_type = image
                    .remove("mimeType")
                    .ok_or("SDK images require inline data and mimeType")?;
                image.insert("mediaType".into(), mime_type);
            }
            _ => return Err("SDK prompt accepts text and inline raster image blocks".into()),
        }
    }
    Ok(Value::Array(blocks))
}

fn take_result(result: &mut Value) -> Result<Value, String> {
    if result["ok"] == true {
        Ok(result["value"].take())
    } else {
        Err(error_message(result))
    }
}

fn error_message(result: &Value) -> String {
    result["error"]["message"]
        .as_str()
        .unwrap_or("chat request failed")
        .to_owned()
}
