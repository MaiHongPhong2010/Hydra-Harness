//! Notification IPC and policy shared by the platform backends.

use crate::session_windows;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, WebviewWindow, Wry};

pub(crate) const HISTORY_LIMIT: usize = 4096;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Completion,
    Question,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Completion {
    Never,
    Background,
    Always,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub(crate) id: String,
    pub(crate) session_id: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) silent: bool,
    kind: Kind,
    completion_policy: Completion,
}

#[derive(Serialize)]
pub struct Delivery {
    delivered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}

impl Delivery {
    pub(crate) fn accepted() -> Self {
        Self {
            delivered: true,
            reason: None,
        }
    }

    pub(crate) fn skipped(reason: &'static str) -> Self {
        Self {
            delivered: false,
            reason: Some(reason),
        }
    }
}

impl Request {
    pub(crate) fn validate(&self, window: &WebviewWindow) -> Result<(), String> {
        let app = window.app_handle();
        if !session_windows::trusted(window, session_windows::host_url(app)) {
            return Err("notifications are unavailable to this window".into());
        }
        if !session_windows::valid_session_id(&self.session_id)
            || self.id.is_empty()
            || [(&self.id, 512), (&self.title, 256), (&self.body, 2048)]
                .into_iter()
                .any(|(value, limit)| value.contains('\0') || value.encode_utf16().count() > limit)
        {
            return Err("Invalid notification".into());
        }
        Ok(())
    }

    pub(crate) fn suppressed(&self, window: &WebviewWindow) -> bool {
        matches!(self.kind, Kind::Completion)
            && (matches!(self.completion_policy, Completion::Never)
                || matches!(self.completion_policy, Completion::Background)
                    && window
                        .app_handle()
                        .webview_windows()
                        .values()
                        .any(|view| view.is_focused().unwrap_or(false)))
    }
}

pub(crate) fn authorize(app: &AppHandle<Wry>) -> tauri::Result<()> {
    let origin = session_windows::host_url(app)
        .origin()
        .ascii_serialization();
    app.add_capability(
        serde_json::json!({
            "identifier": "hydra-notifications",
            "local": false,
            "remote": { "urls": [format!("{origin}/*")] },
            "webviews": ["main", "session-popout-*"],
            "permissions": ["allow-native-notify"],
        })
        .to_string(),
    )
}
