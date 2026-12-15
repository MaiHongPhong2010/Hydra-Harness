//! Account-scoped Codex sockets, canonical continuation and pre-stream HTTP fallback.

use futures_util::{stream::SplitSink, SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::{mpsc, watch, RwLock},
    task::{AbortHandle, JoinHandle},
    time::Instant,
};
use tokio_tungstenite::{
    tungstenite::{self, client::IntoClientRequest, protocol::WebSocketConfig, Message},
    MaybeTlsStream, WebSocketStream,
};

use super::{
    account_pool::Lease,
    chatgpt::{Options, Transport},
    model::{self, Completion, Model, Update},
    responses,
};

const MAX_EVENT: usize = 1024 * 1024;
const MAX_CONNECTIONS: usize = 128;
const MAX_CONTEXT_BYTES: usize = 64 * 1024 * 1024;
// Codex connections have a provider-owned one-hour lifetime.
const MAX_AGE: Duration = Duration::from_secs(55 * 60);
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub(super) struct Runtime {
    state: Mutex<State>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    stop: watch::Sender<bool>,
    active: RwLock<()>,
}

#[derive(Default)]
struct State {
    entries: HashMap<Slot, Entry>,
    busy: HashSet<Slot>,
    fallback: HashMap<(Slot, String), Instant>,
}

#[derive(Clone, Eq, Hash, PartialEq)]
enum Slot {
    Conversation(String),
    Auxiliary(uuid::Uuid),
}

impl Slot {
    fn persistent(&self) -> bool {
        matches!(self, Self::Conversation(_))
    }
}

struct Entry {
    key: String,
    generation: String,
    created: Instant,
    sink: Arc<tokio::sync::Mutex<SplitSink<Socket, Message>>>,
    events: mpsc::Receiver<Result<Message, tungstenite::Error>>,
    reader: AbortHandle,
    expiry: Option<AbortHandle>,
    continuation: Option<Continuation>,
}

struct Continuation {
    body: Value,
    output: Vec<Value>,
    response_id: String,
    bytes: usize,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.reader.abort();
        if let Some(timer) = &self.expiry {
            timer.abort();
        }
    }
}

struct Busy<'a> {
    runtime: &'a Runtime,
    slot: &'a Slot,
}
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.runtime.state.lock().unwrap().busy.remove(self.slot);
    }
}

struct Failure {
    error: io::Error,
    fallback: bool,
    started: bool,
    recover: Option<&'static str>,
}

impl Failure {
    fn transport(message: &'static str, started: bool) -> Self {
        Self {
            error: super::model_failure::new("TRANSPORT", message),
            fallback: true,
            started,
            recover: None,
        }
    }
    fn timeout(message: &'static str, started: bool) -> Self {
        let mut failure = Self::transport(message, started);
        failure.error = super::model_failure::new("TIMEOUT", message);
        failure
    }

    fn protocol(error: io::Error, started: bool) -> Self {
        Self {
            error: super::model_failure::protocol(error),
            fallback: false,
            started,
            recover: None,
        }
    }
}

