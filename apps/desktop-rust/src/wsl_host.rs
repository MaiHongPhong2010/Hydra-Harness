//! Start a Windows Desktop Host in the selected WSL distro.

use crate::{browser_pipe, files::WorkspaceFiles, host::Host, wsl_share};
use serde_json::{json, Value};
use std::{
    ffi::{OsStr, OsString},
    io,
    net::SocketAddrV4,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::WAIT_TIMEOUT,
    System::{
        SystemInformation::GetSystemDirectoryW,
        Threading::{WaitForSingleObject, CREATE_NO_WINDOW},
    },
};
use tokio::io::AsyncReadExt;

const BOOTSTRAP: &str = include_str!("wsl_host_bootstrap.js");
const SMOKE_BOOTSTRAP: &str = include_str!("wsl_smoke_bootstrap.js");
const BROWSER_OWNERSHIP_BOOTSTRAP: &str = include_str!("wsl_browser_ownership_bootstrap.js");
const PREFLIGHT: &str = "console.log(instance);";
const START: &str = r#"
command -v node >/dev/null || { echo 'Node is unavailable in this WSL distro' >&2; exit 1; }
bootstrap=$1
shift
if [ "$1" = "--hydra-cli-entry" ]; then
    entry=$2
    shift 2
else
    entry=$(command -v hydra) || { echo 'Hydra is unavailable in this WSL distro' >&2; exit 1; }
fi
unset NODE_OPTIONS
exec node --input-type=module --eval "$bootstrap" -- "$entry" "$@" web --no-open --host 127.0.0.1 --port 0
"#;

pub struct Environment {
    pub(crate) distro: String,
    pub(crate) home: PathBuf,
    executable: PathBuf,
    process: OwnedHandle,
    pub(crate) files_worker: Option<crate::wsl_files::Helper>,
}

impl Environment {
    pub(crate) fn is_running(&self) -> bool {
        // The handle refers to the original process even after its PID is reused.
        unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }

    pub(crate) fn windows_path(&self, path: &Path) -> io::Result<PathBuf> {
        let path = path.to_str().ok_or_else(|| io::Error::other("Invalid Linux path"))?;
        wsl_share::windows_path(&self.distro, path).map(PathBuf::from)
    }

    pub(crate) fn linux_path(&self, path: &Path) -> io::Result<String> {
        let path = path.to_str().ok_or_else(|| io::Error::other("Invalid WSL share path"))?;
        wsl_share::linux_path(&self.distro, path)
    }

    pub(crate) fn upload_probe(&self, path: &str) -> Command {
        let mut command = Command::new(&self.executable);
        command.creation_flags(CREATE_NO_WINDOW).env_remove("WSLENV").env_remove("ENV").env_remove("BASH_ENV")
            .args(["--distribution", &self.distro, "--exec", "/bin/sh", "-c",
                include_str!("wsl_upload_probe.sh"), "hydra-upload-path", path]);
        command
    }

    pub(crate) fn shell(&self, root: &Path, cwd: &Path) -> io::Result<crate::terminal::CommandBuilder> {
        let mut command = crate::terminal::shell_command(Some(&self.executable));
        command.env_remove("WSLENV");
        command.args(["--distribution", &self.distro, "--cd", "~", "--exec", "/bin/sh", "-c", TERMINAL, "hydra-terminal"]);
        command.arg(self.linux_path(root)?);
        command.arg(self.linux_path(cwd)?);
        Ok(command)
    }
}

const TERMINAL: &str = r#"
root=$(CDPATH= cd -P -- "$1" && pwd -P) || exit 1
target=$(CDPATH= cd -P -- "$2" && pwd -P) || exit 1
case "$target" in
    "$root"|"${root%/}/"*) ;;
    *) echo 'Terminal directory is outside its WSL workspace' >&2; exit 1 ;;
esac
cd -P -- "$target" || exit 1
export TERM=xterm-256color
exec "${SHELL:-/bin/sh}" -i
"#;

pub(crate) fn launch(
    distro: &OsStr,
) -> Result<(Host, SocketAddrV4, Environment, browser_pipe::Port), Box<dyn std::error::Error>> {
    let distro = distro_name(distro)?;
    let executable = wsl_executable()?;
    let files_worker = tauri::async_runtime::block_on(crate::wsl_files::Helper::discover(&executable, distro))?;
    let instance = uuid::Uuid::new_v4().simple().to_string();
    let token = browser_pipe::new_token();
    let mut command = launch_command(&executable, distro, &instance, "", None);
    command.args(["--hydra-browser-pipe", &token]);
    let (host, address, port) = Host::start_with_browser(command, token)?;
    let client = client()?;
    let home = tauri::async_runtime::block_on(async {
        crate::host::check_instance(&client, address, &instance, Duration::from_secs(15)).await?;
        let origin = format!("http://{address}");
        let details = rpc(&client, &origin, "host.describe", json!({})).await?;
        let home = details["home"].as_str().ok_or_else(|| io::Error::other("Missing WSL home directory"))?;
        Ok::<_, Box<dyn std::error::Error>>(PathBuf::from(wsl_share::windows_path(distro, home)?))
    })?;
    let environment = Environment {
        distro: distro.to_owned(),
        home,
        executable,
        process: host.process_handle()?,
        files_worker,
    };
    Ok((host, address, environment, port))
}

