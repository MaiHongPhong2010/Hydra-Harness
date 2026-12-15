//! Agent Client Protocol v1 for automation sessions owned by a stdio connection.

use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::Arc,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
};
use uuid::Uuid;

use super::{
    attachments::{prompt_body_limit, MAX_TEXT_BODY},
    chat::{Chat, Surface},
    stdio::{self, response, send, Transport},
    workspace,
};

type WireResult = Result<Value, (i32, String)>;

#[derive(Default)]
struct Peer {
    initialized: bool,
    images: bool,
    sessions: HashSet<String>,
    pending: HashMap<String, Pending>,
    admissions: JoinSet<(String, Value)>,
    settlements: JoinSet<(String, io::Result<u64>)>,
}

struct Pending {
    request_id: Value,
    cancel: watch::Sender<bool>,
    admission: Option<Value>,
    settled_through: Option<u64>,
    observed_through: u64,
    reason: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewSession {
    cwd: PathBuf,
    #[serde(default)]
    additional_directories: Vec<PathBuf>,
    #[serde(default)]
    mcp_servers: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prompt {
    session_id: String,
    prompt: Vec<Block>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text {
        text: String,
    },
    Image {
        #[serde(rename = "mimeType")]
        mime_type: String,
        data: String,
    },
    ResourceLink {
        name: String,
        uri: String,
    },
}

pub(super) fn run() -> io::Result<()> {
    stdio::start(Surface::Acp, serve)
}

async fn serve(chat: Arc<Chat>) -> io::Result<()> {
    let Transport {
        mut input,
        output,
        mut writer,
    } = Transport::open(
        prompt_body_limit(chat.attachment_config()).saturating_add(5 * MAX_TEXT_BODY + 64 * 1024),
    )?;
    let (_, mut events) = chat.subscribe(false);
    let mut peer = Peer::default();
    let signal = tokio::signal::ctrl_c();
    tokio::pin!(signal);
    let mut writer_finished = false;
    let result = loop {
        let update = tokio::select! {
            result = &mut writer => {
                writer_finished = true;
                break result.map_err(io::Error::other).and_then(|result| result);
            }
            result = &mut signal => break result,
            frame = input.recv() => match frame {
                Some(Ok(frame)) => peer.dispatch(&chat, frame, &output).await,
                Some(Err(error)) => break Err(error),
                None => break Ok(()),
            },
            event = events.recv() => match event {
                Ok(event) => peer.event(event, &output).await,
                Err(error) => break Err(io::Error::other(error)),
            },
            joined = peer.admissions.join_next(), if !peer.admissions.is_empty() => {
                match joined.expect("admission task available") {
                    Ok((session, result)) => peer.admitted(&chat, &session, result, &output).await,
                    Err(error) => break Err(io::Error::other(error)),
                }
            }
            joined = peer.settlements.join_next(), if !peer.settlements.is_empty() => {
                match joined.expect("settlement task available") {
                    Ok((session, Ok(fence))) => {
                        peer.pending.get_mut(&session).expect("settlement owns a prompt slot")
                            .settled_through = Some(fence);
                        peer.settle(&session, &output).await
                    }
                    Ok((_, Err(error))) => break Err(error),
                    Err(error) => break Err(io::Error::other(error)),
                }
            }
        };
        if let Err(error) = update {
            break Err(error);
        }
    };
    drop(input);
    drop(output);
    for pending in peer.pending.into_values() {
        pending.cancel.send_replace(true);
    }
    while peer.admissions.join_next().await.is_some() {}
    chat.gracefully_shutdown().await;
    while peer.settlements.join_next().await.is_some() {}
    if !writer_finished {
        let flushed = writer.await?;
        result?;
        return flushed;
    }
    result
}

impl Peer {
    async fn dispatch(
        &mut self,
        chat: &Arc<Chat>,
        mut frame: Value,
        output: &mpsc::Sender<Value>,
    ) -> io::Result<()> {
        let id = frame["id"].clone();
        if frame["jsonrpc"] != "2.0" {
            return Ok(());
        }
        let params = frame["params"].take();
        let Some(method) = frame["method"].as_str() else {
            if let Some(id) = id.as_str() {
                chat.respond_acp(id, &frame["result"]);
            }
            return Ok(());
        };
        if method == "session/cancel" {
            if let Some(pending) = params["sessionId"]
                .as_str()
                .and_then(|id| self.pending.get(id))
            {
                pending.cancel.send_replace(true);
                let _ = chat.cancel(&json!({"sessionId":params["sessionId"]}));
            }
            return Ok(());
        }
        if !id.is_string() && !id.is_number() {
            return Ok(());
        }
        let result = match method {
            "initialize" => self.initialize(chat, params).await,
            "authenticate" => Ok(json!({})),
            "session/new" => self.new_session(chat, params).await,
            "session/prompt" => match self.start_prompt(chat, id.clone(), params) {
                Ok(()) => return Ok(()),
                Err(error) => Err(error),
            },
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        send(output, response(id, result)).await
    }

    async fn initialize(&mut self, chat: &Chat, params: Value) -> WireResult {
        if !params["protocolVersion"]
            .as_u64()
            .is_some_and(|version| version > 0)
        {
            return Err(invalid("protocolVersion must be a positive integer"));
        }
        self.initialized = true;
        self.images = chat.automation_image_support().await;
        Ok(
            json!({"protocolVersion":1,"agentInfo":{"name":"hydra-harness-acp","version":"0.0.1"},
            "agentCapabilities":{"loadSession":false,
            "promptCapabilities":{"image":self.images,"audio":false,"embeddedContext":false}},"authMethods":[]}),
        )
    }

    async fn new_session(&mut self, chat: &Chat, params: Value) -> WireResult {
        if !self.initialized {
            return Err(invalid("initialize is required before session/new"));
        }
        let options: NewSession =
            serde_json::from_value(params).map_err(|error| invalid(error.to_string()))?;
        if !options.cwd.is_absolute() {
            return Err(invalid("cwd must be an absolute path"));
        }
        if !options.additional_directories.is_empty() || !options.mcp_servers.is_empty() {
            return Err(invalid(
                "additionalDirectories and mcpServers must be empty",
            ));
        }
        let cwd = workspace::canonical_directory(&options.cwd)
            .map_err(|error| invalid(error.to_string()))?;
        let id = Uuid::new_v4().to_string();
        let result = chat.create(&json!({"sessionId":id,"cwd":cwd})).await;
        if result["ok"] != true {
            return Err(chat_error(&result));
        }
        self.sessions.insert(id.clone());
        Ok(json!({"sessionId":id}))
    }

    fn start_prompt(
        &mut self,
        chat: &Arc<Chat>,
        id: Value,
        params: Value,
    ) -> Result<(), (i32, String)> {
        let request: Prompt =
            serde_json::from_value(params).map_err(|error| invalid(error.to_string()))?;
        if !self.sessions.contains(&request.session_id) {
            return Err(invalid("unknown ACP session"));
        }
        if self.pending.contains_key(&request.session_id) {
            return Err(invalid("a prompt is already in flight for this session"));
        }
        let content = prompt_content(request.prompt, self.images)?;
        let (cancel, _) = watch::channel(false);
        self.pending.insert(
            request.session_id.clone(),
            Pending {
                request_id: id,
                cancel: cancel.clone(),
                admission: None,
                settled_through: None,
                observed_through: 0,
                reason: None,
            },
        );
        let chat = Arc::clone(chat);
        self.admissions.spawn(async move {
            let result = chat
                .automation_prompt(&request.session_id, content, Some(cancel))
                .await;
            (request.session_id, result)
        });
        Ok(())
    }

    async fn admitted(
        &mut self,
        chat: &Arc<Chat>,
        session: &str,
        result: Value,
        output: &mpsc::Sender<Value>,
    ) -> io::Result<()> {
        let pending = self
            .pending
            .get_mut(session)
            .expect("admission owns a prompt slot");
        let accepted = result["ok"] == true;
        pending.admission = Some(result);
        if accepted {
            let session = session.to_owned();
            let chat = Arc::clone(chat);
            self.settlements.spawn(async move {
                let result = chat.wait_for_automation_idle(&session).await;
                (session, result)
            });
        }
        self.settle(session, output).await
    }

    async fn event(&mut self, frame: Value, output: &mpsc::Sender<Value>) -> io::Result<()> {
        let Some(session) = frame["sessionId"].as_str() else {
            return Ok(());
        };
        let Some(pending) = self.pending.get_mut(session) else {
            return Ok(());
        };
        match frame["type"].as_str() {
            Some("approval/requested") => {
                send(output, json!({"jsonrpc":"2.0","id":frame["rpcId"],"method":"session/request_permission",
                    "params":{"sessionId":session,"toolCall":{"toolCallId":frame["callId"]},
                    "options":[
                        {"optionId":"allow-once","name":"Allow once","kind":"allow_once"},
                        {"optionId":"reject-once","name":"Reject","kind":"reject_once"}
                    ]}})).await?;
            }
            Some("session/event") => {
                let event = &frame["event"];
                pending.observed_through = event["seq"]
                    .as_u64()
                    .ok_or_else(|| io::Error::other("session event has no sequence"))?
                    + 1;
                let data = &event["data"];
                match event["type"].as_str() {
                    Some("assistant/message") => {
                        if let Some(blocks) = data["message"]["content"].as_array() {
                            for block in blocks {
                                if block["type"] == "text"
                                    && block["text"].as_str().is_some_and(|text| !text.is_empty())
                                {
                                    send(output, json!({"jsonrpc":"2.0","method":"session/update",
                                        "params":{"sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","content":block}}})).await?;
                                }
                            }
                        }
                    }
                    Some("turn/end") => pending.reason = Some(data["reason"].clone()),
                    _ => {}
                }
            }
            _ => {}
        }
        self.settle(session, output).await
    }

    async fn settle(&mut self, session: &str, output: &mpsc::Sender<Value>) -> io::Result<()> {
        let pending = &self.pending[session];
        let Some(admission) = &pending.admission else {
            return Ok(());
        };
        if admission["ok"] == true
            && !pending
                .settled_through
                .is_some_and(|fence| pending.observed_through >= fence)
        {
            return Ok(());
        }
        let result = if *pending.cancel.borrow() {
            Ok(json!({"stopReason":"cancelled"}))
        } else if admission["ok"] != true {
            Err(chat_error(admission))
        } else {
            stop_reason(pending.reason.as_ref())
        };
        let pending = self.pending.remove(session).expect("settled prompt slot");
        send(output, response(pending.request_id, result)).await
    }
}

fn prompt_content(blocks: Vec<Block>, images_enabled: bool) -> Result<Value, (i32, String)> {
    let mut content = Vec::new();
    let mut text = String::new();
    for block in blocks {
        match block {
            Block::Text { text: chunk } => text.push_str(&chunk),
            Block::ResourceLink { name, uri } => {
                text.push_str(&format!(
                    "\n[resource_link name={} uri={}]\n",
                    json!(name),
                    json!(uri)
                ));
            }
            Block::Image { mime_type, data } => {
                if !images_enabled {
                    return Err(invalid("inline image prompts were not advertised"));
                }
                if !text.is_empty() {
                    content.push(json!({"type":"text","text":std::mem::take(&mut text)}));
                }
                content.push(json!({"type":"image","mediaType":mime_type,"data":data}));
            }
        }
    }
    if !text.is_empty() {
        content.push(json!({"type":"text","text":text}));
    }
    Ok(Value::Array(content))
}

fn stop_reason(reason: Option<&Value>) -> WireResult {
    let reason = reason.ok_or((-32603, "chat settled without a turn outcome".into()))?;
    let stop = match reason["kind"].as_str() {
        Some("max-tokens") => "max_tokens",
        Some("interrupted") => "cancelled",
        Some("error") => {
            return Err((
                -32603,
                reason["error"]["message"]
                    .as_str()
                    .unwrap_or("model request failed")
                    .into(),
            ));
        }
        _ => "end_turn",
    };
    Ok(json!({"stopReason":stop}))
}

fn invalid(message: impl Into<String>) -> (i32, String) {
    (-32602, message.into())
}

fn chat_error(result: &Value) -> (i32, String) {
    let error = &result["error"];
    let message = error["message"]
        .as_str()
        .unwrap_or("chat request failed")
        .to_owned();
    match error["code"].as_str() {
        Some("bad-request" | "attachment-error" | "model-unavailable") => invalid(message),
        _ => (-32603, message),
    }
}