impl Runtime {
    pub fn new(stop: watch::Sender<bool>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::default(),
            tasks: Mutex::default(),
            stop,
            active: RwLock::new(()),
        })
    }

    fn track(&self, task: JoinHandle<()>) {
        let mut tasks = self.tasks.lock().unwrap();
        tasks.retain(|task| !task.is_finished());
        tasks.push(task);
    }

    pub async fn shutdown(&self) {
        self.stop.send_replace(true);
        let _active = self.active.write().await;
        self.state.lock().unwrap().entries.clear();
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            let _ = task.await;
        }
    }

    pub async fn stream(
        self: &Arc<Self>,
        model: &Model,
        lease: &Lease,
        messages: &[Value],
        tools: &[Value],
        system: Option<&str>,
        session: &str,
        updates: mpsc::Sender<Update>,
    ) -> io::Result<Completion> {
        let _active = self.active.read().await;
        if *self.stop.borrow() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Codex transport stopped",
            ));
        }
        let options = model
            .account_options
            .as_ref()
            .expect("account route options");
        let mut body = super::chatgpt::request(model, messages, tools, system, session)?;
        if let Some(reasoning) = model.reasoning_parameters() {
            body.as_object_mut()
                .unwrap()
                .extend(reasoning.as_object().unwrap().clone());
        }
        let mut stop = self.stop.subscribe();
        tokio::select! {
            biased;
            _=stop.wait_for(|stopped|*stopped)=>Err(io::Error::new(io::ErrorKind::Interrupted,"Codex transport stopped")),
            result=self.run(model,lease,body,session,options,updates)=>result,
        }
    }

    async fn run(
        self: &Arc<Self>,
        model: &Model,
        lease: &Lease,
        body: Value,
        session: &str,
        options: &Options,
        updates: mpsc::Sender<Update>,
    ) -> io::Result<Completion> {
        let slot = if model.is_auxiliary_call() {
            Slot::Auxiliary(uuid::Uuid::new_v4())
        } else {
            Slot::Conversation(session.to_owned())
        };
        let key = lease.connection_key(model.endpoint_url().as_str(), &model.id);
        let disabled = {
            let mut state = self.state.lock().unwrap();
            state.fallback.retain(|_, until| *until > Instant::now());
            slot.persistent() && state.fallback.contains_key(&(slot.clone(), key.clone()))
        };
        if options.transport != Transport::Sse && !disabled {
            let mut missing = false;
            let mut limit = false;
            loop {
                let (send, receive) = mpsc::channel(8);
                let (result, visible) = model::forward(
                    self.websocket(model, lease, &body, session, &slot, &key, options, send),
                    receive,
                    &updates,
                )
                .await?;
                match result {
                    Ok(completion) => return Ok(completion),
                    Err(failure)
                        if !visible.seen
                            && failure.recover == Some("previous_response_not_found")
                            && !missing =>
                    {
                        missing = true;
                    }
                    Err(failure)
                        if !visible.seen
                            && failure.recover == Some("websocket_connection_limit_reached")
                            && !limit =>
                    {
                        limit = true;
                    }
                    Err(failure) if !visible.seen && !failure.started && failure.fallback => {
                        if slot.persistent() {
                            let mut state = self.state.lock().unwrap();
                            if state.fallback.len() >= MAX_CONNECTIONS {
                                if let Some(old) = state
                                    .fallback
                                    .iter()
                                    .min_by_key(|(_, until)| **until)
                                    .map(|(key, _)| key.clone())
                                {
                                    state.fallback.remove(&old);
                                }
                            }
                            state
                                .fallback
                                .insert((slot.clone(), key.clone()), Instant::now() + options.idle);
                        }
                        break;
                    }
                    Err(failure) => return Err(failure.error),
                }
            }
        }
        self.state.lock().unwrap().entries.remove(&slot);
        sse(model, lease, &body, session, options, &updates).await
    }

    async fn connect(
        &self,
        model: &Model,
        lease: &Lease,
        session: &str,
        key: &str,
        options: &Options,
    ) -> Result<Entry, Failure> {
        let mut url = model.endpoint_url().clone();
        url.set_scheme(if url.scheme() == "https" { "wss" } else { "ws" })
            .map_err(|_| {
                Failure::protocol(io::Error::other("invalid Codex socket endpoint"), false)
            })?;
        let mut request = url.as_str().into_client_request().map_err(|_| {
            Failure::protocol(io::Error::other("invalid Codex socket request"), false)
        })?;
        lease
            .websocket_headers(request.headers_mut())
            .map_err(|error| Failure::protocol(error, false))?;
        let request_id = if options.cache {
            super::chatgpt::cache_key(session)
        } else {
            uuid::Uuid::new_v4().to_string()
        };
        for (name, value) in [
            ("user-agent", model::USER_AGENT),
            ("openai-beta", "responses_websockets=2026-02-06"),
            ("session-id", request_id.as_str()),
            ("x-client-request-id", request_id.as_str()),
        ] {
            request.headers_mut().insert(
                name,
                value.parse().map_err(|_| {
                    Failure::protocol(io::Error::other("invalid Codex socket header"), false)
                })?,
            );
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_EVENT))
            .max_frame_size(Some(MAX_EVENT));
        let (socket,_)=tokio::time::timeout(options.connect,tokio_tungstenite::connect_async_tls_with_config(request,Some(config),false,None)).await
            .map_err(|_|Failure::timeout("Codex socket connect timed out",false))?
            .map_err(|error| {
                let fallback=!matches!(&error,tungstenite::Error::Http(response) if matches!(response.status().as_u16(),300..=399|401|403|429));
                Failure{error:io::Error::other("Codex socket connection failed"),fallback,started:false,recover:None}
            })?;
        let (sink, mut stream) = socket.split();
        let sink = Arc::new(tokio::sync::Mutex::new(sink));
        let pong = Arc::clone(&sink);
        let (send, events) = mpsc::channel(8);
        let reader = tokio::spawn(async move {
            while let Some(frame) = stream.next().await {
                match frame {
                    Ok(Message::Ping(data)) => {
                        if pong.lock().await.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Ok(Message::Pong(_)) => {}
                    frame => {
                        let closed = matches!(&frame, Ok(Message::Close(_)) | Err(_));
                        if send.send(frame).await.is_err() || closed {
                            break;
                        }
                    }
                }
            }
        });
        let abort = reader.abort_handle();
        self.track(reader);
        Ok(Entry {
            key: key.into(),
            generation: uuid::Uuid::new_v4().to_string(),
            created: Instant::now(),
            sink,
            events,
            reader: abort,
            expiry: None,
            continuation: None,
        })
    }

    async fn websocket(
        self: &Arc<Self>,
        model: &Model,
        lease: &Lease,
        body: &Value,
        session: &str,
        slot: &Slot,
        key: &str,
        options: &Options,
        updates: mpsc::Sender<Update>,
    ) -> Result<Completion, Failure> {
        let cached = {
            let mut state = self.state.lock().unwrap();
            state.entries.retain(|_, entry| {
                !entry.reader.is_finished() && entry.created.elapsed() < MAX_AGE
            });
            let cached = state.entries.remove(slot);
            if state.busy.len() + state.entries.len() >= MAX_CONNECTIONS
                || !state.busy.insert(slot.clone())
            {
                return Err(Failure::protocol(
                    io::Error::other("Codex socket capacity is unavailable"),
                    false,
                ));
            }
            cached.filter(|entry| options.cache && entry.key == key)
        };
        let _busy = Busy {
            runtime: self,
            slot,
        };
        let mut entry = match cached {
            Some(mut entry) => {
                if let Some(timer) = entry.expiry.take() {
                    timer.abort();
                }
                entry
            }
            None => self.connect(model, lease, session, key, options).await?,
        };
        let mut request = body.clone();
        let mut continued = false;
        if matches!(
            options.transport,
            Transport::Auto | Transport::WebsocketCached
        ) {
            if let Some(cached) = &entry.continuation {
                let mut base = cached.body.clone();
                let mut current = body.clone();
                base.as_object_mut().unwrap().remove("input");
                current.as_object_mut().unwrap().remove("input");
                let input = body["input"].as_array().expect("canonical Codex input");
                let baseline = cached.body["input"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .chain(cached.output.iter())
                    .collect::<Vec<_>>();
                if base == current
                    && input.len() >= baseline.len()
                    && input.iter().zip(&baseline).all(|(a, b)| a == *b)
                {
                    request["input"] = json!(&input[baseline.len()..]);
                    request["previous_response_id"] = json!(cached.response_id);
                    continued = true;
                }
            }
        }
        request["type"] = json!("response.create");
        // Codex uses the Responses create fields over both transports, including stream.
        entry
            .sink
            .lock()
            .await
            .send(Message::Text(request.to_string().into()))
            .await
            .map_err(|_| Failure::transport("Codex socket send failed", false))?;
        let mut parser = responses::Stream::default();
        let mut started = false;
        loop {
            let frame = tokio::time::timeout(options.idle, entry.events.recv())
                .await
                .map_err(|_| Failure::timeout("Codex socket idle timeout", started))?
                .ok_or_else(|| {
                    Failure::transport("Codex socket closed before completion", started)
                })?
                .map_err(|_| Failure::transport("Codex socket stream was interrupted", started))?;
            let bytes = match &frame {
                Message::Text(text) => text.as_bytes(),
                Message::Binary(bytes) => bytes.as_ref(),
                Message::Close(_) => {
                    return Err(Failure::transport(
                        "Codex socket closed before completion",
                        started,
                    ))
                }
                _ => {
                    return Err(Failure::protocol(
                        io::Error::other("invalid Codex socket frame"),
                        started,
                    ))
                }
            };
            let event: Value = serde_json::from_slice(bytes).map_err(|_| {
                Failure::protocol(io::Error::other("invalid Codex socket event"), started)
            })?;
            if matches!(event["type"].as_str(), Some("error" | "response.failed")) {
                let code = event["error"]["code"]
                    .as_str()
                    .or_else(|| event["code"].as_str())
                    .or_else(|| event["response"]["error"]["code"].as_str());
                let recover = match code {
                    Some("previous_response_not_found") if continued => {
                        Some("previous_response_not_found")
                    }
                    Some("websocket_connection_limit_reached") => {
                        Some("websocket_connection_limit_reached")
                    }
                    _ => None,
                };
                return Err(Failure {
                    error: super::model_failure::event(&event),
                    fallback: recover == Some("websocket_connection_limit_reached"),
                    started,
                    recover,
                });
            }
            started = true;
            let response_id = event["response"]["id"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 512)
                .map(str::to_owned);
            if let Some((reason, items)) = parser
                .event(super::chatgpt::event(event), &updates)
                .await
                .map_err(|error| Failure::protocol(error, started))?
            {
                if slot.persistent()
                    && options.cache
                    && reason != "max-tokens"
                    && entry.created.elapsed() < MAX_AGE
                    && !entry.reader.is_finished()
                {
                    entry.continuation = None;
                    if let (Some(id), Some(items)) = (response_id, items.as_ref()) {
                        let output = canonical_output(items)
                            .map_err(|error| Failure::protocol(error, started))?;
                        let bytes =
                            body.to_string().len() + serde_json::to_vec(&output).unwrap().len();
                        if bytes <= MAX_CONTEXT_BYTES {
                            entry.continuation = Some(Continuation {
                                body: body.clone(),
                                output,
                                response_id: id,
                                bytes,
                            });
                        }
                    }
                    self.retain(slot, entry, options.idle);
                }
                return Ok(completion(
                    model,
                    lease,
                    reason,
                    items,
                    "websocket",
                    parser.service_tier.clone(),
                ));
            }
        }
    }

    fn retain(self: &Arc<Self>, slot: &Slot, mut entry: Entry, idle: Duration) {
        let mut state = self.state.lock().unwrap();
        if *self.stop.borrow() {
            return;
        }
        entry.generation = uuid::Uuid::new_v4().to_string();
        let bytes = entry
            .continuation
            .as_ref()
            .map_or(0, |context| context.bytes);
        let mut total = state
            .entries
            .values()
            .filter_map(|entry| entry.continuation.as_ref())
            .map(|context| context.bytes)
            .sum::<usize>();
        for cached in state.entries.values_mut() {
            if total + bytes <= MAX_CONTEXT_BYTES {
                break;
            }
            if let Some(context) = cached.continuation.take() {
                total -= context.bytes;
            }
        }
        let runtime = Arc::downgrade(self);
        let slot = slot.clone();
        let retained = slot.clone();
        let generation = entry.generation.clone();
        let task = tokio::spawn(async move {
            tokio::time::sleep(idle).await;
            if let Some(runtime) = runtime.upgrade() {
                let mut state = runtime.state.lock().unwrap();
                if state
                    .entries
                    .get(&slot)
                    .is_some_and(|entry| entry.generation == generation)
                {
                    state.entries.remove(&slot);
                }
            }
        });
        entry.expiry = Some(task.abort_handle());
        self.track(task);
        state.entries.insert(retained, entry);
    }
}