pub(crate) async fn installed() -> io::Result<Vec<String>> {
    let mut command = Command::new(wsl_executable()?);
    command.args(["--list", "--quiet"]);
    wsl_share::distro_catalog(&capture(command).await?)
}

pub(crate) async fn probe(distro: &str) -> io::Result<()> {
    let distro = distro_name(OsStr::new(distro))?;
    let instance = uuid::Uuid::new_v4().simple().to_string();
    let bootstrap = format!("{BOOTSTRAP}\n{PREFLIGHT}");
    let mut command = in_distribution(&wsl_executable()?, distro);
    command.args(["hydra-desktop", &bootstrap, &instance]);
    if capture(command).await?.split(|&byte| byte == b'\n')
        .any(|line| line.strip_suffix(b"\r").unwrap_or(line) == instance.as_bytes())
    {
        Ok(())
    } else {
        Err(io::Error::other("The distro needs compatible Node.js and Hydra CLI on its login-shell PATH"))
    }
}

async fn capture(mut command: Command) -> io::Result<Vec<u8>> {
    command.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = tokio::process::Command::from(command).kill_on_drop(true).spawn()?;
    let mut stdout = child.stdout.take().expect("piped WSL stdout").take(65_537);
    let mut output = Vec::new();
    let result = tokio::time::timeout(Duration::from_secs(20), async {
        stdout.read_to_end(&mut output).await?;
        if output.len() > 65_536 {
            return Err(io::Error::other("WSL command output is too large"));
        }
        if !child.wait().await?.success() {
            return Err(io::Error::other("WSL command failed"));
        }
        Ok(output)
    }).await.unwrap_or_else(|_| {
        Err(io::Error::new(io::ErrorKind::TimedOut, "WSL runtime check timed out"))
    });
    if result.is_err() {
        drop(stdout);
        let _ = child.kill().await;
    }
    result
}

