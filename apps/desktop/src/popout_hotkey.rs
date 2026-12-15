//! Global new-chat shortcut and the workspace context of its window.
use crate::{native_preferences, session_windows};
#[cfg(target_os = "linux")]
use ashpd::desktop::{
    global_shortcuts::{GlobalShortcuts, NewShortcut},
    Session,
};
#[cfg(target_os = "linux")]
use futures_util::StreamExt;
#[cfg(target_os = "linux")]
use gtk::prelude::*;
#[cfg(target_os = "linux")]
use std::time::Duration;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};
use tauri::{async_runtime, AppHandle, Manager, WebviewWindow, Wry};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

const INVALID: &str = "Use a modifier and a letter, digit, function key, or Space for the hotkey";
static NEXT_BINDING: AtomicU64 = AtomicU64::new(1);

enum Backend {
    Native,
    #[cfg(target_os = "linux")]
    Portal,
    Unavailable,
}

enum Handle {
    Native(Shortcut),
    #[cfg(target_os = "linux")]
    Portal {
        session: Session<GlobalShortcuts>,
        listener: async_runtime::JoinHandle<()>,
    },
}

struct Binding {
    chord: String,
    trigger: String,
    id: u64,
    handle: Handle,
}

impl Binding {
    async fn release(&self, app: &AppHandle<Wry>) -> Result<(), String> {
        match &self.handle {
            Handle::Native(shortcut) => app
                .global_shortcut()
                .unregister(*shortcut)
                .map_err(|error| error.to_string()),
            #[cfg(target_os = "linux")]
            Handle::Portal { session, listener } => {
                tokio::time::timeout(Duration::from_secs(5), session.close())
                    .await
                    .map_err(|_| "The shortcut portal did not release the binding")?
                    .map_err(|error| error.to_string())?;
                listener.abort();
                Ok(())
            }
        }
    }
}

pub struct PopoutHotkeys {
    backend: Backend,
    binding: async_runtime::Mutex<Option<Binding>>,
    active: AtomicU64,
    projects: Mutex<HashMap<String, String>>,
}

pub fn initialize(app: &AppHandle<Wry>) {
    #[cfg(target_os = "linux")]
    let display = gtk::gdk::Display::default().map(|display| display.type_().name().to_owned());
    #[cfg(target_os = "linux")]
    let backend = match display.as_deref() {
        Some("GdkX11Display") => native_backend(app),
        Some("GdkWaylandDisplay") => Backend::Portal,
        _ => Backend::Unavailable,
    };
    #[cfg(not(target_os = "linux"))]
    let backend = native_backend(app);
    app.manage(PopoutHotkeys {
        backend,
        binding: Default::default(),
        active: Default::default(),
        projects: Default::default(),
    });
}

fn native_backend(app: &AppHandle<Wry>) -> Backend {
    match app.plugin(tauri_plugin_global_shortcut::Builder::new().build()) {
        Ok(()) => Backend::Native,
        Err(error) => {
            eprintln!("hydra desktop: global shortcuts unavailable: {error}");
            Backend::Unavailable
        }
    }
}

/// Normalize legacy Electron accelerators and use XKB base keys for portals.
fn accelerator(input: &str, mac: bool) -> Result<(String, String), &'static str> {
    if input.len() > 128 {
        return Err(INVALID);
    }
    let mut parts = input.rsplit('+');
    let key = parts.next().ok_or(INVALID)?.to_ascii_lowercase();
    let symbol = match key.as_str() {
        "space" => "Space".to_owned(),
        key if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => {
            key.to_ascii_uppercase()
        }
        key if key.strip_prefix('f').is_some_and(|number| {
            number
                .parse::<u8>()
                .is_ok_and(|number| (1..=24).contains(&number) && key == format!("f{number}"))
        }) =>
        {
            key.to_ascii_uppercase()
        }
        _ => return Err(INVALID),
    };
    let mut modifiers = [false; 4];
    for part in parts {
        let position = match part.to_ascii_lowercase().as_str() {
            "commandorcontrol" => {
                if mac {
                    3
                } else {
                    0
                }
            }
            "control" | "ctrl" => 0,
            "alt" | "option" => 1,
            "shift" => 2,
            "super" | "command" => 3,
            _ => return Err(INVALID),
        };
        modifiers[position] = true;
    }
    if !modifiers.contains(&true) {
        return Err(INVALID);
    }
    let join = |names: [&str; 4], key: &str| {
        names
            .into_iter()
            .zip(modifiers)
            .filter_map(|(name, present)| present.then_some(name))
            .chain(std::iter::once(key))
            .collect::<Vec<_>>()
            .join("+")
    };
    let xkb = if symbol.len() == 1 || symbol == "Space" {
        &key
    } else {
        &symbol
    };
    Ok((
        join(
            [
                "Ctrl",
                "Alt",
                "Shift",
                if mac { "Command" } else { "Super" },
            ],
            &symbol,
        ),
        join(["CTRL", "ALT", "SHIFT", "LOGO"], xkb),
    ))
}

