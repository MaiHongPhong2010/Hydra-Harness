//! Bind the persistent Shell consumer to a live Agent, its workspace and sandbox.

use tokio::{io::AsyncWriteExt, sync::mpsc};

use super::*;
use crate::{persistent_shell as terminal, process, shell_sandbox};

pub(super) const PERMISSION_SHELL_BUSY: &str =
    "Run exit in the persistent shell before switching sandbox modes.";

pub(super) struct AgentShell {
    root: PathBuf,
    mode: Preset,
    terminal: Arc<terminal::Session>,
}

impl Chat {
    pub(super) fn persistent_shell_mode(&self, id: &str) -> Option<Preset> {
        self.persistent_shells
            .lock()
            .unwrap()
            .get(id)
            .filter(|shell| !shell.terminal.is_stopped())
            .map(|shell| shell.mode)
    }

    pub(super) async fn persistent_shell_call(
        &self,
        id: &str,
        settings: &SettingsSnapshot,
        persistent: &shell::PersistentConfig,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> io::Result<shell::Output> {
        let command = shell::persistent_command(arguments)?;
        let disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed)
            || *cancel.borrow()
            || self.deleting.lock().unwrap().contains(id)
        {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Tool call canceled",
            ));
        }
        let root = self.shell_root(id).await?.canonicalize()?;
        let mode = self.session_policy(id).sandbox();
        let config = settings.shell();
        let terminal = {
            let mut shells = self.persistent_shells.lock().unwrap();
            shells.retain(|_, shell| !shell.terminal.is_stopped());
            if let Some(shell) = shells.get(id) {
                if shell.root != root || shell.mode != mode {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "The persistent shell belongs to a different workspace or sandbox mode.",
                    ));
                }
                Arc::clone(&shell.terminal)
            } else {
                if shells.len() >= config.max_retained_runs {
                    return Err(io::Error::other("The persistent shell limit was reached. Close an idle shell before starting another."));
                }
                let directory = self
                    .session_working_directory(id)
                    .ok_or_else(|| io::Error::other("shell working directory is unavailable"))?;
                let mut spec = shell::persistent_spec(
                    &config,
                    &root,
                    Path::new(&directory),
                    &self.profile,
                    id,
                )?;
                spec.limits.tail_bytes = spec.limits.tail_bytes.max(1024 * 1024);
                shell_sandbox::wrap_persistent(&mut spec, mode, &root)?;
                let transport = interactive_transport(spec)?;
                let dialect = if cfg!(windows) {
                    terminal::Dialect::PowerShell
                } else {
                    terminal::Dialect::Bash
                };
                let opened = terminal::Session::start(
                    transport,
                    dialect,
                    terminal::Config {
                        timeout_ms: persistent.timeout_ms.min(config.max_timeout_ms),
                        max_output_bytes: config
                            .max_output_bytes
                            .min(persistent.max_output_chars.saturating_mul(4)),
                    },
                );
                shells.insert(
                    id.to_owned(),
                    AgentShell {
                        root,
                        mode,
                        terminal: Arc::clone(&opened),
                    },
                );
                opened
            }
        };
        drop(disk);

        let outcome = terminal.execute(&command, cancel).await;
        if terminal.is_closed() {
            terminal.shutdown().await?;
            let mut shells = self.persistent_shells.lock().unwrap();
            if shells
                .get(id)
                .is_some_and(|shell| Arc::ptr_eq(&terminal, &shell.terminal))
            {
                shells.remove(id);
            }
        }
        if let Some(session) = self.live.lock().unwrap().get_mut(id) {
            *session.observations.lock().unwrap() = Observations::default();
        }
        let _ = self
            .host
            .send(remote_event("file-review/changed", json!([id])));
        let output = outcome?;
        let failed = output.timed_out || output.exit_code.is_none_or(|code| code != 0);
        let (text, clipped) = limit_characters(output.text, persistent.max_output_chars);
        Ok(shell::Output {
            text,
            value: json!({"kind":"foreground","exitCode":output.exit_code,
                "timedOut":output.timed_out,"truncated":output.truncated || clipped,"reset":output.reset,
                "sandbox":{"mode":mode.name(),"enforcement":shell_sandbox::enforcement(mode)}}),
            aborted: false,
            failed,
        })
    }

    pub(super) async fn retire_persistent_shell(&self, id: &str) -> io::Result<()> {
        let terminal = self
            .persistent_shells
            .lock()
            .unwrap()
            .get(id)
            .map(|shell| Arc::clone(&shell.terminal));
        if let Some(terminal) = terminal {
            terminal.shutdown().await?;
            let mut shells = self.persistent_shells.lock().unwrap();
            if shells
                .get(id)
                .is_some_and(|shell| Arc::ptr_eq(&terminal, &shell.terminal))
            {
                shells.remove(id);
            }
        }
        Ok(())
    }

    pub(super) async fn shutdown_persistent_shells(&self) -> io::Result<()> {
        let active = {
            let _disk = self.disk.lock().await;
            std::mem::take(&mut *self.persistent_shells.lock().unwrap())
        };
        let results = futures_util::future::join_all(
            active
                .into_values()
                .map(|shell| async move { shell.terminal.shutdown().await }),
        )
        .await;
        results.into_iter().collect()
    }
}

