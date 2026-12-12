//! POSIX PTY relay inside the managed shell worker's existing process group.
//!
//! The outer process supervisor owns group termination on worker exit and cancellation.
//! The shell inherits that group. It receives terminal stdio without a new session or
//! controlling terminal, so terminal job control is unavailable.

use rustix::{
    event::{poll, PollFd, PollFlags, Timespec},
    fd::{AsFd, OwnedFd},
    fs::{fcntl_getfl, fcntl_setfl, open, Mode, OFlags},
    process::{getpgid, getpgrp, getpid, Pid},
    pty::{grantpt, openpt, ptsname, unlockpt, OpenptFlags},
    termios::{isatty, tcgetattr, tcsetattr, tcsetwinsize, LocalModes, OptionalActions, Winsize},
};
use std::{
    collections::VecDeque,
    fs::File,
    io,
    os::unix::process::ExitStatusExt,
    process::{Child, Command, ExitStatus, Stdio},
};

const BUFFER_BYTES: usize = 64 * 1024;

struct ChildOwner(Child);

impl Drop for ChildOwner {
    fn drop(&mut self) {
        // The managed outer worker reaps the whole inherited group after this direct child.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn nonblocking(fd: impl AsFd) -> io::Result<()> {
    fcntl_setfl(&fd, fcntl_getfl(&fd)? | OFlags::NONBLOCK)?;
    Ok(())
}

fn receive(fd: impl AsFd, queue: &mut VecDeque<u8>, terminal: bool) -> io::Result<Option<usize>> {
    let mut bytes = [0; 8192];
    let capacity = bytes.len().min(BUFFER_BYTES - queue.len());
    if capacity == 0 {
        return Ok(None);
    }
    let result = loop {
        match rustix::io::read(&fd, &mut bytes[..capacity]) {
            Err(rustix::io::Errno::INTR) => continue,
            result => break result,
        }
    };
    match result {
        Ok(count) => {
            queue.extend(&bytes[..count]);
            Ok(Some(count))
        }
        Err(rustix::io::Errno::AGAIN) => Ok(None),
        // Linux reports EIO after the last PTY slave closes; BSD systems return EOF.
        Err(rustix::io::Errno::IO) if terminal => Ok(Some(0)),
        Err(error) => Err(error.into()),
    }
}

fn transmit(fd: impl AsFd, queue: &mut VecDeque<u8>) -> io::Result<()> {
    let bytes = queue.as_slices().0;
    if bytes.is_empty() {
        return Ok(());
    }
    match rustix::io::write(fd, bytes) {
        Ok(0) => Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "PTY relay write returned zero",
        )),
        Ok(count) => {
            queue.drain(..count);
            Ok(())
        }
        Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn terminal(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let slave = open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    tcsetwinsize(
        &slave,
        Winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )?;
    let mut attributes = tcgetattr(&slave)?;
    attributes
        .local_modes
        .remove(LocalModes::ECHO | LocalModes::ECHONL);
    tcsetattr(&slave, OptionalActions::Now, &attributes)?;
    if !isatty(&slave) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Persistent shell did not receive terminal stdio",
        ));
    }
    Ok((master, slave))
}

