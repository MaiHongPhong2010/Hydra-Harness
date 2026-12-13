//! Run private HTML delivery checks on isolated WebView2 children without exposing a page IPC endpoint.

use super::{control, file_preview, protect_host_requests, Browser, Signals};
use crate::{browser_pipe::Replies, session_windows};
use hydra_desktop_rust::files::WorkspaceFiles;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, WebviewWindow};
use tokio::sync::oneshot;
use wry::{
    dpi::{LogicalPosition, LogicalSize},
    NewWindowResponse, PermissionResponse, Rect, WebContext, WebView, WebViewBuilder,
};

thread_local! {
    static CHECKS: RefCell<HashMap<String, Check>> = RefCell::default();
}

struct Check {
    window: String,
    replies: Replies,
    key: String,
    renderer: Option<Rc<Renderer>>,
    signals: Rc<Signals>,
}

struct Renderer {
    view: WebView,
    _context: WebContext,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    root: PathBuf,
    path: PathBuf,
    timeout_ms: u64,
    settle_ms: u64,
}

/// Only authenticated supervisor frames reach this dispatcher; frontend commands cannot request a check.
pub(super) fn receive(app: &AppHandle, replies: &Replies, frame: &Value) -> bool {
    let kind = frame["type"].as_str();
    if !matches!(kind, Some("hydra-preview-check" | "hydra-preview-cancel")) {
        return false;
    }
    let Some(id) = frame["connectionId"]
        .as_str()
        .filter(|id| uuid::Uuid::parse_str(id).is_ok())
    else {
        return true;
    };
    if kind == Some("hydra-preview-cancel") {
        finish(id, Err("HTML preview check was canceled."));
        return true;
    }
    if CHECKS.with_borrow(|checks| checks.contains_key(id)) {
        return true;
    }
    let request = serde_json::from_value::<Request>(frame.clone());
    let result = request
        .map_err(|_| "Invalid HTML preview check request.")
        .and_then(|request| start(app, replies, id, request));
    if let Err(error) = result {
        control::send(replies, id, json!({"ok":false,"error":error}));
    }
    true
}

fn start(
    app: &AppHandle,
    replies: &Replies,
    id: &str,
    request: Request,
) -> Result<(), &'static str> {
    if !request.root.is_absolute()
        || !request.path.is_absolute()
        || request.timeout_ms == 0
        || request.settle_ms == 0
        || request.settle_ms >= request.timeout_ms
        || !request
            .path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| {
                value.eq_ignore_ascii_case("html") || value.eq_ignore_ascii_case("htm")
            })
    {
        return Err("Invalid HTML preview check request.");
    }
    let timeout = Duration::from_millis(request.timeout_ms);
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or("Invalid HTML preview check timeout.")?;
    let workspace = WorkspaceFiles::open(request.root.clone())
        .map_err(|_| "HTML preview file is unavailable.")?;
    let _file = workspace
        .open_confined(&request.path)
        .map_err(|_| "HTML preview file is unavailable.")?;
    let window = app
        .get_webview_window("main")
        .filter(|window| session_windows::trusted(window, session_windows::host_url(app)))
        .ok_or("HTML preview check needs an open Hydra Desktop window.")?;
    let browser = window.state::<Browser>();
    if !browser.recovery {
        return Err("HTML preview checking is unavailable in this Desktop.");
    }
    let profile = browser.preview_profile().map_err(|_| "HTML preview profile is unavailable.")?;
    let preview = file_preview::Preview::open(request.root, &request.path, profile)
        .map_err(|_| "HTML preview file or reviewed scripts are unavailable.")?;
    let signals = Rc::new(Signals::default());
    let key = format!("__hydra_preview_{}", uuid::Uuid::new_v4().simple());
    CHECKS.with_borrow_mut(|checks| {
        checks.insert(
            id.into(),
            Check {
                window: window.label().into(),
                replies: replies.clone(),
                key: key.clone(),
                renderer: None,
                signals: Rc::clone(&signals),
            },
        )
    });
    let built = build(&window, &browser, &preview, &key, signals);
    let attached = match built {
        Ok((view, context)) => {
            let mut renderer = Some(Rc::new(Renderer {
                view,
                _context: context,
            }));
            let attached = CHECKS.with_borrow_mut(|checks| {
                let Some(check) = checks.get_mut(id) else {
                    return false;
                };
                check.renderer = renderer.take();
                true
            });
            // WebView2 destruction can reenter window handlers, so release the registry first.
            drop(renderer);
            attached
        }
        Err(error) => {
            finish(id, Err(error));
            return Ok(());
        }
    };
    if !attached {
        return Ok(());
    }
    let app = app.clone();
    let id = id.to_owned();
    tauri::async_runtime::spawn(async move {
        run(app, id, deadline, Duration::from_millis(request.settle_ms)).await;
    });
    Ok(())
}

