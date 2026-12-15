//! Window-owned IPC and output buffers for the local desktop's native terminals.
use crate::session_windows;
use crate::terminal::{shell_command, Terminals};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tauri::{Manager, State, WebviewWindow, Wry};

const OUTPUT_CAP: usize = 1024 * 1024;
const MAX_READ: usize = 64 * 1024;

#[derive(Default)]
struct Output {
    bytes: VecDeque<u8>,
    finished: bool,
    code: Option<u32>,
}

type Streams = HashMap<String, Arc<Mutex<Output>>>;

#[derive(Default)]
struct Registry {
    ptys: Terminals,
    windows: HashMap<String, Streams>,
}

pub struct TerminalIpc {
    origin: String,
    start_directory: PathBuf,
    state: Mutex<Registry>,
    http: reqwest::Client,
}

pub fn initialize(app: &impl Manager<Wry>, origin: String, start_directory: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let remote = format!("{origin}/*");
    app.add_capability(json!({
        "identifier": "hydra-terminal",
        "local": false,
        "remote": { "urls": [remote] },
        "webviews": ["main", "session-popout-*"],
        "permissions": [
            "allow-terminal-start", "allow-terminal-write", "allow-terminal-resize",
            "allow-terminal-read", "allow-terminal-stop", "allow-terminal-list"
        ],
    }).to_string())?;
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()?;
    app.manage(TerminalIpc {
        origin, start_directory, state: Mutex::new(Registry::default()), http,
    });
    Ok(())
}

pub fn bridge(origin: &str) -> String {
    format!(
        "if (window.top === window && location.origin === {origin:?}) {{ {} }}",
        include_str!("terminal_bridge.js"),
    )
}

pub fn open_window(app: &impl Manager<Wry>, label: &str) -> tauri::Result<()> {
    let state = app.state::<TerminalIpc>();
    let mut registry = state.state.lock().map_err(|_| std::io::Error::other("terminal registry unavailable"))?;
    registry.windows.entry(label.to_owned()).or_default();
    Ok(())
}

impl TerminalIpc {
    fn check(&self, window: &WebviewWindow) -> Result<(), String> {
        if !session_windows::trusted(window, session_windows::host_url(window.app_handle())) {
            return Err("terminal not available to this window".into());
        }
        Ok(())
    }

    fn active_registry(&self, window: &WebviewWindow) -> Result<MutexGuard<'_, Registry>, String> {
        self.check(window)?;
        let registry = self.state.lock().map_err(|_| "terminal registry unavailable")?;
        if !registry.windows.contains_key(window.label()) {
            return Err("terminal window is closed".into());
        }
        Ok(registry)
    }

    pub(crate) async fn workspace_root(&self, id: &str) -> Result<PathBuf, String> {
        if id.is_empty() || id.len() > 256 {
            return Err("invalid workspace ID".into());
        }
        let response = self.http.post(format!("{}/api/workspace.list", self.origin))
            .json(&json!({ "type": "client-request", "rpcId": "desktop-terminal-root", "method": "workspace.list", "payload": {} }))
            .send().await.map_err(|_| "unable to read the Host workspace registry")?
            .error_for_status().map_err(|_| "Host rejected the workspace lookup")?
            .json::<Value>().await.map_err(|_| "invalid Host workspace response")?;
        let result = response.get("result").ok_or("invalid Host workspace response")?;
        if result.get("ok") != Some(&Value::Bool(true)) {
            return Err("Host rejected the workspace lookup".into());
        }
        let entries = result.pointer("/value/items").and_then(Value::as_array)
            .ok_or("invalid Host workspace response")?;
        entries.iter()
            .find(|item| item.get("workspaceId").and_then(Value::as_str) == Some(id))
            .and_then(|item| item.get("path")).and_then(Value::as_str)
            .map(PathBuf::from).ok_or_else(|| "workspace is not registered".into())
    }
}

#[derive(Deserialize)]
pub struct Size { cols: u16, rows: u16 }

#[derive(Serialize)]
pub struct Started { running: bool, created: bool }

#[derive(Serialize)]
pub struct ReadResult { bytes: Vec<u8>, exited: bool, code: Option<u32> }

#[derive(Serialize)]
pub struct Process {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pid: Option<u32>,
    shell: String,
}

#[tauri::command]
pub fn terminal_list(window: WebviewWindow, state: State<'_, TerminalIpc>) -> Result<Vec<Process>, String> {
    let mut registry = state.active_registry(&window)?;
    Ok(registry.ptys.list(window.label()).map_err(|error| error.to_string())?.into_iter()
        .map(|(id, pid, shell)| Process { id: id.into(), pid, shell: shell.into() }).collect())
}

