//! Exclusive Host texture claims and delivery receipts over the private Desktop pipe.

use hydra_desktop_rust::shared_texture_d3d::Frame;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;

const MAX_UNSETTLED: usize = 128;
const MAX_METADATA_BYTES: usize = 64 * 1024;
const DEFAULT_DELIVERY_TIMEOUT: Duration = Duration::from_secs(12);

/// The current document's ability to receive textures and its Windows GPU adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Capabilities {
    pub supported: bool,
    pub reason: Option<String>,
    pub adapter_luid: Option<String>,
}

#[derive(Clone)]
enum ProbeResult {
    Waiting,
    Ready(Capabilities),
    Failed(&'static str),
}

struct Probe {
    id: Uuid,
    claim: Uuid,
    epoch: Uuid,
    result: watch::Sender<ProbeResult>,
}

struct Connection {
    id: Uuid,
    adapter_luid: Option<String>,
}

#[derive(Clone, Copy, Default)]
struct Progress {
    delivered: Option<bool>,
    settled: Option<bool>,
}

enum OwnedFrame {
    Native(Frame),
    #[cfg(test)]
    Fixture(Arc<std::sync::atomic::AtomicUsize>),
}

impl Drop for OwnedFrame {
    fn drop(&mut self) {
        match self {
            Self::Native(frame) => {
                let _ = frame;
            }
            #[cfg(test)]
            Self::Fixture(drops) => {
                drops.fetch_add(1, Ordering::AcqRel);
            }
        }
    }
}

struct Flight {
    claim: Uuid,
    connection: Uuid,
    _resource: Arc<OwnedFrame>,
    progress: watch::Sender<Progress>,
}

#[derive(Clone, Copy)]
enum Guard {
    Probe(Uuid),
    Frame(Uuid),
    None,
}

struct Outbound {
    message: Value,
    guard: Guard,
    // A release racing an outbound submission keeps its native name valid through the send.
    _resource: Option<Arc<OwnedFrame>>,
}

struct State {
    closed: bool,
    claim: Option<Uuid>,
    epoch: Uuid,
    connection: Option<Connection>,
    probe: Option<Probe>,
    frames: HashMap<Uuid, Flight>,
    outgoing: VecDeque<Outbound>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            closed: false,
            claim: None,
            epoch: Uuid::new_v4(),
            connection: None,
            probe: None,
            frames: HashMap::new(),
            outgoing: VecDeque::new(),
        }
    }
}

/// One Desktop pipe owns this service. Claims remain exclusive across document reconnects.
pub(super) struct Hub {
    send: Box<dyn Fn(Value) -> bool + Send + Sync>,
    state: Mutex<State>,
    pumping: AtomicBool,
    delivery_timeout: Duration,
}

/// The owning scope releases this claim explicitly or by dropping it.
pub(super) struct Claim {
    hub: Arc<Hub>,
    id: Uuid,
}

/// A submission object remains tied to its claim and document generation.
#[derive(Clone)]
pub(super) struct Sink {
    hub: Arc<Hub>,
    claim: Uuid,
    connection: Uuid,
    epoch: Uuid,
}

/// Receipts distinguish import acceptance from the completion of the renderer's read.
#[derive(Clone)]
pub(super) struct Pending {
    id: Uuid,
    progress: watch::Receiver<Progress>,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn closed() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotConnected,
        "shared texture connection is closed",
    )
}

fn current(state: &State, id: Uuid) -> io::Result<()> {
    if state.closed || state.claim != Some(id) {
        Err(closed())
    } else {
        Ok(())
    }
}

fn cancel(state: &mut State, id: Uuid, connection: Uuid) {
    state.outgoing.push_back(Outbound {
        message: json!({"type":"hydra-texture-cancel","connectionId":connection,"id":id}),
        guard: Guard::None,
        _resource: None,
    });
}

fn invalidate(state: &mut State) -> Vec<Flight> {
    let frames = std::mem::take(&mut state.frames);
    for (&id, flight) in &frames {
        flight.progress.send_modify(|progress| {
            progress.delivered.get_or_insert(false);
            progress.settled = Some(false);
        });
        cancel(state, id, flight.connection);
    }
    frames.into_values().collect()
}

fn end_probe(state: &mut State, message: &'static str) {
    if let Some(probe) = state.probe.take() {
        probe.result.send_replace(ProbeResult::Failed(message));
    }
}