fn build(
    window: &WebviewWindow,
    browser: &Browser,
    preview: &file_preview::Preview,
    key: &str,
    signals: Rc<Signals>,
) -> Result<(WebView, WebContext), &'static str> {
    let mut context = WebContext::new(Some(browser.profile.clone()));
    let document = preview.url.clone();
    let script = format!(
        "{}({})",
        include_str!("browser_preview_check.js"),
        json!(key)
    );
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_incognito(true)
        .with_visible(true)
        .with_focused(false)
        // IsVisible=false suspends animation frames. A clipped child exercises real rendering without painting the UI.
        .with_bounds(Rect {
            position: LogicalPosition::new(-10000, -10000).into(),
            size: LogicalSize::new(960, 640).into(),
        })
        .with_devtools(false)
        .with_general_autofill_enabled(false)
        .with_initialization_script(script)
        .with_navigation_handler(move |address| {
            tauri::Url::parse(&address).is_ok_and(|url| url.origin() == document.origin()
                && url.path() == document.path() && url.query() == document.query())
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_download_started_handler(|_, _| false);
    let view = preview
        .install(builder)
        .build_as_child(window)
        .map_err(|_| "HTML preview renderer could not start.")?;
    protect_host_requests(
        &view,
        browser.host.clone(),
        signals,
        Some(preview.url.clone()),
        Some(preview.clone()),
    )
    .map_err(|_| "HTML preview resource protection could not start.")?;
    view.load_url(preview.url.as_str())
        .map_err(|_| "HTML preview document could not load.")?;
    Ok((view, context))
}

#[derive(Default, Deserialize)]
struct Observation {
    ready: bool,
    script: bool,
    rejection: bool,
    resource: bool,
    csp: bool,
    context: bool,
    canvas: bool,
    content: bool,
}

impl Observation {
    fn error(&self) -> Option<&'static str> {
        if self.csp {
            Some("HTML preview blocked a resource under its Content Security Policy. Fix or bundle the dependency.")
        } else if self.resource {
            Some("HTML preview could not load a referenced resource. Check its path or bundle the dependency.")
        } else if self.script {
            Some("HTML preview reported a JavaScript error. Fix the script and retry present.")
        } else if self.rejection {
            Some("HTML preview reported an unhandled promise rejection. Fix the asynchronous operation and retry present.")
        } else if self.context {
            Some("HTML preview could not create a canvas rendering context.")
        } else {
            None
        }
    }

    fn rendered(&self) -> Result<(), &'static str> {
        if self.canvas {
            Err("HTML preview has a visible canvas with no drawing. Render the scene before presenting it.")
        } else if !self.content {
            Err("HTML preview has no visible document content.")
        } else {
            Ok(())
        }
    }
}

async fn run(app: AppHandle, id: String, deadline: Instant, settle: Duration) {
    let mut ready_since = None;
    let result = loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break Err("HTML preview check timed out before rendering settled.");
        };
        let (send, receive) = oneshot::channel();
        let request = id.clone();
        if app
            .run_on_main_thread(move || sample(&request, send))
            .is_err()
        {
            break Err("HTML preview Desktop window has closed.");
        }
        let observation = match tokio::time::timeout(remaining, receive).await {
            Ok(Ok(Some(observation))) => observation,
            Ok(Ok(None)) => return,
            _ => break Err("HTML preview check timed out before rendering settled."),
        };
        if let Some(error) = observation.error() {
            break Err(error);
        }
        if observation.ready {
            let since = ready_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= settle {
                break observation.rendered();
            }
        } else {
            ready_since = None;
        }
        tokio::time::sleep(Duration::from_millis(100).min(remaining)).await;
    };
    let _ = app.run_on_main_thread(move || finish(&id, result));
}

fn sample(id: &str, send: oneshot::Sender<Option<Observation>>) {
    let data = CHECKS.with_borrow(|checks| {
        checks.get(id).and_then(|check| {
            check.renderer.as_ref().map(|renderer| {
                let script = format!(
                    "typeof window[{key}] === 'function' ? window[{key}]() : null",
                    key = json!(check.key)
                );
                (
                    Rc::clone(renderer),
                    script,
                    check.signals.blocked_host_request.get(),
                )
            })
        })
    });
    let Some((renderer, script, blocked)) = data else {
        let _ = send.send(None);
        return;
    };
    // Evaluation can pump native callbacks, so the registry borrow ends before entering WebView2.
    let send = std::sync::Mutex::new(Some(send));
    let callback = move |text: String| {
        if let Some(send) = send.lock().unwrap().take() {
            let observation = serde_json::from_str::<Observation>(&text).unwrap_or_default();
            let _ = send.send(Some(Observation {
                resource: observation.resource || blocked,
                ..observation
            }));
        }
    };
    // A retained renderer also survives cancellation reentered while WebView2 accepts evaluation.
    let _ = renderer
        .view
        .evaluate_script_with_callback(&script, callback);
}

fn finish(id: &str, result: Result<(), &'static str>) {
    let check = CHECKS.with_borrow_mut(|checks| checks.remove(id));
    if let Some(check) = check {
        control::send(
            &check.replies,
            id,
            match result {
                Ok(()) => json!({"ok":true}),
                Err(error) => json!({"ok":false,"error":error}),
            },
        );
        drop(check);
    }
}

pub(super) fn forget_window(label: &str) {
    let ids = CHECKS.with_borrow(|checks| {
        checks
            .iter()
            .filter(|(_, check)| check.window == label)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>()
    });
    for id in ids {
        finish(&id, Err("HTML preview Desktop window has closed."));
    }
}

pub(super) fn close_all() {
    let checks = CHECKS.with_borrow_mut(std::mem::take);
    drop(checks);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_checks_report_fixed_failures_without_document_text() {
        for property in ["script", "rejection", "resource", "csp", "context"] {
            let observation: Observation = serde_json::from_value(json!({
                "ready": true, "script":property=="script", "rejection":property=="rejection",
                "resource":property=="resource", "csp":property=="csp", "context":property=="context",
                "canvas":false, "content":true,
            })).unwrap();
            assert!(observation.error().is_some(), "{property}");
        }
        assert!(Observation {
            content: true,
            ..Observation::default()
        }
        .rendered()
        .is_ok());
        assert!(Observation {
            content: true,
            canvas: true,
            ..Observation::default()
        }
        .rendered()
        .is_err());
        assert!(Observation::default().rendered().is_err());
    }
}
