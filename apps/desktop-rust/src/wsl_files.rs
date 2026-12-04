//! Opt-in Linux Files execution in the Desktop-owned WSL distribution.
use crate::files_request::Request;
use serde_json::{json, Value};
use std::{io, os::windows::process::CommandExt, path::{Path, PathBuf}, process::{Command, Stdio}, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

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

    pub(crate) async fn execute(&self, root: PathBuf, request: Request) -> io::Result<Value> {
        let input = serde_json::to_vec(&json!({ "protocol": PROTOCOL, "root": root, "request": request })).map_err(io::Error::other)?;
        if input.len() as u64 > MAX_FRAME_BYTES { return Err(io::Error::other("Files request exceeds 8 MiB")); }
        let mut command = Command::new(&self.wsl);
        command.creation_flags(CREATE_NO_WINDOW)
            .args(["--distribution", &self.distro, "--exec", &self.binary])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = tokio::process::Command::from(command).kill_on_drop(true).spawn()?;
        let mut stdin = child.stdin.take().expect("piped Files stdin");
        let stdout = child.stdout.take().expect("piped Files stdout");
        let stderr = child.stderr.take().expect("piped Files stderr");
        let outcome = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::try_join!(
                async move { stdin.write_all(&input).await?; drop(stdin); Ok::<_, io::Error>(()) },
                bounded(stdout, MAX_FRAME_BYTES),
                bounded(stderr, 65_536),
                child.wait(),
            )
        }).await.unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "WSL Files worker timed out")));
        let (_, output, errors, status) = match outcome {
            Ok(result) => result,
            Err(error) => { let _ = child.kill().await; return Err(error); }
        };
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

async fn bounded(reader: impl AsyncRead + Unpin, limit: u64) -> io::Result<Vec<u8>> {
    let mut result = Vec::new();
    reader.take(limit + 1).read_to_end(&mut result).await?;
    if result.len() as u64 > limit { return Err(io::Error::other("WSL Files output exceeds its limit")); }
    Ok(result)
}
