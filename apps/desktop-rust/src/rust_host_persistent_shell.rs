//! Owner-scoped command framing over a supervised, continuously drained PTY.

use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch, Mutex as AsyncMutex},
    task::JoinHandle,
};

/// A write completes only after all its bytes have reached the terminal.
pub(super) struct Write {
    pub bytes: Vec<u8>,
    pub done: oneshot::Sender<Result<(), String>>,
}

/// The backend emits terminal exit only after draining its final output.
pub(super) enum Event {
    Output(Vec<u8>),
    Exited {
        code: Option<i32>,
        signal: Option<i32>,
    },
    Failed(String),
}

/// Backend stop completion includes the process tree, I/O tasks and sandbox resources.
pub(super) struct Transport {
    pub input: mpsc::Sender<Write>,
    pub events: mpsc::Receiver<Event>,
    pub stop: watch::Sender<bool>,
    pub stopped: watch::Receiver<Option<Result<(), String>>>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Dialect {
    Bash,
    PowerShell,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Config {
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
}

#[derive(Debug)]
pub(super) struct Output {
    pub text: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub truncated: bool,
    pub reset: bool,
}

struct State {
    capture: Option<Capture>,
    exit: Option<(Option<i32>, Option<i32>)>,
    error: Option<String>,
    closed: bool,
    initialized: bool,
}

/// A session survives command completion; callers retain it across user turns.
pub(super) struct Session {
    dialect: Dialect,
    config: Config,
    input: mpsc::Sender<Write>,
    stop: watch::Sender<bool>,
    stopped: watch::Receiver<Option<Result<(), String>>>,
    state: Arc<Mutex<State>>,
    changed: watch::Receiver<u64>,
    commands: AsyncMutex<()>,
    collector: AsyncMutex<Option<JoinHandle<()>>>,
}

const RESET: &str = "[The persistent shell was reset. The next call starts a fresh shell.]";

impl Session {
    /// Register ownership synchronously; the first command performs private initialization.
    pub fn start(mut transport: Transport, dialect: Dialect, config: Config) -> Arc<Self> {
        let state = Arc::new(Mutex::new(State {
            capture: None,
            exit: None,
            error: None,
            closed: false,
            initialized: false,
        }));
        let (notify, changed) = watch::channel(0u64);
        let shared = Arc::clone(&state);
        let collector = tokio::spawn(async move {
            while let Some(event) = transport.events.recv().await {
                let mut state = shared.lock().unwrap();
                match event {
                    Event::Output(bytes) => {
                        if let Some(capture) = &mut state.capture {
                            capture.feed(&bytes);
                        }
                    }
                    Event::Exited { code, signal } => state.exit = Some((code, signal)),
                    Event::Failed(error) => {
                        state.error.get_or_insert(error);
                    }
                }
                notify.send_modify(|generation| *generation = generation.wrapping_add(1));
            }
            let mut state = shared.lock().unwrap();
            if !state.closed && state.exit.is_none() && state.error.is_none() {
                state.error = Some("persistent terminal output closed before shell exit".into());
            }
            notify.send_modify(|generation| *generation = generation.wrapping_add(1));
        });
        Arc::new(Self {
            dialect,
            config,
            input: transport.input,
            stop: transport.stop,
            stopped: transport.stopped,
            state,
            changed,
            commands: AsyncMutex::new(()),
            collector: AsyncMutex::new(Some(collector)),
        })
    }

    pub fn is_closed(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.closed || state.exit.is_some() || state.error.is_some()
    }

    /// Only successful backend cleanup releases the original permission fence.
    pub fn is_stopped(&self) -> bool {
        matches!(self.stopped.borrow().as_ref(), Some(Ok(())))
    }

    /// Serialize commands without letting cancellation of a queued call stop its predecessor.
    pub async fn execute(
        &self,
        command: &str,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<Output> {
        if command.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "command must be a non-empty string",
            ));
        }
        let mut signal = cancel.clone();
        if *signal.borrow() {
            return Err(cancelled());
        }
        let _command = tokio::select! {
            biased;
            _ = signal.changed() => return Err(cancelled()),
            guard = self.commands.lock() => guard,
        };
        if *signal.borrow() {
            return Err(cancelled());
        }
        if self.config.timeout_ms == 0 || self.config.max_output_bytes == 0 {
            self.shutdown().await?;
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "persistent shell limits must be positive",
            ));
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(self.config.timeout_ms);
        let initialized = self.state.lock().unwrap().initialized;
        if !initialized {
            let setup = match self.dialect {
                Dialect::Bash => "stty -echo 2>/dev/null; :",
                Dialect::PowerShell => "$global:ProgressPreference = 'SilentlyContinue'; $null = 0",
            };
            let output = self.execute_locked(setup, cancel, deadline).await?;
            if output.reset || output.exit_code != Some(0) {
                self.shutdown().await?;
                return Err(io::Error::other("persistent shell initialization failed"));
            }
            self.state.lock().unwrap().initialized = true;
        }
        self.execute_locked(command, cancel, deadline).await
    }

    async fn execute_locked(
        &self,
        command: &str,
        cancel: &watch::Receiver<bool>,
        deadline: tokio::time::Instant,
    ) -> io::Result<Output> {
        let mut signal = cancel.clone();
        if *signal.borrow() {
            return Err(cancelled());
        }
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let start = format!("__HYDRA_{nonce}_START__");
        let end = format!("__HYDRA_{nonce}_END__:");
        let wrapper = wrap(self.dialect, command, &start, &end);
        {
            let mut state = self.state.lock().unwrap();
            if state.closed || state.exit.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "persistent shell is closed",
                ));
            }
            if let Some(error) = &state.error {
                return Err(io::Error::other(error.clone()));
            }
            state.capture = Some(Capture::new(start, end, self.config.max_output_bytes));
        }
        let mut changed = self.changed.clone();
        let operation = async {
            let (done, written) = oneshot::channel();
            self.input
                .send(Write {
                    bytes: wrapper.into_bytes(),
                    done,
                })
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::BrokenPipe, "persistent shell input closed")
                })?;
            written
                .await
                .map_err(|_| io::Error::other("persistent terminal write was not acknowledged"))?
                .map_err(io::Error::other)?;
            loop {
                {
                    let state = self.state.lock().unwrap();
                    if let Some(error) = &state.error {
                        return Err(io::Error::other(error.clone()));
                    }
                    if state.closed {
                        return Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "persistent shell is closed",
                        ));
                    }
                    if state
                        .capture
                        .as_ref()
                        .is_some_and(|capture| capture.status.is_some())
                        || state.exit.is_some()
                    {
                        return Ok(());
                    }
                }
                changed
                    .changed()
                    .await
                    .map_err(|_| io::Error::other("persistent terminal reader stopped"))?;
            }
        };
        let result = tokio::select! {
            biased;
            _ = signal.changed() => None,
            result = tokio::time::timeout_at(deadline, operation) => Some(result),
        };
        // Cancellation also wins when it coincides with a successful completion frame.
        if result.is_none() || *signal.borrow() {
            self.shutdown().await?;
            self.state.lock().unwrap().capture.take();
            return Err(cancelled());
        }
        let timed_out = match result.unwrap() {
            Err(_) => true,
            Ok(Err(error)) => {
                self.shutdown().await?;
                self.state.lock().unwrap().capture.take();
                return Err(error);
            }
            Ok(Ok(())) => false,
        };
        let (mut capture, exited) = {
            let mut state = self.state.lock().unwrap();
            (
                state.capture.take().expect("command owns its capture"),
                state.exit,
            )
        };
        let reset = timed_out || exited.is_some();
        if reset {
            self.shutdown().await?;
        }
        let mut text = capture.text();
        if capture.truncated {
            append(&mut text, "[output truncated]");
        }
        if timed_out {
            append(
                &mut text,
                &format!("[timed out after {}ms]", self.config.timeout_ms),
            );
        }
        if let Some((code, signal)) = exited {
            append(
                &mut text,
                &match signal {
                    Some(signal) => format!("[shell killed by signal: {signal}]"),
                    None => format!(
                        "[shell exited: code {}]",
                        code.map_or_else(|| "unknown".into(), |code| code.to_string())
                    ),
                },
            );
        } else if let Some(code) = capture.status.filter(|code| *code != 0) {
            append(&mut text, &format!("[exit code: {code}]"));
        }
        if reset {
            append(&mut text, RESET);
        }
        Ok(Output {
            text,
            exit_code: capture.status,
            timed_out,
            truncated: capture.truncated,
            reset,
        })
    }

    /// Close admission, then await backend process-tree and I/O cleanup.
    pub async fn shutdown(&self) -> io::Result<()> {
        self.state.lock().unwrap().closed = true;
        self.stop.send_replace(true);
        let mut stopped = self.stopped.clone();
        let result = loop {
            if let Some(result) = stopped.borrow().as_ref() {
                break result.clone().map_err(io::Error::other);
            }
            if stopped.changed().await.is_err() {
                break Err(io::Error::other(
                    "persistent terminal stopped without cleanup confirmation",
                ));
            }
        };
        if let Some(collector) = self.collector.lock().await.take() {
            // A completed backend owns no remaining event producer or output reader.
            collector.abort();
            if let Err(error) = collector.await {
                if !error.is_cancelled() {
                    return Err(io::Error::other(format!(
                        "persistent terminal reader failed: {error}"
                    )));
                }
            }
        }
        result
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}

