//! Native/WSL controls for the verified desktop renderer.
use crate::{environment::{self, Store, NATIVE}, session_windows, wsl_host};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::{AppHandle, Manager, State, WebviewWindow, Wry};
use tokio::{sync::Mutex, task::JoinSet};

#[derive(Serialize)]
struct Choice {
    value: String,
    label: String,
    ready: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}

impl Choice {
    fn for_distro(distro: &str, ready: bool) -> Self {
        Self {
            value: format!("wsl:{distro}"),
            label: format!("WSL · {distro}"),
            ready,
            reason: (!ready).then_some("Install the matching Hydra CLI and a supported Node.js in this distro"),
        }
    }
}

struct Catalog {
    choices: Vec<Choice>,
    reason: Option<&'static str>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            choices: vec![Choice { value: NATIVE.into(), label: "Native".into(), ready: true, reason: None }],
            reason: None,
        }
    }
}

impl Catalog {
    async fn load() -> Result<Self, String> {
        let mut catalog = Self::default();
        let distros = match wsl_host::installed().await {
            Ok(distros) if !distros.is_empty() => distros,
            _ => {
                catalog.reason = Some("No WSL distributions are available");
                return Ok(catalog);
            }
        };
        let mut checks = JoinSet::new();
        for distro in distros {
            checks.spawn(async move {
                let ready = wsl_host::probe(&distro).await.is_ok();
                Choice::for_distro(&distro, ready)
            });
        }
        while let Some(choice) = checks.join_next().await {
            catalog.choices.push(choice.map_err(|error| error.to_string())?);
        }
        catalog.choices[1..].sort_by(|first, second| first.label.cmp(&second.label));
        Ok(catalog)
    }
}

pub struct DesktopEnvironment {
    store: Arc<Store>,
    catalog: Mutex<Catalog>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Request {
    Status,
    Select { value: String },
}

pub(crate) fn initialize(app: &impl Manager<Wry>, origin: &str, store: Arc<Store>) -> tauri::Result<()> {
    app.add_capability(json!({
        "identifier": "hydra-desktop-environment",
        "local": false,
        "remote": { "urls": [format!("{origin}/*")] },
        "webviews": ["main", "session-popout-*"],
        "permissions": ["allow-desktop-environment"],
    }).to_string())?;
    app.manage(DesktopEnvironment { store, catalog: Mutex::default() });
    Ok(())
}

pub(crate) fn bridge(app: &AppHandle<Wry>) -> &'static str {
    if app.try_state::<DesktopEnvironment>().is_some() {
        include_str!("environment_bridge.js")
    } else {
        ""
    }
}

#[tauri::command]
pub async fn desktop_environment(
    window: WebviewWindow,
    state: State<'_, DesktopEnvironment>,
    request: Request,
) -> Result<Value, String> {
    let verified = || session_windows::trusted(&window, session_windows::host_url(window.app_handle()));
    if !verified() {
        return Err("The environment controls are unavailable to this window".into());
    }
    let mut catalog = state.catalog.lock().await;
    match request {
        Request::Status => *catalog = Catalog::load().await?,
        Request::Select { value } => {
            let checked = if let Some(distro) = environment::distro(&value).map_err(|error| error.to_string())? {
                wsl_host::probe(distro).await.map_err(|_| {
                    "This distro needs the matching Hydra CLI and a supported Node.js on its login-shell PATH"
                })?;
                Some(Choice::for_distro(distro, true))
            } else {
                None
            };
            if !verified() {
                return Err("The environment controls are unavailable to this window".into());
            }
            state.store.select(&value).map_err(|error| error.to_string())?;
            if let Some(checked) = checked {
                catalog.choices.retain(|choice| choice.value != checked.value);
                catalog.choices.push(checked);
                catalog.choices[1..].sort_by(|first, second| first.label.cmp(&second.label));
                catalog.reason = None;
            }
        }
    }
    let record = state.store.snapshot().map_err(|error| error.to_string())?;
    let mut status = json!({ "active": record.active, "selected": record.selected, "choices": catalog.choices });
    if let Some(reason) = catalog.reason {
        status["reason"] = json!(reason);
    }
    Ok(status)
}