#[tauri::command]
pub async fn terminal_start(window: WebviewWindow, state: State<'_, TerminalIpc>, terminal_id: String,
    size: Size, workspace_id: Option<String>, cwd: Option<PathBuf>) -> Result<Started, String> {
    state.check(&window)?;
    #[cfg(windows)]
    let wsl = window.try_state::<crate::wsl_host::Environment>();
    let root = match workspace_id.as_deref() {
        Some(id) => {
            let root = state.workspace_root(id).await?;
            #[cfg(windows)]
            let root = match &wsl {
                Some(wsl) => wsl.windows_path(&root).map_err(|error| error.to_string())?,
                None => root,
            };
            root
        }
        None => state.start_directory.clone(),
    };
    #[cfg(windows)]
    let cwd = if let Some(wsl) = &wsl {
        cwd.map(|path| wsl.windows_path(&path)).transpose().map_err(|error| error.to_string())?
    } else {
        cwd
    };
    let shell = crate::native_preferences::terminal_shell(&window)?;
    let command = |cwd: &Path| {
        #[cfg(windows)]
        if let Some(wsl) = &wsl {
            return Ok(wsl.shell(&root, cwd)?);
        }
        let mut command = shell_command(shell.as_deref());
        command.cwd(cwd);
        Ok(command)
    };
    // A workspace lookup may outlive a window. Check its registration under the creation lock.
    let mut registry = state.active_registry(&window)?;
    let owner = window.label();
    let reader = registry.ptys.start(owner, &terminal_id, workspace_id.as_deref(), &root, cwd.as_deref(), command,
        size.cols, size.rows).map_err(|error| error.to_string())?;
    let created = reader.is_some();
    if let Some(mut reader) = reader {
        let output = Arc::new(Mutex::new(Output::default()));
        registry.windows.get_mut(owner).expect("active terminal window").insert(terminal_id, output.clone());
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(count) = reader.read(&mut buf) {
                if count == 0 { break; }
                let Ok(mut stream) = output.lock() else { return };
                if stream.bytes.len() + count > OUTPUT_CAP {
                    let drop_count = stream.bytes.len() + count - OUTPUT_CAP;
                    stream.bytes.drain(..drop_count);
                }
                stream.bytes.extend(&buf[..count]);
            }
            if let Ok(mut stream) = output.lock() {
                stream.finished = true;
            }
        });
    }
    Ok(Started { running: true, created })
}

#[tauri::command]
pub fn terminal_read(window: WebviewWindow, state: State<'_, TerminalIpc>, terminal_id: String) -> Result<ReadResult, String> {
    let mut registry = state.active_registry(&window)?;
    let Registry { ptys, windows } = &mut *registry;
    let owner = window.label();
    let streams = windows.get_mut(owner).expect("active terminal window");
    let Some(stream) = streams.get(&terminal_id).cloned() else {
        return Ok(ReadResult { bytes: vec![], exited: false, code: None });
    };
    let status = ptys.get(owner, &terminal_id)
        .map(|term| term.try_wait()).transpose().map_err(|error| error.to_string())?.flatten();
    #[cfg(windows)]
    if status.is_some() {
        // ConPTY closes its output pipe only after its owner is released; keep the reader unlocked.
        ptys.stop(owner, &terminal_id).map_err(|error| error.to_string())?;
    }
    let mut output = stream.lock().map_err(|_| "terminal output unavailable")?;
    if let Some(status) = status {
        output.code = Some(status.exit_code());
    }
    let count = output.bytes.len().min(MAX_READ);
    let bytes = output.bytes.drain(..count).collect();
    let code = output.code;
    let exited = code.is_some() && output.finished && output.bytes.is_empty();
    if exited {
        ptys.stop(owner, &terminal_id).map_err(|error| error.to_string())?;
        streams.remove(&terminal_id);
    }
    Ok(ReadResult { bytes, exited, code })
}

#[tauri::command]
pub async fn terminal_write(window: WebviewWindow, state: State<'_, TerminalIpc>, terminal_id: String, data: String) -> Result<(), String> {
    let mut registry = state.active_registry(&window)?;
    if let Some(term) = registry.ptys.get(window.label(), &terminal_id) {
        term.write(data.as_bytes()).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn terminal_resize(window: WebviewWindow, state: State<'_, TerminalIpc>, terminal_id: String, size: Size) -> Result<(), String> {
    let mut registry = state.active_registry(&window)?;
    if let Some(term) = registry.ptys.get(window.label(), &terminal_id) {
        term.resize(size.cols, size.rows).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn terminal_stop(window: WebviewWindow, state: State<'_, TerminalIpc>, terminal_id: String) -> Result<(), String> {
    let mut registry = state.active_registry(&window)?;
    let owner = window.label();
    registry.ptys.stop(owner, &terminal_id).map_err(|error| error.to_string())?;
    registry.windows.get_mut(owner).expect("active terminal window").remove(&terminal_id);
    Ok(())
}

pub fn close_window(app: &impl Manager<Wry>, label: &str) {
    if let Some(state) = app.try_state::<TerminalIpc>() {
        if let Ok(mut registry) = state.state.lock() {
            registry.windows.remove(label);
            registry.ptys.close_window(label);
        }
    }
}
