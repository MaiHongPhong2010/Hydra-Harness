//! Managed process trees with bounded incremental output and private capped spill files.

use cap_std::{ambient_authority, fs::Dir};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::File,
    io::{self, Write},
    path::PathBuf,
    process::{ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{ChildStdin, Command},
    sync::{mpsc, watch, Notify},
    task::JoinHandle,
    time::timeout,
};
use uuid::Uuid;

/// Per-stream limits; spill storage retains the initial bytes, memory the unread tail.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub tail_bytes: usize,
    pub max_spill_bytes: u64,
}

/// An approved executable and trusted managed environment, applied after ambient scrubbing.
pub(super) struct Spec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub limits: Limits,
    /// Maximum time to drain inherited output pipes after the process tree has exited.
    pub grace_ms: u64,
    /// Invocation resources released after tree reaping, including rejected/spawn-failed specs.
    pub resource: Option<Arc<dyn ReapResource>>,
}

/// Cleanup must be idempotent and remove only the invocation's owned resources.
pub(super) trait ReapResource: Send + Sync {
    fn cleanup(&self) -> io::Result<()>;
}

impl Drop for Spec {
    fn drop(&mut self) {
        if let Some(resource) = self.resource.take() {
            // Rejected specs have no successful execution result to attach cleanup errors to.
            let _ = resource.cleanup();
        }
    }
}

#[derive(Default)]
struct Resource(Option<Arc<dyn ReapResource>>);

impl Resource {
    fn cleanup(&mut self) -> io::Result<()> {
        if let Some(resource) = &self.0 {
            resource.cleanup()?;
            self.0 = None;
        }
        Ok(())
    }
}

impl Drop for Resource {
    fn drop(&mut self) {
        // Explicit spawn/supervisor completion reports errors; drop retries failed cleanup.
        let _ = self.cleanup();
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub killed: bool,
}

/// Text contains retained process bytes decoded as UTF-8; loss facts remain separate.
pub(super) struct Output {
    pub text: String,
    pub dropped_bytes: u64,
    #[cfg(test)]
    pub start_byte: u64,
    #[cfg(test)]
    pub end_byte: u64,
    pub spill_path: PathBuf,
    #[cfg(test)]
    pub spill_bytes: u64,
    pub spill_capped: bool,
    pub spill_capped_new: bool,
    pub pipe_truncated: bool,
    pub pipe_truncated_new: bool,
    pub error: Option<String>,
    pub error_new: bool,
}

pub(super) struct Read {
    pub stdout: Output,
    pub stderr: Output,
    pub exit: Option<Exit>,
}

/// Raw output from an interactive worker. Byte framing survives pipe chunk boundaries.
pub(super) struct TerminalOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub dropped_bytes: u64,
    pub exit: Option<Exit>,
}

/// Raw managed output with independent stream loss counters.
pub(super) struct ByteRead {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_dropped_bytes: u64,
    pub stderr_dropped_bytes: u64,
    pub exit: Option<Exit>,
}

/// Clones share one output cursor. The final handle requests tree termination on drop.
#[derive(Clone)]
pub(super) struct Process {
    shared: Arc<Shared>,
    cancel: watch::Sender<bool>,
    completed: watch::Receiver<Option<Result<Exit, Failure>>>,
}

struct Shared {
    output: Mutex<[Stream; 2]>,
    spill: Mutex<Spill>,
    closed: AtomicBool,
    terminal_output: Option<Notify>,
}

struct Stream {
    tail: VecDeque<u8>,
    total: u64,
    dropped: u64,
    spill_path: PathBuf,
    spill_bytes: u64,
    spill_cap_reported: bool,
    pipe_truncated: bool,
    truncation_reported: bool,
    error: Option<String>,
    error_reported: bool,
    limits: Limits,
}

#[derive(Clone)]
struct Failure {
    kind: io::ErrorKind,
    message: String,
}

impl Failure {
    fn from(error: io::Error) -> Self {
        Self {
            kind: error.kind(),
            message: error.to_string(),
        }
    }