fn cancelled() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "persistent shell command cancelled",
    )
}

fn append(text: &mut String, line: &str) {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
}

fn wrap(dialect: Dialect, command: &str, start: &str, end: &str) -> String {
    // Split private markers so terminal echo cannot imitate a completed marker line.
    let (start_a, start_b) = start.split_at(start.len() / 2);
    let (end_a, end_b) = end.split_at(end.len() / 2);
    match dialect {
        Dialect::Bash => {
            let quoted = command.replace('\'', "'\\''");
            format!("builtin printf '%s%s\\n' '{start_a}' '{start_b}'; builtin eval -- '{quoted}'; __hydra_status=$?; builtin printf '%s%s%d\\n' '{end_a}' '{end_b}' \"$__hydra_status\"\n")
        }
        Dialect::PowerShell => {
            let quoted = command
                .replace('`', "``")
                .replace('"', "`\"")
                .replace('$', "`$")
                .replace('\r', "")
                .replace('\n', "`n")
                .replace('\x1b', "`e");
            format!("Write-Output ('{start_a}' + '{start_b}'); $LASTEXITCODE = $null; $__hydra_status = 1; try {{ Invoke-Expression \"{quoted}\"; $__hydra_ok = $? }} catch {{ $__hydra_ok = $false; $LASTEXITCODE = $null; Microsoft.PowerShell.Utility\\Write-Error -ErrorRecord $_ -ErrorAction Continue }}; if ($null -ne $LASTEXITCODE) {{ $__hydra_status = [int]$LASTEXITCODE }} else {{ $__hydra_status = if ($__hydra_ok) {{ 0 }} else {{ 1 }} }}; Write-Output ('{end_a}' + '{end_b}' + $__hydra_status)\r\n")
        }
    }
}

