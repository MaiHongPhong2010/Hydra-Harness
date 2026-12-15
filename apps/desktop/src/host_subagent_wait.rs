//! Exact-caller next-step inbox waiting with per-root-tool-call observation cursors.

use super::goal_runtime::CallError;
use super::*;
use std::time::Duration;
use tokio::time::Instant;

#[derive(Default)]
pub(super) struct Reported {
    roots: HashMap<String, HashSet<String>>,
}

impl Reported {
    fn observe(&mut self, root_call: &str, pending: Vec<String>) -> bool {
        let previous = self.roots.get(root_call);
        if pending
            .iter()
            .all(|id| previous.is_some_and(|ids| ids.contains(id)))
        {
            return false;
        }
        self.roots
            .insert(root_call.to_owned(), pending.into_iter().collect());
        true
    }
}

fn error(code: &str, message: &str) -> CallError {
    CallError {
        message: message.to_owned(),
        info: json!({"name":"AgentWaitError","code":code}),
    }
}

fn unavailable() -> CallError {
    error(
        "WAIT_UNAVAILABLE",
        "wait_agent requires the exact live calling agent",
    )
}

fn cancelled() -> CallError {
    CallError {
        message: "wait_agent was cancelled".to_owned(),
        info: json!({"name":"AbortError","code":"ABORTED"}),
    }
}

fn timeout(arguments: &str) -> Result<Duration, CallError> {
    let invalid = || {
        error(
            "WAIT_INVALID_TIMEOUT",
            "timeout_ms must be an integer from 10000 through 3600000",
        )
    };
    let fields: Value = serde_json::from_str(arguments).map_err(|_| invalid())?;
    let fields = fields.as_object().ok_or_else(invalid)?;
    if fields.keys().any(|key| key != "timeout_ms") {
        return Err(invalid());
    }
    let milliseconds = fields.get("timeout_ms").map_or(Ok(30_000), |value| {
        value
            .as_f64()
            .filter(|number| {
                number.is_finite()
                    && number.fract() == 0.0
                    && (10_000.0..=3_600_000.0).contains(number)
            })
            .map(|number| number as u64)
            .ok_or_else(invalid)
    })?;
    Ok(Duration::from_millis(milliseconds))
}

impl Chat {
    pub(super) async fn wait_agent(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        root_call: &str,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<super::super::subagents::Output, CallError> {
        let deadline = Instant::now() + timeout(arguments)?;
        let epoch = {
            let live = self.live.lock().unwrap();
            let session = live.get(step.session).ok_or_else(unavailable)?;
            if !session.activity.as_ref().is_some_and(|activity| {
                !activity.maintenance && Arc::ptr_eq(&activity.writer, &driver.writer)
            }) {
                return Err(unavailable());
            }
            let epoch = self
                .subagents
                .resident(step.session)
                .map(|resident| resident.epoch);
            if session
                .header
                .as_ref()
                .is_some_and(|header| header.origin.as_deref() == Some("subagent"))
                && epoch.is_none()
            {
                return Err(unavailable());
            }
            epoch
        };
        let mut cancel = cancel.clone();
        let mut expired = false;
        loop {
            // Register before reading input so a commit cannot fall between the read and wait.
            let changed = self.subagents.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if *cancel.borrow() {
                return Err(cancelled());
            }
            let pending = self.wait_agent_pending(step.session, driver, epoch.as_deref())?;
            let ready = driver
                .wait_reported
                .lock()
                .unwrap()
                .observe(root_call, pending);
            if ready || expired {
                let value = json!({"timedOut":!ready});
                return Ok(super::super::subagents::Output {
                    text: value.to_string(),
                    value,
                });
            }
            tokio::select! {
                biased;
                _ = cancel.wait_for(|cancelled| *cancelled) => return Err(cancelled()),
                _ = &mut changed => {},
                _ = tokio::time::sleep_until(deadline) => expired = true,
            }
        }
    }

    fn wait_agent_pending(
        &self,
        session_id: &str,
        driver: &Driver,
        epoch: Option<&str>,
    ) -> Result<Vec<String>, CallError> {
        if self.closing.load(Ordering::Relaxed)
            || !self.native_plugins.enabled(NativePlugin::Subagents)
            || !self.subagents.permits(session_id)
        {
            return Err(unavailable());
        }
        let live = self.live.lock().unwrap();
        let session = live.get(session_id).ok_or_else(unavailable)?;
        if !session.activity.as_ref().is_some_and(|activity| {
            !activity.maintenance && Arc::ptr_eq(&activity.writer, &driver.writer)
        }) || self
            .subagents
            .resident(session_id)
            .as_ref()
            .map(|resident| resident.epoch.as_str())
            != epoch
        {
            return Err(unavailable());
        }
        Ok(session
            .inbox
            .next_step()
            .map(|message| {
                message["id"]
                    .as_str()
                    .expect("durable inbox messages have IDs")
                    .to_owned()
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str) -> Value {
        json!({"id":id,"role":"user","source":{"kind":"agent-message"},"content":[{"type":"text","text":"Pending input"}]})
    }

    fn append(inbox: &mut Inbox, target: Target, id: &str) {
        let data = inbox.append(target, message(id)).data();
        inbox
            .apply_event(&json!({"type":crate::inbox::EVENT,"data":data}))
            .unwrap();
    }

    fn ids(inbox: &Inbox) -> Vec<String> {
        inbox
            .next_step()
            .map(|message| message["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn waits_report_new_next_step_input_without_consuming_or_repeating_it_in_one_root_call() {
        let mut inbox = Inbox::default();
        let mut reported = Reported::default();
        append(&mut inbox, Target::NextTurn, "queued");
        assert!(!reported.observe("code-call", ids(&inbox)));
        append(&mut inbox, Target::NextStep, "steer-1");
        assert!(reported.observe("code-call", ids(&inbox)));
        assert!(!reported.observe("code-call", ids(&inbox)));
        append(&mut inbox, Target::NextStep, "steer-2");
        assert!(reported.observe("code-call", ids(&inbox)));
        assert!(!reported.observe("code-call", ids(&inbox)));
        assert!(reported.observe("later-tool-call", ids(&inbox)));
        assert!(!reported.observe("code-call", ids(&inbox)));
        assert_eq!(ids(&inbox), ["steer-1", "steer-2"]);
        assert_eq!(inbox.pending().count(), 3);
        assert!(inbox.locate("queued").is_some());
    }

    #[test]
    fn timeout_is_bounded_and_accepts_integer_json_numbers() {
        assert_eq!(
            timeout("{}")
                .map_err(|error| error.message)
                .unwrap()
                .as_millis(),
            30_000
        );
        for arguments in [
            r#"{"timeout_ms":10000}"#,
            r#"{"timeout_ms":10000.0}"#,
            r#"{"timeout_ms":3600000}"#,
        ] {
            assert!(timeout(arguments).is_ok());
        }
        for arguments in [
            "null",
            "[]",
            r#"{"timeout_ms":null}"#,
            r#"{"timeout_ms":"10000"}"#,
            r#"{"timeout_ms":9999}"#,
            r#"{"timeout_ms":3600001}"#,
            r#"{"timeout_ms":10000.5}"#,
            r#"{"other":10000}"#,
        ] {
            assert_eq!(
                timeout(arguments).unwrap_err().info["code"],
                "WAIT_INVALID_TIMEOUT"
            );
        }
    }
}