fn parse_uuid(value: &Value) -> Option<Uuid> {
    value.as_str().and_then(|value| Uuid::parse_str(value).ok())
}

fn adapter(value: &Value) -> Option<Option<String>> {
    if value.is_null() {
        return Some(None);
    }
    let value = value.as_str()?;
    let (high, low) = value.split_once(':')?;
    let part = |value: &str| {
        !value.is_empty()
            && value.len() <= 8
            && (value.len() == 1 || !value.starts_with('0'))
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    (part(high) && part(low)).then(|| Some(value.to_owned()))
}

impl Hub {
    /// Use the Desktop pipe's default twelve-second import acknowledgement deadline.
    pub fn new(send: impl Fn(Value) -> bool + Send + Sync + 'static) -> Arc<Self> {
        Self::with_delivery_timeout(send, DEFAULT_DELIVERY_TIMEOUT)
            .expect("the default texture delivery timeout is positive")
    }

    /// Configure the import deadline independently from each capability query.
    pub fn with_delivery_timeout(
        send: impl Fn(Value) -> bool + Send + Sync + 'static,
        delivery_timeout: Duration,
    ) -> io::Result<Arc<Self>> {
        if delivery_timeout.is_zero()
            || tokio::time::Instant::now()
                .checked_add(delivery_timeout)
                .is_none()
        {
            return Err(invalid("invalid shared texture delivery timeout"));
        }
        Ok(Arc::new(Self {
            send: Box::new(send),
            state: Mutex::default(),
            pumping: AtomicBool::new(false),
            delivery_timeout,
        }))
    }

    /// Take the only producer claim. A disconnected pipe cannot grant a new claim.
    pub fn claim(self: &Arc<Self>) -> io::Result<Claim> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(closed());
        }
        if state.claim.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "shared textures already have an active claim",
            ));
        }
        let id = Uuid::new_v4();
        state.claim = Some(id);
        state.epoch = Uuid::new_v4();
        Ok(Claim {
            hub: Arc::clone(self),
            id,
        })
    }

    /// Apply a validated private-pipe reply. Unknown and stale identifiers have no effect.
    pub fn receive(&self, message: &Value) {
        let retired = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return;
            }
            match message["type"].as_str() {
                Some("hydra-texture-capabilities") => Self::capability_reply(&mut state, message),
                Some("hydra-texture-disconnected") => {
                    let Some(disconnected) = parse_uuid(&message["connectionId"]) else {
                        return;
                    };
                    if state
                        .connection
                        .as_ref()
                        .is_some_and(|connection| connection.id != disconnected)
                        || (state.connection.is_none() && state.probe.is_none())
                    {
                        return;
                    }
                    state.connection = None;
                    state.epoch = Uuid::new_v4();
                    end_probe(&mut state, "the presentation document disconnected");
                    invalidate(&mut state)
                }
                Some("hydra-texture-delivery" | "hydra-texture-settle") => {
                    Self::frame_reply(&mut state, message)
                }
                _ => return,
            }
        };
        drop(retired);
        self.pump();
    }

    fn capability_reply(state: &mut State, message: &Value) -> Vec<Flight> {
        let Some(probe) = &state.probe else {
            return Vec::new();
        };
        if Some(probe.id) != parse_uuid(&message["id"])
            || state.claim != Some(probe.claim)
            || state.epoch != probe.epoch
            || probe.result.receiver_count() == 0
        {
            return Vec::new();
        }
        let Some(supported) = message["supported"].as_bool() else {
            return Vec::new();
        };
        let reason = match message.get("reason") {
            None | Some(Value::Null) => None,
            Some(Value::String(reason)) if reason.len() <= 512 => Some(reason.clone()),
            _ => return Vec::new(),
        };
        let (connection, adapter_luid) = if supported {
            let Some(connection) = parse_uuid(&message["connectionId"]) else {
                return Vec::new();
            };
            let Some(adapter) = adapter(&message["adapterLuid"]) else {
                return Vec::new();
            };
            (Some(connection), adapter)
        } else {
            (None, None)
        };
        let changed = state.connection.as_ref().map(|value| value.id) != connection
            || state
                .connection
                .as_ref()
                .and_then(|value| value.adapter_luid.as_ref())
                != adapter_luid.as_ref();
        let retired = if changed {
            state.epoch = Uuid::new_v4();
            invalidate(state)
        } else {
            Vec::new()
        };
        state.connection = connection.map(|id| Connection {
            id,
            adapter_luid: adapter_luid.clone(),
        });
        if let Some(probe) = state.probe.take() {
            probe.result.send_replace(ProbeResult::Ready(Capabilities {
                supported,
                reason: if supported {
                    None
                } else {
                    Some(reason.unwrap_or_else(|| "shared textures are unavailable".into()))
                },
                adapter_luid,
            }));
        }
        retired
    }

    fn frame_reply(state: &mut State, message: &Value) -> Vec<Flight> {
        let Some(id) = parse_uuid(&message["id"]) else {
            return Vec::new();
        };
        let Some(flight) = state.frames.get(&id) else {
            return Vec::new();
        };
        if Some(flight.connection) != parse_uuid(&message["connectionId"])
            || state.claim != Some(flight.claim)
        {
            return Vec::new();
        }
        if message["type"] == "hydra-texture-delivery" {
            let Some(accepted) = message["accepted"].as_bool() else {
                return Vec::new();
            };
            if flight.progress.borrow().delivered.is_some() {
                return Vec::new();
            }
            flight.progress.send_modify(|progress| {
                progress.delivered = Some(accepted);
                if !accepted {
                    progress.settled = Some(false);
                }
            });
            if accepted {
                return Vec::new();
            }
        } else {
            let Some(released) = message["released"].as_bool() else {
                return Vec::new();
            };
            let delivered = flight.progress.borrow().delivered;
            flight.progress.send_modify(|progress| {
                progress.delivered.get_or_insert(false);
                progress.settled = Some(released && delivered == Some(true));
            });
            if delivered != Some(true) {
                let connection = flight.connection;
                cancel(state, id, connection);
            }
        }
        state.frames.remove(&id).into_iter().collect()
    }

    /// Permanently close this pipe and invalidate every receipt before releasing its texture.
    pub fn disconnect(&self) {
        let retired = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return;
            }
            state.closed = true;
            state.claim = None;
            state.connection = None;
            state.epoch = Uuid::new_v4();
            end_probe(&mut state, "the Desktop texture pipe disconnected");
            let retired = invalidate(&mut state);
            state.outgoing.clear();
            retired
        };
        drop(retired);
    }

    fn release(&self, claim: Uuid) {
        let retired = {
            let mut state = self.state.lock().unwrap();
            if state.claim != Some(claim) {
                return;
            }
            state.claim = None;
            state.connection = None;
            state.epoch = Uuid::new_v4();
            end_probe(&mut state, "the shared texture claim ended");
            invalidate(&mut state)
        };
        drop(retired);
        self.pump();
    }

    fn pump(&self) {
        if self.pumping.swap(true, Ordering::AcqRel) {
            return;
        }
        loop {
            let next = {
                let mut state = self.state.lock().unwrap();
                loop {
                    let Some(next) = state.outgoing.pop_front() else {
                        self.pumping.store(false, Ordering::Release);
                        return;
                    };
                    let valid = match next.guard {
                        Guard::Probe(id) => {
                            state.probe.as_ref().is_some_and(|probe| probe.id == id)
                        }
                        Guard::Frame(id) => state.frames.contains_key(&id),
                        Guard::None => !state.closed,
                    };
                    if valid {
                        break next;
                    }
                }
            };
            let sent = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (self.send)(next.message)
            }))
            .unwrap_or(false);
            if !sent {
                let retired = {
                    let mut state = self.state.lock().unwrap();
                    match next.guard {
                        Guard::Probe(id)
                            if state.probe.as_ref().is_some_and(|probe| probe.id == id) =>
                        {
                            end_probe(&mut state, "the Desktop texture pipe refused the query");
                            None
                        }
                        Guard::Frame(id) => {
                            let flight = state.frames.remove(&id);
                            if let Some(flight) = &flight {
                                flight.progress.send_modify(|progress| {
                                    progress.delivered.get_or_insert(false);
                                    progress.settled = Some(false);
                                });
                            }
                            flight
                        }
                        _ => None,
                    }
                };
                drop(retired);
            }
        }
    }

    async fn probe(self: &Arc<Self>, claim: Uuid, timeout: Duration) -> io::Result<Capabilities> {
        if timeout.is_zero() || tokio::time::Instant::now().checked_add(timeout).is_none() {
            return Err(invalid("invalid shared texture capability timeout"));
        }
        let mut result = {
            let mut state = self.state.lock().unwrap();
            current(&state, claim)?;
            if state
                .probe
                .as_ref()
                .is_some_and(|probe| probe.result.receiver_count() == 0)
            {
                state.probe = None;
            }
            if let Some(probe) = &state.probe {
                probe.result.subscribe()
            } else {
                let id = Uuid::new_v4();
                let (result, receiver) = watch::channel(ProbeResult::Waiting);
                state.probe = Some(Probe {
                    id,
                    claim,
                    epoch: state.epoch,
                    result,
                });
                state.outgoing.push_back(Outbound {
                    message: json!({"type":"hydra-texture-probe","id":id}),
                    guard: Guard::Probe(id),
                    _resource: None,
                });
                receiver
            }
        };
        self.pump();
        let response = tokio::time::timeout(timeout, async {
            loop {
                let response = result.borrow_and_update().clone();
                match response {
                    ProbeResult::Waiting => {}
                    ProbeResult::Ready(value) => return Ok(value),
                    ProbeResult::Failed(message) => return Err(io::Error::other(message)),
                }
                if result.changed().await.is_err() {
                    return Err(closed());
                }
            }
        })
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "shared texture capability query timed out",
            )
        })??;
        current(&self.state.lock().unwrap(), claim)?;
        Ok(response)
    }

    fn expire(&self, id: Uuid, connection: Uuid) {
        let retired = {
            let mut state = self.state.lock().unwrap();
            let Some(flight) = state.frames.get(&id) else {
                return;
            };
            if flight.connection != connection || flight.progress.borrow().delivered.is_some() {
                return;
            }
            flight.progress.send_modify(|progress| {
                progress.delivered = Some(false);
                progress.settled = Some(false);
            });
            cancel(&mut state, id, connection);
            state.frames.remove(&id)
        };
        drop(retired);
        self.pump();
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap();
        end_probe(state, "the shared texture service stopped");
        for flight in state.frames.values() {
            flight.progress.send_modify(|progress| {
                progress.delivered.get_or_insert(false);
                progress.settled = Some(false);
            });
        }
    }
}

