//! Send Browser requests to the owning Desktop over the launcher's private pipes.

use hydra_desktop_rust::browser_wire::{self, MAX_BYTES, PREFIX};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    env, io,
    io::{BufRead, Read, Write},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{mpsc as async_mpsc, watch, Mutex as AsyncMutex};
use uuid::Uuid;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const CLOSED: &str = "Desktop Browser connection closed";

/// Session-owned event handler. Its captured cancellation guard is released on disconnect.
pub(super) type Callback = Arc<dyn Fn(Value) + Send + Sync>;

pub(super) struct Desktop {
    cef: bool,
    token: String,
    outgoing: SyncSender<Vec<u8>>,
    connections: Mutex<Connections>,
    #[cfg(windows)]
    textures: std::sync::OnceLock<Arc<super::shared_texture::Hub>>,
    sequence: AtomicU64,
}

#[derive(Default)]
struct Connections {
    by_session: HashMap<String, Arc<Connection>>,
    replies: HashMap<Uuid, (String, async_mpsc::Sender<Value>)>,
    callbacks: HashMap<Uuid, Callback>,
    previews: HashMap<Uuid, tokio::sync::oneshot::Sender<Value>>,
}

struct PendingPreview<'a>(&'a Desktop, Uuid);

impl Drop for PendingPreview<'_> {
    fn drop(&mut self) {
        if self
            .0
            .connections
            .lock()
            .unwrap()
            .previews
            .remove(&self.1)
            .is_some()
        {
            let _ = self
                .0
                .send(json!({"type":"hydra-preview-cancel","connectionId":self.1}));
        }
    }
}

struct Connection {
    id: Uuid,
    debug: std::sync::OnceLock<(bool, bool)>,
    input: AsyncMutex<Input>,
}

struct Input {
    ready: bool,
    lines: async_mpsc::Receiver<Value>,
}

impl Desktop {
    pub fn cef(&self) -> bool {
        self.cef
    }

