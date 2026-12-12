//! Shell write confinement; restricted launches never fall back to ambient execution.

use super::{policy::Preset, process};
use serde::{Deserialize, Serialize};
use std::{
    env, io,
    path::{Path, PathBuf},
};

#[cfg(unix)]
#[path = "rust_host_persistent_shell_unix.rs"]
mod unix;
#[cfg(windows)]
#[path = "rust_host_shell_sandbox_windows.rs"]
mod windows;

pub(super) const WORKER: &str = "--hydra-shell-sandbox-worker";
const SPEC_ENV: &str = "HYDRA_INTERNAL_SHELL_SANDBOX_SPEC";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WorkerSpec {
    mode: Preset,
    workspace: PathBuf,
    cwd: PathBuf,
    program: PathBuf,
    args: Vec<String>,
    temp: Option<TempSpec>,
    #[serde(default)]
    pty: Option<PtySpec>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PtySpec {
    cols: u16,
    rows: u16,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TempSpec {
    path: PathBuf,
    sid: String,
}

/// Report the write-access enforcement provided by this platform, without implying read isolation.
pub(super) fn enforcement(mode: Preset) -> &'static str {
    match mode {
        Preset::DangerFullAccess => "none",
        _ if cfg!(windows) => "partial",
        _ => "unsupported",
    }
}

/// Replace a confined command with the current executable's sandbox worker.
pub(super) fn wrap(spec: &mut process::Spec, mode: Preset, workspace: &Path) -> io::Result<()> {
    if mode == Preset::DangerFullAccess {
        return Ok(());
    }
    wrap_worker(spec, mode, workspace, None)
}

/// Allocate the shell's PTY in the same managed tree as its permission worker.
pub(super) fn wrap_persistent(
    spec: &mut process::Spec,
    mode: Preset,
    workspace: &Path,
) -> io::Result<()> {
    wrap_worker(
        spec,
        mode,
        workspace,
        Some(PtySpec {
            cols: 160,
            rows: 40,
        }),
    )
}

fn wrap_worker(
    spec: &mut process::Spec,
    mode: Preset,
    workspace: &Path,
    pty: Option<PtySpec>,
) -> io::Result<()> {
    if !cfg!(windows) && (!cfg!(unix) || mode != Preset::DangerFullAccess || pty.is_none()) {
        return Err(unsupported());
    }
    let mut worker = WorkerSpec {
        mode,
        workspace: workspace.canonicalize()?,
        cwd: spec.cwd.canonicalize()?,
        program: spec.program.clone(),
        args: spec.args.clone(),
        temp: None,
        pty,
    };
    worker.validate()?;
    #[cfg(windows)]
    let resource = windows::prepare(&mut worker)?;
    let payload = serde_json::to_string(&worker).map_err(io::Error::other)?;
    if payload.encode_utf16().count() > 30_000 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shell sandbox specification exceeds Windows environment limit",
        ));
    }
    let executable = env::current_exe()?;
    spec.env.insert(SPEC_ENV.into(), payload);
    spec.program = executable;
    spec.args = vec![WORKER.into()];
    #[cfg(windows)]
    {
        spec.resource = resource;
    }
    Ok(())
}

/// Consume the private runner specification before creating any child process.
pub(super) fn worker_main() -> io::Result<u32> {
    let payload = env::var(SPEC_ENV).map_err(io::Error::other)?;
    env::remove_var(SPEC_ENV);
    if payload.encode_utf16().count() > 30_000 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "shell sandbox specification is too large",
        ));
    }
    let spec: WorkerSpec = serde_json::from_str(&payload).map_err(io::Error::other)?;
    spec.validate()?;
    #[cfg(windows)]
    return windows::run(&spec);
    #[cfg(unix)]
    return unix::run(&spec);
    #[cfg(not(any(windows, unix)))]
    Err(unsupported())
}

impl WorkerSpec {
    fn validate(&self) -> io::Result<()> {
        let text_ok = |text: &str| !text.contains('\0');
        if self.mode == Preset::DangerFullAccess && self.pty.is_none()
            || self.mode != Preset::WorkspaceWrite && self.temp.is_some()
            || self.pty.is_some_and(|pty| {
                !(1..=i16::MAX as u16).contains(&pty.cols)
                    || !(1..=i16::MAX as u16).contains(&pty.rows)
            })
            || !self.program.is_absolute()
            || !self.program.is_file()
            || !self.workspace.is_absolute()
            || !self.workspace.is_dir()
            || !self.cwd.is_absolute()
            || !self.cwd.is_dir()
            || self.args.iter().any(|arg| !text_ok(arg))
            || [&self.program, &self.workspace, &self.cwd]
                .iter()
                .any(|path| path.to_str().is_none_or(|text| !text_ok(text)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid confined shell specification",
            ));
        }
        let workspace = self.workspace.canonicalize()?;
        let cwd = self.cwd.canonicalize()?;
        if !inside(&workspace, &cwd) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "shell directory is outside its workspace",
            ));
        }
        Ok(())
    }
}

fn inside(root: &Path, path: &Path) -> bool {
    #[cfg(windows)]
    {
        let mut parts = path
            .components()
            .map(|part| part.as_os_str().to_string_lossy().to_uppercase());
        root.components()
            .map(|part| part.as_os_str().to_string_lossy().to_uppercase())
            .all(|part| parts.next().as_ref() == Some(&part))
    }
    #[cfg(not(windows))]
    path.starts_with(root)
}

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "native shell write confinement is unavailable on this platform",
    )
}
