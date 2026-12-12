//! Worker-owned ConPTY and bounded pipe relays; no shell runs outside its enclosing Job.

use super::super::PtySpec;
use super::{check, last};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, FromRawHandle},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE},
    System::{
        Console::{
            ClosePseudoConsole, CreatePseudoConsole, GetStdHandle, COORD, HPCON, STD_INPUT_HANDLE,
            STD_OUTPUT_HANDLE,
        },
        Pipes::CreatePipe,
        Threading::GetCurrentProcess,
        IO::CancelSynchronousIo,
    },
};

struct Console(HPCON);
impl Drop for Console {
    fn drop(&mut self) {
        unsafe {
            ClosePseudoConsole(self.0);
        }
    }
}

struct Relay {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Relay {
    fn start(
        name: &str,
        mut input: File,
        mut output: File,
        input_closed_is_failure: bool,
        failure: Arc<Mutex<Option<String>>>,
    ) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = thread::Builder::new().name(name.into()).spawn(move || {
            let result = (|| {
                let mut bytes = [0_u8; 8192];
                while !stopped.load(Ordering::Acquire) {
                    let count = match input.read(&mut bytes) {
                        Ok(0) if input_closed_is_failure => {
                            return Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "worker terminal input closed",
                            ))
                        }
                        Ok(0) => return Ok(()),
                        Ok(count) => count,
                        Err(error)
                            if !input_closed_is_failure
                                && error.kind() == io::ErrorKind::BrokenPipe =>
                        {
                            return Ok(())
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(error),
                    };
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                    output.write_all(&bytes[..count])?;
                    output.flush()?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                if !stopped.load(Ordering::Acquire) {
                    let mut first = failure.lock().unwrap();
                    if first.is_none() {
                        *first = Some(error.to_string());
                    }
                }
            }
        })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    fn finish(&mut self, cancel: bool) -> io::Result<()> {
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        if cancel {
            self.stop.store(true, Ordering::Release);
            // Cancellation can race the next synchronous call; repeat until the thread is quiescent.
            while !thread.is_finished() {
                unsafe {
                    CancelSynchronousIo(thread.as_raw_handle());
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
        thread
            .join()
            .map_err(|_| io::Error::other("terminal relay panicked"))
    }
}
impl Drop for Relay {
    fn drop(&mut self) {
        if let Err(error) = self.finish(true) {
            eprintln!("hydra-shell-sandbox: terminal relay cleanup: {error}");
        }
    }
}

pub(super) struct Terminal {
    console: Option<Console>,
    console_input: Option<File>,
    console_output: Option<File>,
    input: Relay,
    output: Relay,
    failure: Arc<Mutex<Option<String>>>,
}
impl Terminal {
    pub fn new(spec: &PtySpec) -> io::Result<Self> {
        let size = dimensions(spec)?;
        let (console_input, input) = pipe()?;
        let (output, console_output) = pipe()?;
        let stdin = stdio(STD_INPUT_HANDLE)?;
        let stdout = stdio(STD_OUTPUT_HANDLE)?;
        let failure = Arc::new(Mutex::new(None));
        let output = Relay::start(
            "hydra-conpty-output",
            output,
            stdout,
            false,
            failure.clone(),
        )?;
        let input = Relay::start("hydra-conpty-input", stdin, input, true, failure.clone())?;
        let mut console = 0;
        let result = unsafe {
            CreatePseudoConsole(
                size,
                console_input.as_raw_handle(),
                console_output.as_raw_handle(),
                0,
                &mut console,
            )
        };
        if result < 0 {
            return Err(io::Error::other(format!(
                "CreatePseudoConsole: HRESULT 0x{:08x}",
                result as u32
            )));
        }
        if console == 0 {
            return Err(io::Error::other(
                "CreatePseudoConsole returned a null console",
            ));
        }
        Ok(Self {
            console: Some(Console(console)),
            console_input: Some(console_input),
            console_output: Some(console_output),
            input,
            output,
            failure,
        })
    }
    pub fn handle(&self) -> HPCON {
        self.console.as_ref().expect("live pseudoconsole").0
    }
    pub fn connected(&mut self) {
        self.console_input.take();
        self.console_output.take();
    }
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().unwrap().clone()
    }
    pub fn finish(&mut self) -> io::Result<()> {
        let input = self.input.finish(true);
        self.connected();
        // ClosePseudoConsole may wait for its output pipe: its reader remains alive through close.
        self.console.take();
        let output = self.output.finish(false);
        input.and(output)
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("hydra-shell-sandbox: ConPTY cleanup: {error}");
        }
    }
}
fn dimensions(spec: &PtySpec) -> io::Result<COORD> {
    if spec.cols == 0
        || spec.rows == 0
        || spec.cols > i16::MAX as u16
        || spec.rows > i16::MAX as u16
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "terminal dimensions must be from 1 through 32767",
        ));
    }
    Ok(COORD {
        X: spec.cols as i16,
        Y: spec.rows as i16,
    })
}
fn pipe() -> io::Result<(File, File)> {
    let mut read: HANDLE = null_mut();
    let mut write: HANDLE = null_mut();
    check("CreatePipe(terminal)", unsafe {
        CreatePipe(&mut read, &mut write, null(), 8192)
    })?;
    Ok(unsafe { (File::from_raw_handle(read), File::from_raw_handle(write)) })
}
fn stdio(kind: u32) -> io::Result<File> {
    let mut handle = null_mut();
    check("DuplicateHandle(terminal stdio)", unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetStdHandle(kind),
            GetCurrentProcess(),
            &mut handle,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    })?;
    if handle.is_null() {
        return Err(last("DuplicateHandle(terminal stdio)"));
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancelling_a_relay_joins_a_blocked_worker_pipe_read() {
        let (input, _write) = pipe().unwrap();
        let (_read, output) = pipe().unwrap();
        let failure = Arc::new(Mutex::new(None));
        let mut relay = Relay::start("cancel-test", input, output, true, failure.clone()).unwrap();
        relay.finish(true).unwrap();
        assert!(relay.thread.is_none());
        assert!(failure.lock().unwrap().is_none());
    }
    #[test]
    fn relay_preserves_utf8_control_bytes_and_multiple_buffers_until_eof() {
        let (input, mut writer) = pipe().unwrap();
        let (mut reader, output) = pipe().unwrap();
        let failure = Arc::new(Mutex::new(None));
        let mut relay = Relay::start("copy-test", input, output, false, failure.clone()).unwrap();
        let expected = "\u{1b}[31mtiếng Việt\r\n\u{3}\u{1b}[0m"
            .repeat(4000)
            .into_bytes();
        let bytes = expected.clone();
        let producer = thread::spawn(move || writer.write_all(&bytes).unwrap());
        let mut actual = Vec::new();
        reader.read_to_end(&mut actual).unwrap();
        producer.join().unwrap();
        relay.finish(false).unwrap();
        assert_eq!(actual, expected);
        assert!(failure.lock().unwrap().is_none());
    }
}
