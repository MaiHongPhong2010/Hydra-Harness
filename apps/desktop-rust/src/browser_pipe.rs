//! Framed Browser messages on the Host's owned stdin and stdout pipes.
use hydra_desktop_rust::browser_wire::{self, PREFIX};
use serde_json::Value;
use std::{
    io::{BufWriter, Write},
    process::ChildStdin,
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    thread,
};
use tokio::sync::mpsc::{Receiver, Sender, channel};

const QUEUE: usize = 32;
// Leave room for delivery and settlement of each of the 128 admitted textures
// plus probe and disconnect messages, even during a burst of Browser output.
const RECEIPTS: usize = 2 * 128 + 2;

pub(crate) fn new_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

#[derive(Clone)]
pub(crate) struct Replies {
    sender: Sender<Option<Value>>,
    stopped: Arc<AtomicBool>,
}

impl Replies {
    pub(crate) fn send(&self, message: Value) -> bool {
        !self.stopped.load(Ordering::Acquire)
            && (self.sender.capacity() > RECEIPTS || texture_message(&message))
            && self.sender.try_send(Some(message)).is_ok()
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

fn texture_message(message: &Value) -> bool {
    message["type"].as_str().is_some_and(|kind| kind.starts_with("hydra-texture-"))
}

impl Frames {
    /// Recognize all reserved lines so authentication tokens never reach diagnostics.
    pub(crate) fn accept(&self, line: &str) -> bool {
        let Some(payload) = line.strip_prefix(PREFIX) else { return false };
        if let Some(message) = browser_wire::decode(&self.token, payload.as_bytes()) {
            if texture_message(&message) {
                // This dedicated stdout reader never runs on the UI or Tokio thread.
                let _ = self.incoming.blocking_send(message);
            } else {
                let _ = self.incoming.try_send(message);
            }
        }
        true
    }
}

pub(crate) fn open(token: String, stdin: ChildStdin) -> (Port, Frames) {
    let (incoming, receive) = channel(QUEUE);
    let (outgoing, mut outgoing_reader) = channel::<Option<Value>>(QUEUE + RECEIPTS);
    let frames = Frames { token: token.clone(), incoming };
    let stopped = Arc::new(AtomicBool::new(false));
    let writer_stopped = Arc::clone(&stopped);
    thread::spawn(move || {
        let mut stdin = BufWriter::new(stdin);
        while let Some(Some(message)) = outgoing_reader.blocking_recv() {
            if writer_stopped.load(Ordering::Acquire) {
                break;
            }
            let Some(payload) = browser_wire::encode(&token, message) else {
                continue;
            };
            if stdin.write_all(&payload).and_then(|()| stdin.write_all(b"\n")).and_then(|()| stdin.flush()).is_err() {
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
    fn browser_pressure_leaves_space_for_ordered_texture_receipts() {
        let (sender, mut receiver) = channel(QUEUE + RECEIPTS);
        let replies = Replies { sender, stopped: Arc::default() };
        for _ in 0..QUEUE {
            assert!(replies.send(serde_json::json!({"type":"hydra-browser-line"})));
        }
        assert!(!replies.send(serde_json::json!({"type":"hydra-browser-line"})));
        for kind in ["hydra-texture-delivery", "hydra-texture-settle"] {
            assert!(replies.send(serde_json::json!({"type":kind})));
        }
        for _ in 0..QUEUE { receiver.try_recv().unwrap(); }
        assert_eq!(receiver.try_recv().unwrap().unwrap()["type"], "hydra-texture-delivery");
        assert_eq!(receiver.try_recv().unwrap().unwrap()["type"], "hydra-texture-settle");
    }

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
