//! Durable text turns and the matching live Host and session events.

use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    env, fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{broadcast, watch, Mutex as AsyncMutex},
    task::JoinSet,
};
use uuid::Uuid;

use super::{
    model::{Model, Part, Update, PROVIDER},
    session_log::{Header, Store, Writer},
};

const OWNER_FILE: &str = ".hydra-rust-chat";
const CHANNEL_FRAMES: usize = 512;
const MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;
const MAX_STEPS: u64 = 8;

pub(super) struct Chat {
    profile: PathBuf,
    model: Model,
    owner: Arc<fs::File>,
    pub disk: AsyncMutex<()>,
    admission: AsyncMutex<()>,
    live: Mutex<HashMap<String, Live>>,
    mux: broadcast::Sender<Value>,
    host: broadcast::Sender<Value>,
    tasks: AsyncMutex<JoinSet<()>>,
}

struct Live {
    cwd: String,
    created_at: u64,
    next_seq: u64,
    pending: Option<Pending>,
}

struct Pending {
    rpc_id: String,
    content: Value,
    cancel: watch::Sender<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateRequest {
    session_id: Option<String>,
    cwd: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromptRequest {
    session_id: String,
    mode: String,
    content: Vec<TextBlock>,
    client_time_zone: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TextBlock {
    Text { text: String },
}

type Row = (&'static str, Value, Value);

impl Chat {
    pub fn open(profile: PathBuf, model: Model) -> io::Result<Arc<Self>> {
        let dir = Dir::open_ambient_dir(&profile, ambient_authority())?;
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let owner = match dir.symlink_metadata(OWNER_FILE) {
            Ok(metadata) if metadata.is_file() => dir.open_with(OWNER_FILE, &options)?,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && dir.entries()?.next().is_none() =>
            {
                dir.open_with(OWNER_FILE, options.create_new(true))?
            }
            _ => return Err(io::Error::other(
                "Rust chat writes require a dedicated profile initialized from an empty directory",
            )),
        }
        .into_std();
        owner
            .try_lock()
            .map_err(|_| io::Error::other("the Rust chat profile already has a Host writer"))?;
        dir.create_dir_all("sessions")?;
        Ok(Arc::new(Self {
            profile,
            model,
            owner: Arc::new(owner),
            disk: AsyncMutex::new(()),
            admission: AsyncMutex::new(()),
            live: Mutex::new(HashMap::new()),
            mux: broadcast::channel(CHANNEL_FRAMES).0,
            host: broadcast::channel(CHANNEL_FRAMES).0,
            tasks: AsyncMutex::new(JoinSet::new()),
        }))
    }

    pub async fn shutdown(&self) {
        self.tasks.lock().await.shutdown().await;
    }

    pub fn subscribe(&self, host: bool) -> (Vec<Value>, broadcast::Receiver<Value>) {
        let live = self.live.lock().unwrap();
        let baseline = if host {
            live.iter()
                .map(|(id, session)| status(id, session.pending.is_some()))
                .collect()
        } else {
            live.iter()
                .map(|(id, session)| subscribed(id, session.next_seq))
                .collect()
        };
        (
            baseline,
            if host {
                self.host.subscribe()
            } else {
                self.mux.subscribe()
            },
        )
    }

    pub fn annotate_listing(&self, value: &mut Value) {
        let live = self.live.lock().unwrap();
        let Some(items) = value["items"].as_array_mut() else {
            return;
        };
        for item in items.iter_mut() {
            if let Some(session) = item["sessionId"].as_str().and_then(|id| live.get(id)) {
                item["running"] = json!(session.pending.is_some());
            }
        }
        for (id, session) in live.iter().filter(|(_, session)| session.next_seq == 0) {
            items.push(
                json!({"sessionId":id,"cwd":session.cwd,"updatedAt":session.created_at,
                "running":false,"blank":true}),
            );
        }
        items.sort_by_key(|item| std::cmp::Reverse(item["updatedAt"].as_u64()));
    }

    pub fn has_blank(&self, id: &str) -> bool {
        self.live
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|session| session.next_seq == 0)
    }

    pub fn cancel(&self, payload: &Value) -> Value {
        let Some(id) = payload["sessionId"].as_str().filter(|id| valid_id(id)) else {
            return bad_request("session.cancel requires a session ID");
        };
        let live = self.live.lock().unwrap();
        let Some(session) = live.get(id) else {
            return failure(
                "session-not-found",
                "session not attached",
                json!({"sessionId":id}),
            );
        };
        if let Some(pending) = &session.pending {
            let _ = pending.cancel.send(true);
        }
        ok(json!({"accepted":true}))
    }

    pub fn model_catalog(&self) -> Value {
        json!({"groups":[{"id":PROVIDER,"name":"Chat Completions","models":[{"id":self.model.id,"name":self.model.id}]}],"failures":[]})
    }

    pub fn session_models(&self) -> Value {
        let mut value = self.model_catalog();
        value["current"] = json!({"provider":PROVIDER,"model":self.model.id});
        value["routable"] = json!(true);
        value
    }

    pub async fn create(&self, payload: &Value) -> Value {
        let Ok(request) = serde_json::from_value::<CreateRequest>(payload.clone()) else {
            return bad_request("Rust chat accepts sessionId and cwd for session.create");
        };
        let id = request
            .session_id
            .unwrap_or_else(|| format!("session-{}", Uuid::new_v4()));
        if !valid_id(&id) {
            return bad_request("session ID is empty or cannot be stored by the Rust preview");
        }
        let requested_cwd = request.cwd;
        if requested_cwd
            .as_deref()
            .is_some_and(|cwd| !Path::new(cwd).is_absolute() || !Path::new(cwd).is_dir())
        {
            return bad_request("session cwd must be an existing absolute directory");
        }
        let _admission = self.admission.lock().await;
        if let Some(existing) = self.live.lock().unwrap().get(&id) {
            return adopt(&id, requested_cwd.as_deref(), &existing.cwd);
        }
        let _disk = self.disk.lock().await;
        let profile = self.profile.clone();
        let session_id = id.clone();
        let loaded = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let store = Store::open(&profile)?;
            let Some(artifact) = store.artifacts(Some(&session_id))?.pop() else {
                return Ok(None);
            };
            let events = store.read(&artifact)?;
            Ok(Some((artifact.header, events.len() as u64)))
        })
        .await;
        let (cwd, created_at, next_seq) = match loaded {
            Ok(Ok(Some((header, next_seq)))) => {
                let Some(cwd) = header.cwd else {
                    return internal("session working directory missing");
                };
                if requested_cwd
                    .as_deref()
                    .is_some_and(|requested| requested != cwd)
                {
                    return adopt(&id, requested_cwd.as_deref(), &cwd);
                }
                (cwd, header.created_at, next_seq)
            }
            Ok(Ok(None)) => {
                let cwd = requested_cwd
                    .or_else(|| env::current_dir().ok()?.into_os_string().into_string().ok());
                let Some(cwd) = cwd else {
                    return internal("Host working directory unavailable");
                };
                (cwd, now(), 0)
            }
            _ => return internal("session could not be opened"),
        };
        self.attach(&id, cwd, created_at, next_seq);
        ok(json!({"sessionId":id}))
    }

    pub async fn prompt(self: &Arc<Self>, payload: &Value, rpc_id: &str) -> Value {
        let Ok(request) = serde_json::from_value::<PromptRequest>(payload.clone()) else {
            return bad_request("Rust chat currently accepts text prompts");
        };
        if !valid_id(&request.session_id)
            || !matches!(request.mode.as_str(), "queue" | "steer")
            || request.content.is_empty()
            || request
                .content
                .iter()
                .all(|TextBlock::Text { text }| text.trim().is_empty())
        {
            return bad_request("expected a non-empty prompt and queue or steer mode");
        }
        if request.client_time_zone.as_deref().is_some_and(|zone| {
            zone != "UTC"
                && (!zone.contains('/')
                    || zone.len() > 100
                    || !zone
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"/_+-".contains(&byte)))
        }) {
            return failure(
                "invalid-time-zone",
                "invalid client time zone",
                json!({"value":request.client_time_zone}),
            );
        }
        let id = request.session_id;
        let content = Value::Array(
            request
                .content
                .into_iter()
                .map(|TextBlock::Text { text }| json!({"type":"text","text":text}))
                .collect(),
        );
        let _admission = self.admission.lock().await;
        let snapshot = {
            let live = self.live.lock().unwrap();
            if let Some(pending) = live.get(&id).and_then(|session| session.pending.as_ref()) {
                if pending.rpc_id == rpc_id {
                    return replay(&pending.content, &content);
                }
                return failure(
                    "agent-busy",
                    "the Rust preview is already running a turn for this session",
                    json!({"reason":"turn running"}),
                );
            }
            live.get(&id)
                .map(|session| (session.cwd.clone(), session.created_at))
        };
        let _disk = self.disk.lock().await;
        let profile = self.profile.clone();
        let session_id = id.clone();
        let incoming = content.clone();
        let rpc = rpc_id.to_owned();
        let model = self.model.id.clone();
        let owner = Arc::clone(&self.owner);
        let admission = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            admit(
                &profile,
                session_id,
                snapshot,
                rpc,
                incoming,
                request.client_time_zone,
                &model,
            )
        })
        .await;
        let turn = match admission {
            Ok(Ok(Admission::New(turn))) => turn,
            Ok(Ok(Admission::Replay(saved))) => return replay(&saved, &content),
            Ok(Ok(Admission::Missing)) => {
                return failure(
                    "session-not-found",
                    "session not found",
                    json!({"sessionId":id}),
                )
            }
            _ => return internal("could not durably admit the prompt"),
        };
        self.attach(&id, turn.cwd.clone(), turn.created_at, turn.first_seq);
        let (cancel, watch_cancel) = watch::channel(false);
        {
            let mut live = self.live.lock().unwrap();
            let session = live
                .get_mut(&id)
                .expect("session attached before publishing its turn");
            session.pending = Some(Pending {
                rpc_id: rpc_id.to_owned(),
                content,
                cancel,
            });
            let _ = self.host.send(status(&id, true));
            self.publish(&id, session, &turn.events);
        }
        let mut tasks = self.tasks.lock().await;
        while tasks.try_join_next().is_some() {}
        let chat = Arc::clone(self);
        tasks.spawn(async move { chat.run(id, turn, watch_cancel).await });
        ok(json!({"accepted":true}))
    }

    fn attach(&self, id: &str, cwd: String, created_at: u64, next_seq: u64) {
        let mut live = self.live.lock().unwrap();
        if live.contains_key(id) {
            return;
        }
        let _ = self.mux.send(subscribed(id, next_seq));
        let _ = self.host.send(
            json!({"type":"host/session-added","sessionId":id,"blank":next_seq == 0,"cwd":cwd}),
        );
        live.insert(
            id.to_owned(),
            Live {
                cwd,
                created_at,
                next_seq,
                pending: None,
            },
        );
    }

    fn publish(&self, id: &str, live: &mut Live, events: &[Value]) {
        for event in events {
            live.next_seq += 1;
            let _ = self
                .mux
                .send(json!({"type":"session/event","sessionId":id,"event":event}));
            if let Some(value) = match event["type"].as_str() {
                Some("todo/write") => Some(&event["data"]["todos"]),
                Some("turn/start") => Some(&Value::Null),
                _ => None,
            } {
                let _ = self.mux.send(json!({"type":"session/projection","sessionId":id,"key":"todos","value":value,"seq":event["seq"]}));
            }
        }
    }

    async fn commit(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        rows: Vec<Row>,
    ) -> io::Result<Vec<Value>> {
        let _disk = self.disk.lock().await;
        let writer = Arc::clone(writer);
        let owner = Arc::clone(&self.owner);
        let events = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            writer.lock().unwrap().append(now(), &rows)
        })
        .await??;
        let mut live = self.live.lock().unwrap();
        self.publish(
            id,
            live.get_mut(id).expect("model turn owns a live session"),
            &events,
        );
        Ok(events)
    }

    async fn run(&self, id: String, mut turn: Turn, mut cancel: watch::Receiver<bool>) {
        let writer = Arc::new(Mutex::new(turn.writer));
        let turn_no = turn.turn;
        let mut committed = Ok(());
        for step in 1..=MAX_STEPS {
            if step != 1 {
                committed = self
                    .commit(
                        &id,
                        &writer,
                        vec![row("step/start", json!({"turn":turn_no,"step":step}))],
                    )
                    .await
                    .map(|_| ());
                if committed.is_err() {
                    break;
                }
            }
            match self
                .step(&id, &writer, &turn.messages, turn_no, step, &mut cancel)
                .await
            {
                Ok((events, true)) => turn.messages.extend(messages(events.iter())),
                Ok((_, false)) => break,
                Err(error) => {
                    committed = Err(error);
                    break;
                }
            }
        }
        let mut live = self.live.lock().unwrap();
        live.get_mut(&id)
            .expect("model turn owns a live session")
            .pending = None;
        if committed.is_err() {
            let _ = self.host.send(json!({"type":"host/agent-error","sessionId":id,"message":"Unable to persist the end of the turn"}));
        }
        let _ = self.host.send(status(&id, false));
    }

    async fn step(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        messages: &[Value],
        turn_no: u64,
        step: u64,
        cancel: &mut watch::Receiver<bool>,
    ) -> io::Result<(Vec<Value>, bool)> {
        let mut blocks: Vec<Block> = Vec::new();
        let mut bytes = 0;
        let mut chunk_seqs = Vec::new();
        let (deltas, mut incoming) = tokio::sync::mpsc::channel(8);
        let receive = async {
            while let Some(update) = incoming.recv().await {
                let rows = append_delta(&mut blocks, update, turn_no, step, &mut bytes)?;
                let events = self.commit(id, writer, rows).await?;
                chunk_seqs.extend(events.iter().map(|event| event["seq"].clone()));
            }
            Ok(())
        };
        let fetch = async {
            let result = tokio::select! {
                biased;
                _ = cancel.wait_for(|cancelled| *cancelled) => None,
                finish = self.model.stream(messages, deltas) => Some(finish),
            };
            Ok(result)
        };
        let mut result =
            tokio::try_join!(fetch, receive).and_then(|(finish, ())| finish.transpose());
        if result.is_ok() && *cancel.borrow() {
            result = Ok(None);
        }
        let cancelled = matches!(result, Ok(None));
        let content: Vec<_> = blocks.iter().map(Block::content).collect();
        let calls: Vec<_> = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Tool {
                    id,
                    name,
                    arguments,
                    ..
                } => Some((id, name, arguments)),
                Block::Text(..) => None,
            })
            .collect();
        let unique: std::collections::HashSet<_> =
            calls.iter().map(|(id, _, _)| id.as_str()).collect();
        if result.as_ref().is_ok_and(|finish| {
            finish.is_some_and(|finish| {
                (finish == "tool-calls") == calls.is_empty() || unique.len() != calls.len()
            })
        }) {
            result = Err(io::Error::other(
                "model yielded an inconsistent tool call batch",
            ));
        }
        let mut rows: Vec<_> = content
            .iter()
            .enumerate()
            .map(|(index, block)| {
                chunk(
                    turn_no,
                    step,
                    json!({"type":"block-end","index":index,"block":block}),
                )
            })
            .collect();
        let next = writer.lock().unwrap().next_seq();
        let continuation = matches!(result, Ok(Some("tool-calls"))) && step < MAX_STEPS;
        let (finish, reason) = match result {
            Ok(Some(kind)) => (
                json!({"kind":if kind == "max-tokens" { kind } else { "stop" }}),
                json!({"kind":match kind { "stop" => "completed", "tool-calls" => "blocked", _ => kind }}),
            ),
            Ok(None) => (
                json!({"kind":"aborted","failure":{"code":"ABORTED","message":"Model request canceled"}}),
                json!({"kind":"aborted","reason":{"kind":"user"}}),
            ),
            Err(error) => {
                let facts = json!({"code":"UNKNOWN","message":error.to_string()});
                (
                    json!({"kind":"error","failure":facts}),
                    json!({"kind":"error","error":facts}),
                )
            }
        };
        rows.push(chunk(
            turn_no,
            step,
            json!({"type":"finish","reason":finish}),
        ));
        let message_content: Vec<_> = content
            .into_iter()
            .filter(|block| !cancelled || block["type"] != "tool-call")
            .collect();
        if finish["kind"] != "error" && (!cancelled || !message_content.is_empty()) {
            chunk_seqs.extend((next..next + rows.len() as u64).map(Value::from));
            let mut message = json!({"turn":turn_no,"step":step,"message":{
                "id":Uuid::new_v4().to_string(),"role":"assistant","content":message_content,
                "source":{"kind":"model","provider":PROVIDER,"model":self.model.id}}});
            if cancelled {
                message["interrupted"] = json!(true)
            }
            rows.push((
                "assistant/message",
                message,
                json!({"surfaceOp":"append","sourceEventSeqs":chunk_seqs}),
            ));
            for (call_id, name, arguments) in calls.into_iter().filter(|_| !cancelled) {
                let call_seq = next + rows.len() as u64;
                rows.push(row("tool/call", json!({"turn":turn_no,"step":step,"callId":call_id,"name":name,"arguments":arguments})));
                let result = if continuation {
                    super::todo::execute(name, arguments)
                } else {
                    Err("Tool step limit reached")
                };
                let (text, error) = match result {
                    Ok((todos, text)) => {
                        rows.push(row("todo/write", json!({"todos":todos})));
                        (text, false)
                    }
                    Err(error) => (error.to_owned(), true),
                };
                rows.push(("tool/result", json!({"turn":turn_no,"step":step,"message":{
                    "id":Uuid::new_v4().to_string(),"role":"user","source":{"kind":"tool","callId":call_id},
                    "content":[{"type":"tool-result","toolCallId":call_id,"content":[{"type":"text","text":text}],"isError":error}]
                }}), json!({"surfaceOp":"append","sourceEventSeqs":[call_seq]})));
            }
        }
        rows.push(row("step/end", json!({"turn":turn_no,"step":step})));
        if !continuation {
            rows.push(row("turn/end", json!({"turn":turn_no,"reason":reason})));
        }
        self.commit(id, writer, rows)
            .await
            .map(|events| (events, continuation))
    }
}

