use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};
use tao::event_loop::EventLoopProxy;
use url::Url;

use crate::DesktopEvent;
use crate::cef_lab::CefLab;

const FRAME_PREFIX: &str = "HYDRA_DESKTOP_BRIDGE:";
const URL_PREFIX: &str = "hydra web: ";
const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(7);

/// Owns the Host child and authenticates its Desktop bridge frames.
pub(crate) struct Host {
    process: Child,
    input: ChildStdin,
    token: String,
    prepared: Receiver<bool>,
}

impl Host {
    pub(crate) fn start(
        node: &Path,
        launcher: &Path,
        entry: &Path,
        events: EventLoopProxy<DesktopEvent>,
        browser_smoke: bool,
        lab: Option<&CefLab>,
    ) -> io::Result<Self> {
        let mut entropy = [0u8; 32];
        getrandom::fill(&mut entropy).map_err(|error| io::Error::other(error.to_string()))?;
        let token = entropy
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let mut command = Command::new(node);
        command
            .arg(launcher)
            .arg(entry)
            .args(["web", "--no-open", "--host", "127.0.0.1", "--port", "0"])
            .env_remove("ELECTRON_RUN_AS_NODE")
            .env("HYDRA_DESKTOP_BROWSER_BRIDGE", "stdio")
            .env("HYDRA_DESKTOP_BRIDGE_TOKEN", &token)
            .env(
                "HYDRA_DESKTOP_BROWSER_SMOKE",
                if browser_smoke { "1" } else { "0" },
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(lab) = lab {
            lab.configure_host(&mut command);
        }
        let cef = lab.map_or_else(
            || std::env::var_os("HYDRA_DESKTOP_CEF_LAB_WORKER").is_some(),
            |lab| lab.worker.is_some(),
        );
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
            if cef {
                command.env("HYDRA_DESKTOP_CEF_SUPERVISOR", std::env::current_exe()?);
            }
        }
        let mut process = command.spawn().map_err(|error| io::Error::new(error.kind(),
            format!("Cannot start Desktop Host with {}: {error}", node.display())))?;
        let input = process.stdin.take().expect("piped Host stdin");
        let output = process.stdout.take().expect("piped Host stdout");
        let reader_token = token.clone();
        let (prepared_sender, prepared) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(output);
            loop {
                let mut line = Vec::new();
                match io::Read::take(&mut reader, MAX_LINE_BYTES as u64 + 1)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) if line.len() > MAX_LINE_BYTES => break,
                    Ok(_) => {}
                }
                let text = String::from_utf8_lossy(&line);
                let text = text.trim_end_matches(['\r', '\n']);
                if let Some(frame) = text.strip_prefix(FRAME_PREFIX) {
                    if let Ok(frame) = serde_json::from_str::<Value>(frame)
                        && frame.get("token").and_then(Value::as_str) == Some(&reader_token)
                        && let Some(message) = frame.get("message")
                    {
                        if message["type"] == "desktop-native-prepared-shutdown" {
                            let _ = prepared_sender.send(message["ok"] == true);
                        } else {
                            let _ = events.send_event(DesktopEvent::HostMessage(message.clone()));
                        }
                    }
                } else {
                    if let Some(url) = text.strip_prefix(URL_PREFIX).and_then(host_url) {
                        let _ = events.send_event(DesktopEvent::HostReady(url));
                    }
                    println!("{text}");
                }
            }
            let _ = events.send_event(DesktopEvent::HostClosed);
        });
        Ok(Self {
            process,
            input,
            token,
            prepared,
        })
    }

    pub(crate) fn send(&mut self, message: Value) -> io::Result<()> {
        serde_json::to_writer(
            &mut self.input,
            &json!({"token": self.token, "message": message}),
        )?;
        self.input.write_all(b"\n")?;
        self.input.flush()
    }

    /// Returns whether the Host completed its shutdown without forced termination.
    pub(crate) fn stop(&mut self) -> io::Result<bool> {
        if let Some(status) = self.process.try_wait()? {
            return Ok(status.success());
        }
        let prepared = self
            .send(json!({"type":"desktop-native-prepare-shutdown"}))
            .is_ok()
            && self
                .prepared
                .recv_timeout(Duration::from_secs(12))
                .unwrap_or(false);
        let sent = self.send(json!({"type": "shutdown"})).is_ok();
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while sent && Instant::now() < deadline {
            match self.process.try_wait() {
                Ok(Some(status)) => return Ok(prepared && status.success()),
                Ok(None) => thread::sleep(Duration::from_millis(25)),
                Err(_) => break,
            }
        }
        let _ = self.process.kill();
        self.process.wait()?;
        Ok(false)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn host_url(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

#[cfg(test)]
mod tests {
    use super::host_url;

    #[test]
    fn accepts_only_the_owned_host_address_format() {
        assert!(host_url("http://127.0.0.1:3100").is_some());
        for value in [
            "http://127.0.0.1",
            "https://127.0.0.1:3100",
            "http://127.0.0.1:3100/a",
            "http://127.0.0.1:3100/?a",
            "http://127.0.0.1:3100@localhost:3100",
        ] {
            assert!(host_url(value).is_none(), "accepted {value}");
        }
    }
}
