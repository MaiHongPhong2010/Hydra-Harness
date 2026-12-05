//! Hidden CEF process-tree owner; no Desktop event loop or user profile initialization.

use crate::cef_worker_temp::WorkerTemp;
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    io::{self, BufRead, Write},
    mem::size_of,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
        System::JobObjects::{
            CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
    },
    core::PCWSTR,
};

const MAX_LINE: u64 = 8 * 1024 * 1024;
const REAP: Duration = Duration::from_millis(750);
const PARENT_JOB: &str = "HYDRA_CEF_SUPERVISOR_JOB";
const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;

struct InputFrame {
    bytes: Vec<u8>,
    budget: Arc<AtomicUsize>,
}

impl Drop for InputFrame {
    fn drop(&mut self) {
        self.budget.fetch_sub(self.bytes.len(), Ordering::Relaxed);
    }
}

struct InputQueue {
    sender: mpsc::SyncSender<Option<InputFrame>>,
    budget: Arc<AtomicUsize>,
}

impl InputQueue {
    fn new() -> (Self, mpsc::Receiver<Option<InputFrame>>) {
        let (sender, receiver) = mpsc::sync_channel(64);
        (
            Self {
                sender,
                budget: Arc::new(AtomicUsize::new(0)),
            },
            receiver,
        )
    }

    fn send(&self, bytes: Vec<u8>) -> bool {
        if bytes.len() > MAX_INPUT_BYTES {
            return false;
        }
        let used = self.budget.fetch_add(bytes.len(), Ordering::Relaxed);
        if used > MAX_INPUT_BYTES - bytes.len() {
            self.budget.fetch_sub(bytes.len(), Ordering::Relaxed);
            return false;
        }
        self.sender
            .try_send(Some(InputFrame {
                bytes,
                budget: self.budget.clone(),
            }))
            .is_ok()
    }

    fn close(&self) -> bool {
        self.sender.try_send(None).is_ok()
    }
}

struct Job(OwnedHandle);