pub async fn replace(app: &AppHandle<Wry>, value: &str) -> Result<Option<String>, String> {
    let state = app.state::<PopoutHotkeys>();
    let mut binding = state.binding.lock().await;
    let next = if value.is_empty() {
        None
    } else {
        let (chord, _portal_trigger) = accelerator(value, cfg!(target_os = "macos"))?;
        if let Some(old) = binding.as_ref().filter(|old| old.chord == chord) {
            return Ok(Some(old.trigger.clone()));
        }
        let id = NEXT_BINDING.fetch_add(1, Ordering::Relaxed);
        let (handle, trigger) = match state.backend {
            Backend::Native => {
                let key: Shortcut = chord.parse().map_err(|_| INVALID)?;
                app.global_shortcut()
                    .on_shortcut(key, move |app, _, event| {
                        if event.state() == ShortcutState::Pressed {
                            activate(app, id);
                        }
                    })
                    .map_err(|error| format!("Could not register hotkey: {error}"))?;
                (Handle::Native(key), chord.clone())
            }
            #[cfg(target_os = "linux")]
            Backend::Portal => portal_binding(app, id, &_portal_trigger).await?,
            Backend::Unavailable => {
                return Err("Global shortcuts are unavailable on this display".into())
            }
        };
        Some(Binding {
            chord,
            trigger,
            id,
            handle,
        })
    };
    if let Some(old) = binding.as_ref() {
        if let Err(error) = old.release(app).await {
            if let Some(next) = next {
                let _ = next.release(app).await;
            }
            return Err(format!("Could not release the previous hotkey: {error}"));
        }
    }
    state.active.store(
        next.as_ref().map_or(0, |binding| binding.id),
        Ordering::Release,
    );
    let trigger = next.as_ref().map(|binding| binding.trigger.clone());
    *binding = next;
    Ok(trigger)
}

#[cfg(target_os = "linux")]
async fn portal_binding(
    app: &AppHandle<Wry>,
    id: u64,
    xkb: &str,
) -> Result<(Handle, String), String> {
    let portal = tokio::time::timeout(Duration::from_secs(5), GlobalShortcuts::new())
        .await
        .map_err(|_| "The global shortcut portal did not respond")?
        .map_err(|error| error.to_string())?;
    let session = tokio::time::timeout(
        Duration::from_secs(5),
        portal.create_session(Default::default()),
    )
    .await
    .map_err(|_| "The global shortcut portal could not start a session")?
    .map_err(|error| error.to_string())?;
    let result = bind_portal(app, id, xkb, &portal, &session).await;
    match result {
        Ok((listener, trigger)) => Ok((Handle::Portal { session, listener }, trigger)),
        Err(error) => {
            let _ = tokio::time::timeout(Duration::from_secs(5), session.close()).await;
            Err(error)
        }
    }
}

#[cfg(target_os = "linux")]
async fn bind_portal(
    app: &AppHandle<Wry>,
    id: u64,
    xkb: &str,
    portal: &GlobalShortcuts,
    session: &Session<GlobalShortcuts>,
) -> Result<(async_runtime::JoinHandle<()>, String), String> {
    // The portal may restore assignments by shortcut ID. Use a different ID for a different preferred key.
    let shortcut_id = format!("new-chat-{}", xkb.replace('+', "-").to_ascii_lowercase());
    let shortcuts =
        [NewShortcut::new(&shortcut_id, "Open a new Hydra chat").preferred_trigger(xkb)];
    let mut events = portal
        .receive_activated()
        .await
        .map_err(|error| error.to_string())?;
    let request = tokio::time::timeout(
        Duration::from_secs(120),
        portal.bind_shortcuts(session, &shortcuts, None, Default::default()),
    )
    .await
    .map_err(|_| "The global shortcut approval timed out")?
    .map_err(|error| error.to_string())?;
    let response = request
        .response()
        .map_err(|error| format!("Shortcut assignment was not accepted: {error}"))?;
    let trigger = response
        .shortcuts()
        .iter()
        .find(|shortcut| shortcut.id() == shortcut_id)
        .map(|shortcut| shortcut.trigger_description())
        .filter(|description| !description.is_empty())
        .ok_or("The portal did not assign a key to the shortcut")?
        .to_owned();
    let session_path = serde_json::to_value(session).map_err(|error| error.to_string())?;
    let session_path = session_path
        .as_str()
        .ok_or("Invalid shortcut session path")?
        .to_owned();
    let app = app.clone();
    let listener = async_runtime::spawn(async move {
        while let Some(event) = events.next().await {
            if event.shortcut_id() == shortcut_id && event.session_handle().as_str() == session_path
            {
                activate(&app, id);
            }
        }
    });
    Ok((listener, trigger))
}