impl Claim {
    /// Refresh support. Concurrent queries share the same Desktop reading.
    pub async fn capabilities(&self, timeout: Duration) -> io::Result<Capabilities> {
        self.hub.probe(self.id, timeout).await
    }

    /// Reuse the current document's sink, or establish one with a bounded capability query.
    pub async fn native_sink(&self, timeout: Duration) -> io::Result<Sink> {
        {
            let state = self.hub.state.lock().unwrap();
            current(&state, self.id)?;
            if let Some(connection) = &state.connection {
                return Ok(Sink {
                    hub: Arc::clone(&self.hub),
                    claim: self.id,
                    connection: connection.id,
                    epoch: state.epoch,
                });
            }
        }
        let capabilities = self.capabilities(timeout).await?;
        if !capabilities.supported {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                capabilities
                    .reason
                    .unwrap_or_else(|| "shared textures are unavailable".into()),
            ));
        }
        let state = self.hub.state.lock().unwrap();
        current(&state, self.id)?;
        let connection = state.connection.as_ref().ok_or_else(closed)?;
        Ok(Sink {
            hub: Arc::clone(&self.hub),
            claim: self.id,
            connection: connection.id,
            epoch: state.epoch,
        })
    }

    /// Cache the adapter until the document or claim ends. This does not submit a frame.
    pub async fn adapter_luid(&self, timeout: Duration) -> io::Result<Option<String>> {
        {
            let state = self.hub.state.lock().unwrap();
            current(&state, self.id)?;
            if let Some(connection) = &state.connection {
                return Ok(connection.adapter_luid.clone());
            }
        }
        let capabilities = self.capabilities(timeout).await?;
        if capabilities.supported {
            Ok(capabilities.adapter_luid)
        } else {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                capabilities
                    .reason
                    .unwrap_or_else(|| "shared textures are unavailable".into()),
            ))
        }
    }

    /// End this claim once, invalidating its unsettled frames and all of its sinks.
    pub fn release(&self) {
        self.hub.release(self.id);
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.release();
    }
}

