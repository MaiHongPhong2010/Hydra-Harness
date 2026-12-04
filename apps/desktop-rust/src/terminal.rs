//! Native, workspace-scoped PTY engine. No WebView commands are exposed here.
use portable_pty::{ExitStatus, PtySize};
#[cfg(not(windows))]
use portable_pty::{native_pty_system, Child, MasterPty};
#[cfg(not(windows))]
pub use portable_pty::CommandBuilder;
#[cfg(windows)]
pub use std::process::Command as CommandBuilder;
#[cfg(windows)]
#[path = "terminal/windows.rs"]
mod windows;
#[cfg(windows)]
#[path = "terminal/windows_smoke.rs"]
pub(crate) mod windows_smoke;
use std::{
    collections::HashMap,
    env, fs,
    error::Error,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::{sync_channel, SyncSender, TrySendError},
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
const MAX_COLS: u16 = 500;
const MAX_ROWS: u16 = 200;
const MAX_WRITE_BYTES: usize = 64 * 1024;
const MAX_SESSIONS: usize = 24;

/// Validates the requested working directory against a root selected by the Host.
pub fn workspace_directory(root: &Path, directory: Option<&Path>) -> Result<PathBuf> {
    if !root.is_absolute() || directory.is_some_and(|path| !path.is_absolute()) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "terminal path must be absolute").into());
    }
    let root = root.canonicalize()?;
    let directory = match directory {
        Some(path) => path.canonicalize()?,
        None => root.clone(),
    };
    if !directory.starts_with(&root) || !directory.is_dir() {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "terminal directory is outside its workspace or is not a directory").into());
    }
    Ok(directory)
}

fn size(cols: u16, rows: u16) -> Result<PtySize> {
    if !(2..=MAX_COLS).contains(&cols) || !(1..=MAX_ROWS).contains(&rows) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid terminal dimensions").into());
    }
    Ok(PtySize { cols, rows, pixel_width: 0, pixel_height: 0 })
}

#[cfg(windows)]
fn windows_shell_paths() -> [PathBuf; 3] {
    let absolute_env = |name| {
        env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute())
    };
    let program_files = absolute_env("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into());
    let system32 = absolute_env("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())
        .join("System32");
    [
        program_files.join(r"PowerShell\7\pwsh.exe"),
        system32.join(r"WindowsPowerShell\v1.0\powershell.exe"),
        absolute_env("ComSpec").unwrap_or_else(|| system32.join("cmd.exe")),
    ]
}

fn is_shell_executable(path: &Path) -> bool {
    path.is_absolute() && fs::metadata(path).is_ok_and(|metadata| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        metadata.is_file()
    })
}

/// Discover installed shells from the same platform locations used by the desktop settings.
pub fn available_shells() -> Vec<PathBuf> {
    #[cfg(windows)]
    let candidates = windows_shell_paths().into_iter();
    #[cfg(not(windows))]
    let candidates = env::var_os("SHELL").map(PathBuf::from).into_iter()
        .chain(["/bin/bash", "/bin/zsh", "/bin/sh"].map(PathBuf::from));
    let mut shells = Vec::new();
    for candidate in candidates {
        if !shells.contains(&candidate) && is_shell_executable(&candidate) {
            shells.push(candidate);
        }
    }
    shells
}

fn automatic_shell() -> PathBuf {
    #[cfg(windows)]
    {
        let candidates = windows_shell_paths();
        candidates.iter().find(|path| is_shell_executable(path))
            .unwrap_or(&candidates[1]).clone()
    }
    #[cfg(not(windows))]
    {
        env::var_os("SHELL").map(PathBuf::from).unwrap_or_else(|| "/bin/sh".into())
    }
}

/// Choose the platform shell and remove ambient harness and credential variables.
pub fn shell_command(selected: Option<&Path>) -> CommandBuilder {
    let shell = selected.map(Path::to_path_buf).unwrap_or_else(automatic_shell);
    let name = shell.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let mut command = CommandBuilder::new(&shell);
    if matches!(name.as_str(), "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe") {
        command.args(["-NoLogo", "-NoProfile", "-NoExit"]);
    } else if !cfg!(windows) {
        command.arg("-i");
    }
    command.env_clear();
    for (name, value) in env::vars_os() {
        let uppercase = name.to_string_lossy().to_ascii_uppercase();
        // Match the shared Node subprocess environment scrub.
        if !uppercase.starts_with("HYDRA_")
            && !["KEY", "PASSWORD", "SECRET", "TOKEN"].iter().any(|part| uppercase.contains(part))
        {
            command.env(name, value);
        }
    }
    command.env("TERM", "xterm-256color");
    command
}