    fn error(&self) -> io::Error {
        io::Error::new(self.kind, self.message.clone())
    }
}

struct Spill {
    directory: Option<Dir>,
    names: [String; 2],
}

impl Spill {
    fn create() -> io::Result<(Self, [File; 2], [PathBuf; 2])> {
        let temporary = std::fs::canonicalize(std::env::temp_dir())?;
        let name = format!("hydra-process-{}", Uuid::new_v4());
        let path = temporary.join(&name);
        let parent = Dir::open_ambient_dir(&temporary, ambient_authority())?;
        create_private_directory(&path)?;
        let directory = match parent.open_dir(&name) {
            Ok(directory) => directory,
            Err(error) => {
                // No files exist until the private directory has been opened.
                let _ = parent.remove_dir(&name);
                return Err(error);
            }
        };
        let names = [Uuid::new_v4().to_string(), Uuid::new_v4().to_string()];
        let spill = Self {
            directory: Some(directory),
            names,
        };
        let mut options = cap_std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let dir = spill.directory.as_ref().expect("owned spill directory");
        let stdout = dir.open_with(&spill.names[0], &options)?.into_std();
        let stderr = dir.open_with(&spill.names[1], &options)?.into_std();
        let paths = [path.join(&spill.names[0]), path.join(&spill.names[1])];
        Ok((spill, [stdout, stderr], paths))
    }

    fn close(&mut self) -> io::Result<()> {
        let Some(directory) = self.directory.take() else {
            return Ok(());
        };
        let mut failure = None;
        for name in &self.names {
            if let Err(error) = directory.remove_file(name) {
                if error.kind() != io::ErrorKind::NotFound {
                    failure.get_or_insert(error);
                }
            }
        }
        if let Err(error) = directory.remove_open_dir() {
            failure.get_or_insert(error);
        }
        failure.map_or(Ok(()), Err)
    }
}

impl Drop for Spill {
    fn drop(&mut self) {
        // Explicit shutdown reports cleanup errors; drop cannot return them.
        let _ = self.close();
    }
}

#[cfg(not(windows))]
pub(super) fn create_private_directory(path: &std::path::Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

#[cfg(windows)]
/// Create a new protected directory owned by the current process user, accessible to that user and SYSTEM.
pub(super) fn create_private_directory(path: &std::path::Path) -> io::Result<()> {
    use std::{
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        ptr::null_mut,
    };
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            },
            GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        },
        Storage::FileSystem::CreateDirectoryW,
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut bytes = 0;
    unsafe {
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut bytes);
    }
    if bytes < std::mem::size_of::<TOKEN_USER>() as u32 {
        return Err(io::Error::last_os_error());
    }
    let mut user = vec![0usize; (bytes as usize).div_ceil(std::mem::size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let user = unsafe { &*user.as_ptr().cast::<TOKEN_USER>() };
    let mut sid = null_mut();
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut length = 0;
    while unsafe { *sid.add(length) } != 0 {
        length += 1;
    }
    let current_user = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sid, length) });
    unsafe {
        LocalFree(sid.cast());
    }
    let text: Vec<u16> = format!("O:{current_user}D:P(A;OICI;FA;;;{current_user})(A;OICI;FA;;;SY)")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let created = unsafe { CreateDirectoryW(path.as_ptr(), &attributes) };
    let result = if created == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    };
    unsafe {
        LocalFree(descriptor);
    }
    result
}

fn scrubbed(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    name.starts_with("HYDRA_")
        || ["KEY", "PASSWORD", "SECRET", "TOKEN"]
            .iter()
            .any(|part| name.contains(part))
}

/// Spawn synchronously so a job registry can own the handle before any cancellation point.
pub(super) fn spawn(spec: Spec) -> io::Result<Process> {
    spawn_with_input(spec, false).map(|(process, _)| process)
}

/// Keep input connected to an interactive worker while the managed process owns its tree.
pub(super) fn spawn_interactive(spec: Spec) -> io::Result<(Process, ChildStdin)> {
    spawn_with_input(spec, true)
        .map(|(process, stdin)| (process, stdin.expect("interactive stdin is piped")))
}