impl Sink {
    /// Transfer an immutable texture until its delivery and read-completion receipts settle.
    /// Admission failure returns ownership through normal destruction and leaves the sink usable.
    pub fn present(&self, frame: Frame, metadata: Value) -> io::Result<Pending> {
        let descriptor = (frame.name().to_owned(), frame.width(), frame.height());
        self.admit(OwnedFrame::Native(frame), descriptor, metadata)
    }

    fn admit(
        &self,
        frame: OwnedFrame,
        (name, width, height): (String, u32, u32),
        metadata: Value,
    ) -> io::Result<Pending> {
        let executor = tokio::runtime::Handle::try_current()
            .map_err(|_| io::Error::other("shared texture delivery requires a Tokio runtime"))?;
        if serde_json::to_vec(&metadata)?.len() > MAX_METADATA_BYTES {
            return Err(invalid("shared texture metadata exceeds the byte limit"));
        }
        let id = Uuid::new_v4();
        let (progress, receiver) = watch::channel(Progress::default());
        {
            let mut state = self.hub.state.lock().unwrap();
            current(&state, self.claim)?;
            if state.epoch != self.epoch
                || state.connection.as_ref().map(|connection| connection.id)
                    != Some(self.connection)
            {
                return Err(closed());
            }
            if state.frames.len() >= MAX_UNSETTLED {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "shared texture connection has 128 unsettled frames",
                ));
            }
            let frame = Arc::new(frame);
            state.frames.insert(
                id,
                Flight {
                    claim: self.claim,
                    connection: self.connection,
                    _resource: Arc::clone(&frame),
                    progress,
                },
            );
            state.outgoing.push_back(Outbound {
                message: json!({"type":"hydra-texture-present","connectionId":self.connection,
                    "id":id,"name":name,"width":width,"height":height,"metadata":metadata}),
                guard: Guard::Frame(id),
                _resource: Some(frame),
            });
        }
        let hub = Arc::downgrade(&self.hub);
        let connection = self.connection;
        let timeout = self.hub.delivery_timeout;
        let mut completion = receiver.clone();
        executor.spawn(async move {
            let waiting = async {
                loop {
                    if completion.borrow_and_update().delivered.is_some() {
                        return;
                    }
                    if completion.changed().await.is_err() {
                        return;
                    }
                }
            };
            if tokio::time::timeout(timeout, waiting).await.is_err() {
                if let Some(hub) = hub.upgrade() {
                    hub.expire(id, connection);
                }
            }
        });
        self.hub.pump();
        Ok(Pending {
            id,
            progress: receiver,
        })
    }
}

