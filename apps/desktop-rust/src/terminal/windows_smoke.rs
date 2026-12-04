//! Keyless, window-free checks through the production Windows terminal engine.
use super::{shell_command, CommandBuilder, Result, Terminal, Terminals};
use std::{
    env, fs,
    io::{self, Read},
    net::{Ipv4Addr, SocketAddrV4, TcpStream},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE,
    },
};

const CHILD: &str = r#"
const fs = require('node:fs'), net = require('node:net'), path = require('node:path');
const folder = process.argv[1];
const server = net.createServer();
server.listen(0, '127.0.0.1', () => fs.writeFileSync(path.join(folder, 'ready'), process.pid + '\n' + server.address().port));
setTimeout(() => process.exit(0), 30000);
"#;
const ROOT: &str = r#"
const fs = require('node:fs'), cp = require('node:child_process'), path = require('node:path');
const [folder, mode, childCode, ...args] = process.argv.slice(1);
fs.writeFileSync(path.join(folder, 'args'), args.join('\0'));
fs.writeFileSync(path.join(folder, 'env'), process.env.TERMINAL_FIXTURE_VALUE || '');
fs.writeFileSync(path.join(folder, 'cwd'), process.cwd());
const child = cp.spawn(process.execPath, ['-e', childCode, folder], { detached: true, windowsHide: true, stdio: 'ignore' });
child.unref();
if (mode === 'exit') process.exit(0);
process.stdin.on('data', () => process.stdout.write('HYDRA_PTY_INPUT_OK\r\n'));
setTimeout(() => process.exit(0), 30000);
"#;

pub(crate) fn node_executable(candidate: PathBuf) -> io::Result<PathBuf> {
    if candidate.is_absolute() && candidate.is_file() {
        return Ok(candidate);
    }
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|folder| folder.join("node.exe"))
        .find(|path| path.is_absolute() && path.is_file())
        .ok_or_else(|| io::Error::other("Node.js is required for the Windows terminal smoke"))
}

struct ProcessGuard(OwnedHandle);
impl ProcessGuard {
    fn open(pid: u32) -> io::Result<Self> {
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }
    fn alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }
    fn exited(&self) -> bool {
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 5000) == WAIT_OBJECT_0 }
    }
}
impl Drop for ProcessGuard {
    fn drop(&mut self) {
        if self.alive() {
            unsafe {
                TerminateProcess(self.0.as_raw_handle(), 1);
                WaitForSingleObject(self.0.as_raw_handle(), 5000);
            }
        }
    }
}

fn wait<T>(mut operation: impl FnMut() -> Option<T>) -> Result<T> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(value) = operation() {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Terminal fixture did not become ready",
            )
            .into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn command(node: &Path, folder: &Path, mode: &str) -> CommandBuilder {
    let mut command = shell_command(Some(node));
    command.args(["-e", ROOT]);
    command.arg(folder).arg(mode).arg(CHILD);
    command.args([
        "",
        "tiếng Việt # spaces",
        "quote\"and\\slash\\",
        "line\nbreak",
    ]);
    command.env("TERMINAL_FIXTURE_VALUE", "giá trị \"quoted\"\\");
    command.current_dir(folder);
    command
}

fn descendant(folder: &Path) -> Result<(ProcessGuard, u16)> {
    let text = wait(|| fs::read_to_string(folder.join("ready")).ok())?;
    let mut lines = text.lines();
    let pid = lines.next().ok_or("missing fixture PID")?.parse()?;
    let port = lines.next().ok_or("missing fixture port")?.parse()?;
    Ok((ProcessGuard::open(pid)?, port))
}

fn drain(mut reader: Box<dyn Read + Send>) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (send, receive) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut chunk = [0; 4096];
        while let Ok(count) = reader.read(&mut chunk) {
            if count == 0 {
                break;
            }
            let _ = send.send(chunk[..count].to_vec());
        }
    });
    receive
}