fn terminal_text(bytes: &[u8]) -> String {
    static ANSI: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"\x1b(?:\[[0-?]*[ -/]*(?:[@-~]|$)|\][^\x07]*?(?:\x07|\x1b\\|$)|[ -/]*[0-~])?|\x07",
        )
        .expect("terminal control sequence pattern")
    });
    let text = String::from_utf8_lossy(bytes);
    ANSI.replace_all(&text, "").replace("\r\n", "\n")
}

// ConPTY may clear the remaining prompt cells after writing the complete start marker.
const START_LINE_ENDINGS: [&[u8]; 4] = [b"\n", b"\r\n", b"\x1b[K\r\n", b"\x1b[0K\r\n"];
const MAX_START_LINE_ENDING_BYTES: usize = b"\x1b[32767X\r\n".len();

fn is_start_line(data: &[u8], marker: &[u8]) -> bool {
    if START_LINE_ENDINGS.iter().any(|ending| {
        data.strip_suffix(*ending)
            .is_some_and(|line| line.ends_with(marker))
    }) {
        return true;
    }
    let Some(line) = data.strip_suffix(b"X\r\n") else {
        return false;
    };
    let Some(escape) = line.iter().rposition(|byte| *byte == b'\x1b') else {
        return false;
    };
    let Some(count) = line[escape..].strip_prefix(b"\x1b[") else {
        return false;
    };
    line[..escape].ends_with(marker)
        && (1..=5).contains(&count.len())
        && matches!(count.first(), Some(b'1'..=b'9'))
        && count.iter().all(u8::is_ascii_digit)
        && std::str::from_utf8(count)
            .ok()
            .and_then(|count| count.parse::<u16>().ok())
            .is_some_and(|count| count <= i16::MAX as u16)
}

