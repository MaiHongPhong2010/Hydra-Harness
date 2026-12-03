//! Framed Browser messages on the Host's owned stdin and stdout pipes.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::{BufWriter, Write},
    process::ChildStdin,
    sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{SyncSender, sync_channel}},
    thread,
};
use tokio::sync::mpsc::{Receiver, Sender, channel};

const PREFIX: &str = "HYDRA_DESKTOP_BRIDGE:";
const MAX_FRAME: usize = 8 * 1024 * 1024;
const QUEUE: usize = 32;

pub(crate) fn new_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

#[derive(Deserialize, Serialize)]
struct Frame {
    token: String,
    message: Value,
}

#[derive(Clone)]
pub(crate) struct Replies {
    sender: SyncSender<Option<Value>>,
    stopped: Arc<AtomicBool>,
}

impl Replies {
    pub(crate) fn send(&self, message: Value) -> bool {
        !self.stopped.load(Ordering::Acquire) && self.sender.try_send(Some(message)).is_ok()
    }

    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        let _ = self.sender.try_send(None);
    }
}

pub(crate) struct Port {
    pub(crate) replies: Replies,
    pub(crate) incoming: Receiver<Value>,
}

pub(crate) struct Frames {
    token: String,
    incoming: Sender<Value>,
}

impl Frames {
    /// Recognize all reserved lines so authentication tokens never reach diagnostics.
    pub(crate) fn accept(&self, line: &str) -> bool {
        let Some(payload) = line.strip_prefix(PREFIX) else { return false };
        if payload.len() <= MAX_FRAME {
            if let Ok(frame) = serde_json::from_str::<Frame>(payload) {
                if frame.token == self.token {
                    let _ = self.incoming.try_send(frame.message);
                }
            }
        }
        true
    }
}

pub(crate) fn open(token: String, stdin: ChildStdin) -> (Port, Frames) {
    let (incoming, receive) = channel(QUEUE);
    let (outgoing, outgoing_reader) = sync_channel::<Option<Value>>(QUEUE);
    let frames = Frames { token: token.clone(), incoming };
    let stopped = Arc::new(AtomicBool::new(false));
    let writer_stopped = Arc::clone(&stopped);
    thread::spawn(move || {
        let mut stdin = BufWriter::new(stdin);
        while let Ok(Some(message)) = outgoing_reader.recv() {
            if writer_stopped.load(Ordering::Acquire) {
                break;
            }
            let Ok(payload) = serde_json::to_string(&Frame { token: token.clone(), message }) else {
                continue;
            };
            if payload.len() <= MAX_FRAME
                && (writeln!(stdin, "{payload}").is_err() || stdin.flush().is_err())
            {
                break;
            }
        }
    });
    (Port { incoming: receive, replies: Replies { sender: outgoing, stopped } }, frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_lines_never_reach_logs_and_only_owned_frames_are_forwarded() {
        let (incoming, mut receiver) = channel(1);
        let frames = Frames { token: "test-token".into(), incoming };
        assert!(!frames.accept("ordinary Host output"));
        assert!(frames.accept("HYDRA_DESKTOP_BRIDGE:{"));
        assert!(frames.accept(r#"HYDRA_DESKTOP_BRIDGE:{"token":"other","message":"denied"}"#));
        assert!(receiver.try_recv().is_err());
        assert!(frames.accept(r#"HYDRA_DESKTOP_BRIDGE:{"token":"test-token","message":"ready"}"#));
        assert_eq!(receiver.try_recv().unwrap(), "ready");
    }
}