enum Block {
    Text(Part, String),
    Tool {
        slot: u64,
        id: String,
        name: String,
        arguments: String,
    },
}

impl Block {
    fn content(&self) -> Value {
        match self {
            Self::Text(part, text) => json!({"type":part.name(),"text":text}),
            Self::Tool {
                id,
                name,
                arguments,
                ..
            } => json!({"type":"tool-call","id":id,"name":name,"arguments":arguments}),
        }
    }
}

fn append_delta(
    blocks: &mut Vec<Block>,
    update: Update,
    turn: u64,
    step: u64,
    bytes: &mut usize,
) -> io::Result<Vec<Row>> {
    let mut rows = Vec::new();
    let (block, slot, text) = match update {
        Update::Text(part, text) => (Block::Text(part, String::new()), None, text),
        Update::Tool {
            index,
            id,
            name,
            arguments,
        } => (
            Block::Tool {
                slot: index,
                id: id.unwrap_or_default(),
                name: name.unwrap_or_default(),
                arguments: String::new(),
            },
            Some(index),
            arguments,
        ),
    };
    *bytes += text.len();
    if *bytes > MAX_REPLY_BYTES {
        return Err(io::Error::other("model reply exceeds the size limit"));
    }
    let existing = blocks.iter().position(|existing| match (existing, &block) {
        (Block::Text(left, _), Block::Text(right, _)) => left == right,
        (Block::Tool { slot: existing, .. }, Block::Tool { .. }) => Some(*existing) == slot,
        _ => false,
    });
    let index = match existing {
        Some(index) => index,
        None => {
            let index = blocks.len();
            let block_type = match &block {
                Block::Text(kind, _) => kind.name(),
                Block::Tool { id, name, .. } if valid_id(id) && valid_id(name) => "tool-call",
                Block::Tool { .. } => {
                    return Err(io::Error::other("model did not identify its tool call"))
                }
            };
            blocks.push(block);
            rows.push(chunk(
                turn,
                step,
                json!({"type":"block-start","index":index,"blockType":block_type}),
            ));
            index
        }
    };
    let delta = match &mut blocks[index] {
        Block::Text(kind, content) => {
            content.push_str(&text);
            json!({"type":format!("{}-delta",kind.name()),"index":index,"text":text})
        }
        Block::Tool {
            id,
            name,
            arguments,
            ..
        } => {
            arguments.push_str(&text);
            json!({"type":"tool-call-delta","index":index,"id":id,"name":name,"argumentsDelta":text})
        }
    };
    rows.push(chunk(turn, step, delta));
    Ok(rows)
}