fn spawn_with_input(
    mut spec: Spec,
    interactive: bool,
) -> io::Result<(Process, Option<ChildStdin>)> {
    let mut resource = Resource(spec.resource.take());
    let result = spawn_owned(spec, &mut resource, interactive);
    if let Err(error) = result {
        return match resource.cleanup() {
            Ok(()) => Err(error),
            Err(cleanup) => Err(io::Error::new(
                error.kind(),
                format!("{error}; invocation cleanup failed: {cleanup}"),
            )),
        };
    }
    result
}

fn spawn_owned(
    spec: Spec,
    resource: &mut Resource,
    interactive: bool,
) -> io::Result<(Process, Option<ChildStdin>)> {
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|_| io::Error::other("managed process requires a Tokio runtime"))?;
    if spec.program.as_os_str().is_empty() || spec.limits.tail_bytes == 0 || spec.grace_ms == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid managed process executable or output limits",
        ));
    }
    let (spill, files, paths) = Spill::create()?;
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(if interactive {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, _) in std::env::vars_os() {
        if scrubbed(&name) {
            command.env_remove(name);
        }
    }
    command.envs(&spec.env);
    let mut command = CommandWrap::from(command);
    #[cfg(windows)]
    command
        .wrap(process_wrap::tokio::CreationFlags(0x0800_0000))
        .wrap(process_wrap::tokio::JobObject);
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());
    command.wrap(KillOnDrop);
    let mut child = command.spawn().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "unable to spawn managed process {}: {error}",
                spec.program.display()
            ),
        )
    })?;
    let stdout = child
        .inner_mut()
        .stdout()
        .take()
        .expect("managed stdout is piped");
    let stderr = child
        .inner_mut()
        .stderr()
        .take()
        .expect("managed stderr is piped");
    let stdin = if interactive {
        child.inner_mut().stdin().take()
    } else {
        None
    };
    let streams = paths.map(|spill_path| Stream {
        tail: VecDeque::new(),
        total: 0,
        dropped: 0,
        spill_path,
        spill_bytes: 0,
        spill_cap_reported: false,
        pipe_truncated: false,
        truncation_reported: false,
        error: None,
        error_reported: false,
        limits: spec.limits,
    });
    let shared = Arc::new(Shared {
        output: Mutex::new(streams),
        spill: Mutex::new(spill),
        closed: AtomicBool::new(false),
        terminal_output: interactive.then(Notify::new),
    });
    let (cancel, requested) = watch::channel(false);
    let (completion, completed) = watch::channel(None);
    let [stdout_file, stderr_file] = files;
    let (stdout_reader, stdout_writer) = capture(stdout, stdout_file, shared.clone(), 0);
    let (stderr_reader, stderr_writer) = capture(stderr, stderr_file, shared.clone(), 1);
    runtime.spawn(supervise(
        child,
        requested,
        completion,
        shared.clone(),
        [stdout_reader, stderr_reader],
        [stdout_writer, stderr_writer],
        Duration::from_millis(spec.grace_ms),
        std::mem::take(resource),
    ));
    Ok((
        Process {
            shared,
            cancel,
            completed,
        },
        stdin,
    ))
}

