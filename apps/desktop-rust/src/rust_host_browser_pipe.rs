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

pub(super) struct Desktop {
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
}

struct Connection {
    id: Uuid,
    input: AsyncMutex<Input>,
}

struct Input {
    ready: bool,
    lines: async_mpsc::Receiver<Value>,
}

impl Desktop {
    pub fn from_env() -> io::Result<Option<Arc<Self>>> {
        if env::var_os("HYDRA_DESKTOP_BROWSER_BRIDGE").as_deref()
            != Some(std::ffi::OsStr::new("stdio"))
        {
            return Ok(None);
        }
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
            port.upgrade().is_some_and(|port| port.send(message).is_ok())
        });
        self.textures.set(hub).map_err(|_| io::Error::other("shared texture bridge already mounted"))?;
        if env::var("HYDRA_RUST_SHARED_TEXTURE_SMOKE").as_deref() == Ok("1") {
            let hub = self.shared_texture().expect("just mounted");
            let port = Arc::downgrade(self);
            tokio::spawn(async move {
                let result = super::shared_texture_smoke::run(hub).await;
                if let Some(port) = port.upgrade() {
                    let _ = port.send(json!({"type":"hydra-texture-smoke-result","ok": result.is_ok(),
                        "detail": result.unwrap_or_else(|error| Value::String(error.to_string()))}));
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
        *self.connections.lock().unwrap() = Connections::default();
    }

    fn receive(&self, message: Value) {
        #[cfg(windows)]
        if message["type"].as_str().is_some_and(|kind| kind.starts_with("hydra-texture-")) {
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
        let mut connections = self.connections.lock().unwrap();
        let Some((_, sender)) = connections.replies.get(&id) else {
            return;
        };
        let line = match message["type"].as_str() {
            Some("hydra-browser-line") => message["line"]
                .as_str()
                .and_then(|line| serde_json::from_str(line).ok()),
            Some("hydra-browser-error") => Some(json!({"error":message["error"]})),
            Some("hydra-browser-close") => {
                connections.remove(id);
                return;
            }
            _ => None,
        };
        if let Some(line) = line {
            if sender.try_send(line).is_err() {
                connections.remove(id);
            }
        }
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
        self.connections.lock().unwrap().remove(id);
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
                self.send(json!({"type":"hydra-browser-connect","connectionId":id,
                    "settings":{"ownerSession":session}}))?;
                input.wait(|line| line["event"] == "ready").await?;
                input.ready = true;
            }
            let request = self.sequence.fetch_add(1, Ordering::Relaxed);
            let line = json!({"id":request,"method":method,"args":args}).to_string();
            self.send(json!({"type":"hydra-browser-line","connectionId":id,"line":line}))?;
            let response = input.wait(|line| line["id"] == request).await?;
            if response["ok"] == true {
                return Ok(response["result"].clone());
            }
            Err(response["error"]
                .as_str()
                .unwrap_or("Desktop Browser action failed")
                .into())
        };
        let result = tokio::select! {
            biased;
            _ = cancel.wait_for(|canceled| *canceled) => Err("Browser tool canceled".into()),
            result = tokio::time::timeout(REQUEST_TIMEOUT, operation) => {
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
    fn remove(&mut self, id: Uuid) {
        if let Some((session, _)) = self.replies.remove(&id) {
            self.by_session.remove(&session);
        }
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