struct Turn {
    cwd: String,
    created_at: u64,
    first_seq: u64,
    turn: u64,
    writer: Writer,
    events: Vec<Value>,
    messages: Vec<Value>,
}

enum Admission {
    New(Turn),
    Replay(Value),
    Missing,
}

fn admit(
    profile: &Path,
    id: String,
    blank: Option<(String, u64)>,
    rpc_id: String,
    content: Value,
    zone: Option<String>,
    model: &str,
) -> io::Result<Admission> {
    let store = Store::open(profile)?;
    let artifact = store.artifacts(Some(&id))?.pop();
    let (header, prior, writer) = match &artifact {
        Some(artifact) => {
            let prior = store.read(artifact)?;
            if let Some(message) = prior.iter().find(|event| {
                event["type"] == "user/message" && event["data"]["source"]["rpcId"] == rpc_id
            }) {
                return Ok(Admission::Replay(message["data"]["content"].clone()));
            }
            if artifact.header.parent_session.is_some()
                || artifact.header.origin.is_some()
                || artifact.header.agent_preset.is_some()
                || prior.iter().any(|event| {
                    matches!(
                        event["type"].as_str(),
                        Some("session/version" | "session/version-selected")
                    )
                })
            {
                return Err(io::Error::other(
                    "session requires a different agent runtime",
                ));
            }
            let writer = store.resume_writer(artifact, prior.len() as u64)?;
            (&artifact.header, prior, Some(writer))
        }
        None => {
            let Some((cwd, created_at)) = blank else {
                return Ok(Admission::Missing);
            };
            return admit_new(
                &store,
                Header::new(id, cwd, created_at),
                rpc_id,
                content,
                zone,
                model,
            );
        }
    };
    let cwd = header
        .cwd
        .clone()
        .ok_or_else(|| io::Error::other("session cwd unavailable"))?;
    let first_seq = prior.len() as u64;
    let mut rows = Vec::new();
    let last_turn = prior
        .iter()
        .rev()
        .find(|event| event["type"] == "turn/start");
    let turn = last_turn
        .and_then(|event| event["data"]["turn"].as_u64())
        .unwrap_or(0);
    if let Some(start) = last_turn {
        let tail = &prior[start["seq"].as_u64().unwrap() as usize + 1..];
        if !tail.iter().any(|event| event["type"] == "turn/end") {
            if let Some(step) = tail
                .iter()
                .rev()
                .find(|event| matches!(event["type"].as_str(), Some("step/start" | "step/end")))
                .filter(|event| event["type"] == "step/start")
            {
                rows.push(row("step/end", step["data"].clone()));
            }
            rows.push(row(
                "turn/end",
                json!({"turn":turn,"reason":{"kind":"interrupted"}}),
            ));
        }
    }
    let expected_header = request_header(model);
    let changed = prior
        .iter()
        .rev()
        .find(|event| event["type"] == "request/header")
        .is_none_or(|event| event["data"]["header"] != expected_header);
    let turn = turn + 1;
    rows.extend(opening_rows(
        turn,
        rpc_id,
        content,
        zone,
        changed.then_some((expected_header, "resume")),
    ));
    let mut writer = writer.expect("persisted session owns a writer");
    let events = writer.append(now(), &rows)?;
    let messages = messages(prior.iter().chain(&events));
    Ok(Admission::New(Turn {
        cwd,
        created_at: header.created_at,
        first_seq,
        turn,
        writer,
        events,
        messages,
    }))
}