impl Stream {
    fn append(&mut self, bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len() as u64);
        let overflow = (self.tail.len() + bytes.len()).saturating_sub(self.limits.tail_bytes);
        self.dropped = self.dropped.saturating_add(overflow as u64);
        if overflow >= self.tail.len() {
            let skip = overflow - self.tail.len();
            self.tail.clear();
            self.tail.extend(&bytes[skip..]);
        } else {
            self.tail.drain(..overflow);
            self.tail.extend(bytes);
        }
    }

    fn read(&mut self) -> Output {
        #[cfg(test)]
        let start_byte = self.total - self.tail.len() as u64;
        let bytes: Vec<u8> = self.tail.drain(..).collect();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let dropped_bytes = std::mem::take(&mut self.dropped);
        let spill_capped = self.total > self.limits.max_spill_bytes;
        let spill_capped_new = spill_capped && !self.spill_cap_reported;
        let pipe_truncated_new = self.pipe_truncated && !self.truncation_reported;
        let error_new = self.error.is_some() && !self.error_reported;
        self.spill_cap_reported |= spill_capped;
        self.truncation_reported |= self.pipe_truncated;
        self.error_reported |= self.error.is_some();
        Output {
            text,
            dropped_bytes,
            #[cfg(test)]
            start_byte,
            #[cfg(test)]
            end_byte: self.total,
            spill_path: self.spill_path.clone(),
            #[cfg(test)]
            spill_bytes: self.spill_bytes,
            spill_capped,
            spill_capped_new,
            pipe_truncated: self.pipe_truncated,
            pipe_truncated_new,
            error: self.error.clone(),
            error_new,
        }
    }
}

fn capture(
    reader: impl AsyncRead + Unpin + Send + 'static,
    mut file: File,
    shared: Arc<Shared>,
    index: usize,
) -> (JoinHandle<()>, JoinHandle<()>) {
    // Two queued pipe chunks bound memory while disk writes run outside the async executor.
    let (send, mut receive) = mpsc::channel::<Vec<u8>>(2);
    let writer_shared = shared.clone();
    let writer = tokio::task::spawn_blocking(move || {
        let mut failed = false;
        while let Some(bytes) = receive.blocking_recv() {
            let remaining = {
                let output = writer_shared.output.lock().expect("managed output lock");
                output[index]
                    .limits
                    .max_spill_bytes
                    .saturating_sub(output[index].spill_bytes)
            };
            let count = bytes.len().min(remaining.min(usize::MAX as u64) as usize);
            if failed || count == 0 {
                continue;
            }
            match file.write_all(&bytes[..count]) {
                Ok(()) => {
                    writer_shared.output.lock().expect("managed output lock")[index].spill_bytes +=
                        count as u64
                }
                Err(error) => {
                    writer_shared.output.lock().expect("managed output lock")[index].error =
                        Some(format!("spill write failed: {error}"));
                    failed = true;
                }
            }
        }
        if let Err(error) = file.flush() {
            writer_shared.output.lock().expect("managed output lock")[index]
                .error
                .get_or_insert_with(|| format!("spill flush failed: {error}"));
        }
    });
    let reader = tokio::spawn(async move {
        let mut reader = reader;
        let mut buffer = [0; 8192];
        loop {
            match reader.read(&mut buffer).await {
                Ok(0) => break,
                Ok(count) => {
                    {
                        let mut output = shared.output.lock().expect("managed output lock");
                        if !shared.closed.load(Ordering::Acquire) {
                            output[index].append(&buffer[..count]);
                            if let Some(output) = &shared.terminal_output {
                                output.notify_one();
                            }
                        }
                    }
                    if send.send(buffer[..count].to_vec()).await.is_err() {
                        shared.output.lock().expect("managed output lock")[index]
                            .error
                            .get_or_insert_with(|| "spill writer stopped unexpectedly".to_owned());
                        break;
                    }
                }
                Err(error) => {
                    shared.output.lock().expect("managed output lock")[index]
                        .error
                        .get_or_insert_with(|| format!("pipe read failed: {error}"));
                    break;
                }
            }
        }
    });
    (reader, writer)
}

