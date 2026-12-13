//! Limits, anonymous staging and wire outcomes for DeepSeek chat imports.

use hydra_desktop_rust::files::WorkspaceFiles;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs::File, io, path::Path};

use super::session_log::MAX_SAFE_INTEGER;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Config {
    pub max_sessions: usize,
    pub max_upload_bytes: u64,
    pub max_entry_bytes: u64,
    pub max_title_bytes: usize,
    pub export_poll_interval_ms: u64,
    pub export_wait_timeout_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_sessions: 1000,
            max_upload_bytes: 5 * 1024 * 1024 * 1024,
            max_entry_bytes: 256 * 1024 * 1024,
            max_title_bytes: 80,
            export_poll_interval_ms: 3000,
            export_wait_timeout_ms: 30 * 60 * 1000,
        }
    }
}

impl Config {
    pub fn defaults() -> Value {
        json!(Self::default())
    }

    pub fn schema() -> Value {
        let positive = json!({"type":"number","min":1,"max":MAX_SAFE_INTEGER,"step":1});
        json!({
            "maxSessions":positive,
            "maxUploadBytes":positive,
            "maxEntryBytes":positive,
            "maxTitleBytes":positive,
            "exportPollIntervalMs":positive,
            "exportWaitTimeoutMs":positive,
        })
    }

    pub fn parse(value: &Value) -> io::Result<Self> {
        let config: Self = serde_json::from_value(value.clone()).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid DeepSeek import settings",
            )
        })?;
        let fields = [
            config.max_sessions as u64,
            config.max_upload_bytes,
            config.max_entry_bytes,
            config.max_title_bytes as u64,
            config.export_poll_interval_ms,
            config.export_wait_timeout_ms,
        ];
        if fields
            .iter()
            .any(|field| !(1..=MAX_SAFE_INTEGER).contains(field))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "DeepSeek import limits must be positive JSON-safe integers",
            ));
        }
        Ok(config)
    }

    pub fn client_limits(self, account: bool) -> Value {
        json!({"maxSessions":self.max_sessions,"maxUploadBytes":self.max_upload_bytes,"account":account})
    }
}

#[derive(Debug)]
pub(super) struct Error {
    pub reason: &'static str,
    pub message: String,
}

impl Error {
    pub fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }

    pub fn outcome(self) -> Value {
        json!({"ok":false,"error":{"reason":self.reason,"message":self.message}})
    }

    pub fn workspace() -> Self {
        Self::new(
            "workspace-not-found",
            "The import workspace is no longer available.",
        )
    }

    pub fn staging() -> Self {
        Self::new(
            "staging-failed",
            "The Host could not stage the DeepSeek archive.",
        )
    }

    pub fn too_large(maximum: u64) -> Self {
        Self::new(
            "too-large",
            format!("The archive exceeds the Host limit of {maximum} bytes."),
        )
    }
}

/// Create an unnamed archive under the profile's private cache.
pub(super) fn stage(profile: &Path) -> io::Result<File> {
    let files = WorkspaceFiles::open(profile.to_owned())?;
    let cache = files.root.join("cache");
    files.open_private_directory(&cache, true)?;
    let directory = files.open_private_directory(&cache.join("deepseek-chat-import"), true)?;
    Ok(cap_tempfile::TempFile::new_anonymous(&directory)?.into_std())
}