fn admit_new(
    store: &Store,
    header: Header,
    rpc_id: String,
    content: Value,
    zone: Option<String>,
    model: &str,
) -> io::Result<Admission> {
    let config = request_header(model);
    let rows = opening_rows(1, rpc_id, content, zone, Some((config, "initial")));
    let (writer, events) = store.create_with(&header, now(), &rows)?;
    let messages = messages(events.iter());
    Ok(Admission::New(Turn {
        cwd: header.cwd.expect("new chat requires a cwd"),
        created_at: header.created_at,
        first_seq: 0,
        turn: 1,
        writer,
        events,
        messages,
    }))
}

fn opening_rows(
    turn: u64,
    rpc_id: String,
    content: Value,
    zone: Option<String>,
    header: Option<(Value, &str)>,
) -> Vec<Row> {
    let mut source = json!({"kind":"user","rpcId":rpc_id});
    if let Some(zone) = zone {
        source["clientTimeZone"] = json!(zone)
    }
    let mut rows = vec![
        row("turn/start", json!({"turn":turn})),
        row("step/start", json!({"turn":turn,"step":1})),
        (
            "user/message",
            json!({"id":Uuid::new_v4().to_string(),"role":"user","content":content,"source":source}),
            json!({"surfaceOp":"append"}),
        ),
    ];
    if let Some((header, reason)) = header {
        rows.push(row(
            "request/header",
            json!({"header":header,"reason":reason}),
        ))
    }
    rows
}

