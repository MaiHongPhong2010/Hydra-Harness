//! Bounded CLI account commands over the Host's managed process-tree owner.

use super::process::{self, Process};
use std::{
    collections::BTreeMap,
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

const STDOUT_BYTES: usize = 1_048_576;
const STDERR_LINE_BYTES: usize = 4_096;
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Command output retained only for the registering adapter's account parser.
#[derive(Debug)]
pub(super) struct CommandResult {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
}

/// Credential-free execution failure safe for an account's operation result.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Failure {
    pub code: &'static str,
    pub exit_code: Option<i32>,
}

fn failure(code: &'static str) -> Failure {
    Failure {
        code,
        exit_code: None,
    }
}

/// Output origin used by adapters whose authorization links have a defined stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stream {
    Stdout,
    Stderr,
}

/// Run a registered absolute executable and reap its entire tree before returning.
///
/// Complete stdout and stderr lines reach `on_line` before settlement. Oversized stderr
/// lines are skipped. A nonzero ordinary exit remains available to the adapter.
///
/// # Parameters
/// `executable` and `cwd` are Host-validated absolute paths. `args` are the adapter's
/// native arguments. `timeout` bounds execution, and `cancel` belongs to its operation.
/// `on_line` may observe authorization links but receives no partial or truncated line.
pub(super) async fn run(
    executable: &Path,
    args: &[String],
    cwd: &Path,
    timeout: Duration,
    cancel: &mut watch::Receiver<bool>,
    mut on_line: impl FnMut(&str),
) -> Result<CommandResult, Failure> {
    run_with_stream(executable, args, cwd, timeout, cancel, |_, line| {
        on_line(line)
    })
    .await
}

/// Run the same managed command while preserving each complete line's stream identity.
pub(super) async fn run_with_stream(
    executable: &Path,
    args: &[String],
    cwd: &Path,
    timeout: Duration,
    cancel: &mut watch::Receiver<bool>,
    mut on_line: impl FnMut(Stream, &str),
) -> Result<CommandResult, Failure> {
    if *cancel.borrow() || cancel.has_changed().is_err() {
        return Err(failure("cancelled"));
    }
    if !executable.is_absolute() || !cwd.is_absolute() || timeout.is_zero() {
        return Err(failure("start-failed"));
    }
    let deadline = Instant::now() + timeout;
    let process = process::spawn(process::Spec {
        program: executable.to_owned(),
        args: args.to_vec(),
        cwd: cwd.to_owned(),
        env: BTreeMap::new(),
        limits: process::Limits {
            tail_bytes: STDOUT_BYTES + 1,
            max_spill_bytes: 0,
        },
        grace_ms: 2_000,
        resource: None,
    })
    .map_err(|_| failure("start-failed"))?;
    let result = collect(&process, deadline, cancel, &mut on_line).await;
    let cleanup = process.shutdown().await;
    match result {
        Err(error) => Err(error),
        Ok(_) if cleanup.is_err() => Err(failure("process-failed")),
        Ok(result) => Ok(result),
    }
}

async fn collect(
    process: &Process,
    deadline: Instant,
    cancel: &mut watch::Receiver<bool>,
    on_line: &mut impl FnMut(Stream, &str),
) -> Result<CommandResult, Failure> {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut output_lines = Lines::new(STDOUT_BYTES);
    let mut error_lines = Lines::new(STDERR_LINE_BYTES);
    loop {
        if *cancel.borrow() || cancel.has_changed().is_err() {
            return Err(failure("cancelled"));
        }
        if Instant::now() >= deadline {
            return Err(failure("timed-out"));
        }
        let read = process
            .read_bytes()
            .map_err(|_| failure("process-failed"))?;
        if read.stdout_dropped_bytes != 0
            || stdout.len().saturating_add(read.stdout.len()) > STDOUT_BYTES
        {
            return Err(failure("output-limit"));
        }
        stdout.extend_from_slice(&read.stdout);
        output_lines.push(&read.stdout, &mut |line| on_line(Stream::Stdout, line))?;
        if read.stderr_dropped_bytes != 0 {
            error_lines.lost_prefix();
            stderr.clear();
        }
        let remaining = STDERR_LINE_BYTES.saturating_sub(read.stderr.len());
        stderr.drain(..stderr.len().saturating_sub(remaining));
        stderr
            .extend_from_slice(&read.stderr[read.stderr.len().saturating_sub(STDERR_LINE_BYTES)..]);
        error_lines.push(&read.stderr, &mut |line| on_line(Stream::Stderr, line))?;
        if let Some(exit) = read.exit {
            if *cancel.borrow() {
                return Err(failure("cancelled"));
            }
            if exit.signal.is_some() || exit.killed {
                return Err(Failure {
                    code: "process-failed",
                    exit_code: exit.code,
                });
            }
            output_lines.end(&mut |line| on_line(Stream::Stdout, line))?;
            error_lines.end(&mut |line| on_line(Stream::Stderr, line))?;
            return Ok(CommandResult {
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
                exit_code: exit.code,
            });
        }
        tokio::select! {
            biased;
            _ = cancel.changed() => {},
            _ = tokio::time::sleep_until(deadline) => return Err(failure("timed-out")),
            _ = process.done() => {},
            _ = tokio::time::sleep(POLL_INTERVAL) => {},
        }
    }
}

