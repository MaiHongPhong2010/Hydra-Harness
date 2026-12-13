//! Project one SDK command's completion from its owned durable activity interval.

use serde_json::{json, Value};
use std::io;

pub(super) struct QueryActivity {
    command: String,
    result: Value,
    done: u64,
    activity: Option<u64>,
    goal: Option<String>,
}

/// Keep the ordered facts needed to identify admission and project the settled result.
pub(super) fn retains(event: &Value) -> bool {
    matches!(
        event["type"].as_str(),
        Some(
            "command/run"
                | "command/done"
                | "agent/inbox/spliced"
                | "goal/change"
                | "assistant/message"
                | "turn/end"
        )
    )
}

impl QueryActivity {
    /// Match an unwrapped native execution receipt against its captured run and done rows.
    pub(super) fn from_command(execution: &Value, events: &[Value]) -> io::Result<Self> {
        let command = execution["commandId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid("SDK command receipt has no command identity"))?;
        let result = &execution["result"];
        if !matches!(result["kind"].as_str(), Some("success" | "error"))
            || !matches!(
                result.get("text"),
                None | Some(Value::Null | Value::String(_))
            )
        {
            return Err(invalid("SDK command receipt has an invalid result"));
        }
        let mut previous = None;
        let mut run = None;
        let mut done = None;
        for (index, event) in events.iter().enumerate() {
            let seq = event["seq"]
                .as_u64()
                .ok_or_else(|| invalid("SDK command observation has no sequence"))?;
            if previous.is_some_and(|prior| seq <= prior) {
                return Err(invalid("SDK command observations are not ordered"));
            }
            previous = Some(seq);
            if event["data"]["commandId"] != command {
                continue;
            }
            match event["type"].as_str() {
                Some("command/run") => {
                    if run.replace(index).is_some() {
                        return Err(invalid("SDK command has repeated run records"));
                    }
                }
                Some("command/done") => {
                    if done.replace(index).is_some() {
                        return Err(invalid("SDK command has repeated completion records"));
                    }
                }
                _ => {}
            }
        }
        let (run, done) = match (run, done) {
            (Some(run), Some(done)) if run < done => (run, done),
            _ => {
                return Err(invalid(
                    "SDK command receipt lacks its ordered durable execution",
                ));
            }
        };
        let finished = &events[done]["data"];
        if result["kind"] != finished["kind"] || result["text"] != finished["text"] {
            return Err(invalid(
                "SDK command receipt differs from its durable completion",
            ));
        }
        let name = events[run]["data"]["name"]
            .as_str()
            .ok_or_else(|| invalid("SDK command run has no name"))?;
        let mut activity = None;
        let mut goal = None;
        let mut nested = Vec::new();
        if result["kind"] != "error" {
            for event in &events[run + 1..done] {
                let data = &event["data"];
                match event["type"].as_str() {
                    Some("command/run") => {
                        nested.push(data["commandId"].clone());
                        continue;
                    }
                    Some("command/done") => {
                        if nested.last() == Some(&data["commandId"]) {
                            nested.pop();
                        }
                        continue;
                    }
                    _ if !nested.is_empty() => continue,
                    Some("agent/inbox/spliced") => {
                        let owned = data["inserted"].as_array().is_some_and(|messages| {
                            messages.iter().any(|message| {
                                if message["source"]["kind"] != "user" {
                                    return false;
                                }
                                match name {
                                    "plan" | "goal" => {
                                        message["source"]["rpcId"]
                                            == format!("command-{name}-{command}")
                                    }
                                    _ => true,
                                }
                            })
                        });
                        if owned {
                            activity.get_or_insert(sequence(event));
                        }
                    }
                    Some("goal/change")
                        if name == "goal"
                            && matches!(data["operation"].as_str(), Some("create" | "resume")) =>
                    {
                        let id = data["goal"]["id"]
                            .as_str()
                            .filter(|id| !id.is_empty())
                            .ok_or_else(|| invalid("SDK goal admission has no goal identity"))?;
                        goal = Some(id.to_owned());
                        activity.get_or_insert(sequence(event));
                    }
                    _ => {}
                }
            }
        }
        Ok(Self {
            command: command.to_owned(),
            result: result.clone(),
            done: sequence(&events[done]),
            activity,
            goal,
        })
    }

    /// Inclusive durable command-completion fence, even for commands with no model work.
    pub(super) fn done_seq(&self) -> u64 {
        self.done
    }

    pub(super) fn needs_idle(&self) -> bool {
        self.activity.is_some()
    }

    /// Complete only after the caller has settled owned input and native goal scheduling.
    pub(super) fn completion(self, session: &str, events: &[Value], through: u64) -> Value {
        if through < self.done {
            return self.frame(
                session,
                "error",
                "SDK completion precedes the durable command outcome.",
            );
        }
        if self.result["kind"] == "error" {
            return self.frame(session, "error", self.result["text"].as_str().unwrap_or(""));
        }
        let Some(start) = self.activity else {
            return self.frame(
                session,
                "completed",
                self.result["text"].as_str().unwrap_or(""),
            );
        };
        let mut response = None;
        let mut reason = "completed";
        let mut outcome = None;
        for event in events {
            let Some(seq) = event["seq"].as_u64() else {
                continue;
            };
            if seq <= start || seq > through {
                continue;
            }
            let data = &event["data"];
            match event["type"].as_str() {
                Some("assistant/message") => {
                    response = Some(text(&data["message"]["content"]));
                }
                Some("turn/end") => {
                    if let Some(kind) = data["reason"]["kind"].as_str() {
                        reason = kind;
                    }
                }
                Some("goal/change") if self.goal.is_some() && outcome.is_none() => {
                    let goal = self.goal.as_deref().expect("goal query");
                    if data["operation"] == "clear" && data["cleared"]["id"] == goal {
                        outcome = Some("aborted");
                    } else if data["goal"]["id"] == goal {
                        outcome = match data["goal"]["phase"].as_str() {
                            Some("active") => None,
                            Some("complete") => Some("completed"),
                            Some("paused") => Some("aborted"),
                            Some(_) => Some("error"),
                            None => None,
                        };
                    }
                }
                _ => {}
            }
        }
        let response = response.as_deref().unwrap_or("");
        if self.goal.is_some() {
            let stopped = outcome.is_none();
            let outcome = outcome.unwrap_or("error");
            let reason = if outcome == "completed" {
                reason
            } else {
                outcome
            };
            let response = if stopped && response.is_empty() {
                "Goal execution stopped before reaching a terminal state."
            } else {
                response
            };
            self.frame(session, reason, response)
        } else {
            self.frame(session, reason, response)
        }
    }

    fn frame(&self, session: &str, reason: &str, response: &str) -> Value {
        json!({"method":"session.query.completed","params":{
            "sessionId":session,"commandId":self.command,"finishReason":reason,"finalResponse":response
        }})
    }
}

fn sequence(event: &Value) -> u64 {
    event["seq"]
        .as_u64()
        .expect("validated command observations")
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn text(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: u64, kind: &str, data: Value) -> Value {
        json!({"seq":seq,"type":kind,"data":data})
    }

    fn run(seq: u64, id: &str, name: &str) -> Value {
        event(seq, "command/run", json!({"commandId":id,"name":name}))
    }

    fn done(seq: u64, id: &str, kind: &str, text: Option<&str>) -> Value {
        let mut data = json!({"commandId":id,"kind":kind});
        if let Some(text) = text {
            data["text"] = json!(text);
        }
        event(seq, "command/done", data)
    }

    fn execution(id: &str, kind: &str, text: Option<&str>) -> Value {
        json!({"commandId":id,"result":{"kind":kind,"text":text}})
    }

    fn answer(seq: u64, text: &str) -> Value {
        event(
            seq,
            "assistant/message",
            json!({"message":{"content":[{"type":"text","text":text}]}}),
        )
    }

    fn splice(seq: u64, owner: &str) -> Value {
        event(
            seq,
            "agent/inbox/spliced",
            json!({"inserted":[{"source":{"kind":"user","rpcId":owner}}]}),
        )
    }

    fn goal(seq: u64, operation: &str, id: &str, phase: &str) -> Value {
        event(
            seq,
            "goal/change",
            json!({"operation":operation,"goal":{"id":id,"phase":phase}}),
        )
    }

    #[test]
    fn immediate_and_failed_commands_never_select_unrelated_activity() {
        for kind in ["success", "error"] {
            let events = vec![
                run(1, "own", "permission"),
                answer(2, "unrelated"),
                done(3, "own", kind, Some("native reply")),
            ];
            let activity =
                QueryActivity::from_command(&execution("own", kind, Some("native reply")), &events)
                    .unwrap();
            assert_eq!(activity.done_seq(), 3);
            assert!(!activity.needs_idle());
            let frame = activity.completion("session", &events, 3);
            assert_eq!(frame["params"]["finalResponse"], "native reply");
            assert_eq!(
                frame["params"]["finishReason"],
                if kind == "error" {
                    "error"
                } else {
                    "completed"
                }
            );
        }
    }

    #[test]
    fn plan_input_uses_its_owner_marker_and_inclusive_fence() {
        let events = vec![
            answer(1, "old"),
            run(2, "own", "plan"),
            splice(3, "command-plan-own"),
            done(4, "own", "success", None),
            answer(5, "selected"),
            event(6, "turn/end", json!({"reason":{"kind":"max-tokens"}})),
            answer(7, "next query"),
        ];
        let activity =
            QueryActivity::from_command(&execution("own", "success", None), &events).unwrap();
        assert!(activity.needs_idle());
        assert_eq!(
            activity.completion("session", &events, 6),
            json!({"method":"session.query.completed","params":{
                "sessionId":"session","commandId":"own","finishReason":"max-tokens","finalResponse":"selected"
            }})
        );
    }

    #[test]
    fn nested_and_adjacent_commands_cannot_admit_the_wrong_query() {
        let events = vec![
            run(1, "own", "plan"),
            run(2, "nested", "plan"),
            splice(3, "command-plan-nested"),
            done(4, "nested", "success", None),
            splice(5, "command-plan-other"),
            done(6, "own", "success", None),
            run(7, "next", "plan"),
            splice(8, "command-plan-next"),
            done(9, "next", "success", None),
        ];
        let activity =
            QueryActivity::from_command(&execution("own", "success", None), &events).unwrap();
        assert!(!activity.needs_idle());
        assert_eq!(
            activity.completion("session", &events, 9)["params"]["finalResponse"],
            ""
        );
    }

    #[test]
    fn goal_preserves_its_first_terminal_outcome_and_last_interval_response() {
        let events = vec![
            run(1, "own", "goal"),
            goal(2, "resume", "g", "active"),
            done(3, "own", "success", None),
            goal(4, "update", "foreign", "paused"),
            goal(5, "update", "g", "complete"),
            goal(6, "update", "g", "paused"),
            answer(7, "answer"),
            event(8, "turn/end", json!({"reason":{"kind":"completed"}})),
        ];
        let activity =
            QueryActivity::from_command(&execution("own", "success", None), &events).unwrap();
        let frame = activity.completion("session", &events, 8);
        assert_eq!(frame["params"]["finishReason"], "completed");
        assert_eq!(frame["params"]["finalResponse"], "answer");
    }

    #[test]
    fn cleared_goals_abort_and_disarmed_active_goals_report_stoppage() {
        let mut events = vec![
            run(1, "own", "goal"),
            goal(2, "create", "g", "active"),
            done(3, "own", "success", None),
        ];
        let activity =
            QueryActivity::from_command(&execution("own", "success", None), &events).unwrap();
        let frame = activity.completion("session", &events, 3);
        assert_eq!(frame["params"]["finishReason"], "error");
        assert_eq!(
            frame["params"]["finalResponse"],
            "Goal execution stopped before reaching a terminal state."
        );
        events.push(event(
            4,
            "goal/change",
            json!({"operation":"clear","cleared":{"id":"g"}}),
        ));
        let activity =
            QueryActivity::from_command(&execution("own", "success", None), &events).unwrap();
        assert_eq!(
            activity.completion("session", &events, 4)["params"]["finishReason"],
            "aborted"
        );
    }

    #[test]
    fn stale_or_mismatched_receipts_are_rejected() {
        let events = vec![
            run(1, "own", "plan"),
            done(2, "own", "success", Some("saved")),
        ];
        assert!(QueryActivity::from_command(
            &execution("other", "success", Some("saved")),
            &events
        )
        .is_err());
        assert!(
            QueryActivity::from_command(&execution("own", "error", Some("saved")), &events)
                .is_err()
        );
        assert!(
            QueryActivity::from_command(&execution("own", "success", Some("stale")), &events)
                .is_err()
        );
        assert!(QueryActivity::from_command(
            &execution("own", "success", Some("saved")),
            &[events[1].clone(), events[0].clone()]
        )
        .is_err());
    }
}