struct Capture {
    start: Vec<u8>,
    end: Vec<u8>,
    pending: VecDeque<u8>,
    body: bool,
    output: Vec<u8>,
    limit: usize,
    truncated: bool,
    status: Option<i32>,
}

impl Capture {
    fn new(start: String, end: String, limit: usize) -> Self {
        Self {
            start: start.into_bytes(),
            end: end.into_bytes(),
            pending: VecDeque::new(),
            body: false,
            output: Vec::new(),
            limit,
            truncated: false,
            status: None,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.status.is_some() {
                break;
            }
            self.pending.push_back(byte);
            if !self.body {
                let data = self.pending.make_contiguous();
                if is_start_line(data, &self.start) {
                    self.body = true;
                    self.pending.clear();
                } else if self.pending.len() > self.start.len() + MAX_START_LINE_ENDING_BYTES {
                    self.pending.pop_front();
                }
                continue;
            }
            loop {
                let data = self.pending.make_contiguous();
                if self.end.starts_with(data) {
                    break;
                }
                if data.starts_with(&self.end) {
                    let suffix = &data[self.end.len()..];
                    if let Some(number) = suffix.strip_suffix(b"\n") {
                        let number = number.strip_suffix(b"\r").unwrap_or(number);
                        if let Ok(number) = std::str::from_utf8(number).unwrap_or("").parse::<i32>()
                        {
                            self.status = Some(number);
                            self.pending.clear();
                            break;
                        }
                    } else if suffix.len() <= 12
                        && suffix.iter().enumerate().all(|(index, byte)| {
                            byte.is_ascii_digit()
                                || (index == 0 && *byte == b'-')
                                || (index == suffix.len() - 1 && *byte == b'\r')
                        })
                    {
                        break;
                    }
                }
                let byte = self.pending.pop_front().unwrap();
                self.emit(byte);
                if self.pending.is_empty() {
                    break;
                }
            }
        }
    }

    fn emit(&mut self, byte: u8) {
        if self.output.len() < self.limit {
            self.output.push(byte);
        } else {
            self.truncated = true;
        }
    }

