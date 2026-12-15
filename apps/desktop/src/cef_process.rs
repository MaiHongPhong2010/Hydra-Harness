//! Bounded CEF worker transport through the Desktop's hidden process supervisor.

use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env,
    io::{BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc, Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const MAX_FRAME: usize = 8 * 1024 * 1024;
const MAX_QUEUED_BYTES: usize = 16 * 1024 * 1024;
const MAX_PENDING: usize = 64;
type Reply = Result<Value, String>;
type Exit = Result<(), String>;

/// Explicit executable, persistent profile and startup configuration.
pub(crate) struct Config {
    pub worker: PathBuf,
    pub profile: PathBuf,
    pub supervisor: PathBuf,
    pub startup_timeout: Duration,
    /// HTTP Host port excluded from all worker website requests.
    pub host_port: u16,
    /// Owned local fixture authority, supplied only by a Desktop smoke.
    pub fixture_origin: Option<String>,
}

/// Worker notifications dispatched separately from process output parsing.
pub(crate) enum Event {
    Ready { pid: u32, handle: String },
    Agent(Value),
    Event(Value),
    Flush(mpsc::SyncSender<()>),
    Closed(Exit),
}

struct Encoded {
    bytes: Vec<u8>,
    budget: Arc<AtomicUsize>,
}

impl Drop for Encoded {
    fn drop(&mut self) {
        self.budget.fetch_sub(self.bytes.len(), Ordering::Relaxed);
    }
}

struct Shared {
    input: Mutex<Option<mpsc::SyncSender<Encoded>>>,
    events: Mutex<Option<mpsc::SyncSender<Event>>>,
    budget: Arc<AtomicUsize>,
    pending: Mutex<BTreeMap<u64, mpsc::SyncSender<Reply>>>,
    sequence: AtomicU64,
    stopping: AtomicBool,
    cef_shutdown: AtomicBool,
    error: Mutex<Option<String>>,
    exit: Mutex<Option<Exit>>,
    exited: Condvar,
}

impl Shared {
    fn send(&self, value: Value, internal: bool) -> Result<(), String> {
        if !internal && self.stopping.load(Ordering::Acquire) {
            return Err("The CEF Browser is shutting down".into());
        }
        let mut bytes = serde_json::to_vec(&value).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        if bytes.len() > MAX_FRAME {
            return Err("The CEF Browser frame exceeds 8 MiB".into());
        }
        let used = self.budget.fetch_add(bytes.len(), Ordering::Relaxed);
        if used > MAX_QUEUED_BYTES - bytes.len() {
            self.budget.fetch_sub(bytes.len(), Ordering::Relaxed);
            return Err("The CEF Browser input queue is full".into());
        }
        let frame = Encoded {
            bytes,
            budget: self.budget.clone(),
        };
        self.input
            .lock()
            .unwrap()
            .as_ref()
            .ok_or("The CEF Browser input has closed")?
            .try_send(frame)
            .map_err(|_| "The CEF Browser input cannot accept another frame".into())
    }

    fn fail(&self, error: impl Into<String>) {
        let mut saved = self.error.lock().unwrap();
        if saved.is_none() {
            *saved = Some(error.into());
        }
    }

    fn emit(&self, event: Event) {
        if let Some(events) = self.events.lock().unwrap().as_ref() {
            if events.try_send(event).is_err() {
                self.fail("The CEF Browser event consumer cannot accept another event");
            }
        }
    }

    fn fail_pending(&self, error: &str) {
        for (_, sender) in std::mem::take(&mut *self.pending.lock().unwrap()) {
            let _ = sender.try_send(Err(error.to_owned()));
        }
    }
}

/// Owns a supervisor until its complete CEF process tree has exited.
pub(crate) struct Worker {
    shared: Arc<Shared>,
}

impl Worker {
    /// Starts the worker and waits for its PID, containment acknowledgement and HWND.
    /// Callbacks execute on a separate dispatcher and should return promptly.
    pub fn spawn(
        config: Config,
        on_event: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        validate(&config)?;
        let mut command = Command::new(&config.supervisor);
        command
            .args([
                std::ffi::OsStr::new("--cef-worker-supervisor"),
                config.worker.as_os_str(),
                config.profile.as_os_str(),
            ])
            .creation_flags(0x0800_0000)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        command.env(
            "HYDRA_CEF_PROTECTED_HOST_PORT",
            config.host_port.to_string(),
        );
        for (name, value) in env::vars_os() {
            if runtime_variable(&name.to_string_lossy()) {
                command.env(name, value);
            }
        }
        if let Some(origin) = config.fixture_origin {
            command.env("HYDRA_CEF_LAB_FIXTURE_ORIGIN", origin);
        }
        let mut child = command
            .spawn()
            .map_err(|error| format!("Cannot start CEF supervisor: {error}"))?;
        let supervisor_pid = child.id();
        let input = child.stdin.take().expect("piped CEF supervisor input");
        let output = child.stdout.take().expect("piped CEF supervisor output");
        let (send, frames) = mpsc::sync_channel(64);
        let (event_sender, events) = mpsc::sync_channel(32);
        let shared = Arc::new(Shared {
            input: Mutex::new(Some(send)),
            events: Mutex::new(Some(event_sender)),
            budget: Arc::new(AtomicUsize::new(0)),
            pending: Mutex::default(),
            sequence: AtomicU64::new(1),
            stopping: AtomicBool::new(false),
            cef_shutdown: AtomicBool::new(false),
            error: Mutex::default(),
            exit: Mutex::default(),
            exited: Condvar::new(),
        });
        let dispatch_shared = shared.clone();
        let dispatcher = thread::spawn(move || {
            for event in events {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_event(event)))
                    .is_err()
                {
                    dispatch_shared.fail("The CEF Browser event callback failed");
                    break;
                }
            }
        });
        let write_shared = shared.clone();
        let writer = thread::spawn(move || write_frames(input, frames, &write_shared));
        let (ready, started) = mpsc::sync_channel(1);
        let read_shared = shared.clone();
        let host_port = config.host_port;
        let reader = thread::spawn(move || {
            let result = read_frames(
                BufReader::new(output),
                supervisor_pid,
                host_port,
                &read_shared,
                &ready,
            );
            if let Err(error) = result {
                let _ = ready.try_send(Err(error.clone()));
                read_shared.fail(error);
            }
        });
        let monitor_shared = shared.clone();
        thread::spawn(move || {
            let mut result = monitor(child, &monitor_shared);
            let writer_failed = writer.join().is_err();
            let reader_failed = reader.join().is_err();
            if writer_failed || reader_failed {
                monitor_shared.fail("A CEF transport thread did not finish cleanly");
            }
            if let Some(error) = monitor_shared.error.lock().unwrap().clone() {
                result = Err(error);
            }
            monitor_shared.emit(Event::Closed(result.clone()));
            monitor_shared.events.lock().unwrap().take();
            let _ = dispatcher.join();
            *monitor_shared.exit.lock().unwrap() = Some(result);
            monitor_shared.exited.notify_all();
        });
        let worker = Self { shared };
        match started.recv_timeout(config.startup_timeout) {
            Ok(Ok(())) => Ok(worker),
            result => {
                let error = match result {
                    Ok(Err(error)) => error,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        "The CEF Browser did not become ready before its startup deadline".into()
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        "The CEF Browser exited before reporting its contained surface".into()
                    }
                    Ok(Ok(())) => unreachable!(),
                };
                worker.shared.fail(error.clone());
                let stopped = worker.shutdown();
                Err(match stopped {
                    Ok(()) => error,
                    Err(stop) => format!("{error}; {stop}"),
                })
            }
        }
    }

    /// Sends an unacknowledged control or callback frame without waiting for CEF.
    pub fn send(&self, frame: Value) -> Result<(), String> {
        self.shared.send(frame, false)
    }

    /// Wait off the UI thread until the dispatcher has applied all preceding worker events.
    pub fn flush_events(&self, timeout: Duration) -> Result<(), String> {
        let (sender, receipt) = mpsc::sync_channel(1);
        self.shared.emit(Event::Flush(sender));
        receipt
            .recv_timeout(timeout)
            .map_err(|_| "CEF event delivery did not complete".to_owned())
    }

    /// Adds an outer request ID and waits for the corresponding worker reply.
    /// Keep this blocking call off the UI thread and event dispatcher.
    pub fn request(&self, frame: Value, timeout: Duration) -> Reply {
        self.request_guarded(frame, timeout, || Ok(()))
    }

    /// Holds an owner's admission guard through enqueue, then releases it before waiting.
    pub fn request_guarded<G>(
        &self,
        mut frame: Value,
        timeout: Duration,
        admit: impl FnOnce() -> Result<G, String>,
    ) -> Reply {
        let admission = admit()?;
        let object = frame
            .as_object_mut()
            .ok_or("CEF requests must be objects")?;
        let id = self.shared.sequence.fetch_add(1, Ordering::Relaxed);
        object.insert("id".into(), json!(id));
        let (reply, response) = mpsc::sync_channel(1);
        {
            let mut pending = self.shared.pending.lock().unwrap();
            if pending.len() >= MAX_PENDING {
                return Err("The CEF Browser already has 64 pending requests".into());
            }
            pending.insert(id, reply);
        }
        let queued = self.send(frame);
        drop(admission);
        let result = queued.and_then(|()| match response.recv_timeout(timeout) {
            Ok(reply) => reply,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err("The CEF Browser reply channel closed".into())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = self.shared.send(json!({"type":"cancel"}), false);
                Err("The CEF Browser request did not finish before its deadline".into())
            }
        });
        self.shared.pending.lock().unwrap().remove(&id);
        result
    }

    /// Stops admission and waits for graceful shutdown or supervisor Job termination.
    pub fn shutdown(&self) -> Exit {
        if !self.shared.stopping.swap(true, Ordering::AcqRel) {
            self.shared.fail_pending("The CEF Browser is shutting down");
            if let Err(error) = self.shared.send(json!({"type":"shutdown"}), true) {
                self.shared.fail(error);
            }
        }
        let exit = self.shared.exit.lock().unwrap();
        let (exit, timeout) = self
            .shared
            .exited
            .wait_timeout_while(exit, Duration::from_secs(13), |exit| exit.is_none())
            .unwrap();
        if timeout.timed_out() && exit.is_none() {
            return Err("The CEF supervisor did not finish process cleanup".into());
        }
        exit.clone()
            .unwrap_or_else(|| Err("The CEF supervisor has not exited".into()))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn validate(config: &Config) -> Result<(), String> {
    if !config.worker.is_absolute()
        || !config.worker.is_file()
        || !config.supervisor.is_absolute()
        || !config.supervisor.is_file()
        || !config.profile.is_absolute()
        || config.startup_timeout.is_zero()
        || config.host_port == 0
    {
        return Err(
            "CEF requires absolute worker, supervisor and profile paths and a startup deadline"
                .into(),
        );
    }
    if let Some(origin) = &config.fixture_origin {
        let url = reqwest::Url::parse(origin).map_err(|_| "Invalid CEF fixture origin")?;
        if url.scheme() != "http"
            || url.host_str() != Some("127.0.0.1")
            || url.port().unwrap_or(0) == 0
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || origin != &url.origin().ascii_serialization()
        {
            return Err(
                "The CEF fixture origin must be an explicit IPv4 loopback HTTP authority".into(),
            );
        }
    }
    Ok(())
}

fn runtime_variable(name: &str) -> bool {
    matches!(
        name.to_ascii_uppercase().as_str(),
        "PATH"
            | "SYSTEMROOT"
            | "WINDIR"
            | "COMSPEC"
            | "PATHEXT"
            | "TEMP"
            | "TMP"
            | "USERPROFILE"
            | "APPDATA"
            | "LOCALAPPDATA"
            | "HOMEDRIVE"
            | "HOMEPATH"
            | "PROGRAMDATA"
            | "PROGRAMFILES"
            | "PROGRAMFILES(X86)"
            | "PROCESSOR_ARCHITECTURE"
            | "NUMBER_OF_PROCESSORS"
            | "LANG"
            | "LC_ALL"
            | "TZ"
    )
}

fn write_frames(mut input: ChildStdin, frames: mpsc::Receiver<Encoded>, shared: &Shared) {
    for frame in frames {
        if input
            .write_all(&frame.bytes)
            .and_then(|()| input.flush())
            .is_err()
        {
            shared.fail("The CEF supervisor input pipe failed");
            break;
        }
    }
}

#[derive(Default)]
struct Identity {
    announced: Option<u32>,
    contained: bool,
    ready: bool,
}

impl Identity {
    fn accept(
        &mut self,
        frame: &Value,
        supervisor: u32,
        host_port: u16,
    ) -> Result<Option<(u32, String)>, String> {
        match frame["type"].as_str() {
            Some("cef-supervisor") => {
                let pid = frame["pid"]
                    .as_u64()
                    .and_then(|pid| u32::try_from(pid).ok())
                    .filter(|pid| *pid != 0 && *pid != supervisor)
                    .ok_or("Invalid CEF worker PID")?;
                if self.announced.replace(pid).is_some() {
                    return Err("CEF worker PID was announced twice".into());
                }
            }
            Some("cef-supervised") => {
                if self.contained
                    || self.announced.map(u64::from) != frame["pid"].as_u64()
                    || self.announced.is_none()
                {
                    return Err("CEF worker containment did not match its announced PID".into());
                }
                self.contained = true;
            }
            Some("ready") => {
                if host_port == 0
                    || frame["protectedHostPort"].as_u64() != Some(u64::from(host_port))
                {
                    return Err(
                        "The CEF worker did not confirm the protected HTTP Host port".into(),
                    );
                }
                if !self.contained || self.ready {
                    return Err(
                        "CEF reported a surface before containment or more than once".into(),
                    );
                }
                let handle = frame["handle"]
                    .as_str()
                    .filter(|value| !value.is_empty() && value.len() <= 16)
                    .filter(|value| u64::from_str_radix(value, 16).is_ok_and(|handle| handle != 0))
                    .ok_or("Invalid CEF worker window handle")?
                    .to_owned();
                self.ready = true;
                return Ok(Some((
                    self.announced.expect("contained worker identity"),
                    handle,
                )));
            }
            _ => {}
        }
        Ok(None)
    }
}

fn read_frames(
    mut output: impl BufRead,
    supervisor: u32,
    host_port: u16,
    shared: &Shared,
    ready: &mpsc::SyncSender<Exit>,
) -> Exit {
    let mut identity = Identity::default();
    loop {
        let mut bytes = Vec::new();
        let size = Read::by_ref(&mut output)
            .take(MAX_FRAME as u64 + 1)
            .read_until(b'\n', &mut bytes)
            .map_err(|error| format!("Cannot read CEF supervisor output: {error}"))?;
        if size == 0 {
            return Ok(());
        }
        if size > MAX_FRAME || bytes.last() != Some(&b'\n') {
            return Err("The CEF supervisor returned an oversized or unfinished frame".into());
        }
        let frame: Value = serde_json::from_slice(&bytes)
            .map_err(|_| "The CEF supervisor returned invalid JSON")?;
        if !frame.is_object() {
            return Err("The CEF supervisor returned a non-object frame".into());
        }
        if let Some((pid, handle)) = identity.accept(&frame, supervisor, host_port)? {
            shared.emit(Event::Ready { pid, handle });
            let _ = ready.try_send(Ok(()));
            continue;
        }
        match frame["type"].as_str() {
            Some("cef-supervisor" | "cef-supervised") => {}
            Some("cef-shutdown") => {
                shared.cef_shutdown.store(true, Ordering::Release);
            }
            Some("reply") => {
                if let Some(sender) = frame["id"]
                    .as_u64()
                    .and_then(|id| shared.pending.lock().unwrap().remove(&id))
                {
                    let reply = frame["error"]
                        .as_str()
                        .map_or_else(|| Ok(frame["value"].clone()), |error| Err(error.to_owned()));
                    let _ = sender.try_send(reply);
                }
            }
            Some("agent") if identity.ready && !shared.stopping.load(Ordering::Acquire) => {
                shared.emit(Event::Agent(frame["message"].clone()))
            }
            Some("event") if identity.ready && !shared.stopping.load(Ordering::Acquire) => {
                shared.emit(Event::Event(frame))
            }
            Some("regex-evaluate" | "regex-cancel")
                if identity.ready && !shared.stopping.load(Ordering::Acquire) =>
            {
                shared.emit(Event::Event(frame))
            }
            _ => {}
        }
    }
}

fn monitor(mut child: Child, shared: &Shared) -> Exit {
    let mut stopped = None;
    let mut terminating = None;
    let result = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                break shared.error.lock().unwrap().clone().map_or_else(
                    || {
                        if status.success() {
                            Ok(())
                        } else {
                            Err(format!("The CEF supervisor exited with {status}"))
                        }
                    },
                    Err,
                );
            }
            Err(error) => {
                shared.fail(format!("Cannot inspect CEF supervisor: {error}"));
            }
            Ok(None) => {}
        }
        if shared.stopping.load(Ordering::Acquire) {
            stopped.get_or_insert_with(Instant::now);
        }
        let grace = if shared.cef_shutdown.load(Ordering::Acquire) {
            10
        } else {
            4
        };
        if shared.error.lock().unwrap().is_some()
            || stopped.is_some_and(|start| Instant::now() >= start + Duration::from_secs(grace))
        {
            if terminating.is_none() {
                shared.fail("The CEF Browser required supervisor Job termination");
                let _ = shared.send(json!({"type":"cef-terminate"}), true);
                terminating = Some(Instant::now());
            }
        }
        if terminating.is_some_and(|start| Instant::now() >= start + Duration::from_secs(1)) {
            let _ = child.kill();
            let status = child
                .wait()
                .map_err(|error| format!("Cannot reap CEF supervisor: {error}"));
            break status.and_then(|_| {
                Err(shared
                    .error
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "CEF supervisor required termination".into()))
            });
        }
        thread::sleep(Duration::from_millis(10));
    };
    shared.stopping.store(true, Ordering::Release);
    shared.input.lock().unwrap().take();
    shared.fail_pending("The CEF Browser has closed");
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    fn transport() -> (Arc<Shared>, mpsc::Receiver<Encoded>, mpsc::Receiver<Event>) {
        let (input, frames) = mpsc::sync_channel(64);
        let (events, event_frames) = mpsc::sync_channel(32);
        (
            Arc::new(Shared {
                input: Mutex::new(Some(input)),
                events: Mutex::new(Some(events)),
                budget: Arc::new(AtomicUsize::new(0)),
                pending: Mutex::default(),
                sequence: AtomicU64::new(1),
                stopping: AtomicBool::new(false),
                cef_shutdown: AtomicBool::new(false),
                error: Mutex::default(),
                exit: Mutex::new(Some(Ok(()))),
                exited: Condvar::new(),
            }),
            frames,
            event_frames,
        )
    }

    #[test]
    fn closed_and_full_input_release_the_byte_budget_and_shutdown_stops_new_work() {
        let (shared, frames, _) = transport();
        for _ in 0..64 {
            shared.send(json!({"type":"command"}), false).unwrap();
        }
        let expected = shared.budget.load(Ordering::Relaxed);
        assert!(shared.send(json!({"type":"command"}), false).is_err());
        assert_eq!(shared.budget.load(Ordering::Relaxed), expected);
        for _ in 0..64 {
            drop(frames.recv().unwrap());
        }
        assert_eq!(shared.budget.load(Ordering::Relaxed), 0);
        shared.stopping.store(true, Ordering::Release);
        assert!(shared.send(json!({"type":"command"}), false).is_err());
        shared.send(json!({"type":"shutdown"}), true).unwrap();
        drop(frames.recv().unwrap());
        drop(frames);
        assert!(shared.send(json!({"type":"cef-terminate"}), true).is_err());
        assert_eq!(shared.budget.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn output_routes_replies_and_events_after_containment_and_rejects_broken_frames() {
        let (shared, _, events) = transport();
        let (answer, response) = mpsc::sync_channel(1);
        shared.pending.lock().unwrap().insert(7, answer);
        let (ready, readiness) = mpsc::sync_channel(1);
        let output = [
            json!({"type":"cef-supervisor","pid":20}),
            json!({"type":"cef-supervised","pid":20}),
            json!({"type":"ready","protectedHostPort":1234,"handle":"1ac"}),
            json!({"type":"event","event":"tabs","value":[]}),
            json!({"type":"reply","id":7,"value":{"ok":true},"error":null}),
        ]
        .map(|frame| format!("{frame}\n"))
        .concat();
        read_frames(io::Cursor::new(output), 10, 1234, &shared, &ready).unwrap();
        assert_eq!(readiness.recv().unwrap(), Ok(()));
        assert_eq!(response.recv().unwrap(), Ok(json!({"ok":true})));
        assert!(matches!(
            events.recv().unwrap(),
            Event::Ready { pid: 20, .. }
        ));
        assert!(matches!(events.recv().unwrap(), Event::Event(frame) if frame["event"] == "tabs"));
        for bytes in [
            b"null\n".as_slice(),
            b"{}".as_slice(),
            b"[invalid]\n".as_slice(),
        ] {
            assert!(read_frames(io::Cursor::new(bytes), 10, 1234, &shared, &ready).is_err());
        }
        assert!(read_frames(
            io::Cursor::new(vec![b' '; MAX_FRAME + 1]),
            10,
            1234,
            &shared,
            &ready
        )
        .is_err());
    }

    #[test]
    fn event_barrier_observes_queued_records_and_rejects_a_lost_dispatcher() {
        let (shared, _frames, events) = transport();
        shared.emit(Event::Event(json!({"event":"history"})));
        let dispatcher = thread::spawn(move || {
            assert!(matches!(events.recv().unwrap(), Event::Event(v) if v["event"] == "history"));
            let Event::Flush(done) = events.recv().unwrap() else {
                panic!("missing barrier")
            };
            done.send(()).unwrap();
        });
        let worker = Worker { shared };
        worker.flush_events(Duration::from_secs(2)).unwrap();
        dispatcher.join().unwrap();
        assert!(worker.flush_events(Duration::from_secs(2)).is_err());
    }

    #[test]
    fn ordinary_request_error_does_not_cancel_unrelated_work() {
        let (shared, frames, _) = transport();
        let responder = shared.clone();
        let thread = thread::spawn(move || {
            let frame: Value = serde_json::from_slice(&frames.recv().unwrap().bytes).unwrap();
            responder
                .pending
                .lock()
                .unwrap()
                .remove(&frame["id"].as_u64().unwrap())
                .unwrap()
                .send(Err("Choose a valid control".into()))
                .unwrap();
            assert!(frames.recv_timeout(Duration::from_millis(30)).is_err());
        });
        let worker = Worker { shared };
        assert_eq!(
            worker.request(json!({"type":"command"}), Duration::from_secs(1)),
            Err("Choose a valid control".into())
        );
        thread.join().unwrap();
    }

    #[test]
    fn request_timeout_cancels_the_worker_and_removes_its_reply_owner() {
        let (shared, frames, _) = transport();
        let worker = Worker {
            shared: shared.clone(),
        };
        assert!(worker
            .request(json!({"type":"command"}), Duration::from_millis(1))
            .is_err());
        assert!(shared.pending.lock().unwrap().is_empty());
        assert_eq!(
            serde_json::from_slice::<Value>(&frames.recv().unwrap().bytes).unwrap()["type"],
            "command"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&frames.recv().unwrap().bytes).unwrap()["type"],
            "cancel"
        );
    }

    #[test]
    fn refused_admission_never_enqueues_or_registers_a_reply_owner() {
        let (shared, frames, _) = transport();
        let worker = Worker {
            shared: shared.clone(),
        };
        let result =
            worker.request_guarded(json!({"type":"command"}), Duration::from_secs(1), || {
                Err::<(), _>("Control was revoked".to_owned())
            });
        assert_eq!(result, Err("Control was revoked".into()));
        assert!(frames.try_recv().is_err());
        assert!(shared.pending.lock().unwrap().is_empty());
    }

    #[test]
    fn surface_requires_announced_contained_identity_and_a_valid_handle() {
        let mut identity = Identity::default();
        assert!(identity
            .accept(
                &json!({"type":"ready","protectedHostPort":1234,"handle":"123"}),
                10,
                1234
            )
            .is_err());
        identity
            .accept(&json!({"type":"cef-supervisor","pid":20}), 10, 1234)
            .unwrap();
        assert!(identity
            .accept(&json!({"type":"cef-supervised","pid":21}), 10, 1234)
            .is_err());
        identity
            .accept(&json!({"type":"cef-supervised","pid":20}), 10, 1234)
            .unwrap();
        for frame in [
            json!({"type":"ready","handle":"1ac"}),
            json!({"type":"ready","handle":"1ac","protectedHostPort":1235}),
            json!({"type":"ready","handle":"1ac","protectedHostPort":"1234"}),
        ] {
            assert!(identity.accept(&frame, 10, 1234).is_err());
        }
        assert!(identity
            .accept(
                &json!({"type":"ready","protectedHostPort":1234,"handle":"0"}),
                10,
                1234
            )
            .is_err());
        assert_eq!(
            identity
                .accept(
                    &json!({"type":"ready","protectedHostPort":1234,"handle":"1ac"}),
                    10,
                    1234
                )
                .unwrap(),
            Some((20, "1ac".into()))
        );
        assert!(identity
            .accept(
                &json!({"type":"ready","protectedHostPort":1234,"handle":"1ac"}),
                10,
                1234
            )
            .is_err());
    }

    #[test]
    fn rejects_duplicate_and_supervisor_owned_worker_ids() {
        let mut identity = Identity::default();
        for pid in [
            json!(0),
            json!(-1),
            json!(10),
            json!(1.5),
            json!("20"),
            json!(u64::MAX),
        ] {
            assert!(identity
                .accept(&json!({"type":"cef-supervisor","pid":pid}), 10, 1234)
                .is_err());
        }
        identity
            .accept(&json!({"type":"cef-supervisor","pid":20}), 10, 1234)
            .unwrap();
        assert!(identity
            .accept(&json!({"type":"cef-supervisor","pid":20}), 10, 1234)
            .is_err());
    }

    #[test]
    fn worker_environment_excludes_host_secrets_and_bridge_authority() {
        for name in ["PATH", "SystemRoot", "TEMP", "LOCALAPPDATA"] {
            assert!(runtime_variable(name));
        }
        for name in [
            "OPENAI_API_KEY",
            "HYDRA_DESKTOP_BRIDGE_TOKEN",
            "HYDRA_CEF_SUPERVISOR_JOB",
            "HYDRA_RUST_CHAT_ENDPOINT",
        ] {
            assert!(!runtime_variable(name));
        }
    }
}