#[cfg(all(test, windows))]
#[test]
fn windows_shells_use_arguments_for_the_selected_executable() {
    let powershell = Path::new(r"C:\Program Files\PowerShell\7\Pwsh.exe");
    let cmd = Path::new(r"C:\Windows\System32\cmd.exe");
    let power = shell_command(Some(powershell));
    assert_eq!(power.get_program(), powershell.as_os_str());
    assert_eq!(power.get_args().collect::<Vec<_>>(), ["-NoLogo", "-NoProfile", "-NoExit"]);
    let command = shell_command(Some(cmd));
    assert_eq!(command.get_program(), cmd.as_os_str());
    assert_eq!(command.get_args().count(), 0);
}

fn valid_id(id: &str) -> bool {
    if matches!(id, "bottom" | "right") {
        return true;
    }
    let Some((placement, suffix)) = id.split_once('-') else {
        return false;
    };
    matches!(placement, "bottom" | "right" | "term")
        && suffix.split('-').all(|part| {
            !part.starts_with('0')
                && part.bytes().all(|ch| ch.is_ascii_digit())
                && part.parse::<u64>().is_ok_and(|value| value <= 9_007_199_254_740_991)
        })
}

/// Owns one native PTY and the shell process running in it.
pub struct Terminal {
    #[cfg(not(windows))]
    child: Box<dyn Child + Send + Sync>,
    #[cfg(windows)]
    child: windows::Process,
    #[cfg(not(windows))]
    master: Box<dyn MasterPty + Send>,
    #[cfg(windows)]
    master: windows::Master,
    writer: SyncSender<Vec<u8>>,
    cwd: PathBuf,
    workspace_id: Option<String>,
    shell: String,
}