pub(crate) fn run(node: &Path) -> Result<String> {
    let storage = tempfile::Builder::new()
        .prefix("Hydra terminal tiếng Việt # ")
        .tempdir()?;
    let mut unrelated = Command::new(node)
        .args(["-e", "setTimeout(() => {}, 30000)"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let unrelated_guard = ProcessGuard::open(unrelated.id())?;
    let mut transcript = String::new();

    let first = storage.path().join("io");
    fs::create_dir(&first)?;
    let mut terminal = Terminal::spawn(first.clone(), command(node, &first, "stay"), 80, 24)?;
    let output = drain(terminal.output()?);
    let shell = ProcessGuard::open(terminal.child.process_id().ok_or("missing shell PID")?)?;
    let (child, port) = descendant(&first)?;
    assert_eq!(
        fs::read_to_string(first.join("args"))?,
        [
            "",
            "tiếng Việt # spaces",
            "quote\"and\\slash\\",
            "line\nbreak"
        ]
        .join("\0")
    );
    assert_eq!(
        fs::read_to_string(first.join("env"))?,
        "giá trị \"quoted\"\\"
    );
    assert_eq!(
        Path::new(&fs::read_to_string(first.join("cwd"))?).canonicalize()?,
        first.canonicalize()?
    );
    terminal.resize(110, 32)?;
    terminal.write(b"ping\r\n")?;
    let mut captured = Vec::new();
    wait(|| {
        while let Ok(bytes) = output.try_recv() {
            captured.extend(bytes);
        }
        String::from_utf8_lossy(&captured)
            .contains("HYDRA_PTY_INPUT_OK")
            .then_some(())
    })?;
    transcript
        .push_str("PTY: input, output, resize, Unicode arguments and environment preserved\n");
    assert!(child.alive());
    terminal.stop()?;
    terminal.stop()?;
    assert!(shell.exited() && child.exited());
    assert!(TcpStream::connect_timeout(
        &SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into(),
        Duration::from_millis(200)
    )
    .is_err());
    transcript
        .push_str("Stop: shell and detached descendant exited, listener closed, repeat accepted\n");

    let exited = storage.path().join("exited");
    fs::create_dir(&exited)?;
    let mut terminal = Terminal::spawn(exited.clone(), command(node, &exited, "exit"), 80, 24)?;
    let _output = drain(terminal.output()?);
    let (child, _) = descendant(&exited)?;
    wait(|| terminal.try_wait().ok().flatten())?;
    assert!(child.alive());
    terminal.stop()?;
    assert!(child.exited());
    transcript.push_str("Exited shell: detached descendant still reaped\n");

    let native = storage.path().join("native");
    fs::create_dir(&native)?;
    let mut selected = shell_command(None);
    let powershell = selected
        .get_program()
        .to_string_lossy()
        .to_ascii_lowercase()
        .contains("powershell")
        || selected
            .get_program()
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains("pwsh");
    selected.current_dir(&native);
    let mut terminal = Terminal::spawn(native, selected, 80, 24)?;
    let output = drain(terminal.output()?);
    terminal.resize(110, 32)?;
    terminal.write(if powershell {
        b"Write-Output ('HYDRA_' + 'REAL_SHELL'); exit 0\r\n"
    } else {
        b"echo HYDRA^_REAL^_SHELL\r\nexit 0\r\n"
    })?;
    let mut captured = Vec::new();
    wait(|| {
        while let Ok(bytes) = output.try_recv() {
            captured.extend(bytes);
        }
        String::from_utf8_lossy(&captured)
            .contains("HYDRA_REAL_SHELL")
            .then(|| terminal.try_wait().ok().flatten())
            .flatten()
    })?;
    terminal.stop()?;
    transcript.push_str("Native shell: selected executable accepts input and exits normally\n");

    let main = storage.path().join("main");
    let other = storage.path().join("other");
    fs::create_dir(&main)?;
    fs::create_dir(&other)?;
    let mut registry = Terminals::default();
    let start = |folder: &Path| {
        let node = node.to_owned();
        let folder = folder.to_owned();
        move |_: &Path| Ok(command(&node, &folder, "stay"))
    };
    let _main_output = drain(
        registry
            .start(
                "main",
                "term-1",
                Some("a"),
                &main,
                None,
                start(&main),
                80,
                24,
            )?
            .ok_or("missing main reader")?,
    );
    let _other_output = drain(
        registry
            .start(
                "other",
                "term-1",
                Some("b"),
                &other,
                None,
                start(&other),
                80,
                24,
            )?
            .ok_or("missing other reader")?,
    );
    assert!(registry
        .start(
            "main",
            "term-1",
            Some("a"),
            &main,
            None,
            start(&main),
            100,
            28
        )?
        .is_none());
    assert!(registry
        .start(
            "main",
            "term-1",
            Some("b"),
            &main,
            None,
            start(&main),
            100,
            28
        )
        .is_err());
    assert_eq!(registry.list("main")?.len(), 1);
    let (main_child, _) = descendant(&main)?;
    let (other_child, _) = descendant(&other)?;
    registry.close_window("main");
    assert!(main_child.exited() && other_child.alive());
    assert!(registry.get("main", "term-1").is_none() && registry.get("other", "term-1").is_some());
    registry.stop("other", "term-1")?;
    assert!(other_child.exited() && unrelated_guard.alive());
    transcript
        .push_str("Window close: owned tree gone, other owner and unrelated process retained\n");

    let mut invalid = shell_command(Some(&storage.path().join("missing-shell.exe")));
    invalid.current_dir(storage.path());
    assert!(Terminal::spawn(storage.path().into(), invalid, 80, 24).is_err());
    let mut invalid_argument = command(node, storage.path(), "stay");
    invalid_argument.arg("invalid\0argument");
    assert!(Terminal::spawn(storage.path().into(), invalid_argument, 80, 24).is_err());
    assert!(!super::available_shells().is_empty());
    transcript.push_str("Launch failure: rejected without an unowned shell\n");
    drop(unrelated_guard);
    unrelated.wait()?;
    Ok(transcript)
}

#[cfg(test)]
#[test]
fn windows_tree_snapshot() -> Result<()> {
    let node = node_executable(
        env::var_os("HYDRA_TEST_NODE")
            .unwrap_or_else(|| "node".into())
            .into(),
    )?;
    assert_eq!(
        run(&node)?,
        include_str!("../../tests/snapshots/terminal-tree.expected.txt")
    );
    Ok(())
}