/// Relay one approved interactive shell through a real PTY in the worker's owned group.
pub(super) fn run(spec: &super::WorkerSpec) -> io::Result<u32> {
    if spec.mode != super::Preset::DangerFullAccess {
        return Err(super::unsupported());
    }
    let size = spec.pty.as_ref().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "PTY worker requires terminal dimensions",
        )
    })?;
    if size.cols == 0 || size.rows == 0 || getpgrp() != getpid() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "PTY worker must own its managed process group and terminal dimensions",
        ));
    }
    let input = io::stdin();
    let output = io::stdout();
    if isatty(&input) || isatty(&output) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "PTY worker requires managed input and output pipes",
        ));
    }
    let (master, slave) = terminal(size.cols, size.rows)?;
    let slave = File::from(slave);
    let child = Command::new(&spec.program)
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave))
        .spawn()?;
    let mut child = ChildOwner(child);
    let pid = Pid::from_raw(i32::try_from(child.0.id()).map_err(io::Error::other)?)
        .ok_or_else(|| io::Error::other("PTY shell has no process identity"))?;
    match getpgid(Some(pid)) {
        Ok(group) if group == getpgrp() => {}
        Err(rustix::io::Errno::SRCH) if child.0.try_wait()?.is_some() => {}
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "PTY shell left its managed process group",
            ))
        }
    }
    nonblocking(&input)?;
    nonblocking(&output)?;
    nonblocking(&master)?;
    let mut master = Some(master);
    let mut pending_input = VecDeque::new();
    let mut pending_output = VecDeque::new();
    let mut status: Option<ExitStatus> = None;
    let mut drained_after_exit = 0;
    loop {
        if status.is_none() {
            status = child.0.try_wait()?;
        }
        if status.is_some() {
            pending_input.clear();
        }
        if let Some(terminal) = &master {
            if pending_output.len() < BUFFER_BYTES {
                match receive(terminal, &mut pending_output, true)? {
                    Some(0) => {
                        master.take();
                    }
                    None if status.is_some() => {
                        master.take();
                    }
                    Some(count) if status.is_some() => {
                        drained_after_exit += count;
                        // Descendant writers cannot keep an exited shell's worker alive.
                        if drained_after_exit >= BUFFER_BYTES {
                            master.take();
                        }
                    }
                    _ => {}
                }
            }
        }
        transmit(&output, &mut pending_output)?;
        if let Some(status) = status {
            if master.is_none() && pending_output.is_empty() {
                return Ok(status
                    .code()
                    .map(|code| code as u32)
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0) as u32));
            }
        } else if let Some(terminal) = &master {
            if receive(&input, &mut pending_input, false)? == Some(0) {
                return Ok(0);
            }
            transmit(terminal, &mut pending_input)?;
        }
        let mut descriptors = Vec::with_capacity(3);
        if status.is_none() && master.is_some() && pending_input.len() < BUFFER_BYTES {
            descriptors.push(PollFd::new(&input, PollFlags::IN));
        }
        if let Some(terminal) = &master {
            let mut events = PollFlags::empty();
            if pending_output.len() < BUFFER_BYTES {
                events |= PollFlags::IN;
            }
            if !pending_input.is_empty() {
                events |= PollFlags::OUT;
            }
            if !events.is_empty() {
                descriptors.push(PollFd::new(terminal, events));
            }
        }
        if !pending_output.is_empty() {
            descriptors.push(PollFd::new(&output, PollFlags::OUT));
        }
        match poll(
            &mut descriptors,
            Some(&Timespec {
                tv_sec: 0,
                tv_nsec: 20_000_000,
            }),
        ) {
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn real_terminal_preserves_bash_state_and_provides_three_terminal_streams() {
        let (master, slave) = terminal(100, 30).unwrap();
        assert_eq!(rustix::termios::tcgetwinsize(&slave).unwrap().ws_col, 100);
        assert!(!tcgetattr(&slave)
            .unwrap()
            .local_modes
            .contains(LocalModes::ECHO));
        let slave = File::from(slave);
        let child = Command::new("/bin/bash")
            .args(["--noprofile", "--norc", "-i"])
            .env_clear()
            .env("TERM", "dumb")
            .env("PS1", "")
            .env("PS2", "")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave))
            .spawn()
            .unwrap();
        let mut child = ChildOwner(child);
        assert_eq!(
            getpgid(Pid::from_raw(child.0.id() as i32)).unwrap(),
            getpgrp()
        );
        nonblocking(&master).unwrap();
        let mut input: VecDeque<u8> = b"export PTY_FIXTURE_STATE=41\nif test -t 0 && test -t 1 && test -t 2; then printf 'PTY_RESULT:%s\\n' \"$((PTY_FIXTURE_STATE + 1))\"; fi\nexit 0\n".iter().copied().collect();
        let mut output = VecDeque::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut finished = false;
        while Instant::now() < deadline {
            transmit(&master, &mut input).unwrap();
            let read = receive(&master, &mut output, true).unwrap();
            if child.0.try_wait().unwrap().is_some() && (read == Some(0) || read.is_none()) {
                finished = true;
                break;
            }
            poll(
                &mut [PollFd::new(&master, PollFlags::IN)],
                Some(&Timespec {
                    tv_sec: 0,
                    tv_nsec: 20_000_000,
                }),
            )
            .unwrap();
        }
        assert!(finished, "interactive shell did not finish");
        let output = String::from_utf8(output.into_iter().collect()).unwrap();
        assert!(output.contains("PTY_RESULT:42"), "{output}");
        assert!(child.0.wait().unwrap().success());
    }
}