impl Terminal {
    /// Starts a shell using a previously authorized workspace directory.
    fn spawn(cwd: PathBuf, command: CommandBuilder, cols: u16, rows: u16) -> Result<Self> {
        #[cfg(windows)]
        let (child, master, mut input, shell) = {
            let program = command.get_program();
            let shell = Path::new(program).file_name().unwrap_or(program).to_string_lossy().into_owned();
            let (child, master, input) = windows::spawn(command, size(cols, rows)?)?;
            (child, master, input, shell)
        };
        #[cfg(not(windows))]
        let (child, master, mut input, shell) = {
            let pair = native_pty_system().openpty(size(cols, rows)?)?;
            let input = pair.master.take_writer()?;
            let program = command.get_argv().first().cloned().unwrap_or_else(|| command.get_shell().into());
            let shell = Path::new(&program).file_name().unwrap_or(&program).to_string_lossy().into_owned();
            let child = pair.slave.spawn_command(command)?;
            drop(pair.slave);
            (child, pair.master, input, shell)
        };
        let (writer, rx) = sync_channel::<Vec<u8>>(32);
        std::thread::spawn(move || {
            while let Ok(bytes) = rx.recv() {
                if input.write_all(&bytes).and_then(|()| input.flush()).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, master, writer, cwd, workspace_id: None, shell })
    }

    /// Creates an output stream for the native caller to drain separately.
    pub fn output(&self) -> Result<Box<dyn Read + Send>> {
        Ok(self.master.try_clone_reader()?)
    }

    /// Writes bounded input to the active shell.
    pub fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.len() > MAX_WRITE_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "terminal input is too large").into());
        }
        self.writer.try_send(bytes.to_vec()).map_err(|error| match error {
            TrySendError::Full(_) => io::Error::new(io::ErrorKind::WouldBlock, "terminal input queue is full"),
            TrySendError::Disconnected(_) => io::Error::new(io::ErrorKind::BrokenPipe, "terminal input is closed"),
        })?;
        Ok(())
    }

    /// Updates the terminal viewport in characters.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        Ok(self.master.resize(size(cols, rows)?)?)
    }

    /// Returns the shell's exit status when available.
    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>> {
        Ok(self.child.try_wait()?)
    }

    /// Stops the shell and waits for exit; Windows also terminates its owned descendants.
    pub fn stop(&mut self) -> Result<()> {
        #[cfg(windows)]
        self.child.stop_tree()?;
        #[cfg(not(windows))]
        if self.try_wait()?.is_none() {
            if let Err(error) = self.child.kill() {
                if self.try_wait()?.is_none() {
                    return Err(error.into());
                }
            }
            self.child.wait()?;
        }
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Keys terminal instances by window and ID, not by renderer-supplied workspace paths.
#[derive(Default)]
pub struct Terminals(HashMap<(String, String), Terminal>);

impl Terminals {
    /// Opens or reattaches a terminal only when its resolved workspace directory matches.
    pub fn start(&mut self, owner: &str, id: &str, workspace_id: Option<&str>, root: &Path, directory: Option<&Path>,
        command: impl FnOnce(&Path) -> Result<CommandBuilder>, cols: u16, rows: u16) -> Result<Option<Box<dyn Read + Send>>> {
        if !valid_id(id) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid terminal ID").into());
        }
        let cwd = workspace_directory(root, directory)?;
        let key = (owner.to_owned(), id.to_owned());
        if let Some(existing) = self.0.get_mut(&key) {
            if existing.try_wait()?.is_none() {
                if existing.workspace_id.as_deref() != workspace_id || existing.cwd != cwd {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "terminal belongs to a different workspace directory").into());
                }
                existing.resize(cols, rows)?;
                return Ok(None);
            }
            self.0.remove(&key);
        }
        if self.0.len() >= MAX_SESSIONS {
            return Err(io::Error::other("terminal session limit reached").into());
        }
        let command = command(&cwd)?;
        let mut terminal = Terminal::spawn(cwd, command, cols, rows)?;
        terminal.workspace_id = workspace_id.map(str::to_owned);
        let output = terminal.output()?;
        self.0.insert(key, terminal);
        Ok(Some(output))
    }

    /// Retrieves the terminal owned by this specific window.
    pub fn get(&mut self, owner: &str, id: &str) -> Option<&mut Terminal> {
        self.0.get_mut(&(owner.to_owned(), id.to_owned()))
    }

    /// Report live processes for one window without consuming their output.
    pub fn list(&mut self, owner: &str) -> Result<Vec<(&str, Option<u32>, &str)>> {
        let mut processes = Vec::new();
        for ((window, id), terminal) in &mut self.0 {
            if window == owner && terminal.try_wait()?.is_none() {
                processes.push((id.as_str(), terminal.child.process_id(), terminal.shell.as_str()));
            }
        }
        Ok(processes)
    }

    /// Stops one terminal; an unrelated window cannot stop it through this key.
    pub fn stop(&mut self, owner: &str, id: &str) -> Result<()> {
        if let Some(terminal) = self.0.get_mut(&(owner.to_owned(), id.to_owned())) {
            terminal.stop()?;
            self.0.remove(&(owner.to_owned(), id.to_owned()));
        }
        Ok(())
    }

    /// Cleans up terminal sessions when their owning window closes.
    pub fn close_window(&mut self, owner: &str) {
        self.0.retain(|(window, _), _| window != owner);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

    fn fixture() -> PathBuf {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("hydra-pty-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn rejects_sibling_relative_and_symlink_escape() {
        let folder = fixture();
        let root = folder.join("workspace");
        let sibling = folder.join("workspace-other");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&sibling).unwrap();
        symlink(&sibling, root.join("escape")).unwrap();
        assert_eq!(workspace_directory(&root, None).unwrap(), root.canonicalize().unwrap());
        for path in [&sibling, &root.join("escape"), &PathBuf::from("relative")] {
            assert!(workspace_directory(&root, Some(path)).is_err());
        }
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn real_pty_handles_input_output_resize_and_exit() {
        let root = fixture();
        let mut command = CommandBuilder::new("/bin/sh");
        command.args(["-c", "read line; printf '__HYDRA_%s__\\n' \"$line\"; pwd; stty size"]);
        let cwd = workspace_directory(&root, None).unwrap();
        command.cwd(&cwd);
        let mut terminal = Terminal::spawn(cwd, command, 80, 24).unwrap();
        terminal.resize(110, 32).unwrap();
        let mut output = terminal.output().unwrap();
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            // Unix PTY masters may report EIO, rather than EOF, at shell exit.
            let _ = output.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        });
        terminal.write(b"ready\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = terminal.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if Instant::now() > deadline {
                terminal.stop().unwrap();
                panic!("fixture shell timed out");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(terminal);
        let output = reader.join().unwrap();
        assert!(output.contains("__HYDRA_ready__"), "{output}");
        assert!(output.contains(root.to_str().unwrap()), "{output}");
        assert!(output.contains("32 110"), "{output}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn two_windows_have_independent_ownership_and_cleanup() {
        let folder = fixture();
        let alternate = folder.join("alternate");
        fs::create_dir(&alternate).unwrap();
        let mut registry = Terminals::default();
        let command = |cwd: &Path| {
            let mut cmd = CommandBuilder::new("/bin/sh");
            cmd.args(["-c", "exec sleep 60"]);
            cmd.cwd(cwd);
            Ok(cmd)
        };
        assert!(registry.start("main", "term-1", Some("a"), &folder, None, command, 80, 24).unwrap().is_some());
        assert!(registry.start("main", "term-1", Some("a"), &folder, None, command, 100, 28).unwrap().is_none());
        assert!(registry.start("main", "term-1", Some("a"), &folder, Some(&alternate), command, 80, 24).is_err());
        assert!(registry.start("main", "term-1", Some("b"), &folder, None, command, 80, 24).is_err());
        assert!(registry.get("other", "term-1").is_none());
        assert!(registry.list("other").unwrap().is_empty());
        assert!(registry.start("other", "term-1", Some("a"), &folder, Some(&alternate), command, 80, 24).unwrap().is_some());
        assert!(matches!(registry.list("main").unwrap().as_slice(), [("term-1", Some(_), "sh")]));
        registry.close_window("main");
        assert!(registry.get("main", "term-1").is_none());
        assert!(registry.get("other", "term-1").is_some());
        registry.stop("other", "term-1").unwrap();
        assert!(registry.get("other", "term-1").is_none());
        fs::remove_dir_all(folder).unwrap();
    }
}