fn request_header(model: &str) -> Value {
    json!({"config":{"provider":PROVIDER,"model":model},"tools":[super::todo::schema()]})
}

fn messages<'a>(events: impl Iterator<Item = &'a Value>) -> Vec<Value> {
    events
        .filter_map(|event| {
            let message = match event["type"].as_str()? {
                "user/message" => &event["data"],
                "assistant/message" => &event["data"]["message"],
                "tool/result" => {
                    let message = &event["data"]["message"];
                    let block = &message["content"][0];
                    return Some(json!({"role":"tool","tool_call_id":block["toolCallId"],"content":block["content"][0]["text"]}));
                }
                _ => return None,
            };
            let content = message["content"].as_array()?;
            let text: String = content
                .iter()
                .filter(|part| part["type"] == "text")
                .filter_map(|part| part["text"].as_str())
                .collect();
            let calls: Vec<_> = content.iter().filter(|block| block["type"] == "tool-call").map(|block|
                json!({"id":block["id"],"type":"function","function":{"name":block["name"],"arguments":block["arguments"]}})).collect();
            if !calls.is_empty() {
                let text = (!text.is_empty()).then_some(text);
                return Some(json!({"role":"assistant","content":text,"tool_calls":calls}));
            }
            (!text.is_empty()).then(|| json!({"role":message["role"],"content":text}))
        })
        .collect()
}