fn completion(
    model: &Model,
    lease: &Lease,
    reason: &'static str,
    items: Option<Vec<Value>>,
    transport: &str,
    service_tier: Option<String>,
) -> Completion {
    Completion{reason,service_tier,replay:items.map(|items|json!({"response":{"kind":"rust-codex-responses","version":1,"provider":model.provider,"model":model.id,"scope":model.replay_scope(&lease.identity),"transport":transport,"items":items}}))}
}

fn canonical_output(items: &[Value]) -> io::Result<Vec<Value>> {
    let mut text = String::new();
    let mut calls = Vec::new();
    for item in items {
        match item["type"].as_str() {
            Some("message")=>for part in item["content"].as_array().ok_or_else(||io::Error::other("invalid Codex output"))? {text.push_str(part[if part["type"]=="refusal" {"refusal"}else{"text"}].as_str().ok_or_else(||io::Error::other("invalid Codex output"))?);},
            Some("function_call")=>calls.push(json!({"type":"function_call","call_id":item["call_id"],"name":item["name"],"arguments":item["arguments"]})),
            Some("reasoning")=>{},
            _=>return Err(io::Error::other("invalid Codex output")),
        }
    }
    let mut output = Vec::new();
    if !text.is_empty() {
        output.push(json!({"role":"assistant","content":text}));
    }
    output.extend(calls);
    Ok(output)
}