struct Lines {
    bytes: Vec<u8>,
    limit: usize,
    skipping: bool,
    carriage_return: bool,
}

impl Lines {
    fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
            skipping: false,
            carriage_return: false,
        }
    }

    fn lost_prefix(&mut self) {
        self.bytes.clear();
        self.skipping = true;
        self.carriage_return = false;
    }

    fn emit(&mut self, on_line: &mut impl FnMut(&str)) -> Result<(), Failure> {
        if !self.skipping {
            catch_unwind(AssertUnwindSafe(|| {
                on_line(&String::from_utf8_lossy(&self.bytes));
            }))
            .map_err(|_| failure("process-failed"))?;
        }
        self.bytes.clear();
        self.skipping = false;
        Ok(())
    }

    fn push(&mut self, bytes: &[u8], on_line: &mut impl FnMut(&str)) -> Result<(), Failure> {
        for &byte in bytes {
            if byte == b'\n' && self.carriage_return {
                self.carriage_return = false;
                continue;
            }
            self.carriage_return = byte == b'\r';
            if matches!(byte, b'\r' | b'\n') {
                self.emit(on_line)?;
            } else if !self.skipping {
                if self.bytes.len() == self.limit {
                    self.bytes.clear();
                    self.skipping = true;
                } else {
                    self.bytes.push(byte);
                }
            }
        }
        Ok(())
    }

    fn end(&mut self, on_line: &mut impl FnMut(&str)) -> Result<(), Failure> {
        if !self.bytes.is_empty() {
            self.emit(on_line)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn child_arguments(name: &str) -> Vec<String> {
        let module = module_path!().split_once("::").unwrap().1;
        vec![
            "--exact".into(),
            format!("{module}::{name}"),
            "--ignored".into(),
            "--nocapture".into(),
        ]
    }

    #[test]
    fn split_utf8_crlf_lone_carriage_return_and_final_line_are_preserved() {
        let mut lines = Lines::new(64);
        let mut observed = Vec::new();
        let mut emit = |line: &str| observed.push(line.to_owned());
        lines.push(b"first\r", &mut emit).unwrap();
        lines.push(b"\nhttps://ex", &mut emit).unwrap();
        lines.push(&[0xe1, 0xbb], &mut emit).unwrap();
        lines.push(&[0x87], &mut emit).unwrap();
        lines.push(b"mple.test\rnext\nfinal", &mut emit).unwrap();
        lines.end(&mut emit).unwrap();
        assert_eq!(observed, ["first", "https://exệmple.test", "next", "final"]);
    }

    #[test]
    fn oversized_or_lost_lines_are_skipped_whole() {
        let mut lines = Lines::new(5);
        let mut observed = Vec::new();
        let mut emit = |line: &str| observed.push(line.to_owned());
        lines.push(b"123456\nvalid\r\n123456", &mut emit).unwrap();
        lines.end(&mut emit).unwrap();
        lines.lost_prefix();
        lines.push(b"tail\nlast", &mut emit).unwrap();
        lines.end(&mut emit).unwrap();
        assert_eq!(observed, ["valid", "last"]);
    }

    #[test]
    #[ignore = "spawned by the CLI account execution tests"]
    fn output_child() {
        std::io::stdout().write_all(b"first\r\n").unwrap();
        std::io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_millis(45));
        std::io::stdout().write_all(&[0xe1, 0xbb]).unwrap();
        std::io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_millis(45));
        std::io::stdout().write_all(&[0x87, b'\r']).unwrap();
        std::io::stderr()
            .write_all(b"https://fixture.example/auth\n")
            .unwrap();
        std::io::stdout().write_all(b"final").unwrap();
        std::io::stdout().flush().unwrap();
        std::process::exit(7);
    }

    #[test]
    #[ignore = "spawned by the CLI account execution tests"]
    fn overflowing_child() {
        std::io::stdout()
            .write_all(&vec![b'a'; STDOUT_BYTES + 1])
            .unwrap();
        std::process::exit(0);
    }

    #[test]
    #[ignore = "spawned by the CLI account execution tests"]
    fn stderr_child() {
        std::io::stderr()
            .write_all(&vec![b'a'; STDOUT_BYTES + 1])
            .unwrap();
        std::io::stderr()
            .write_all(b"\nhttps://fixture.example/ready\n")
            .unwrap();
        std::io::stdout().write_all(b"account-ready").unwrap();
        std::io::stdout().flush().unwrap();
        std::process::exit(0);
    }

    #[test]
    #[ignore = "spawned by the CLI account execution tests"]
    fn waiting_child() {
        std::thread::sleep(Duration::from_secs(60));
        std::process::exit(0);
    }

    #[tokio::test]
    async fn ordinary_nonzero_exit_preserves_output_and_live_lines() {
        let (_send, mut cancel) = watch::channel(false);
        let mut lines = Vec::new();
        let result = run(
            &std::env::current_exe().unwrap(),
            &child_arguments("output_child"),
            &std::env::temp_dir(),
            Duration::from_secs(10),
            &mut cancel,
            |line| lines.push(line.to_owned()),
        )
        .await
        .unwrap();
        assert_eq!(result.exit_code, Some(7));
        assert!(result.stdout.ends_with("first\r\nệ\rfinal"));
        assert!(lines.iter().any(|line| line == "ệ"));
        assert!(lines
            .iter()
            .any(|line| line == "https://fixture.example/auth"));
        assert_eq!(lines.last().map(String::as_str), Some("final"));
    }

    #[tokio::test]
    async fn stdout_overflow_fails_while_large_stderr_keeps_account_output_available() {
        let (_send, mut cancel) = watch::channel(false);
        let executable = std::env::current_exe().unwrap();
        let cwd = std::env::temp_dir();
        let error = run(
            &executable,
            &child_arguments("overflowing_child"),
            &cwd,
            Duration::from_secs(10),
            &mut cancel,
            |_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "output-limit");
        let mut lines = Vec::new();
        let result = run(
            &executable,
            &child_arguments("stderr_child"),
            &cwd,
            Duration::from_secs(10),
            &mut cancel,
            |line| lines.push(line.to_owned()),
        )
        .await
        .unwrap();
        assert!(result.stdout.ends_with("account-ready"));
        assert!(lines
            .iter()
            .any(|line| line == "https://fixture.example/ready"));
        assert!(lines.iter().all(|line| line.len() <= STDERR_LINE_BYTES));
    }

    #[tokio::test]
    async fn cancellation_deadline_and_start_failure_report_sanitized_failures() {
        let executable = std::env::current_exe().unwrap();
        let cwd = std::env::temp_dir();
        let args = child_arguments("waiting_child");
        let (send, mut cancel) = watch::channel(false);
        let error = run(
            &executable,
            &args,
            &cwd,
            Duration::from_millis(40),
            &mut cancel,
            |_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "timed-out");
        let abort = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            send.send_replace(true);
        });
        let error = run(
            &executable,
            &args,
            &cwd,
            Duration::from_secs(10),
            &mut cancel,
            |_| {},
        )
        .await
        .unwrap_err();
        abort.await.unwrap();
        assert_eq!(error.code, "cancelled");
        let (_send, mut cancel) = watch::channel(false);
        let error = run(
            &cwd.join("unavailable-account-cli"),
            &["private-argument".to_owned()],
            &cwd,
            Duration::from_secs(10),
            &mut cancel,
            |_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(error, failure("start-failed"));
    }
}
