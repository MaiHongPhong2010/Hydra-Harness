//! Admit a relay into an ordinary Web session's durable inbox.

use super::*;
use crate::session_control::Arguments;

pub(super) struct CallError {
    pub message: String,
    pub info: Value,
}

impl CallError {
    fn new(name: &str, code: &str, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            info: json!({"name":name,"code":code}),
        }
    }

    fn delivery(code: &str, message: impl Into<String>) -> Self {
        Self::new("SessionMessageError", code, message)
    }

    fn cancelled() -> Self {
        Self::delivery("ABORTED", "Message delivery was cancelled")
    }
}

impl Chat {
    fn admit_session_relay_locked(
        self: &Arc<Self>,
        id: String,
        message: Value,
        admission: watch::Receiver<bool>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Value> + Send + '_>> {
        Box::pin(self.admit_prompt_locked(
            id,
            Target::NextStep,
            message,
            Objects::default(),
            (None, Some(admission)),
            None,
            false,
        ))
    }

    pub(super) async fn send_session_message(
        self: &Arc<Self>,
        sender: &str,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, CallError> {
        let args: Arguments = serde_json::from_str(arguments).map_err(|_| {
            CallError::new(
                "ToolArgsError",
                "INVALID_ARGS",
                "Expected session_id and message strings",
            )
        })?;
        if args.message.trim().is_empty() {
            return Err(CallError::new(
                "ToolArgsError",
                "INVALID_ARGS",
                "message must contain non-whitespace text",
            ));
        }
        let id = args.session_id;
        if id == sender {
            return Err(CallError::delivery(
                "SESSION_MESSAGE_SELF",
                "session_send_message requires another session",
            ));
        }
        if !valid_id(&id) {
            return Err(CallError::delivery(
                "session/not-found",
                "session not found",
            ));
        }
        let mut admission_cancel = cancel.clone();
        let _disk = tokio::select! {
            biased;
            _ = admission_cancel.wait_for(|canceled| *canceled) => return Err(CallError::cancelled()),
            disk = self.disk.lock() => disk,
        };
        let live_child = self.live.lock().unwrap().get(&id).map(|live| {
            live.header
                .as_ref()
                .is_some_and(|header| header.origin.is_some() || header.delegation_depth() != 0)
        });
        let profile = self.profile.clone();
        let target = id.clone();
        let owner = Arc::clone(&self.owner);
        let checked = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let _owner = owner;
            if workspace::Owned::open(&profile)?
                .archived_sessions()
                .contains(&target)
            {
                return Ok((true, false));
            }
            let child = match live_child {
                Some(child) => child,
                None => Store::open(&profile)?
                    .artifacts(Some(&target))?
                    .pop()
                    .is_some_and(|artifact| {
                        artifact.header.origin.is_some() || artifact.header.delegation_depth() != 0
                    }),
            };
            Ok((false, child))
        })
        .await;
        match checked {
            Ok(Ok((true, _))) => {
                return Err(CallError::delivery(
                    "SESSION_MESSAGE_ARCHIVED",
                    format!("session {id:?} is archived; unarchive it before sending a message"),
                ));
            }
            Ok(Ok((_, true))) => {
                return Err(CallError::delivery(
                    "SESSION_MESSAGE_SUBAGENT_OWNED",
                    format!("session {id:?} is not available to session_send_message"),
                ));
            }
            Ok(Ok((false, false))) => {}
            _ => {
                return Err(CallError::delivery(
                    "internal",
                    "could not inspect the target session",
                ));
            }
        }
        let message_id = Uuid::new_v4().to_string();
        let message = json!({
            "id":message_id,
            "role":"user",
            "content":[
                {"type":"text","text":format!("Session {sender} sent a message: ")},
                {"type":"text","text":args.message}
            ],
            "source":{"kind":"agent-message","form":"relay","senderSessionId":sender}
        });
        let reply = self
            .admit_session_relay_locked(id, message, admission_cancel)
            .await;
        if reply["ok"] == true {
            return Ok(json!({"message_id":message_id}));
        }
        let code = match reply["error"]["code"].as_str() {
            Some("cancelled") => return Err(CallError::cancelled()),
            Some("session-not-found") => "session/not-found",
            code => code.unwrap_or("internal"),
        };
        Err(CallError::delivery(
            code,
            reply["error"]["message"]
                .as_str()
                .unwrap_or("could not admit the message"),
        ))
    }
}
