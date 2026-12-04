//! Linux Files execution through an explicit helper or the Desktop's sibling companion.
use crate::files_request::Request;
use serde_json::{json, Value};
use std::{ffi::OsStr, io::{self, Read}, os::windows::{fs::MetadataExt, process::CommandExt}, path::{Path, PathBuf}, process::{Command, ExitStatus, Stdio}, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use windows_sys::Win32::{Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT, System::Threading::CREATE_NO_WINDOW};

const PROTOCOL: &str = "hydra-files/1";
const MAX_FRAME_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Helper { wsl: PathBuf, distro: String, binary: String }

impl Helper {
    pub(crate) fn configured(wsl: &Path, distro: &str) -> io::Result<Option<Self>> {
        let Some(binary) = std::env::var_os("HYDRA_DESKTOP_WSL_FILES_WORKER") else { return Ok(None); };
        let binary = binary.into_string().map_err(|_| io::Error::other("HYDRA_DESKTOP_WSL_FILES_WORKER must be an absolute Linux path"))?;
        crate::wsl_share::windows_path(distro, &binary).map_err(|_| io::Error::other("HYDRA_DESKTOP_WSL_FILES_WORKER must be an absolute Linux path without traversal"))?;
        Ok(Some(Self { wsl: wsl.into(), distro: distro.into(), binary }))
    }

    pub(crate) async fn discover(wsl: &Path, distro: &str) -> io::Result<Option<Self>> {
        if let Some(helper) = Self::configured(wsl, distro)? { return Ok(Some(helper)); }
        let desktop = match std::env::current_exe().and_then(|path| path.canonicalize()) {
            Ok(desktop) => desktop,
            Err(error) => { eprintln!("hydra desktop: WSL Files companion location is unavailable: {error}"); return Ok(None); }
        };
        Self::companion_beside(wsl, distro, &desktop).await
    }

    pub(crate) async fn companion_beside(wsl: &Path, distro: &str, desktop: &Path) -> io::Result<Option<Self>> {
        let Some(name) = companion_name(std::env::consts::ARCH) else { return Ok(None); };
        let sibling = desktop.parent().ok_or_else(|| io::Error::other("Desktop executable has no directory"))?.join(name);
        let metadata = match sibling.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => { eprintln!("hydra desktop: WSL Files companion is unavailable: {error}"); return Ok(None); }
        };
        let attempt = async {
            if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::Error::other("WSL Files companion must be a regular sibling file"));
            }
            let mut header = [0; 20];
            std::fs::File::open(&sibling)?.read_exact(&mut header)?;
            let machine = if std::env::consts::ARCH == "aarch64" { 183 } else { 62 };
            if &header[..4] != b"\x7fELF" || header[4..6] != [2, 1] || u16::from_le_bytes([header[18], header[19]]) != machine {
                return Err(io::Error::other("WSL Files companion has an incompatible Linux architecture"));
            }
            let (output, errors, status) = exchange(wsl, distro,
                &[OsStr::new("/usr/bin/wslpath"), OsStr::new("-a"), OsStr::new("-u"), sibling.as_os_str()], Vec::new(), 32_768).await?;
            if !status.success() { return Err(io::Error::other(format!("WSL could not translate the companion path: {}", String::from_utf8_lossy(&errors)))); }
            let binary = String::from_utf8(output).map_err(io::Error::other)?.trim_end_matches(['\r', '\n']).to_owned();
            crate::wsl_share::windows_path(distro, &binary)?;
            let (protocol, _, status) = exchange(wsl, distro, &[OsStr::new(&binary), OsStr::new("--protocol")], Vec::new(), 128).await?;
            if !status.success() || protocol != b"hydra-files/1\n" { return Err(io::Error::other("WSL Files companion could not run the matching protocol")); }
            Ok(Self { wsl: wsl.into(), distro: distro.into(), binary })
        }.await;
        match attempt {
            Ok(helper) => Ok(Some(helper)),
            Err(error) => { eprintln!("hydra desktop: WSL Files companion is unavailable; shared reads remain available: {error}"); Ok(None) }
        }
    }

    pub(crate) async fn execute(&self, root: PathBuf, request: Request) -> io::Result<Value> {
        let input = serde_json::to_vec(&json!({ "protocol": PROTOCOL, "root": root, "request": request })).map_err(io::Error::other)?;
        if input.len() as u64 > MAX_FRAME_BYTES { return Err(io::Error::other("Files request exceeds 8 MiB")); }
        let (output, errors, status) = exchange(&self.wsl, &self.distro, &[OsStr::new(&self.binary)], input, MAX_FRAME_BYTES).await?;
        if !status.success() {
            return Err(io::Error::other(format!("WSL Files worker failed. Install the matching Linux helper and set HYDRA_DESKTOP_WSL_FILES_WORKER: {}", String::from_utf8_lossy(&errors).trim())));
        }
        let reply: Value = serde_json::from_slice(&output).map_err(|_| io::Error::other("Invalid WSL Files worker response; install the matching Linux helper"))?;
        if reply.as_object().map(|row| row.len()) != Some(2) || reply.get("protocol").and_then(Value::as_str) != Some(PROTOCOL) {
            return Err(io::Error::other("Incompatible WSL Files worker protocol; install the matching Linux helper"));
        }
        let result = reply.get("result").ok_or_else(|| io::Error::other("Missing WSL Files result"))?;
        if result.as_object().map(|row| row.len()) != Some(2) { return Err(io::Error::other("Invalid WSL Files result")); }
        match result.get("ok").and_then(Value::as_bool) {
            Some(true) => result.get("value").cloned().ok_or_else(|| io::Error::other("Missing WSL Files value")),
            Some(false) => Err(io::Error::other(result.get("error").and_then(Value::as_str).unwrap_or("Invalid WSL Files error"))),
            None => Err(io::Error::other("Invalid WSL Files status")),
        }
    }
}