type SettingsSnapshot = crate::profile::Snapshot;

fn limit_characters(mut text: String, limit: usize) -> (String, bool) {
    let excess = text.chars().count().saturating_sub(limit);
    if excess == 0 {
        return (text, false);
    }
    let end = text
        .char_indices()
        .nth(excess)
        .map_or(text.len(), |(i, _)| i);
    text.replace_range(..end, "[Earlier terminal output was truncated.]\n");
    (text, true)
}

fn interactive_transport(spec: process::Spec) -> io::Result<terminal::Transport> {
    let (process, mut stdin) = process::spawn_interactive(spec)?;
    let (input, mut writes) = mpsc::channel::<terminal::Write>(1);
    let (events, output) = mpsc::channel(8);
    let (stop, mut stopping) = watch::channel(false);
    let (finished, stopped) = watch::channel(None);
    tokio::spawn(async move {
        let outcome = pump(&process, &mut stdin, &mut writes, &events, &mut stopping).await;
        drop(stdin);
        let cleanup = process.shutdown().await.map_err(|error| error.to_string());
        if let Err(error) = outcome {
            let _ = events.try_send(terminal::Event::Failed(error.to_string()));
        }
        finished.send_replace(Some(cleanup));
    });
    Ok(terminal::Transport {
        input,
        events: output,
        stop,
        stopped,
    })
}

async fn pump(
    process: &process::Process,
    stdin: &mut tokio::process::ChildStdin,
    writes: &mut mpsc::Receiver<terminal::Write>,
    events: &mpsc::Sender<terminal::Event>,
    stopping: &mut watch::Receiver<bool>,
) -> io::Result<()> {
    let mut diagnostics = Vec::new();
    let mut write_stop = stopping.clone();
    loop {
        let output = process.read_terminal()?;
        if output.dropped_bytes != 0 {
            return Err(io::Error::other(
                "Output exceeded the terminal bridge buffer. The shell was reset.",
            ));
        }
        diagnostics.extend(output.stderr);
        if diagnostics.len() > 8192 {
            diagnostics.drain(..diagnostics.len() - 8192);
        }
        if !output.stdout.is_empty()
            && !send_output(events, terminal::Event::Output(output.stdout), stopping).await
        {
            return Ok(());
        }
        if let Some(exit) = output.exit {
            if exit.code.is_some_and(|code| code != 0) && !diagnostics.is_empty() {
                return Err(io::Error::other(
                    String::from_utf8_lossy(&diagnostics).trim().to_owned(),
                ));
            }
            send_output(
                events,
                terminal::Event::Exited {
                    code: exit.code,
                    signal: exit.signal,
                },
                stopping,
            )
            .await;
            return Ok(());
        }
        tokio::select! {
            biased;
            _ = wait_for_stop(stopping) => return Ok(()),
            _ = process.terminal_ready() => {},
            _ = process.done() => {},
            write = writes.recv() => {
                let Some(write) = write else { return Ok(()) };
                let sent = tokio::select! {
                    biased;
                    _ = wait_for_stop(&mut write_stop) => return Ok(()),
                    sent = stdin.write_all(&write.bytes) => sent,
                };
                let _ = write.done.send(sent.as_ref().map(|_| ()).map_err(ToString::to_string));
                sent?;
            }
        }
    }
}

async fn send_output(
    events: &mpsc::Sender<terminal::Event>,
    event: terminal::Event,
    stopping: &mut watch::Receiver<bool>,
) -> bool {
    tokio::select! {
        biased;
        _ = wait_for_stop(stopping) => false,
        sent = events.send(event) => sent.is_ok(),
    }
}

async fn wait_for_stop(stopping: &mut watch::Receiver<bool>) {
    let _ = stopping.wait_for(|stop| *stop).await;
}