async fn sse(
    model: &Model,
    lease: &Lease,
    body: &Value,
    session: &str,
    options: &Options,
    updates: &mpsc::Sender<Update>,
) -> io::Result<Completion> {
    let mut request = model
        .http()
        .post(model.endpoint_url().clone())
        .header("accept", "text/event-stream")
        .header("openai-beta", "responses=experimental")
        .json(body);
    if options.cache {
        let key = super::chatgpt::cache_key(session);
        request = request
            .header("session-id", &key)
            .header("x-client-request-id", &key);
    }
    let mut response = lease
        .headers(request)
        .send()
        .await
        .map_err(super::model_failure::transport)?;
    if !response.status().is_success() {
        return Err(super::model_failure::http(response).await);
    }
    if !super::model_sse::is_event_stream(response.headers()) {
        return Err(io::Error::other("model did not open an event stream"));
    }
    let mut framing = super::model_sse::Decoder::default();
    let mut parser = responses::Stream::default();
    while let Some(bytes) = response
        .chunk()
        .await
        .map_err(super::model_failure::transport)?
    {
        let mut chunk = bytes.as_ref();
        while let Some(data) = framing
            .next(&mut chunk)
            .map_err(|_| io::Error::other("Codex event is too large"))?
        {
            let event: Value = serde_json::from_slice(data)
                .map_err(|_| super::model_failure::new("PROTOCOL", "invalid Codex HTTP event"))?;
            if let Some((reason, items)) = parser
                .event(super::chatgpt::event(event), updates)
                .await
                .map_err(super::model_failure::protocol)?
            {
                return Ok(completion(
                    model,
                    lease,
                    reason,
                    items,
                    "sse",
                    parser.service_tier.clone(),
                ));
            }
        }
    }
    Err(super::model_failure::new(
        "TRANSPORT",
        "Codex HTTP stream ended without completion",
    ))
}