fn companion_name(architecture: &str) -> Option<&'static str> {
    match architecture {
        "x86_64" => Some("hydra-files-worker-linux-x64"),
        "aarch64" => Some("hydra-files-worker-linux-arm64"),
        _ => None,
    }
}

async fn exchange(wsl: &Path, distro: &str, args: &[&OsStr], input: Vec<u8>, limit: u64) -> io::Result<(Vec<u8>, Vec<u8>, ExitStatus)> {
    let mut command = Command::new(wsl);
    command.creation_flags(CREATE_NO_WINDOW).args(["--distribution", distro, "--exec"]).args(args)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = tokio::process::Command::from(command).kill_on_drop(true).spawn()?;
    let mut stdin = child.stdin.take().expect("piped Files stdin");
    let stdout = child.stdout.take().expect("piped Files stdout");
    let stderr = child.stderr.take().expect("piped Files stderr");
    let outcome = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::try_join!(
            async move { stdin.write_all(&input).await?; drop(stdin); Ok::<_, io::Error>(()) },
            bounded(stdout, limit), bounded(stderr, 65_536), child.wait(),
        )
    }).await.unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "WSL Files worker timed out")));
    match outcome {
        Ok((_, output, errors, status)) => Ok((output, errors, status)),
        Err(error) => { let _ = child.kill().await; Err(error) }
    }
}

#[cfg(test)]
#[test]
fn companion_names_cover_both_windows_release_architectures() {
    assert_eq!(companion_name("x86_64"), Some("hydra-files-worker-linux-x64"));
    assert_eq!(companion_name("aarch64"), Some("hydra-files-worker-linux-arm64"));
    assert_eq!(companion_name("x86"), None);
}

async fn bounded(reader: impl AsyncRead + Unpin, limit: u64) -> io::Result<Vec<u8>> {
    let mut result = Vec::new();
    reader.take(limit + 1).read_to_end(&mut result).await?;
    if result.len() as u64 > limit { return Err(io::Error::other("WSL Files output exceeds its limit")); }
    Ok(result)
}