fn valid_id(id: &str) -> bool {
    id.len() <= 96
        && id
            .as_bytes()
            .first()
            .is_some_and(|ch| ch.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_-".contains(&ch))
        && !matches!(
            id.to_ascii_uppercase().as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
}

fn row(kind: &'static str, data: Value) -> Row {
    (kind, data, Value::Null)
}
fn chunk(turn: u64, step: u64, value: Value) -> Row {
    row(
        "assistant/chunk",
        json!({"turn":turn,"step":step,"chunk":value}),
    )
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
fn status(id: &str, running: bool) -> Value {
    json!({"type":"host/session-status","sessionId":id,"running":running})
}
fn subscribed(id: &str, next_seq: u64) -> Value {
    json!({"type":"session/subscribed","sessionId":id,"lastSeq":next_seq as i64 - 1})
}
fn ok(value: Value) -> Value {
    json!({"ok":true,"value":value})
}
fn bad_request(message: &str) -> Value {
    failure("bad-request", message, json!({"issues":[]}))
}
fn internal(message: &str) -> Value {
    failure("internal", message, json!({}))
}
fn failure(code: &str, message: &str, details: Value) -> Value {
    json!({"ok":false,"error":{"code":code,"message":message,"details":details}})
}

fn adopt(id: &str, requested: Option<&str>, cwd: &str) -> Value {
    if let Some(requested) = requested.filter(|requested| *requested != cwd) {
        return failure(
            "session-conflict",
            "session already has another working directory",
            json!({"sessionId":id,"requestedCwd":requested,"existingCwd":cwd}),
        );
    }
    ok(json!({"sessionId":id}))
}

fn replay(saved: &Value, requested: &Value) -> Value {
    if saved == requested {
        ok(json!({"accepted":true}))
    } else {
        bad_request("request ID was already used for different prompt content")
    }
}