pub fn smoke(distro: &OsStr, entry: Option<&OsStr>) -> Result<(), Box<dyn std::error::Error>> {
    let distro = distro_name(distro)?;
    let entry = entry.map(smoke_cli_entry).transpose()?;
    let instance = uuid::Uuid::new_v4().simple().to_string();
    let profile = format!("/tmp/hydra-wsl-smoke-{}", uuid::Uuid::new_v4());
    let workspace_name = "Workspace # tiếng Việt";
    let token = browser_pipe::new_token();
    let mut command = launch_command(&wsl_executable()?, distro, &instance, SMOKE_BOOTSTRAP, entry);
    command.args(["--hydra-browser-pipe", &token, &profile, workspace_name]);
    let (mut host, address, mut browser) = Host::start_with_browser(command, token)?;
    let workspace = format!("{profile}/{workspace_name}");
    tauri::async_runtime::block_on(async {
        check_workspace(address, &instance, distro, &workspace).await?;
        check_browser_pipe(&mut browser, &instance).await?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    let status = host.stop()?;
    if !status.success() {
        return Err(io::Error::other(format!("Hydra WSL Host stopped with {status}")).into());
    }
    let profile_share = wsl_share::windows_path(distro, &profile)?;
    if std::path::Path::new(&profile_share).try_exists()? {
        return Err(io::Error::other("The disposable WSL profile still exists after shutdown").into());
    }
    println!("hydra desktop rust: WSL Host served its renderer, registered a shared workspace, exchanged authenticated Browser frames and shut down cleanly");
    Ok(())
}

/// Launch the real WSL Host and Browser pipe with a disposable ownership fixture profile.
pub(crate) fn launch_browser_ownership(
    distro: &OsStr,
    entry: &OsStr,
    fixture: &tauri::Url,
) -> Result<(Host, SocketAddrV4, Environment, browser_pipe::Port, String), Box<dyn std::error::Error>> {
    let distro = distro_name(distro)?;
    let entry = smoke_cli_entry(entry)?;
    browser_ownership_fixture(fixture)?;
    let executable = wsl_executable()?;
    let instance = uuid::Uuid::new_v4().simple().to_string();
    let token = browser_pipe::new_token();
    let profile = format!("/tmp/hydra-wsl-browser-ownership-{}", uuid::Uuid::new_v4());
    let mut command = launch_command(&executable, distro, &instance, BROWSER_OWNERSHIP_BOOTSTRAP, Some(entry));
    command.env_remove("WSLENV");
    command.args(["--hydra-browser-pipe", &token, &profile, fixture.as_str()]);
    let (host, address, port) = Host::start_with_browser(command, token)?;
    let client = client()?;
    let home = tauri::async_runtime::block_on(async {
        crate::host::check_instance(&client, address, &instance, Duration::from_secs(15)).await?;
        check_renderer(&client, &format!("http://{address}")).await?;
        let details = rpc(&client, &format!("http://{address}"), "host.describe", json!({})).await?;
        if details["home"].as_str() != Some(profile.as_str()) {
            return Err(io::Error::other("The Browser ownership Host did not isolate its Linux home").into());
        }
        let home = PathBuf::from(wsl_share::windows_path(distro, &profile)?);
        if !home.is_dir() {
            return Err(io::Error::other("The disposable WSL Browser profile is unavailable through its share").into());
        }
        Ok::<_, Box<dyn std::error::Error>>(home)
    })?;
    let environment = Environment {
        distro: distro.to_owned(), home, executable, process: host.process_handle()?, files_worker: None,
    };
    Ok((host, address, environment, port, profile))
}

fn browser_ownership_fixture(fixture: &tauri::Url) -> io::Result<()> {
    if fixture.scheme() == "http" && fixture.host_str() == Some("127.0.0.1")
        && fixture.port().is_some_and(|port| port != 0) && fixture.path() == "/" && fixture.query().is_none()
        && fixture.fragment().is_none() && fixture.username().is_empty() && fixture.password().is_none() {
        return Ok(());
    }
    Err(io::Error::other("WSL Browser ownership needs an IPv4 loopback fixture root with an explicit port"))
}

async fn check_browser_pipe(port: &mut browser_pipe::Port, instance: &str) -> io::Result<()> {
    if !port.replies.send(json!({ "type": "hydra-wsl-smoke-ping", "instance": instance })) {
        return Err(io::Error::other("The WSL Browser pipe could not send a fixture request"));
    }
    let reply = tokio::time::timeout(Duration::from_secs(10), port.incoming.recv())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "The WSL Browser pipe did not answer"))?;
    if reply != Some(json!({ "type": "hydra-wsl-smoke-pong", "instance": instance })) {
        return Err(io::Error::other("The WSL Browser pipe returned an invalid fixture response"));
    }
    Ok(())
}

async fn check_workspace(
    address: SocketAddrV4,
    instance: &str,
    distro: &str,
    workspace: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let client = client()?;
    let origin = format!("http://{address}");
    crate::host::check_instance(&client, address, instance, Duration::from_secs(15)).await?;
    check_renderer(&client, &origin).await?;
    let listing = rpc(
        &client,
        &origin,
        "host.listDirectory",
        json!({ "path": workspace }),
    )
    .await?;
    if listing["path"].as_str() != Some(workspace) {
        return Err(
            io::Error::other("Windows loopback did not reach the isolated WSL workspace").into(),
        );
    }

    let picked = wsl_share::windows_path(distro, workspace)?;
    let files = WorkspaceFiles::open(PathBuf::from(&picked)).map_err(|error| {
        io::Error::other(format!("Files could not open the WSL workspace: {error}"))
    })?;
    let sample = files
        .read(&files.root.join("sample.txt"))
        .map_err(|error| {
            io::Error::other(format!(
                "Files could not read through the WSL share: {error}"
            ))
        })?;
    if sample.content != "Hydra WSL workspace\n" {
        return Err(
            io::Error::other("The WSL share returned unexpected workspace file contents").into(),
        );
    }
    let path = wsl_share::linux_path(distro, &picked)?;
    let result = rpc(
        &client,
        &origin,
        "workspace.create",
        json!({ "path": path }),
    )
    .await?;
    if result["created"] != true
        || result.pointer("/workspace/path").and_then(Value::as_str) != Some(workspace)
    {
        return Err(io::Error::other(
            "WSL workspace registration did not preserve the selected directory",
        )
        .into());
    }
    let registered = rpc(&client, &origin, "workspace.list", json!({})).await?;
    let workspace_id = result
        .pointer("/workspace/workspaceId")
        .and_then(Value::as_str);
    if workspace_id.is_none()
        || !registered["items"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["workspaceId"].as_str() == workspace_id && row["path"] == workspace)
        })
    {
        return Err(io::Error::other("WSL workspace was missing after registration").into());
    }
    Ok(())
}

fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
}