impl Pending {
    /// The transport receipt ID is independent of the native resource name.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Wait for the single import decision. Loss or refusal returns false.
    pub async fn delivered(&self) -> bool {
        self.wait(false).await
    }

    /// Wait until the renderer completes its read or this frame is invalidated.
    pub async fn settled(&self) -> bool {
        self.wait(true).await
    }

    async fn wait(&self, settled: bool) -> bool {
        let mut progress = self.progress.clone();
        loop {
            let state = *progress.borrow_and_update();
            if let Some(value) = if settled {
                state.settled
            } else {
                state.delivered
            } {
                return value;
            }
            if progress.changed().await.is_err() {
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const WAIT: Duration = Duration::from_secs(2);

    struct Fixture {
        hub: Arc<Hub>,
        claim: Claim,
        sent: Arc<Mutex<Vec<Value>>>,
    }

    impl Fixture {
        fn new(timeout: Duration) -> Self {
            let sent = Arc::new(Mutex::new(Vec::new()));
            let messages = Arc::clone(&sent);
            let hub = Hub::with_delivery_timeout(
                move |message| {
                    messages.lock().unwrap().push(message);
                    true
                },
                timeout,
            )
            .unwrap();
            let claim = hub.claim().unwrap();
            Self { hub, claim, sent }
        }

        async fn probe(&self) -> Value {
            tokio::time::timeout(WAIT, async {
                loop {
                    if let Some(message) = self
                        .sent
                        .lock()
                        .unwrap()
                        .iter()
                        .rev()
                        .find(|message| message["type"] == "hydra-texture-probe")
                        .cloned()
                    {
                        return message;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap()
        }

        fn reply(&self, probe: &Value, connection: Uuid) {
            self.hub.receive(
                &json!({"type":"hydra-texture-capabilities","id":probe["id"],
                "supported":true,"connectionId":connection,"adapterLuid":"0:1234"}),
            );
        }

        async fn connect(&self) -> (Sink, Uuid) {
            let connection = Uuid::new_v4();
            let (sink, ()) = tokio::join!(self.claim.native_sink(WAIT), async {
                let probe = self.probe().await;
                self.reply(&probe, connection);
            });
            (sink.unwrap(), connection)
        }
    }

    fn present(sink: &Sink, drops: &Arc<AtomicUsize>) -> io::Result<Pending> {
        sink.admit(
            OwnedFrame::Fixture(Arc::clone(drops)),
            (
                format!("Local\\hydra-frame-{}", Uuid::new_v4().simple()),
                2,
                2,
            ),
            json!({"frame":1}),
        )
    }

    fn delivery(hub: &Hub, connection: Uuid, pending: &Pending, accepted: bool) {
        hub.receive(
            &json!({"type":"hydra-texture-delivery","connectionId":connection,
            "id":pending.id(),"accepted":accepted}),
        );
    }

    fn settlement(hub: &Hub, connection: Uuid, pending: &Pending, released: bool) {
        hub.receive(
            &json!({"type":"hydra-texture-settle","connectionId":connection,
            "id":pending.id(),"released":released}),
        );
    }

    #[tokio::test]
    async fn exclusive_claims_share_queries_and_cache_the_adapter_until_document_loss() {
        let fixture = Fixture::new(WAIT);
        assert!(fixture.hub.claim().is_err());
        let connection = Uuid::new_v4();
        let (first, second, ()) = tokio::join!(
            fixture.claim.capabilities(WAIT),
            fixture.claim.adapter_luid(WAIT),
            async {
                let probe = fixture.probe().await;
                fixture.reply(&probe, connection);
            },
        );
        assert_eq!(first.unwrap().supported, true);
        assert_eq!(second.unwrap().as_deref(), Some("0:1234"));
        let before = fixture.sent.lock().unwrap().len();
        let old = fixture.claim.native_sink(WAIT).await.unwrap();
        assert_eq!(
            fixture.claim.adapter_luid(WAIT).await.unwrap().as_deref(),
            Some("0:1234")
        );
        assert_eq!(fixture.sent.lock().unwrap().len(), before);
        fixture
            .hub
            .receive(&json!({"type":"hydra-texture-disconnected","connectionId":connection}));
        let drops = Arc::new(AtomicUsize::new(0));
        assert!(present(&old, &drops).is_err());
        fixture.sent.lock().unwrap().clear();
        let (fresh, fresh_connection) = fixture.connect().await;
        assert_ne!(fresh_connection, connection);
        assert!(present(&fresh, &drops).is_ok());
        fixture.claim.release();
        let next = fixture.hub.claim().unwrap();
        fixture.claim.release();
        assert!(fixture.hub.claim().is_err());
        drop(next);
        assert!(fixture.hub.claim().is_ok());
    }

    #[tokio::test]
    async fn delivery_and_settlement_retain_the_resource_and_ignore_stale_or_duplicate_replies() {
        let fixture = Fixture::new(WAIT);
        let (sink, connection) = fixture.connect().await;
        let drops = Arc::new(AtomicUsize::new(0));
        let pending = present(&sink, &drops).unwrap();
        delivery(&fixture.hub, Uuid::new_v4(), &pending, true);
        assert!(pending.progress.borrow().delivered.is_none());
        delivery(&fixture.hub, connection, &pending, true);
        delivery(&fixture.hub, connection, &pending, false);
        assert!(pending.delivered().await);
        assert!(pending.progress.borrow().settled.is_none());
        assert_eq!(drops.load(Ordering::Acquire), 0);
        settlement(&fixture.hub, Uuid::new_v4(), &pending, true);
        assert_eq!(drops.load(Ordering::Acquire), 0);
        settlement(&fixture.hub, connection, &pending, true);
        settlement(&fixture.hub, connection, &pending, false);
        assert!(pending.settled().await);
        assert_eq!(drops.load(Ordering::Acquire), 1);
        assert!(fixture.hub.state.lock().unwrap().frames.is_empty());
    }

    #[tokio::test]
    async fn release_invalidates_accepted_and_unacknowledged_frames_before_the_next_claim() {
        let fixture = Fixture::new(WAIT);
        let (sink, connection) = fixture.connect().await;
        let drops = Arc::new(AtomicUsize::new(0));
        let accepted = present(&sink, &drops).unwrap();
        let waiting = present(&sink, &drops).unwrap();
        delivery(&fixture.hub, connection, &accepted, true);
        fixture.claim.release();
        assert!(accepted.delivered().await);
        assert!(!accepted.settled().await);
        assert!(!waiting.delivered().await);
        assert!(!waiting.settled().await);
        assert_eq!(drops.load(Ordering::Acquire), 2);
        assert_eq!(
            fixture
                .sent
                .lock()
                .unwrap()
                .iter()
                .filter(|message| message["type"] == "hydra-texture-cancel")
                .count(),
            2
        );
        settlement(&fixture.hub, connection, &accepted, true);
        assert!(!accepted.settled().await);
        assert!(present(&sink, &drops).is_err());
        assert!(fixture.hub.claim().is_ok());
    }

    #[tokio::test]
    async fn capacity_counts_imported_frames_until_read_completion_and_refusal_keeps_the_sink() {
        let fixture = Fixture::new(WAIT);
        let (sink, connection) = fixture.connect().await;
        let drops = Arc::new(AtomicUsize::new(0));
        let mut pending = Vec::new();
        for _ in 0..MAX_UNSETTLED {
            let frame = present(&sink, &drops).unwrap();
            delivery(&fixture.hub, connection, &frame, true);
            pending.push(frame);
        }
        assert_eq!(
            fixture.hub.state.lock().unwrap().frames.len(),
            MAX_UNSETTLED
        );
        assert_eq!(
            present(&sink, &drops).err().unwrap().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(drops.load(Ordering::Acquire), 1);
        settlement(&fixture.hub, connection, &pending[0], true);
        let refused = present(&sink, &drops).unwrap();
        delivery(&fixture.hub, connection, &refused, false);
        assert!(!refused.delivered().await);
        assert!(!refused.settled().await);
        assert!(present(&sink, &drops).is_ok());
    }

    #[tokio::test]
    async fn delivery_deadline_cancels_unacknowledged_frames_and_early_settlement_cannot_release() {
        let fixture = Fixture::new(Duration::from_millis(10));
        let (sink, connection) = fixture.connect().await;
        let drops = Arc::new(AtomicUsize::new(0));
        let timed = present(&sink, &drops).unwrap();
        assert!(!tokio::time::timeout(WAIT, timed.delivered()).await.unwrap());
        assert!(!timed.settled().await);
        assert_eq!(drops.load(Ordering::Acquire), 1);
        assert!(fixture
            .sent
            .lock()
            .unwrap()
            .iter()
            .any(|message| message["type"] == "hydra-texture-cancel"
                && message["id"] == timed.id().to_string()));
        delivery(&fixture.hub, connection, &timed, true);
        assert!(!timed.delivered().await);
        let unordered = present(&sink, &drops).unwrap();
        settlement(&fixture.hub, connection, &unordered, true);
        assert!(!unordered.delivered().await);
        assert!(!unordered.settled().await);
        assert_eq!(drops.load(Ordering::Acquire), 2);
    }

    #[tokio::test]
    async fn pipe_loss_settles_every_frame_and_cancels_an_outstanding_capability_read() {
        let fixture = Fixture::new(WAIT);
        let (sink, _) = fixture.connect().await;
        let drops = Arc::new(AtomicUsize::new(0));
        let pending = present(&sink, &drops).unwrap();
        fixture.sent.lock().unwrap().clear();
        let (answer, ()) = tokio::join!(fixture.claim.capabilities(WAIT), async {
            fixture.probe().await;
            fixture.hub.disconnect();
        });
        assert!(answer.is_err());
        assert!(!pending.delivered().await);
        assert!(!pending.settled().await);
        assert_eq!(drops.load(Ordering::Acquire), 1);
        assert!(fixture.hub.claim().is_err());
        assert!(present(&sink, &drops).is_err());
    }

    #[tokio::test]
    async fn timed_out_probes_cannot_replace_a_later_document_and_unsupported_replies_have_a_reason(
    ) {
        let fixture = Fixture::new(WAIT);
        assert_eq!(
            fixture
                .claim
                .capabilities(Duration::from_millis(1))
                .await
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::TimedOut
        );
        let stale = fixture.probe().await;
        fixture.reply(&stale, Uuid::new_v4());
        assert!(fixture.hub.state.lock().unwrap().connection.is_none());
        fixture.sent.lock().unwrap().clear();
        let (answer, ()) = tokio::join!(fixture.claim.capabilities(WAIT), async {
            let probe = fixture.probe().await;
            fixture.reply(&stale, Uuid::new_v4());
            assert!(fixture.hub.state.lock().unwrap().connection.is_none());
            fixture.hub.receive(
                &json!({"type":"hydra-texture-capabilities","id":probe["id"],
                "supported":false}),
            );
        });
        let answer = answer.unwrap();
        assert!(!answer.supported);
        assert!(answer.reason.is_some());
        assert_eq!(answer.adapter_luid, None);
        assert!(adapter(&json!("0:1234")).is_some());
        for invalid in ["0:01234", "-1:2", "0:ABC", "0:123456789", "0:2:3"] {
            assert!(adapter(&json!(invalid)).is_none());
        }
    }

    #[tokio::test]
    async fn loss_during_the_first_probe_fences_its_reply_and_adapter_changes_retire_old_sinks() {
        let fixture = Fixture::new(WAIT);
        let lost = Uuid::new_v4();
        let (answer, ()) = tokio::join!(fixture.claim.capabilities(WAIT), async {
            let probe = fixture.probe().await;
            fixture
                .hub
                .receive(&json!({"type":"hydra-texture-disconnected","connectionId":lost}));
            fixture.reply(&probe, lost);
        });
        assert!(answer.is_err());
        assert!(fixture.hub.state.lock().unwrap().connection.is_none());
        fixture.sent.lock().unwrap().clear();
        let (old_sink, connection) = fixture.connect().await;
        let drops = Arc::new(AtomicUsize::new(0));
        let pending = present(&old_sink, &drops).unwrap();
        fixture.sent.lock().unwrap().clear();
        let (answer, ()) = tokio::join!(fixture.claim.capabilities(WAIT), async {
            let probe = fixture.probe().await;
            fixture.hub.receive(
                &json!({"type":"hydra-texture-capabilities","id":probe["id"],
                "supported":true,"connectionId":connection,"adapterLuid":"1:abcd"}),
            );
        });
        assert_eq!(answer.unwrap().adapter_luid.as_deref(), Some("1:abcd"));
        assert!(!pending.settled().await);
        assert!(present(&old_sink, &drops).is_err());
        let fresh = fixture.claim.native_sink(WAIT).await.unwrap();
        assert!(present(&fresh, &drops).is_ok());
    }

    #[tokio::test]
    async fn send_callbacks_can_reenter_and_queue_rejection_finishes_receipts_without_holding_the_mutex(
    ) {
        let weak = Arc::new(Mutex::new(std::sync::Weak::<Hub>::new()));
        let callback = Arc::clone(&weak);
        let connection = Uuid::new_v4();
        let hub = Hub::new(move |message| {
            let hub = callback.lock().unwrap().upgrade().unwrap();
            match message["type"].as_str() {
                Some("hydra-texture-probe") => {
                    hub.receive(
                        &json!({"type":"hydra-texture-capabilities","id":message["id"],
                        "supported":true,"connectionId":connection,"adapterLuid":"0:1234"}),
                    );
                    true
                }
                Some("hydra-texture-present") => false,
                _ => true,
            }
        });
        *weak.lock().unwrap() = Arc::downgrade(&hub);
        let claim = hub.claim().unwrap();
        let sink = claim.native_sink(WAIT).await.unwrap();
        let drops = Arc::new(AtomicUsize::new(0));
        let pending = present(&sink, &drops).unwrap();
        assert!(!pending.delivered().await);
        assert!(!pending.settled().await);
        assert_eq!(drops.load(Ordering::Acquire), 1);
        assert!(hub.state.lock().unwrap().frames.is_empty());
        assert!(sink
            .admit(
                OwnedFrame::Fixture(Arc::clone(&drops)),
                ("fixture".into(), 2, 2),
                json!("x".repeat(MAX_METADATA_BYTES))
            )
            .is_err());
        assert!(Hub::with_delivery_timeout(|_| true, Duration::ZERO).is_err());
    }
}