async fn supervise(
    mut child: Box<dyn ChildWrapper>,
    mut cancel: watch::Receiver<bool>,
    completion: watch::Sender<Option<Result<Exit, Failure>>>,
    shared: Arc<Shared>,
    mut readers: [JoinHandle<()>; 2],
    writers: [JoinHandle<()>; 2],
    grace: Duration,
    mut resource: Resource,
) {
    let mut killed = false;
    let leader = tokio::select! {
        biased;
        _ = cancel.changed() => {
            killed = true;
            terminate(&mut *child).await
        }
        status = child.inner_mut().wait() => status,
    };
    let status = if killed {
        leader
    } else {
        // Descendants cannot outlive their managed leader, including inherited pipe holders.
        let cleanup = terminate(&mut *child).await;
        leader.and(cleanup)
    };
    let mut reader_done = [false; 2];
    let drained = timeout(grace, async {
        for (index, reader) in readers.iter_mut().enumerate() {
            let result = reader.await;
            reader_done[index] = true;
            if let Err(error) = result {
                return Err(io::Error::other(format!("output reader failed: {error}")));
            }
        }
        Ok(())
    })
    .await;
    if !matches!(drained, Ok(Ok(()))) {
        for (index, reader) in readers.iter().enumerate() {
            if !reader_done[index] {
                shared.output.lock().expect("managed output lock")[index].pipe_truncated = true;
                reader.abort();
            }
        }
        for (index, reader) in readers.iter_mut().enumerate() {
            if !reader_done[index] {
                // Only cancellation requested above is ignored; other failures are reported.
                if let Err(error) = reader.await {
                    if !error.is_cancelled() {
                        shared.output.lock().expect("managed output lock")[index].error =
                            Some(format!("output reader failed: {error}"));
                    }
                }
            }
        }
    }
    let mut writer_error = None;
    for writer in writers {
        if let Err(error) = writer.await {
            writer_error
                .get_or_insert_with(|| io::Error::other(format!("spill writer failed: {error}")));
        }
    }
    drop(child);
    let cleanup = tokio::task::spawn_blocking(move || resource.cleanup()).await;
    let resource_error = match cleanup {
        Ok(result) => result.err(),
        Err(error) => Some(io::Error::other(format!(
            "invocation cleanup task failed: {error}"
        ))),
    };
    let result = status
        .and_then(|status| {
            if let Some(error) = resource_error {
                return Err(error);
            }
            if let Some(error) = writer_error {
                return Err(error);
            }
            if let Ok(Err(error)) = drained {
                return Err(error);
            }
            Ok(exit(status, killed))
        })
        .map_err(Failure::from);
    completion.send_replace(Some(result));
}

async fn terminate(child: &mut dyn ChildWrapper) -> io::Result<ExitStatus> {
    let killed = child.start_kill();
    let reaped = child.wait().await;
    match killed {
        Ok(()) => reaped,
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) => {
            reaped
        }
        Err(error) => Err(error),
    }
}

fn exit(status: ExitStatus, killed: bool) -> Exit {
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    };
    #[cfg(not(unix))]
    let signal = None;
    Exit {
        code: status.code(),
        signal,
        killed,
    }
}

