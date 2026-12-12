//! Live root-session questions using Web or a negotiated SDK participant.

use super::*;
use serde::Serialize;
use std::time::Duration;

#[path = "rust_host_timed_question_wait.rs"]
mod timed_wait;
pub(crate) use timed_wait::TimedQuestionClaim;
use timed_wait::TimedWait;

pub(crate) const ASK: &str = "ask_user_question";
const PENDING_NOTICE: &str = "No answer batch arrived before the timeout. This is pending, not a skipped answer. Continue useful independent work. The user can still answer; their reply will be a user message identified as answer_to_pending_question with this callId and the original questions. Do not treat this as permission.";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Item {
    pub id: String,
    pub question: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<Choice>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multi_select: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<Intent>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Choice {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(super) enum Intent {
    PlanReview { approve: String },
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Answer {
    pub answers: Vec<AnswerItem>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct AnswerItem {
    pub id: String,
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Error {
    pub code: &'static str,
    pub message: &'static str,
}

impl Error {
    fn new(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }

    fn aborted() -> Self {
        Self::new(
            "ASK_ABORTED",
            "The question was aborted before the user answered.",
        )
    }

    fn cancelled() -> Self {
        Self::new("ASK_CANCELLED", "The user dismissed the question.")
    }

    pub(super) fn info(self) -> Value {
        json!({"name":"UserQuestionError","code":self.code})
    }
}

#[derive(Deserialize)]
struct ToolArgs {
    questions: Vec<ToolItem>,
}

#[derive(Deserialize)]
struct ToolItem {
    id: String,
    question: String,
    header: Option<String>,
    options: Option<Vec<Choice>>,
    multi_select: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    session_id: String,
    answer: Answer,
}

pub(crate) fn schema() -> Value {
    json!({
        "name":ASK,
        "description":"Ask a concise question when you need a user-owned choice, confirmation, or missing information before proceeding. The reply can contain selections, custom text, or a skipped question. Use the acting tool's approval flow for permission to perform an action.",
        "parameters":{
            "type":"object","required":["questions"],
            "properties":{"questions":{"type":"array","description":"Questions to ask the user before continuing.",
                "items":{"type":"object","required":["id","question"],"additionalProperties":true,"properties":{
                    "id":{"type":"string","description":"Stable question ID echoed in the answer."},
                    "question":{"type":"string","description":"The specific question to ask the user."},
                    "header":{"type":"string","description":"Optional short heading."},
                    "options":{"type":"array","description":"Optional selectable answer labels.",
                        "items":{"type":"object","required":["label"],"additionalProperties":true,"properties":{
                            "label":{"type":"string","description":"Short user-facing label."},
                            "description":{"type":"string","description":"One sentence describing the choice."}
                        }}},
                    "multi_select":{"type":"boolean","description":"Whether more than one choice may be selected. Defaults to false."}
                }}}
            }
        }
    })
}

pub(crate) fn timed_schema(default_seconds: i64) -> Value {
    let mut schema = schema();
    schema["description"] = json!("Ask brief, direct, self-contained questions about missing information, preferences, or decisions. Use distinct stable question IDs. An answer item with empty selected and no custom means the user skipped that question: continue without it, do not ask it again, and do not treat the skip as permission. A pending result means no answer batch arrived before the timeout and the user can still answer.");
    schema["parameters"]["properties"]["timeout"] = json!({"type":"integer","description":format!("Wait seconds for the entire batch (default {default_seconds}); omit unless the user specifies a duration. Use -1 only when an answer is required before proceeding.")});
    schema
}

pub(super) fn parse_timed(
    arguments: &str,
    default_seconds: i64,
) -> Result<(Vec<Item>, i64), Error> {
    let questions = parse(arguments)?;
    let value: Value = serde_json::from_str(arguments).map_err(|_| {
        Error::new(
            "BAD_QUESTIONS",
            "Expected a questions array with question IDs and text.",
        )
    })?;
    let timeout = match value.get("timeout") {
        None => default_seconds,
        Some(value) => value.as_i64().ok_or_else(bad_timeout)?,
    };
    validate_timeout(timeout)?;
    valid_items(&questions)?;
    Ok((questions, timeout))
}

fn bad_timeout() -> Error {
    Error::new(
        "BAD_TIMEOUT",
        "timeout must be -1 or a positive integer up to 2147483 seconds",
    )
}

fn validate_timeout(timeout: i64) -> Result<(), Error> {
    if timeout == -1 || (1..=2_147_483).contains(&timeout) {
        Ok(())
    } else {
        Err(bad_timeout())
    }
}

fn timed_out() -> Error {
    Error::new(
        "ASK_TIMED_OUT",
        "ask_user_question timed out before the user answered",
    )
}

pub(super) fn parse(arguments: &str) -> Result<Vec<Item>, Error> {
    if arguments.len() > attachments::MAX_TEXT_BODY {
        return Err(Error::new(
            "BAD_QUESTIONS",
            "The question request is too large.",
        ));
    }
    let args: ToolArgs = serde_json::from_str(arguments).map_err(|_| {
        Error::new(
            "BAD_QUESTIONS",
            "Expected a questions array with question IDs and text.",
        )
    })?;
    Ok(args
        .questions
        .into_iter()
        .map(|item| Item {
            id: item.id,
            question: item.question,
            header: item.header,
            detail: None,
            options: item.options,
            multi_select: item.multi_select,
            intent: None,
        })
        .collect())
}

fn valid_items(items: &[Item]) -> Result<(), Error> {
    if items.is_empty() {
        return Err(Error::new(
            "EMPTY_QUESTIONS",
            "At least one question is required.",
        ));
    }
    let mut ids = HashSet::new();
    for item in items {
        if item.id.trim().is_empty()
            || !ids.insert(item.id.as_str())
            || item.question.trim().is_empty()
        {
            return Err(Error::new(
                "BAD_QUESTIONS",
                "Questions require unique IDs and nonempty text.",
            ));
        }
        let mut labels = HashSet::new();
        for option in item.options.as_deref().unwrap_or_default() {
            if option.label.trim().is_empty() || !labels.insert(option.label.as_str()) {
                return Err(Error::new(
                    "BAD_QUESTIONS",
                    "Question options require unique nonempty labels.",
                ));
            }
        }
        if let Some(Intent::PlanReview { approve }) = &item.intent {
            if !labels.contains(approve.as_str())
                || item
                    .detail
                    .as_deref()
                    .is_none_or(|detail| detail.trim().is_empty())
            {
                return Err(Error::new(
                    "BAD_INTENT",
                    "A plan review requires plan text and an offered approval choice.",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn valid_answer(items: &[Item], answer: &Answer) -> bool {
    items.len() == answer.answers.len()
        && items.iter().zip(&answer.answers).all(|(item, answer)| {
            let mut selected = HashSet::new();
            item.id == answer.id
                && answer
                    .custom
                    .as_deref()
                    .is_none_or(|text| !text.trim().is_empty())
                && (item.multi_select == Some(true)
                    || answer.selected.len() + usize::from(answer.custom.is_some()) <= 1)
                && answer.selected.iter().all(|label| {
                    selected.insert(label)
                        && item
                            .options
                            .as_deref()
                            .unwrap_or_default()
                            .iter()
                            .any(|option| &option.label == label)
                })
        })
}

pub(super) struct Pending {
    session: String,
    items: Vec<Item>,
    answer: oneshot::Sender<Result<Answer, Error>>,
    call_id: Option<String>,
    timed: Option<Arc<TimedWait>>,
}

impl Pending {
    pub(super) fn frame(&self, rpc: &str) -> Value {
        let mut frame = json!({"type":"question/requested","rpcId":rpc,"sessionId":self.session,"questions":self.items});
        if let Some(call) = &self.call_id {
            frame["wait"] = json!({"callId":call});
            if self.timed.is_some() {
                frame["wait"]["timed"] = json!(true);
            }
        }
        frame
    }
}

struct Wait<'a> {
    chat: &'a Chat,
    rpc: &'a str,
}

impl Drop for Wait<'_> {
    fn drop(&mut self) {
        self.chat.settle_question(self.rpc, Err(Error::aborted()));
    }
}

impl Chat {
    pub(crate) fn attach_timed_question_wait(
        &self,
        session: &str,
        call: &str,
    ) -> Option<TimedQuestionClaim> {
        if self.surface != Surface::Web {
            return None;
        }
        self.questions
            .lock()
            .unwrap()
            .values()
            .find(|pending| pending.session == session && pending.call_id.as_deref() == Some(call))?
            .timed
            .as_ref()?
            .attach()
    }

    pub(crate) fn set_sdk_user_questions(&self, enabled: bool) {
        if self.surface != Surface::Sdk {
            return;
        }
        let _entries = self.questions.lock().unwrap();
        self.sdk_user_questions.store(enabled, Ordering::Relaxed);
    }

    pub(crate) fn cancel_sdk_user_questions(&self) -> bool {
        if self.surface != Surface::Sdk {
            return false;
        }
        let mut entries = self.questions.lock().unwrap();
        self.sdk_user_questions.store(false, Ordering::Relaxed);
        let cancelled = !entries.is_empty();
        for (rpc, pending) in std::mem::take(&mut *entries) {
            self.finish_question(&rpc, pending, Err(Error::aborted()));
        }
        cancelled
    }

    pub(super) fn user_questions_available(&self) -> bool {
        self.surface == Surface::Web
            || (self.surface == Surface::Sdk && self.sdk_user_questions.load(Ordering::Relaxed))
    }

    pub(crate) fn respond_sdk_question(&self, rpc: &str, frame: &Value) {
        if self.surface != Surface::Sdk {
            return;
        }
        let mut entries = self.questions.lock().unwrap();
        let Some(pending) = entries.get(rpc) else {
            return;
        };
        let result = if frame.get("error").is_some() {
            Err(Error::new(
                "PROVIDER_ERROR",
                "The user-question client failed to answer.",
            ))
        } else if let Some(result) = frame
            .get("result")
            .and_then(Value::as_object)
            .filter(|result| result.len() == 1)
        {
            if result.get("cancelled") == Some(&Value::Bool(true)) {
                Err(Error::cancelled())
            } else {
                serde_json::from_value::<Answer>(Value::Object(result.clone()))
                    .ok()
                    .filter(|answer| valid_answer(&pending.items, answer))
                    .ok_or_else(|| {
                        Error::new(
                            "BAD_RESPONSE",
                            "The user-question client returned an invalid answer.",
                        )
                    })
            }
        } else {
            Err(Error::new(
                "BAD_RESPONSE",
                "The user-question client returned an invalid answer.",
            ))
        };
        let pending = entries
            .remove(rpc)
            .expect("pending question is held under the same lock");
        self.finish_question(rpc, pending, result);
    }

    pub(super) async fn ask_question(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        questions: Vec<Item>,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Answer, Error> {
        self.ask_question_inner(step, driver, questions, cancel, None, None)
            .await
    }

    pub(super) async fn ask_timed_question(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        call_id: &str,
        questions: Vec<Item>,
        timeout_seconds: i64,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, Error> {
        validate_timeout(timeout_seconds)?;
        let timed = (timeout_seconds != -1)
            .then(|| TimedWait::new(Duration::from_secs(timeout_seconds as u64)));
        match self
            .ask_question_inner(step, driver, questions, cancel, Some(call_id), timed)
            .await
        {
            Ok(answer) => Ok(json!(answer)),
            Err(error) if error.code == "ASK_TIMED_OUT" => {
                Ok(json!({"pending":true,"callId":call_id,"message":PENDING_NOTICE}))
            }
            Err(error) => Err(error),
        }
    }

    async fn ask_question_inner(
        &self,
        step: &Step<'_>,
        driver: &Driver,
        questions: Vec<Item>,
        cancel: &watch::Receiver<bool>,
        call_id: Option<&str>,
        timed: Option<Arc<TimedWait>>,
    ) -> Result<Answer, Error> {
        valid_items(&questions)?;
        let provider = self.user_questions_available();
        if !provider && timed.is_none() {
            return Err(Error::new(
                "NO_PROVIDER",
                "No user-question client is available on this surface.",
            ));
        }
        let rpc = Uuid::new_v4().to_string();
        let (answer, mut response) = oneshot::channel();
        {
            let live = self.live.lock().unwrap();
            let session = live
                .get(step.session)
                .filter(|session| {
                    session.activity.as_ref().is_some_and(|activity| {
                        !activity.maintenance && Arc::ptr_eq(&activity.writer, &driver.writer)
                    })
                })
                .ok_or_else(|| {
                    Error::new(
                        "CALLER_NOT_LIVE",
                        "The calling session no longer owns the active turn.",
                    )
                })?;
            if session
                .header
                .as_ref()
                .is_some_and(|header| header.origin.as_deref() == Some("subagent"))
            {
                return Err(Error::new(
                    "DELEGATED_CALLER",
                    "A delegated Agent must return its unresolved question to the parent Agent.",
                ));
            }
            if *cancel.borrow() || self.closing.load(Ordering::Relaxed) {
                return Err(Error::aborted());
            }
            let pending = Pending {
                session: step.session.to_owned(),
                items: questions,
                answer,
                call_id: call_id.map(str::to_owned),
                timed: timed.clone(),
            };
            let frame = pending.frame(&rpc);
            let mut entries = self.questions.lock().unwrap();
            if self.surface == Surface::Sdk
                && provider
                && !self.sdk_user_questions.load(Ordering::Relaxed)
            {
                return Err(Error::aborted());
            }
            if call_id.is_some_and(|call| {
                entries.values().any(|pending| {
                    pending.session == step.session && pending.call_id.as_deref() == Some(call)
                })
            }) {
                return Err(Error::new(
                    "DUPLICATE_WAIT",
                    "The question call already has a foreground wait.",
                ));
            }
            entries.insert(rpc.clone(), pending);
            if provider {
                let _ = self.mux.send(frame);
            }
        }
        let _wait = Wait {
            chat: self,
            rpc: &rpc,
        };
        let mut cancel = cancel.clone();
        let settled = tokio::select! {
            answer = &mut response => answer,
            _ = async { drop(cancel.wait_for(|cancelled| *cancelled).await) } => {
                self.settle_question(&rpc, Err(Error::aborted()));
                response.await
            }
            _ = async {
                match timed {Some(wait)=>wait.expired().await,None=>std::future::pending::<()>().await}
            } => {
                self.settle_question(&rpc,Err(timed_out()));
                response.await
            }
        };
        settled.unwrap_or_else(|_| Err(Error::aborted()))
    }

    pub(super) fn respond_question(&self, rpc: &str, envelope: &Value) -> Value {
        let mut entries = self.questions.lock().unwrap();
        let Some(pending) = entries.get(rpc) else {
            return json!({"accepted":false,"reason":"not-pending"});
        };
        if pending.timed.as_ref().is_some_and(|wait| wait.timed_out()) {
            return json!({"accepted":false,"reason":"not-pending"});
        }
        let result = if envelope["ok"] == true {
            let Ok(response) = Response::deserialize(&envelope["value"]) else {
                return json!({"accepted":false,"reason":"bad-response"});
            };
            if response.session_id != pending.session
                || !valid_answer(&pending.items, &response.answer)
            {
                return json!({"accepted":false,"reason":"bad-response"});
            }
            Ok(response.answer)
        } else if envelope["ok"] == false && envelope["error"]["code"] == "cancelled" {
            Err(Error::cancelled())
        } else if envelope["ok"] == false
            && envelope["error"]["code"] == "ASK_TIMED_OUT"
            && pending.timed.is_some()
        {
            Err(timed_out())
        } else {
            return json!({"accepted":false,"reason":"bad-response"});
        };
        let pending = entries
            .remove(rpc)
            .expect("pending question was validated under the same lock");
        if self.finish_question(rpc, pending, result) {
            json!({"accepted":true})
        } else {
            json!({"accepted":false,"reason":"not-pending"})
        }
    }

    fn settle_question(&self, rpc: &str, result: Result<Answer, Error>) {
        let mut entries = self.questions.lock().unwrap();
        if let Some(pending) = entries.remove(rpc) {
            self.finish_question(rpc, pending, result);
        }
    }

    fn finish_question(
        &self,
        rpc: &str,
        pending: Pending,
        mut result: Result<Answer, Error>,
    ) -> bool {
        let mut expired = false;
        if let Some(wait) = &pending.timed {
            if result
                .as_ref()
                .is_err_and(|error| error.code == "ASK_TIMED_OUT")
            {
                wait.continue_now();
            } else if !wait.close() {
                result = Err(timed_out());
                expired = true;
            }
        }
        let outcome = if result
            .as_ref()
            .is_err_and(|error| error.code == "ASK_TIMED_OUT")
        {
            "continued"
        } else if result.is_ok() {
            "answered"
        } else {
            "cancelled"
        };
        let mut frame = json!({"type":"question/resolved","sessionId":pending.session,
            "questionRpcId":rpc,"outcome":outcome});
        if self.surface == Surface::Sdk
            && result
                .as_ref()
                .is_err_and(|error| matches!(error.code, "ASK_ABORTED" | "ASK_TIMED_OUT"))
        {
            frame["sdkCancelled"] = json!(true);
        }
        let _ = self.mux.send(frame);
        let delivered = pending.answer.send(result).is_ok();
        delivered && !expired
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_parameter_is_opt_in_and_validates_the_complete_batch() {
        let argument = r#"{"questions":[{"id":"choice","question":"Which option?"}]}"#;
        assert_eq!(parse_timed(argument, 120).unwrap().1, 120);
        assert!(schema()["parameters"]["properties"]
            .get("timeout")
            .is_none());
        assert_eq!(
            timed_schema(120)["parameters"]["properties"]["timeout"]["type"],
            "integer"
        );
        for timeout in [-1, 1, 2_147_483] {
            let argument =
                json!({"questions":[{"id":"choice","question":"Which option?"}],"timeout":timeout})
                    .to_string();
            assert_eq!(parse_timed(&argument, 120).unwrap().1, timeout);
        }
        for timeout in [
            json!(0),
            json!(-2),
            json!(2_147_484),
            json!(1.5),
            json!("120"),
            Value::Null,
        ] {
            let argument =
                json!({"questions":[{"id":"choice","question":"Which option?"}],"timeout":timeout})
                    .to_string();
            assert_eq!(parse_timed(&argument, 120).unwrap_err().code, "BAD_TIMEOUT");
        }
        assert!(parse_timed(
            r#"{"questions":[{"id":"a","question":"First?"},{"id":"a","question":"Second?"}]}"#,
            120
        )
        .is_err());
    }

    #[test]
    fn only_timed_foreground_requests_have_claim_metadata() {
        let items =
            || parse(r#"{"questions":[{"id":"choice","question":"Which option?"}]}"#).unwrap();
        let (answer, _) = oneshot::channel();
        let mut pending = Pending {
            session: "session".into(),
            items: items(),
            answer,
            call_id: None,
            timed: None,
        };
        assert!(pending.frame("rpc").get("wait").is_none());
        pending.call_id = Some("stable-call".into());
        assert_eq!(
            pending.frame("rpc")["wait"],
            json!({"callId":"stable-call"})
        );
        pending.timed = Some(TimedWait::new(Duration::from_secs(120)));
        assert_eq!(
            pending.frame("new-rpc")["wait"],
            json!({"callId":"stable-call","timed":true})
        );
    }
}