async fn rpc(
    client: &reqwest::Client,
    origin: &str,
    method: &str,
    payload: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let reply = client.post(format!("{origin}/api/{method}"))
        .json(&json!({ "type": "client-request", "rpcId": method, "method": method, "payload": payload }))
        .send().await?.error_for_status()?.json::<Value>().await?;
    if reply["rpcId"] != method || reply.pointer("/result/ok") != Some(&Value::Bool(true)) {
        return Err(io::Error::other(format!("The WSL Host did not accept {method}")).into());
    }
    reply
        .pointer("/result/value")
        .cloned()
        .ok_or_else(|| io::Error::other("Missing WSL Host response").into())
}

async fn check_renderer(
    client: &reqwest::Client,
    origin: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    const MAX_RENDERER_PREFIX: usize = 64 * 1024;
    const TITLE: &[u8] = b"<title>Hydra harness</title>";
    let mut response = client.get(format!("{origin}/")).send().await?;
    if !response.status().is_success() {
        return Err(io::Error::other("Windows loopback did not serve the Hydra renderer").into());
    }
    let mut prefix = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        let remaining = MAX_RENDERER_PREFIX - prefix.len();
        prefix.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if prefix.windows(TITLE.len()).any(|window| window == TITLE) {
            return Ok(());
        }
        if prefix.len() == MAX_RENDERER_PREFIX {
            break;
        }
    }
    Err(io::Error::other("Windows loopback did not serve the Hydra renderer").into())
}

fn launch_command(
    executable: &Path,
    distro: &str,
    instance: &str,
    fixture: &str,
    entry: Option<&str>,
) -> Command {
    let bootstrap = format!("{BOOTSTRAP}\n{fixture}\n{}", crate::host::NODE_BOOTSTRAP);
    let mut command = in_distribution(executable, distro);
    command.args(["hydra-desktop", &bootstrap]);
    if let Some(entry) = entry {
        command.args(["--hydra-cli-entry", entry]);
    }
    command.arg(instance);
    command
}

fn smoke_cli_entry(value: &OsStr) -> io::Result<&str> {
    value.to_str()
        .filter(|path| path.starts_with('/') && path.len() > 1 && !path.chars().any(char::is_control))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "The WSL smoke CLI entry must be an absolute Linux path"))
}

fn in_distribution(executable: &Path, distro: &str) -> Command {
    let mut command = Command::new(executable);
    command
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "--distribution",
            distro,
            "--cd",
            "~",
            "--exec",
            "/bin/sh",
            "-lc",
            START,
        ]);
    command
}

fn wsl_executable() -> io::Result<PathBuf> {
    let mut directory = vec![0; 32768];
    let count =
        unsafe { GetSystemDirectoryW(directory.as_mut_ptr(), directory.len() as u32) } as usize;
    if count == 0 || count >= directory.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&directory[..count])).join("wsl.exe"))
}

fn distro_name(value: &OsStr) -> io::Result<&str> {
    let name = value.to_str().filter(|name| wsl_share::valid_distro(name));
    name.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Invalid WSL distro name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_ownership_requires_a_separate_ipv4_loopback_root() {
        assert!(browser_ownership_fixture(&tauri::Url::parse("http://127.0.0.1:45678/").unwrap()).is_ok());
        for url in ["https://127.0.0.1:45678/", "http://localhost:45678/", "http://127.0.0.2:45678/",
            "http://127.0.0.1/", "http://127.0.0.1:0/", "http://127.0.0.1:45678/path",
            "http://127.0.0.1:45678/?query=1", "http://127.0.0.1:45678/#fragment", "http://user@127.0.0.1:45678/"] {
            assert!(browser_ownership_fixture(&tauri::Url::parse(url).unwrap()).is_err(), "{url}");
        }
    }

    #[test]
    fn smoke_accepts_an_absolute_linux_cli_entry_with_spaces_and_unicode() {
        let path = "/tmp/Hydra thử nghiệm/lib/bin.js";
        assert_eq!(smoke_cli_entry(OsStr::new(path)).unwrap(), path);
        for invalid in ["", "/", "--exec", "./bin.js", "C:\\Release\\bin.js", "/tmp/new\nline"] {
            assert!(smoke_cli_entry(OsStr::new(invalid)).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn accepts_one_distro_name_and_rejects_option_like_or_invalid_names() {
        for name in ["Ubuntu-24.04", "Hydra Linux 測試"] {
            assert_eq!(distro_name(OsStr::new(name)).unwrap(), name);
        }
        for name in [
            "",
            "--exec",
            "Ubuntu\nDebian",
            "Ubuntu:Debian",
            " Ubuntu",
            "Ubuntu\\Debian",
            "a\"b",
        ] {
            assert!(distro_name(OsStr::new(name)).is_err(), "{name:?}");
        }
    }
}