impl Job {
    fn create(name: &str) -> io::Result<Self> {
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        let handle =
            unsafe { CreateJobObjectW(None, PCWSTR(name.as_ptr())) }.map_err(io::Error::other)?;
        let job = Self(unsafe { OwnedHandle::from_raw_handle(handle.0) });
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "CEF supervisor Job already exists",
            ));
        }
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        unsafe {
            SetInformationJobObject(
                job.handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
        .map_err(io::Error::other)?;
        Ok(job)
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    fn active(&self) -> io::Result<u32> {
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe {
            QueryInformationJobObject(
                Some(self.handle()),
                JobObjectBasicAccountingInformation,
                (&raw mut accounting).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                None,
            )
        }
        .map_err(io::Error::other)?;
        Ok(accounting.ActiveProcesses)
    }

    fn terminate(&self) -> io::Result<()> {
        unsafe { TerminateJobObject(self.handle(), 1) }.map_err(io::Error::other)
    }

    fn require_member(&self, process: HANDLE) -> io::Result<()> {
        let mut member = Default::default();
        unsafe { IsProcessInJob(process, Some(self.handle()), &raw mut member) }.map_err(
            |error| io::Error::other(format!("Cannot verify CEF worker Job membership: {error}")),
        )?;
        if !member.as_bool() {
            return Err(io::Error::other(
                "The CEF worker did not join its supervisor Job",
            ));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Control {
    shutdown: AtomicBool,
    terminate: AtomicBool,
    parent_closed: AtomicBool,
    cef_shutdown: AtomicBool,
    output_closed: AtomicBool,
    io_failed: AtomicBool,
}

/// Runs only the internal CEF supervisor command, before normal Desktop startup.
pub(crate) fn run(args: &[OsString]) -> io::Result<i32> {
    if args.len() != 3
        || !Path::new(&args[1]).is_absolute()
        || !Path::new(&args[2]).is_absolute()
        || !Path::new(&args[1]).is_file()
        || Path::new(&args[1]) == env::current_exe()?
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected an absolute CEF worker executable and profile",
        ));
    }
    let mut entropy = [0u8; 16];
    getrandom::fill(&mut entropy).map_err(|error| io::Error::other(error.to_string()))?;
    let nonce: String = entropy.iter().map(|byte| format!("{byte:02x}")).collect();
    let job = Job::create(&format!("Local\\HydraCEF-{nonce}"))?;
    let mut temporary = WorkerTemp::create(&env::temp_dir(), &nonce)?;
    let spawned = Command::new(&args[1])
        .arg(&args[2])
        .env("TEMP", temporary.path())
        .env("TMP", temporary.path())
        .env(PARENT_JOB, format!("Local\\HydraCEF-{nonce}"))
        .creation_flags(0x0800_0000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            temporary.cleanup_when_idle(|| job.active(), Instant::now())?;
            return Err(error);
        }
    };
    let announced = (|| {
        let mut output = io::stdout().lock();
        serde_json::to_writer(
            &mut output,
            &json!({"type":"cef-supervisor","pid":child.id()}),
        )?;
        output.write_all(b"\n")?;
        output.flush()
    })();
    if let Err(error) = announced {
        job.terminate()?;
        // A worker that has not joined yet is outside the outer Job.
        let _ = child.kill();
        let deadline = Instant::now() + REAP;
        while child.try_wait()?.is_none() {
            if Instant::now() >= deadline {
                return Err(io::Error::other(
                    "CEF worker did not exit after supervisor output failed; temporary directory retained",
                ));
            }
            thread::sleep(Duration::from_millis(10));
        }
        job.require_member(HANDLE(child.as_raw_handle())).map_err(|admission| io::Error::other(
            format!("CEF supervisor output failed: {error}; {admission}; temporary directory retained at {}", temporary.path().display())))?;
        temporary.cleanup_when_idle(|| job.active(), deadline)?;
        return Err(error);
    }
    let control = Arc::new(Control::default());
    let (writes, input) = InputQueue::new();
    let mut worker_input = child.stdin.take().expect("piped CEF input");
    let writer_control = control.clone();
    thread::spawn(move || {
        for frame in input {
            let Some(frame) = frame else { break };
            if worker_input
                .write_all(&frame.bytes)
                .and_then(|()| worker_input.flush())
                .is_err()
            {
                writer_control.io_failed.store(true, Ordering::Relaxed);
                break;
            }
        }
    });
    let parent_control = control.clone();
    thread::spawn(move || {
        let mut parent = io::stdin().lock();
        let mut overloaded = false;
        loop {
            let mut frame = Vec::new();
            match io::Read::take(&mut parent, MAX_LINE + 1).read_until(b'\n', &mut frame) {
                Ok(0) => break,
                Ok(_) if frame.len() as u64 <= MAX_LINE => {}
                _ => {
                    parent_control.io_failed.store(true, Ordering::Relaxed);
                    break;
                }
            }
            let kind = serde_json::from_slice::<Value>(&frame)
                .ok()
                .and_then(|value| value["type"].as_str().map(str::to_owned));
            if kind.as_deref() == Some("cef-terminate") {
                parent_control.terminate.store(true, Ordering::Relaxed);
            } else if kind.as_deref() == Some("shutdown") {
                if !overloaded && !writes.send(frame) {
                    overloaded = true;
                    parent_control.io_failed.store(true, Ordering::Relaxed);
                }
                if !writes.close() {
                    parent_control.io_failed.store(true, Ordering::Relaxed);
                }
                parent_control.shutdown.store(true, Ordering::Relaxed);
            } else if !overloaded && !writes.send(frame) {
                overloaded = true;
                parent_control.io_failed.store(true, Ordering::Relaxed);
            }
        }
        let _ = writes.close();
        parent_control.parent_closed.store(true, Ordering::Relaxed);
    });
    let output_control = control.clone();
    let output = child.stdout.take().expect("piped CEF output");
    thread::spawn(move || {
        let mut reader = io::BufReader::new(output);
        loop {
            let mut frame = Vec::new();
            match io::Read::take(&mut reader, MAX_LINE + 1).read_until(b'\n', &mut frame) {
                Ok(0) => {
                    output_control.output_closed.store(true, Ordering::Relaxed);
                    return;
                }
                Ok(_) if frame.len() as u64 <= MAX_LINE => {}
                _ => break,
            }
            if serde_json::from_slice::<Value>(&frame)
                .is_ok_and(|frame| frame["type"] == "cef-shutdown")
            {
                output_control.cef_shutdown.store(true, Ordering::Relaxed);
            }
            let mut destination = io::stdout().lock();
            if destination
                .write_all(&frame)
                .and_then(|()| destination.flush())
                .is_err()
            {
                break;
            }
        }
        output_control.io_failed.store(true, Ordering::Relaxed);
    });
    let mut shutdown = None;
    let mut forced = false;
    let mut forced_deadline = None;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if control.shutdown.load(Ordering::Relaxed) || control.parent_closed.load(Ordering::Relaxed)
        {
            shutdown.get_or_insert_with(Instant::now);
        }
        if control.terminate.load(Ordering::Relaxed) || control.io_failed.load(Ordering::Relaxed) {
            forced = true;
        }
        if let Some(started) = shutdown {
            let grace = Duration::from_secs(if control.cef_shutdown.load(Ordering::Relaxed) {
                10
            } else {
                4
            });
            if Instant::now() >= started + grace && !forced {
                forced = true;
            }
        }
        if forced && forced_deadline.is_none() {
            job.terminate()?;
            // The direct child may not have joined the Job yet during startup.
            if child.try_wait()?.is_none() {
                // A racing exit or kill failure is settled by the process/Job fence below.
                let _ = child.kill();
            }
            forced_deadline = Some(Instant::now() + REAP);
        }
        if forced_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "CEF worker did not exit after Job termination; temporary directory retained",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    };
    job.require_member(HANDLE(child.as_raw_handle()))
        .map_err(|error| {
            io::Error::other(format!(
                "{error}; temporary directory retained at {}",
                temporary.path().display()
            ))
        })?;
    let finish = Instant::now() + REAP;
    match temporary.cleanup_when_idle(|| job.active(), Instant::now() + Duration::from_millis(250))
    {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            forced = true;
            job.terminate()?;
            temporary.cleanup_when_idle(|| job.active(), finish)?;
        }
        Err(error) => return Err(error),
    }
    while !control.output_closed.load(Ordering::Relaxed) && Instant::now() < finish {
        if control.io_failed.load(Ordering::Relaxed) {
            return Err(io::Error::other("CEF output failed during shutdown"));
        }
        thread::sleep(Duration::from_millis(10));
    }
    if !control.output_closed.load(Ordering::Relaxed) {
        return Err(io::Error::other(
            "CEF output did not close after Job quiescence",
        ));
    }
    if control.io_failed.load(Ordering::Relaxed) {
        return Err(io::Error::other(
            "CEF supervisor input or output failed; owned temporary directory removed",
        ));
    }
    if forced {
        return Err(io::Error::other(
            "CEF required Job termination; owned temporary directory removed",
        ));
    }
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::{InputQueue, Job, MAX_INPUT_BYTES};

    #[test]
    fn an_empty_job_does_not_admit_an_unjoined_process() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let job = Job::create(&format!("Local\\HydraCEF-{nonce:032x}")).unwrap();
        assert_eq!(job.active().unwrap(), 0);
        let process = unsafe { windows::Win32::System::Threading::GetCurrentProcess() };
        assert!(
            job.require_member(process)
                .unwrap_err()
                .to_string()
                .contains("did not join")
        );
        assert!(
            job.require_member(Default::default())
                .unwrap_err()
                .to_string()
                .contains("Cannot verify")
        );
        assert_eq!(job.active().unwrap(), 0);
    }

    #[test]
    fn accepts_a_burst_and_releases_the_byte_budget_after_writes() {
        let (queue, input) = InputQueue::new();
        for _ in 0..32 {
            assert!(queue.send(vec![1; 1024]));
        }
        for _ in 0..32 {
            drop(input.recv().unwrap());
        }
        assert_eq!(queue.budget.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(queue.send(vec![0; MAX_INPUT_BYTES / 2]));
        assert!(queue.send(vec![0; MAX_INPUT_BYTES / 2]));
        assert!(!queue.send(vec![0; 1]));
        drop(input.recv().unwrap());
        assert!(queue.send(vec![0; 1]));
    }

    #[test]
    fn rejects_a_full_frame_queue_without_blocking_the_control_reader() {
        let (queue, _input) = InputQueue::new();
        for _ in 0..64 {
            assert!(queue.send(vec![1]));
        }
        assert!(!queue.send(vec![1]));
        assert!(!queue.close());
        assert_eq!(queue.budget.load(std::sync::atomic::Ordering::Relaxed), 64);
    }
}