    fn text(&mut self) -> String {
        // Incomplete private framing is never returned as command output.
        if self.body
            && !self.end.starts_with(self.pending.make_contiguous())
            && !self.pending.make_contiguous().starts_with(&self.end)
        {
            while let Some(byte) = self.pending.pop_front() {
                self.emit(byte);
            }
        }
        terminal_text(&self.output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conpty_clear_to_end_of_line_preserves_start_framing_across_every_chunk_boundary() {
        let endings = START_LINE_ENDINGS
            .into_iter()
            .map(<[u8]>::to_vec)
            .chain([1, 72, 160, 32767].map(|count| format!("\x1b[{count}X\r\n").into_bytes()));
        for ending in endings {
            let mut frame = b"PS fixture> __HYDRA_expected_START__".to_vec();
            frame.extend_from_slice(&ending);
            frame.extend_from_slice(b"owned output\r\n__HYDRA_expected_END__:0\r\n");
            for split in 0..=frame.len() {
                let mut capture = Capture::new(
                    "__HYDRA_expected_START__".into(),
                    "__HYDRA_expected_END__:".into(),
                    1000,
                );
                capture.feed(&frame[..split]);
                capture.feed(&frame[split..]);
                assert_eq!(capture.status, Some(0), "ending {ending:?}, split {split}");
                assert_eq!(capture.text(), "owned output\n");
            }
            let mut capture = Capture::new(
                "__HYDRA_expected_START__".into(),
                "__HYDRA_expected_END__:".into(),
                1000,
            );
            for byte in frame {
                capture.feed(&[byte]);
            }
            assert_eq!(capture.status, Some(0));
            assert_eq!(capture.text(), "owned output\n");
        }
    }

    #[test]
    fn startup_framing_rejects_spoofed_markers_and_other_terminal_suffixes() {
        for spoof in [
            "__HYDRA_other_START__\x1b[K\r\n",
            "__HYDRA_expected_STAR\x1b[K\r\n",
            "'__HYDRA_expected_' + 'START__'\x1b[K\r\n",
            "__HYDRA_expected_START__extra\x1b[K\r\n",
            "__HYDRA_expected_START__\x1b[2K\r\n",
            "__HYDRA_expected_START__\x1b[31m\r\n",
            "__HYDRA_expected_START__\x1b[K\n",
            "__HYDRA_expected_START__\x1b[K",
            "__HYDRA_other_START__\x1b[72X\r\n",
            "'__HYDRA_expected_' + 'START__'\x1b[72X\r\n",
            "__HYDRA_expected_START__\x1b[0X\r\n",
            "__HYDRA_expected_START__\x1b[-1X\r\n",
            "__HYDRA_expected_START__\x1b[+72X\r\n",
            "__HYDRA_expected_START__\x1b[32768X\r\n",
            "__HYDRA_expected_START__\x1b[99999X\r\n",
            "__HYDRA_expected_START__\x1b[00072X\r\n",
            "__HYDRA_expected_START__\x1b[72;1X\r\n",
            "__HYDRA_expected_START__\x1b[72Y\r\n",
            "__HYDRA_expected_START__\x1b[72X\x1b[K\r\n",
            "__HYDRA_expected_START__\x1b[72X\n",
            "__HYDRA_expected_START__\x1b[72X",
        ] {
            let mut capture = Capture::new(
                "__HYDRA_expected_START__".into(),
                "__HYDRA_expected_END__:".into(),
                1000,
            );
            for byte in spoof.bytes().chain(
                b"foreign output\r\n__HYDRA_expected_END__:0\r\n"
                    .iter()
                    .copied(),
            ) {
                capture.feed(&[byte]);
            }
            assert!(!capture.body, "accepted {spoof:?}");
            assert_eq!(capture.status, None, "accepted {spoof:?}");
            assert_eq!(capture.text(), "");
            capture.feed(
                b"__HYDRA_expected_START__\x1b[K\r\nowned output\r\n__HYDRA_expected_END__:0\r\n",
            );
            assert_eq!(capture.status, Some(0));
            assert_eq!(capture.text(), "owned output\n");
        }
    }

    #[test]
    fn terminal_controls_do_not_hide_line_prefixes_or_leak_style_sequences() {
        let mut capture = Capture::new("START".into(), "END:".into(), 1000);
        for byte in b"START\r\n\x1b[?25lFRAME_VALUE|retained\r\n\x1b[38;5;9mException: denied\r\n\x1b[mEND:1\r\n" {
            capture.feed(&[*byte]);
        }
        assert_eq!(capture.status, Some(1));
        assert_eq!(capture.text(), "FRAME_VALUE|retained\nException: denied\n");
        assert_eq!(terminal_text(b"visible\x1b[38;5;"), "visible");
        assert_eq!(terminal_text(b"a\x1b]0;title\x07b\x1b7c"), "abc");
        assert_eq!(terminal_text(b"a\x1b]0;title\x1b\\b"), "ab");
        assert_eq!(terminal_text(b"visible\x1b]partial"), "visible");
    }

    fn fixture(
        timeout_ms: u64,
    ) -> (
        Arc<Session>,
        mpsc::Receiver<Write>,
        mpsc::Sender<Event>,
        watch::Receiver<bool>,
        watch::Sender<Option<Result<(), String>>>,
    ) {
        let (input, writes) = mpsc::channel(4);
        let (events, output) = mpsc::channel(4);
        let (stop, requested) = watch::channel(false);
        let (stopped, completion) = watch::channel(None);
        let session = Session::start(
            Transport {
                input,
                events: output,
                stop,
                stopped: completion,
            },
            Dialect::Bash,
            Config {
                timeout_ms,
                max_output_bytes: 100,
            },
        );
        (session, writes, events, requested, stopped)
    }

    async fn answer(write: Write, events: &mpsc::Sender<Event>, body: &str, code: i32) {
        let wrapper = String::from_utf8(write.bytes).unwrap();
        let parts = wrapper.split('\'').collect::<Vec<_>>();
        let start = format!("{}{}", parts[3], parts[5]);
        let end_start = wrapper.rfind("builtin printf").unwrap();
        let parts = wrapper[end_start..].split('\'').collect::<Vec<_>>();
        let end = format!("{}{}", parts[3], parts[5]);
        write.done.send(Ok(())).unwrap();
        events
            .send(Event::Output(
                format!("{start}\r\n{body}{end}{code}\r\n").into_bytes(),
            ))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn queued_cancellation_does_not_stop_the_active_shell_and_nonzero_keeps_it_usable() {
        let (session, mut writes, events, requested, stopped) = fixture(1000);
        let (_keep, cancel) = watch::channel(false);
        let first = tokio::spawn({
            let session = Arc::clone(&session);
            let cancel = cancel.clone();
            async move { session.execute("first", &cancel).await }
        });
        answer(writes.recv().await.unwrap(), &events, "", 0).await;
        let active = writes.recv().await.unwrap();
        let (cancel_queued, queued) = watch::channel(false);
        let second = tokio::spawn({
            let session = Arc::clone(&session);
            async move { session.execute("second", &queued).await }
        });
        cancel_queued.send_replace(true);
        assert_eq!(
            second.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert!(!*requested.borrow());
        answer(active, &events, "first output", 7).await;
        let first = first.await.unwrap().unwrap();
        assert_eq!(first.exit_code, Some(7));
        assert!(!first.reset);
        let third = tokio::spawn({
            let session = Arc::clone(&session);
            async move { session.execute("third", &cancel).await }
        });
        answer(writes.recv().await.unwrap(), &events, "third output", 0).await;
        assert_eq!(third.await.unwrap().unwrap().text, "third output");
        stopped.send_replace(Some(Ok(())));
        session.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn timeout_waits_for_backend_cleanup_and_reports_partial_output() {
        let (session, mut writes, events, mut requested, stopped) = fixture(100);
        let (_keep, cancel) = watch::channel(false);
        let mut call = tokio::spawn({
            let session = Arc::clone(&session);
            async move { session.execute("slow", &cancel).await }
        });
        answer(writes.recv().await.unwrap(), &events, "", 0).await;
        let write = writes.recv().await.unwrap();
        let wrapper = String::from_utf8(write.bytes).unwrap();
        let parts = wrapper.split('\'').collect::<Vec<_>>();
        events
            .send(Event::Output(
                format!("{}{}\npartial", parts[3], parts[5]).into_bytes(),
            ))
            .await
            .unwrap();
        write.done.send(Ok(())).unwrap();
        requested.changed().await.unwrap();
        assert!(session.is_closed());
        assert!(!session.is_stopped());
        assert!(tokio::time::timeout(Duration::from_millis(10), &mut call)
            .await
            .is_err());
        stopped.send_replace(Some(Ok(())));
        let output = call.await.unwrap().unwrap();
        assert!(output.timed_out && output.reset);
        assert!(output.text.starts_with("partial\n[timed out"));
        assert!(session.is_stopped());
    }

    #[tokio::test]
    async fn cancellation_during_write_waits_for_cleanup_and_discards_output() {
        let (session, mut writes, events, mut requested, stopped) = fixture(1000);
        let (cancel, signal) = watch::channel(false);
        let mut call = tokio::spawn({
            let session = Arc::clone(&session);
            async move { session.execute("in flight", &signal).await }
        });
        answer(writes.recv().await.unwrap(), &events, "", 0).await;
        let write = writes.recv().await.unwrap();
        cancel.send_replace(true);
        requested.changed().await.unwrap();
        assert!(!session.is_stopped());
        assert!(tokio::time::timeout(Duration::from_millis(10), &mut call)
            .await
            .is_err());
        write.done.send(Err("cancelled write".into())).ok();
        stopped.send_replace(Some(Ok(())));
        assert_eq!(
            call.await.unwrap().unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn framing_ignores_echo_and_handles_every_stream_split() {
        let bytes = b"Write-Output 'START'; Write-Output ('END:' + $code)\r\nSTART\r\nhello\r\nEND:-12\r\nprompt";
        for size in 1..bytes.len() {
            let mut capture = Capture::new("START".into(), "END:".into(), 100);
            for chunk in bytes.chunks(size) {
                capture.feed(chunk);
            }
            assert_eq!(capture.status, Some(-12));
            assert_eq!(capture.text(), "hello\n");
            assert!(!capture.truncated);
        }
    }

    #[test]
    fn output_keeps_its_prefix_while_completion_remains_detectable() {
        let mut capture = Capture::new("START".into(), "END:".into(), 3);
        capture.feed(b"START\nabcdefEND:0\n");
        assert_eq!(capture.status, Some(0));
        assert_eq!(capture.text(), "abc");
        assert!(capture.truncated);
        assert!(capture.pending.len() <= capture.end.len() + 12);
    }

    #[test]
    fn malformed_status_is_output_and_partial_private_status_is_hidden() {
        let mut capture = Capture::new("START".into(), "END:".into(), 100);
        capture.feed(b"START\nvalueEND:fake\nEND:-");
        assert_eq!(capture.text(), "valueEND:fake\n");
        assert_eq!(capture.status, None);
    }

    #[test]
    fn terminating_pwsh_errors_are_rendered_without_stopping_the_completion_frame() {
        let wrapper = wrap(Dialect::PowerShell,
            "$ErrorActionPreference='Stop'; Set-Content -LiteralPath 'denied' -Value 'value' -ErrorAction Stop",
            "PRIVATE_START", "PRIVATE_END:");
        let catch = wrapper.find("catch {").unwrap();
        let status = wrapper.find("if ($null -ne $LASTEXITCODE)").unwrap();
        let handler = &wrapper[catch..status];
        assert!(handler.contains("$__hydra_ok = $false; $LASTEXITCODE = $null;"));
        assert!(handler.contains(
            "Microsoft.PowerShell.Utility\\Write-Error -ErrorRecord $_ -ErrorAction Continue"
        ));
        assert!(wrapper[status..].contains("Write-Output ("));
        assert_eq!(wrapper.matches('\n').count(), 1);
    }

    #[test]
    fn wrappers_preserve_shell_syntax_and_keep_pwsh_input_on_one_line() {
        let bash = wrap(
            Dialect::Bash,
            "export X='a'; cd /tmp\nprintf '%s' \"$X\"",
            "START",
            "END:",
        );
        assert!(bash.contains("builtin eval -- 'export X='\\''a'\\''"));
        let pwsh = wrap(
            Dialect::PowerShell,
            "$env:X=\"a`b\"\nWrite-Output $env:X",
            "START",
            "END:",
        );
        assert_eq!(pwsh.matches('\n').count(), 1);
        assert!(pwsh.contains("`$env:X=`\"a``b`\"`n"));
        let wrapper = wrap(
            Dialect::PowerShell,
            "Write-Output 'value'",
            "PRIVATE_START",
            "PRIVATE_END:",
        );
        assert!(!wrapper.contains("PRIVATE_START"));
        assert!(!wrapper.contains("PRIVATE_END:"));
    }
}