    pub fn from_env() -> io::Result<Option<Arc<Self>>> {
        if env::var_os("HYDRA_DESKTOP_BROWSER_BRIDGE").as_deref()
            != Some(std::ffi::OsStr::new("stdio"))
        {
            return Ok(None);
        }
        let cef = match env::var_os("HYDRA_RUST_BROWSER_BACKEND") {
            None => false,
            Some(value) if value == "cef" => true,
            _ => return Err(io::Error::other("Invalid Desktop Browser backend")),
        };
        let token = env::var("HYDRA_DESKTOP_BRIDGE_TOKEN")
            .ok()
            .filter(|token| {
                token.len() == 64
                    && token
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
            .ok_or_else(|| io::Error::other("The Desktop Browser launch token is invalid"))?;
        let (outgoing, frames) = mpsc::sync_channel::<Vec<u8>>(32);
        std::thread::spawn(move || {
            while let Ok(payload) = frames.recv() {
                let mut output = io::stdout().lock();
                if output
                    .write_all(PREFIX.as_bytes())
                    .and_then(|()| output.write_all(&payload))
                    .and_then(|()| output.write_all(b"\n"))
                    .and_then(|()| output.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        Ok(Some(Arc::new(Self {
            cef,
            token,
            outgoing,
            connections: Mutex::default(),
            #[cfg(windows)]
            textures: Default::default(),
            sequence: AtomicU64::new(1),
        })))
    }

    #[cfg(windows)]
    pub(super) fn mount_textures(self: &Arc<Self>) -> io::Result<()> {
        let port = Arc::downgrade(self);
        let hub = super::shared_texture::Hub::new(move |message| {
            port.upgrade()
                .is_some_and(|port| port.send(message).is_ok())
        });
        self.textures
            .set(hub)
            .map_err(|_| io::Error::other("shared texture bridge already mounted"))?;
        if env::var("HYDRA_RUST_SHARED_TEXTURE_SMOKE").as_deref() == Ok("1") {
            let hub = self.shared_texture().expect("just mounted");
            let port = Arc::downgrade(self);
            tokio::spawn(async move {
                let result = super::shared_texture_smoke::run(hub).await;
                if let Some(port) = port.upgrade() {
                    let _ = port.send(
                        json!({"type":"hydra-texture-smoke-result","ok": result.is_ok(),
                        "detail": result.unwrap_or_else(|error| Value::String(error.to_string()))}),
                    );
                }
            });
        }
        Ok(())
    }

    /// Native Host consumers share one exclusive producer service across presets.
    #[cfg(windows)]
    pub(super) fn shared_texture(&self) -> Option<Arc<super::shared_texture::Hub>> {
        self.textures.get().cloned()
    }

    pub fn read_parent(&self, mut input: impl BufRead) {
        let mut line = Vec::new();
        loop {
            line.clear();
            let limit = (MAX_BYTES + 2) as u64;
            match Read::by_ref(&mut input)
                .take(limit)
                .read_until(b'\n', &mut line)
            {
                Ok(0) | Err(_) => break,
                Ok(_) if line.last() != Some(&b'\n') => {
                    if input.skip_until(b'\n').unwrap_or_default() == 0 {
                        break;
                    }
                }
                Ok(_) => {
                    if let Some(message) =
                        browser_wire::decode(&self.token, &line[..line.len() - 1])
                    {
                        self.receive(message);
                    }
                }
            }
        }
        #[cfg(windows)]
        if let Some(hub) = self.textures.get() {
            hub.disconnect();
        }
        let retired = std::mem::take(&mut *self.connections.lock().unwrap());
        drop(retired);
    }

    fn receive(&self, message: Value) {
        #[cfg(windows)]
        if message["type"]
            .as_str()
            .is_some_and(|kind| kind.starts_with("hydra-texture-"))
        {
            if let Some(hub) = self.textures.get() {
                hub.receive(&message);
            }
            return;
        }
        let Some(id) = message["connectionId"]
            .as_str()
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            return;
        };
        if message["type"] == "hydra-browser-event" {
            let callback = self.connections.lock().unwrap().callbacks.get(&id).cloned();
            if let Some(callback) = callback {
                callback(message["event"].clone());
            }
            return;
        }
        let mut connections = self.connections.lock().unwrap();
        if let Some(tx) = connections.previews.remove(&id) {
            drop(connections);
            if message["type"] == "hydra-browser-line" {
                if let Some(line) = message["line"]
                    .as_str()
                    .and_then(|line| serde_json::from_str(line).ok())
                {
                    let _ = tx.send(line);
                }
            }
            return;
        }
        let Some((_, sender)) = connections.replies.get(&id) else {
            return;
        };
        let line = match message["type"].as_str() {
            Some("hydra-browser-line") => message["line"]
                .as_str()
                .and_then(|line| serde_json::from_str(line).ok()),
            Some("hydra-browser-error") => Some(json!({"error":message["error"]})),
            Some("hydra-browser-close") => {
                let callback = connections.remove(id);
                drop(connections);
                drop(callback);
                return;
            }
            _ => None,
        };
        if let Some(line) = line {
            if sender.try_send(line).is_err() {
                let callback = connections.remove(id);
                drop(connections);
                drop(callback);
            }
        }
    }

    /// Install one event listener for this session's current private Browser connection.
    /// Listener construction and invocation run without the connection registry lock.
    pub fn listen(
        &self,
        session: &str,
        create: impl FnOnce(Uuid) -> Callback,
    ) -> Result<Uuid, String> {
        let connection = self.connect(session);
        let id = connection.id;
        if self.connections.lock().unwrap().callbacks.contains_key(&id) {
            return Ok(id);
        }
        let callback = create(id);
        let mut connections = self.connections.lock().unwrap();
        if !connections.replies.contains_key(&id) {
            drop(connections);
            return Err(CLOSED.into());
        }
        let unused = match connections.callbacks.entry(id) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(callback);
                None
            }
            std::collections::hash_map::Entry::Occupied(_) => Some(callback),
        };
        drop(connections);
        drop(unused);
        Ok(id)
    }

    /// The first Browser action fixes this worker's maximum debugging permissions.
    pub fn debug_policy(
        &self,
        session: &str,
        id: Uuid,
        load: impl FnOnce() -> (bool, bool),
    ) -> Result<(bool, bool), String> {
        let connection = self
            .connections
            .lock()
            .unwrap()
            .by_session
            .get(session)
            .filter(|conn| conn.id == id)
            .cloned()
            .ok_or(CLOSED)?;
        Ok(*connection.debug.get_or_init(load))
    }

    /// Answer an event only while its original private Browser connection is still active.
    pub fn reply(&self, id: Uuid, message: Value) -> Result<(), String> {
        let connections = self.connections.lock().unwrap();
        if !connections.replies.contains_key(&id) {
            return Err(CLOSED.into());
        }
        self.send(json!({"type":"hydra-browser-callback","connectionId":id,"message":message}))
    }

    fn send(&self, message: Value) -> Result<(), String> {
        let data = browser_wire::encode(&self.token, message)
            .ok_or("Desktop Browser request exceeds the frame limit")?;
        self.outgoing
            .try_send(data)
            .map_err(|_| "Desktop Browser cannot accept another request".into())
    }

    fn connect(&self, session: &str) -> Arc<Connection> {
        let mut connections = self.connections.lock().unwrap();
        if let Some(existing) = connections.by_session.get(session) {
            return Arc::clone(existing);
        }
        let id = Uuid::new_v4();
        let (sender, lines) = async_mpsc::channel(8);
        let connection = Arc::new(Connection {
            id,
            debug: Default::default(),
            input: AsyncMutex::new(Input {
                ready: false,
                lines,
            }),
        });
        connections.replies.insert(id, (session.into(), sender));
        connections
            .by_session
            .insert(session.into(), Arc::clone(&connection));
        connection
    }

    fn disconnect(&self, id: Uuid) -> Result<(), String> {
        let callback = self.connections.lock().unwrap().remove(id);
        drop(callback);
        self.send(json!({"type":"hydra-browser-disconnect","connectionId":id}))
    }

    pub fn close(&self, session: &str) -> Result<bool, String> {
        let id = self
            .connections
            .lock()
            .unwrap()
            .by_session
            .get(session)
            .map(|connection| connection.id);
        if let Some(id) = id {
            self.disconnect(id)?;
        }
        Ok(id.is_some())
    }

    /// A check owns no Agent tab and must never change a session's active Browser connection.
    pub async fn check_preview(
        &self,
        root: &std::path::Path,
        path: &std::path::Path,
        config: super::deliverables::Config,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<()> {
        if *cancel.borrow() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Tool call canceled",
            ));
        }
        let id = Uuid::new_v4();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.connections.lock().unwrap().previews.insert(id, tx);
        let _pending = PendingPreview(self, id);
        self.send(
            json!({"type":"hydra-preview-check","connectionId":id,"root":root,"path":path,
            "timeoutMs":config.preview_timeout_ms,"settleMs":config.preview_settle_ms}),
        )
        .map_err(io::Error::other)?;
        let mut stop = cancel.clone();
        let timeout = Duration::from_millis(config.preview_timeout_ms);
        let line = tokio::select! {
            biased;
            _ = stop.wait_for(|canceled| *canceled) => {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Tool call canceled"));
            },
            reply = tokio::time::timeout(timeout, rx) => reply
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut,"Hydra Preview timed out before rendering."))?
                .map_err(|_| io::Error::other("Hydra Preview disconnected."))?,
        };
        if line["ok"] == true {
            return Ok(());
        }
        let reason = line["error"]
            .as_str()
            .unwrap_or("Desktop could not check the document.");
        Err(io::Error::other(format!("Hydra Preview failed for {}. {reason} Check script loading, console errors and rendered content. Fix the file and retry present.",path.display())))
    }

    pub async fn call(
        &self,
        session: &str,
        method: &str,
        args: Value,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, String> {
        if *cancel.borrow() {
            return Err("Browser tool canceled".into());
        }
        let connection = self.connect(session);
        let id = connection.id;
        let mut cancel = cancel.clone();
        let operation = async {
            let mut input = connection.input.lock().await;
            if !input.ready {
                let mut settings = json!({"ownerSession":session});
                if self.cef {
                    let (scripts, cdp) = *connection.debug.get_or_init(|| (false, false));
                    if scripts || cdp {
                        settings["debug"] = json!({"scripts":scripts,"cdp":cdp});
                    }
                }
                self.send(
                    json!({"type":"hydra-browser-connect","connectionId":id,"settings":settings}),
                )?;
                input.wait(|line| line["event"] == "ready").await?;
                input.ready = true;
            }
            let request = self.sequence.fetch_add(1, Ordering::Relaxed);
            let line = json!({"id":request,"method":method,"args":args}).to_string();
            self.send(json!({"type":"hydra-browser-line","connectionId":id,"line":line}))?;
            let mut response = input.wait(|line| line["id"] == request).await?;
            if response["ok"] == true {
                let mut result = response["result"].take();
                if method == "get_browser_state" {
                    if let Some(document) = result["document"]
                        .as_u64()
                        .map(|n| n.to_string())
                        .or_else(|| {
                            result["snapshotFingerprint"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                        })
                    {
                        result["snapshotFingerprint"] = format!("{id}:{document}").into();
                    }
                }
                return Ok(result);
            }
            Err(response["error"]
                .as_str()
                .unwrap_or("Desktop Browser action failed")
                .into())
        };
        let timeout = if self.cef {
            Duration::from_secs(60)
        } else {
            REQUEST_TIMEOUT
        };
        let result = tokio::select! {
            biased;
            _ = cancel.wait_for(|canceled| *canceled) => Err("Browser tool canceled".into()),
            result = tokio::time::timeout(timeout, operation) => {
                match result {
                    Ok(result) => return result,
                    Err(_) => Err("Desktop Browser took too long to answer".into()),
                }
            }
        };
        let _ = self.disconnect(id);
        result
    }
}

impl Connections {
    fn remove(&mut self, id: Uuid) -> Option<Callback> {
        if let Some((session, _)) = self.replies.remove(&id) {
            self.by_session.remove(&session);
        }
        self.callbacks.remove(&id)
    }
}

impl Input {
    async fn wait(&mut self, matches: impl Fn(&Value) -> bool) -> Result<Value, String> {
        while let Some(line) = self.lines.recv().await {
            if matches(&line) {
                return Ok(line);
            }
            if line["id"].is_null() {
                if let Some(error) = line["error"].as_str() {
                    return Err(error.into());
                }
            }
        }
        Err(CLOSED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn desktop() -> (Arc<Desktop>, mpsc::Receiver<Vec<u8>>) {
        let (outgoing, frames) = mpsc::sync_channel(32);
        (
            Arc::new(Desktop {
                cef: true,
                token: TOKEN.into(),
                outgoing,
                connections: Default::default(),
                #[cfg(windows)]
                textures: Default::default(),
                sequence: AtomicU64::new(1),
            }),
            frames,
        )
    }

    #[test]
    fn event_listener_reuses_the_current_connection_and_runs_outside_registry_lock() {
        let (desktop, frames) = desktop();
        let received = Arc::new(AtomicUsize::new(0));
        let counter = received.clone();
        let weak = Arc::downgrade(&desktop);
        let id = desktop
            .listen("session-a", |id| {
                Arc::new(move |event| {
                    assert_eq!(event["id"], 7);
                    let desktop = weak.upgrade().unwrap();
                    assert!(desktop.connections.try_lock().is_ok());
                    desktop
                        .reply(
                            id,
                            json!({"method":"page_agent_llm_response","args":{"callId":7}}),
                        )
                        .unwrap();
                    counter.fetch_add(1, Ordering::Relaxed);
                })
            })
            .unwrap();
        assert_eq!(
            desktop
                .listen("session-a", |_| panic!("listener must be reused"))
                .unwrap(),
            id
        );
        desktop.receive(
            json!({"type":"hydra-browser-event","connectionId":Uuid::new_v4(),"event":{"id":7}}),
        );
        assert_eq!(received.load(Ordering::Relaxed), 0);
        desktop.receive(json!({"type":"hydra-browser-event","connectionId":id,"event":{"id":7}}));
        assert_eq!(received.load(Ordering::Relaxed), 1);
        let frame = browser_wire::decode(TOKEN, &frames.recv().unwrap()).unwrap();
        assert_eq!(
            frame,
            json!({"type":"hydra-browser-callback","connectionId":id,
            "message":{"method":"page_agent_llm_response","args":{"callId":7}}})
        );
        desktop.close("session-a").unwrap();
        assert!(desktop.reply(id, json!({})).is_err());
        desktop.receive(json!({"type":"hydra-browser-event","connectionId":id,"event":{"id":7}}));
        assert_eq!(received.load(Ordering::Relaxed), 1);
        let next = desktop.listen("session-a", |_| Arc::new(|_| {})).unwrap();
        assert_ne!(next, id);
    }

    #[tokio::test]
    async fn preview_checks_are_isolated_from_active_tabs_and_retired_on_abort() {
        let (desktop, frames) = desktop();
        let tab = desktop.listen("chat", |_| Arc::new(|_| {})).unwrap();
        let (cancel, signal) = watch::channel(false);
        let config = super::super::deliverables::Config::parse(
            &super::super::deliverables::Config::defaults(),
        )
        .unwrap();
        let launch = || {
            let desktop = desktop.clone();
            let signal = signal.clone();
            tokio::spawn(async move {
                desktop
                    .check_preview("site".as_ref(), "site/index.html".as_ref(), config, &signal)
                    .await
            })
        };
        let next = || browser_wire::decode(TOKEN, &frames.try_recv().unwrap()).unwrap();
        for ok in [false, true] {
            let check = launch();
            tokio::task::yield_now().await;
            let request = next();
            assert_eq!(request["type"], "hydra-preview-check");
            assert_ne!(request["connectionId"], json!(tab));
            desktop.receive(
                json!({"type":"hydra-browser-line","connectionId":request["connectionId"],
                "line":json!({"ok":ok,"error":"Script error"}).to_string()}),
            );
            assert_eq!(check.await.unwrap().is_ok(), ok);
            assert!(desktop.connections.lock().unwrap().previews.is_empty());
        }
        for abort in [true, false] {
            let check = launch();
            tokio::task::yield_now().await;
            let request = next();
            if abort {
                check.abort();
                assert!(check.await.is_err());
            } else {
                cancel.send(true).unwrap();
                assert_eq!(
                    check.await.unwrap().unwrap_err().kind(),
                    io::ErrorKind::Interrupted
                );
            }
            assert_eq!(
                next(),
                json!({"type":"hydra-preview-cancel","connectionId":request["connectionId"]})
            );
            assert!(desktop.connections.lock().unwrap().previews.is_empty());
        }
        assert_eq!(desktop.listen("chat", |_| panic!()).unwrap(), tab);
    }

    struct ListenerOwner {
        port: std::sync::Weak<Desktop>,
        dropped: Arc<AtomicBool>,
    }

    impl Drop for ListenerOwner {
        fn drop(&mut self) {
            assert!(self.port.upgrade().unwrap().connections.try_lock().is_ok());
            self.dropped.store(true, Ordering::Release);
        }
    }

    #[test]
    fn disconnect_releases_listener_cancellation_owner_without_holding_the_registry() {
        for eof in [false, true] {
            let (desktop, _frames) = desktop();
            let dropped = Arc::new(AtomicBool::new(false));
            let owner = ListenerOwner {
                port: Arc::downgrade(&desktop),
                dropped: dropped.clone(),
            };
            let id = desktop
                .listen("session-a", |_| {
                    Arc::new(move |_| {
                        let _ = &owner;
                    })
                })
                .unwrap();
            if eof {
                desktop.read_parent(io::Cursor::new(Vec::<u8>::new()));
            } else {
                desktop.receive(json!({"type":"hydra-browser-close","connectionId":id}));
            }
            assert!(dropped.load(Ordering::Acquire));
            assert!(desktop.reply(id, Value::Null).is_err());
        }
    }
}