pub fn set_project(window: &WebviewWindow, workspace: Option<String>) -> Result<(), String> {
    let state = window.state::<PopoutHotkeys>();
    let mut projects = state
        .projects
        .lock()
        .map_err(|_| "workspace selection unavailable")?;
    if let Some(workspace) = workspace {
        if workspace.is_empty() || workspace.len() > 256 || workspace.contains('\0') {
            return Err("Invalid workspace selection".into());
        }
        projects.insert(window.label().to_owned(), workspace);
    } else {
        projects.remove(window.label());
    }
    Ok(())
}

pub fn close_window(app: &AppHandle<Wry>, label: &str) {
    if let Some(state) = app.try_state::<PopoutHotkeys>() {
        if let Ok(mut projects) = state.projects.lock() {
            projects.remove(label);
        }
    }
}

fn activate(app: &AppHandle<Wry>, id: u64) {
    let state = app.state::<PopoutHotkeys>();
    if state.active.load(Ordering::Acquire) != id {
        return;
    }
    let workspace = if native_preferences::standalone_chat(app) {
        None
    } else {
        let windows = app.webview_windows();
        let focused = windows
            .values()
            .find(|window| window.is_focused().unwrap_or(false))
            .map(|window| window.label());
        state.projects.lock().ok().and_then(|projects| {
            shortcut_workspace(&projects, focused, windows.keys().map(String::as_str))
        })
    };
    let app = app.clone();
    async_runtime::spawn(async move {
        if let Err(error) = session_windows::create_popout(&app, workspace).await {
            eprintln!("hydra desktop: new chat shortcut failed: {error}");
        }
    });
}

fn shortcut_workspace<'a>(
    projects: &HashMap<String, String>,
    focused: Option<&str>,
    labels: impl Iterator<Item = &'a str>,
) -> Option<String> {
    focused
        .and_then(|label| projects.get(label))
        .or_else(|| {
            // Electron promotes the earliest remaining pop-out when the main window closes.
            let primary = labels
                .filter_map(|label| {
                    let order = if label == "main" {
                        0
                    } else {
                        label.strip_prefix("session-popout-")?.parse::<u64>().ok()?
                    };
                    Some((order, label))
                })
                .min_by_key(|(order, _)| *order)?;
            projects.get(primary.1)
        })
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_electron_aliases_for_desktop_platforms() {
        assert_eq!(
            accelerator("Option+CommandOrControl+J", false).unwrap(),
            ("Ctrl+Alt+J".into(), "CTRL+ALT+j".into())
        );
        assert_eq!(
            accelerator("Command+Shift+F24", false).unwrap(),
            ("Shift+Super+F24".into(), "SHIFT+LOGO+F24".into())
        );
        assert_eq!(accelerator("Alt+Space", false).unwrap().1, "ALT+space");
        assert_eq!(
            accelerator("Option+CommandOrControl+J", true).unwrap().0,
            "Alt+Command+J"
        );
        assert_eq!(
            accelerator("Control+CommandOrControl+J", true).unwrap().0,
            "Ctrl+Command+J"
        );
        for invalid in ["F4", "Ctrl", "Ctrl++A", "Ctrl+F25", "Ctrl+F01", "Ctrl+Tab"] {
            assert!(accelerator(invalid, false).is_err(), "{invalid}");
        }
    }

    #[test]
    fn uses_focused_context_or_the_earliest_remaining_window() {
        let projects = HashMap::from([
            ("main".into(), "main-workspace".into()),
            ("session-popout-9".into(), "first-workspace".into()),
            ("session-popout-10".into(), "second-workspace".into()),
        ]);
        let popouts = ["session-popout-10", "session-popout-9"];
        for (focused, open, expected) in [
            (
                Some("session-popout-10"),
                &["main", popouts[0]][..],
                "second-workspace",
            ),
            (None, &["session-popout-9", "main"][..], "main-workspace"),
            (None, &popouts[..], "first-workspace"),
        ] {
            assert_eq!(
                shortcut_workspace(&projects, focused, open.iter().copied()).as_deref(),
                Some(expected)
            );
        }
    }
}