impl Process {
    /// Request process-tree termination; kill/shutdown await completion.
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
    }

    /// Wait until the interactive worker publishes output.
    pub async fn terminal_ready(&self) {
        self.shared
            .terminal_output
            .as_ref()
            .expect("interactive worker")
            .notified()
            .await;
    }

    pub fn read_terminal(&self) -> io::Result<TerminalOutput> {
        let read = self.read_bytes()?;
        Ok(TerminalOutput {
            stdout: read.stdout,
            stderr: read.stderr,
            dropped_bytes: read
                .stdout_dropped_bytes
                .saturating_add(read.stderr_dropped_bytes),
            exit: read.exit,
        })
    }

    /// Drain raw pipe bytes without replacing UTF-8 characters split between reads.
    pub fn read_bytes(&self) -> io::Result<ByteRead> {
        let mut output = self.shared.output.lock().expect("managed output lock");
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "managed process is shut down",
            ));
        }
        let exit = self
            .completed
            .borrow()
            .as_ref()
            .map(|result| result.as_ref().copied().map_err(Failure::error))
            .transpose()?;
        let [stdout, stderr] = &mut *output;
        if let Some(error) = stdout.error.as_ref().or(stderr.error.as_ref()) {
            return Err(io::Error::other(error.clone()));
        }
        if stdout.pipe_truncated || stderr.pipe_truncated {
            return Err(io::Error::other(
                "persistent terminal output pipe was truncated",
            ));
        }
        Ok(ByteRead {
            stdout: stdout.tail.drain(..).collect(),
            stderr: stderr.tail.drain(..).collect(),
            stdout_dropped_bytes: std::mem::take(&mut stdout.dropped),
            stderr_dropped_bytes: std::mem::take(&mut stderr.dropped),
            exit,
        })
    }

    /// Drain both shared cursors; completed status never consumes additional output.
    pub async fn read(&self) -> io::Result<Read> {
        let mut output = self.shared.output.lock().expect("managed output lock");
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "managed process is shut down",
            ));
        }
        let exit = self
            .completed
            .borrow()
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .copied();
        let [stdout, stderr] = &mut *output;
        Ok(Read {
            stdout: stdout.read(),
            stderr: stderr.read(),
            exit,
        })
    }

    /// Wait for the tree, pipe readers and spill writers without consuming output.
    pub async fn done(&self) -> io::Result<Exit> {
        let mut completed = self.completed.clone();
        loop {
            if let Some(result) = completed.borrow().as_ref() {
                return result.as_ref().copied().map_err(Failure::error);
            }
            completed.changed().await.map_err(|_| {
                io::Error::other("managed process supervisor stopped before completion")
            })?;
        }
    }

    /// A timed-out wait returns None and leaves unread bytes intact.
    pub async fn wait(&self, duration: Duration) -> io::Result<Option<Read>> {
        match timeout(duration, self.done()).await {
            Ok(result) => {
                result?;
                self.read().await.map(Some)
            }
            Err(_) => Ok(None),
        }
    }

    /// Kill and reap the whole managed tree before draining final output.
    pub async fn kill(&self) -> io::Result<Read> {
        self.cancel();
        self.done().await?;
        self.read().await
    }

    /// Stop late output first, then await quiescence and remove only owned spill entries.
    pub async fn shutdown(&self) -> io::Result<()> {
        {
            let _output = self.shared.output.lock().expect("managed output lock");
            self.shared.closed.store(true, Ordering::Release);
        }
        self.cancel();
        let completed = self.done().await;
        let cleanup = self
            .shared
            .spill
            .lock()
            .expect("managed spill lock")
            .close();
        completed.map(|_| ()).and(cleanup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Reaped {
        cleaned: AtomicBool,
        fail: bool,
    }

    impl ReapResource for Reaped {
        fn cleanup(&self) -> io::Result<()> {
            if self.fail {
                return Err(io::Error::other("fixture invocation cleanup failed"));
            }
            self.cleaned.store(true, Ordering::Release);
            Ok(())
        }
    }

    fn stream(limit: usize) -> Stream {
        Stream {
            tail: VecDeque::new(),
            total: 0,
            dropped: 0,
            spill_path: PathBuf::from("unused"),
            spill_bytes: 0,
            spill_cap_reported: false,
            pipe_truncated: false,
            truncation_reported: false,
            error: None,
            error_reported: false,
            limits: Limits {
                tail_bytes: limit,
                max_spill_bytes: 3,
            },
        }
    }

    #[test]
    fn bounded_tail_reports_loss_once_without_redelivery() {
        let mut stream = stream(4);
        stream.append(b"abcdef");
        let first = stream.read();
        assert_eq!(first.text, "cdef");
        assert_eq!(
            (first.start_byte, first.end_byte, first.dropped_bytes),
            (2, 6, 2)
        );
        assert!(first.spill_capped);
        assert!(first.spill_capped_new);
        let empty = stream.read();
        assert!(empty.text.is_empty());
        assert_eq!(empty.dropped_bytes, 0);
        assert!(empty.spill_capped);
        assert!(!empty.spill_capped_new);
        stream.append(b"gh");
        let second = stream.read();
        assert_eq!(second.text, "gh");
        assert_eq!(
            (second.start_byte, second.end_byte, second.dropped_bytes),
            (6, 8, 0)
        );
    }

    #[test]
    fn capture_errors_and_pipe_loss_are_visible_once() {
        let mut stream = stream(8);
        stream.pipe_truncated = true;
        stream.error = Some("disk full".to_owned());
        let first = stream.read();
        assert!(first.text.is_empty());
        assert!(first.pipe_truncated);
        assert!(first.pipe_truncated_new);
        assert_eq!(first.error.as_deref(), Some("disk full"));
        assert!(first.error_new);
        let second = stream.read();
        assert!(second.text.is_empty());
        assert!(second.pipe_truncated);
        assert!(!second.pipe_truncated_new);
        assert_eq!(second.error.as_deref(), Some("disk full"));
        assert!(!second.error_new);
    }

    #[test]
    fn ambient_credentials_and_harness_configuration_are_scrubbed() {
        for name in [
            "OPENAI_API_KEY",
            "mySecret",
            "PASSWORD",
            "access_TOKEN",
            "hydra_home",
            "HYDRA_AGENTS_HOME",
        ] {
            assert!(scrubbed(std::ffi::OsStr::new(name)), "{name}");
        }
        for name in ["PATH", "SystemRoot", "TMP", "LANG"] {
            assert!(!scrubbed(std::ffi::OsStr::new(name)), "{name}");
        }
    }

    #[test]
    fn spills_use_random_private_entries_and_explicit_cleanup() {
        let (mut spill, files, paths) = Spill::create().unwrap();
        assert_ne!(paths[0], paths[1]);
        assert!(paths[0]
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("hydra-process-"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(paths[0].parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
            assert_eq!(
                files[0].metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(files);
        spill.close().unwrap();
        spill.close().unwrap();
        assert!(!paths[0].parent().unwrap().exists());
    }

    fn child_test_name() -> String {
        format!(
            "{}::child_fixture",
            module_path!().split_once("::").unwrap().1
        )
    }

    fn spec(mode: &str) -> Spec {
        Spec {
            program: std::env::current_exe().unwrap(),
            args: vec![
                "--exact".to_owned(),
                child_test_name(),
                "--nocapture".to_owned(),
            ],
            cwd: std::env::temp_dir(),
            env: BTreeMap::from([
                ("HYDRA_PROCESS_FIXTURE".to_owned(), mode.to_owned()),
                (
                    "OPENAI_API_KEY".to_owned(),
                    "explicit-managed-fixture-value".to_owned(),
                ),
            ]),
            limits: Limits {
                tail_bytes: 128,
                max_spill_bytes: 96,
            },
            grace_ms: 1_000,
            resource: None,
        }
    }

    /// Runs only in the subprocess created by this module's managed-process tests.
    #[test]
    fn child_fixture() {
        let Ok(mode) = std::env::var("HYDRA_PROCESS_FIXTURE") else {
            return;
        };
        match mode.as_str() {
            "output" => {
                std::io::stdout().write_all(&[b'a'; 2048]).unwrap();
                eprintln!("{}", std::env::var("OPENAI_API_KEY").unwrap());
                std::process::exit(7);
            }
            "slow" => {
                println!("first");
                std::io::stdout().flush().unwrap();
                std::thread::sleep(Duration::from_millis(250));
                println!("second");
                std::process::exit(0);
            }
            "tree" => {
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args(["--exact", &child_test_name(), "--nocapture"])
                    .env("HYDRA_PROCESS_FIXTURE", "linger");
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    child.creation_flags(0x0800_0000);
                }
                let descendant = child.spawn().unwrap();
                println!("descendant={}", descendant.id());
                std::io::stdout().flush().unwrap();
                std::process::exit(0);
            }
            "linger" => {
                println!("ready");
                std::io::stdout().flush().unwrap();
                std::thread::sleep(Duration::from_secs(60));
                std::process::exit(0);
            }
            _ => panic!("unknown managed process fixture"),
        }
    }

    #[tokio::test]
    async fn spawn_failure_reports_executable_without_arguments_or_environment() {
        let mut spec = spec("output");
        let resource = Arc::new(Reaped::default());
        spec.resource = Some(resource.clone());
        spec.program = std::env::temp_dir().join(format!("missing-process-{}", Uuid::new_v4()));
        let error = match spawn(spec) {
            Ok(_) => panic!("unexpected process"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("missing-process-"));
        assert!(!error.to_string().contains("explicit-managed-fixture-value"));
        assert!(resource.cleaned.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn foreground_capture_caps_memory_and_disk_until_explicit_shutdown() {
        let process = spawn(spec("output")).unwrap();
        let result = process
            .wait(Duration::from_secs(10))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.exit.unwrap().code, Some(7));
        assert!(result.stdout.dropped_bytes > 0);
        assert_eq!(result.stdout.text, "a".repeat(128));
        assert_eq!(result.stdout.spill_bytes, 96);
        assert_eq!(
            std::fs::metadata(&result.stdout.spill_path).unwrap().len(),
            96
        );
        assert_eq!(result.stderr.text, "explicit-managed-fixture-value\n");
        assert!(process.read().await.unwrap().stdout.text.is_empty());
        assert_eq!(process.done().await.unwrap().code, Some(7));
        process.shutdown().await.unwrap();
        process.shutdown().await.unwrap();
        assert!(!result.stdout.spill_path.exists());
    }

    #[tokio::test]
    async fn timed_wait_and_completion_monitor_do_not_consume_output() {
        let process = spawn(spec("slow")).unwrap();
        assert!(process
            .wait(Duration::from_millis(5))
            .await
            .unwrap()
            .is_none());
        assert_eq!(process.done().await.unwrap().code, Some(0));
        let result = process.read().await.unwrap();
        assert!(result.stdout.text.contains("first"));
        assert!(result.stdout.text.contains("second"));
        assert!(process.read().await.unwrap().stdout.text.is_empty());
        process.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn kill_reaps_before_returning_and_shutdown_closes_readers() {
        let resource = Arc::new(Reaped::default());
        let mut spec = spec("linger");
        spec.resource = Some(resource.clone());
        let process = spawn(spec).unwrap();
        let result = timeout(Duration::from_secs(10), process.kill())
            .await
            .unwrap()
            .unwrap();
        assert!(result.exit.unwrap().killed);
        assert!(resource.cleaned.load(Ordering::Acquire));
        process.shutdown().await.unwrap();
        assert_eq!(
            process.read().await.err().unwrap().kind(),
            io::ErrorKind::BrokenPipe
        );
        process.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn leader_exit_stops_inherited_descendants_and_pipe_holders() {
        let process = spawn(spec("tree")).unwrap();
        let exit = timeout(Duration::from_secs(10), process.done())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(exit.code, Some(0));
        let result = process.read().await.unwrap();
        assert!(result.stdout.text.contains("descendant="));
        process.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn dropping_final_owner_reaps_and_removes_spills() {
        let resource = Arc::new(Reaped::default());
        let mut spec = spec("linger");
        spec.resource = Some(resource.clone());
        let process = spawn(spec).unwrap();
        let spill = process.read().await.unwrap().stdout.spill_path;
        let directory = spill.parent().unwrap().to_owned();
        drop(process);
        timeout(Duration::from_secs(10), async {
            while directory.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(resource.cleaned.load(Ordering::Acquire));
    }

    #[test]
    fn rejected_prepared_spec_releases_its_invocation_resource() {
        let resource = Arc::new(Reaped::default());
        let mut spec = spec("output");
        spec.resource = Some(resource.clone());
        drop(spec);
        assert!(resource.cleaned.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn completion_does_not_report_success_before_invocation_cleanup() {
        let mut spec = spec("slow");
        spec.resource = Some(Arc::new(Reaped {
            cleaned: AtomicBool::new(false),
            fail: true,
        }));
        let process = spawn(spec).unwrap();
        let error = process
            .done()
            .await
            .err()
            .expect("cleanup failure must surface");
        assert!(error
            .to_string()
            .contains("fixture invocation cleanup failed"));
        assert!(process.shutdown().await.is_err());
    }
}
