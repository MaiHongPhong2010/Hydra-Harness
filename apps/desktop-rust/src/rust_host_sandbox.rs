//! Supervised external plugin processes with explicit OS confinement and no ambient credentials.

use serde::{Deserialize, Serialize};
use std::{env, io, path::PathBuf};
use tokio::process::Command;

pub(super) const WORKER: &str = "--plugin-sandbox-worker";
const CONFIG: &str = "HYDRA_PLUGIN_SANDBOX_CONFIG";

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
pub(super) enum WindowsCapability {
    #[serde(rename = "registryRead")]
    RegistryRead,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Spec {
    pub identity: String,
    pub directory: PathBuf,
    pub data: PathBuf,
    pub artifact: String,
    pub bundle_sha256: String,
    pub args: Vec<String>,
    pub memory_mb: usize,
    #[serde(default)]
    pub windows_capabilities: Vec<WindowsCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_lease: Option<PathBuf>,
}

pub(super) fn command(spec: &Spec) -> io::Result<Command> {
    if !cfg!(windows) {
        return Err(io::Error::other(
            "external plugin confinement is unavailable on this platform",
        ));
    }
    let executable = env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or_else(|| io::Error::other("Host executable has no parent directory"))?;
    let mut command = Command::new(&executable);
    command.arg(WORKER).env_clear().current_dir(directory);
    command.env(CONFIG, serde_json::to_string(spec)?);
    if let Some(root) = env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    Ok(command)
}

pub(super) fn worker_main() -> io::Result<u8> {
    let raw =
        env::var(CONFIG).map_err(|_| io::Error::other("missing plugin sandbox specification"))?;
    if raw.len() > 64 * 1024 {
        return Err(io::Error::other(
            "plugin sandbox specification is too large",
        ));
    }
    let spec: Spec = serde_json::from_str(&raw)?;
    #[cfg(windows)]
    return windows::run(&spec);
    #[cfg(not(windows))]
    {
        let _ = spec;
        Err(io::Error::other(
            "external plugin confinement is unavailable on this platform",
        ))
    }
}

#[cfg(windows)]
#[path = "rust_host_sandbox_windows.rs"]
mod windows;
