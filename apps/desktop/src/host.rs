//! Own the local Hydra Host process, including startup and bounded teardown.
use std::{
    io::{self, BufRead, BufReader},
    net::{Ipv4Addr, SocketAddrV4},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(90);
const STOP_TIMEOUT: Duration = Duration::from_secs(7);
const READY_PREFIX: &str = "hydra web: http://127.0.0.1:";

// Node retains ownership of its graceful shutdown. Closing the dedicated
// parent pipe also works when the Rust process dies and on Windows.
pub(crate) const NODE_BOOTSTRAP: &str = r#"
import { pathToFileURL } from 'node:url';
const cli = process.argv[1];
process.stdin.once('end', () => {
  if (!process.listenerCount('SIGTERM')) process.exit(0);
  process.emit('SIGTERM');
});
process.stdin.resume();
await import(pathToFileURL(cli).href);
"#;

pub fn ready_address(line: &str) -> Option<SocketAddrV4> {
    let raw_port = line
        .trim_end_matches(['\r', '\n'])
        .strip_prefix(READY_PREFIX)?;
    if raw_port.is_empty() || !raw_port.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let port = raw_port.parse::<u16>().ok().filter(|port| *port != 0)?;
    Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port))
}

#[cfg(any(feature = "rust-host", all(feature = "desktop", any(windows, test))))]
pub(crate) async fn check_instance(
    client: &reqwest::Client,
    address: SocketAddrV4,
    instance: &str,
    timeout: Duration,
) -> io::Result<()> {
    let url = format!("http://{address}/_hydra/desktop-instance");
    tokio::time::timeout(timeout, async {
        loop {
            match client.get(&url).send().await {
                Ok(reply) => {
                    if reply.status() == reqwest::StatusCode::NO_CONTENT
                        && reply.headers().get("x-hydra-desktop-instance")
                            .and_then(|value| value.to_str().ok()) == Some(instance)
                    {
                        return Ok(());
                    }
                    return Err(io::Error::other(
                        "The listener at the announced address is not this Hydra Host instance",
                    ));
                }
                Err(error) if error.is_connect() => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(error) => return Err(io::Error::other(error)),
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "The Hydra Host did not answer on loopback"))?
}

pub struct Host {
    child: Child,
    #[cfg(all(feature = "desktop", windows))]
    browser_replies: Option<crate::browser_pipe::Replies>,
}

#[cfg(feature = "rust-host")]
pub(crate) struct RustLaunch {
    pub host: Host,
    pub address: SocketAddrV4,
    #[cfg(all(feature = "desktop", windows))]
    pub browser: Option<crate::browser_pipe::Port>,
}

impl Host {
    #[cfg(feature = "rust-host")]
    pub(crate) fn launch_rust(
        executable: &Path,
        frontend: &Path,
        profile: Option<&Path>,
        texture_smoke: bool,
    ) -> io::Result<RustLaunch> {
        let instance = uuid::Uuid::new_v4().simple().to_string();
        let mut command = Command::new(executable.canonicalize()?);
        command.arg(frontend.canonicalize()?).env("HYDRA_RUST_DESKTOP_INSTANCE", &instance);
        command.env_remove("HYDRA_DESKTOP_BROWSER_BRIDGE").env_remove("HYDRA_DESKTOP_BRIDGE_TOKEN");
        command.env_remove("HYDRA_RUST_SHARED_TEXTURE_SMOKE");
        command.env_remove("HYDRA_RUST_BROWSER_BACKEND").env_remove("HYDRA_RUST_CEF_WORKER");
        if profile.is_some() && std::env::var_os("HYDRA_RUST_CEF_WORKER").is_some() {
            #[cfg(all(feature = "desktop", windows, target_arch = "x86_64"))]
            {
                crate::browser_platform::cef_worker()?;
                command.env("HYDRA_RUST_BROWSER_BACKEND", "cef");
            }
            #[cfg(not(all(feature = "desktop", windows, target_arch = "x86_64")))]
            return Err(io::Error::other("The native CEF Browser requires Windows x64 Desktop"));
        }
        if texture_smoke {
            command.env("HYDRA_RUST_SHARED_TEXTURE_SMOKE", "1");
        }
        if let Some(profile) = profile {
            command.env("HYDRA_HOME", profile).env("HYDRA_RUST_CHAT_FROM_SETTINGS", "1");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        #[cfg(all(feature = "desktop", windows))]
        let (host, address, browser) = if profile.is_some() {
            let token = crate::browser_pipe::new_token();
            command.env("HYDRA_DESKTOP_BROWSER_BRIDGE", "stdio").env("HYDRA_DESKTOP_BRIDGE_TOKEN", &token);
            let (host, address, browser) = Self::start_with_browser(command, token)?;
            (host, address, Some(browser))
        } else {
            let (host, address) = Self::start(command)?;
            (host, address, None)
        };
        #[cfg(not(all(feature = "desktop", windows)))]
        let (host, address) = Self::start(command)?;
        let client = reqwest::Client::builder().no_proxy()
            .redirect(reqwest::redirect::Policy::none()).build().map_err(io::Error::other)?;
        tokio::runtime::Builder::new_current_thread().enable_all().build()?
            .block_on(check_instance(&client, address, &instance, Duration::from_secs(5)))?;
        Ok(RustLaunch { host, address, #[cfg(all(feature = "desktop", windows))] browser })
    }

    #[cfg(all(feature = "desktop", windows))]
    pub(crate) fn process_handle(&self) -> io::Result<std::os::windows::io::OwnedHandle> {
        use std::os::windows::io::AsHandle;
        self.child.as_handle().try_clone_to_owned()
    }

    /// Start the built CLI and accept only its exact IPv4 loopback readiness line.
    pub fn launch(node: &Path, cli: &Path) -> io::Result<(Self, SocketAddrV4)> {
        Self::start(Self::command(node, cli)?)
    }

    fn command(node: &Path, cli: &Path) -> io::Result<Command> {
        let cli = cli.canonicalize()?;
        let mut command = Command::new(node);
        command
            .args(["--input-type=module", "--eval", NODE_BOOTSTRAP, "--"])
            .arg(cli)
            .args(["web", "--no-open", "--host", "127.0.0.1", "--port", "0"])
            .env("HYDRA_RUST_DESKTOP_HOST", "1")
            .env_remove("HYDRA_RUST_DESKTOP_INSTANCE")
            .env_remove("HYDRA_RUST_DESKTOP_WSL")
            .env_remove("HYDRA_DESKTOP_BROWSER_BRIDGE")
            .env_remove("HYDRA_DESKTOP_BRIDGE_TOKEN")
            .env_remove("HYDRA_RUST_CEF_WORKER")
            .env_remove("HYDRA_RUST_BROWSER_BACKEND")
            .env_remove("ELECTRON_RUN_AS_NODE");
        Ok(command)
    }

    #[cfg(all(feature = "desktop", windows))]
    pub(crate) fn launch_with_browser(node: &Path, cli: &Path) -> io::Result<(Self, SocketAddrV4, crate::browser_pipe::Port)> {
        let mut command = Self::command(node, cli)?;
        let token = crate::browser_pipe::new_token();
        command.env("HYDRA_DESKTOP_BROWSER_BRIDGE", "stdio").env("HYDRA_DESKTOP_BRIDGE_TOKEN", &token);
        Self::start_with_browser(command, token)
    }

    #[cfg(all(feature = "desktop", windows))]
    pub(crate) fn start_with_browser(command: Command, token: String) -> io::Result<(Self, SocketAddrV4, crate::browser_pipe::Port)> {
        let mut host = Self::spawn(command)?;
        let stdin = host.child.stdin.take().expect("piped stdin");
        let (port, frames) = crate::browser_pipe::open(token, stdin);
        host.browser_replies = Some(port.replies.clone());
        let address = host.await_ready(Some(frames))?;
        Ok((host, address, port))
    }

    pub(crate) fn start(command: Command) -> io::Result<(Self, SocketAddrV4)> {
        let mut host = Self::spawn(command)?;
        let address = host.await_ready(#[cfg(all(feature = "desktop", windows))] None)?;
        Ok((host, address))
    }

    fn spawn(mut command: Command) -> io::Result<Self> {
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        Ok(Self {
            child,
            #[cfg(all(feature = "desktop", windows))]
            browser_replies: None,
        })
    }

    fn await_ready(
        &mut self,
        #[cfg(all(feature = "desktop", windows))] frames: Option<crate::browser_pipe::Frames>,
    ) -> io::Result<SocketAddrV4> {
        let stdout = self.child.stdout.take().expect("piped stdout");
        let (send, receive) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut ready = false;
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                #[cfg(all(feature = "desktop", windows))]
                if frames.as_ref().is_some_and(|frames| frames.accept(&line)) {
                    continue;
                }
                if !ready {
                    if let Some(address) = ready_address(&line) {
                        let _ = send.send(address);
                        ready = true;
                        continue;
                    }
                }
                eprintln!("{line}");
            }
        });
        let address = receive.recv_timeout(TIMEOUT).map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => io::Error::new(
                io::ErrorKind::TimedOut,
                "Hydra Host never announced readiness",
            ),
            mpsc::RecvTimeoutError::Disconnected => io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Hydra Host exited before readiness",
            ),
        })?;
        if let Some(status) = self.child.try_wait()? {
            return Err(io::Error::other(format!(
                "Hydra Host exited at startup: {status}"
            )));
        }
        Ok(address)
    }

    /// Close the shutdown pipe, then reap or force-stop the child.
    pub fn stop(&mut self) -> io::Result<ExitStatus> {
        #[cfg(all(feature = "desktop", windows))]
        if let Some(replies) = self.browser_replies.take() {
            replies.stop();
        }
        drop(self.child.stdin.take());
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(25));
                }
                _ => break,
            }
        }
        let _ = self.child.kill();
        self.child.wait()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "desktop")]
    #[test]
    fn accepts_only_the_instance_started_by_the_launcher() {
        use std::{io::Write, net::{SocketAddr, TcpListener}};

        let client = reqwest::Client::builder().no_proxy()
            .redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let expected = "b86cc5e68215490dbc9fe84eaa0e56cd";
        for instance in [Some(expected), Some("6d0e9b2bdcb94cd0b2385a416cb2ba5d"), None] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let SocketAddr::V4(address) = listener.local_addr().unwrap() else { unreachable!() };
            let responder = thread::spawn(move || {
                let (mut conn, _) = listener.accept().unwrap();
                let mut request = String::new();
                let mut reader = BufReader::new(&conn);
                loop {
                    request.clear();
                    if reader.read_line(&mut request).unwrap() == 0 || request == "\r\n" {
                        break;
                    }
                }
                write!(conn, "HTTP/1.1 204 No Content\r\nConnection: close\r\n").unwrap();
                if let Some(instance) = instance {
                    write!(conn, "X-Hydra-Desktop-Instance: {instance}\r\n").unwrap();
                }
                write!(conn, "\r\n").unwrap();
            });
            let reply = tauri::async_runtime::block_on(check_instance(
                &client, address, expected, Duration::from_secs(2),
            ));
            responder.join().unwrap();
            assert_eq!(reply.is_ok(), instance == Some(expected));
        }
    }

    #[test]
    fn accepts_only_exact_loopback_readiness() {
        assert_eq!(
            ready_address("hydra web: http://127.0.0.1:3080\r\n")
                .unwrap()
                .port(),
            3080
        );
        for line in [
            "",
            "hydra web: http://localhost:3080",
            "hydra web: http://0.0.0.0:3080",
            "hydra web: https://127.0.0.1:3080",
            "hydra web: http://127.0.0.1:0",
            "hydra web: http://127.0.0.1:65536",
            "hydra web: http://127.0.0.1:1/path",
            "hydra web: http://127.0.0.1:+1",
            "hydra web: http://127.0.0.1:80@evil.test",
        ] {
            assert_eq!(ready_address(line), None, "{line:?}");
        }
    }
}
