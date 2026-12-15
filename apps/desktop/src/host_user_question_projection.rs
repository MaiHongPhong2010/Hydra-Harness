//! Durable timed-question state folded from the selected session transcript.

use serde::Serialize;
use serde_json::{json, Map, Value};
use std::{io, sync::Arc};

const ASK: &str = "ask_user_question";
const OUTCOME_UNKNOWN: &str = "TOOL_OUTCOME_UNKNOWN";

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Open,
    Continued,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Pending {
    call_id: String,
    questions: Vec<Value>,
    state: Phase,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Settled {
    call_id: String,
    answers: Vec<Value>,
}

#[derive(Clone, Default, Serialize)]
struct View {
    active: Vec<Pending>,
    settled: Vec<Settled>,
}

#[derive(Clone, Default)]
pub(super) struct State {
    inherited_event_count: u64,
    timed: bool,
    relevant: bool,
    questions: Arc<View>,
}

/// Only the logged timed tool schema admits direct calls into this projection.
pub(super) fn is_timed_header(header: &Value) -> bool {
    header["tools"].as_array().is_some_and(|tools| {
        tools.iter().any(|tool| {
            tool["name"] == ASK
                && tool["parameters"]["properties"]
                    .as_object()
                    .is_some_and(|properties| properties.contains_key("timeout"))
        })
    })
}

impl State {
    pub fn replay(events: &[Value], inherited_event_count: u64) -> io::Result<Self> {
        let mut state = Self {
            inherited_event_count,
            ..Self::default()
        };
        state.relevant = events.iter().any(|event| {
            event["seq"]
                .as_u64()
                .is_some_and(|seq| seq >= inherited_event_count)
                && (event["type"] == "request/header" && is_timed_header(&event["data"]["header"])
                    || pending_dispatch(event))
        });
        for event in super::session_events::selected(events)? {
            state.fold(event);
        }
        Ok(state)
    }

    pub fn inherited_event_count(&self) -> u64 {
        self.inherited_event_count
    }

    pub fn view(&self) -> Value {
        serde_json::to_value(self.questions.as_ref()).expect("question view contains JSON fields")
    }

    pub fn relevant(&self) -> bool {
        self.relevant
    }

    /// Return validated question dictionaries only while a timed call accepts a late reply.
    pub fn continued(&self, call_id: &str) -> Option<&[Value]> {
        self.questions
            .active
            .iter()
            .find(|question| question.call_id == call_id && question.state == Phase::Continued)
            .map(|question| question.questions.as_slice())
    }

    pub fn opened(&self, call_id: &str) -> Option<&[Value]> {
        self.questions
            .active
            .iter()
            .find(|question| question.call_id == call_id && question.state == Phase::Open)
            .map(|question| question.questions.as_slice())
    }

    pub fn fold(&mut self, event: &Value) {
        if event["seq"]
            .as_u64()
            .is_some_and(|seq| seq < self.inherited_event_count)
        {
            return;
        }
        let data = &event["data"];
        match event["type"].as_str() {
            Some("request/header") => {
                self.timed = is_timed_header(&data["header"]);
                self.relevant |= self.timed;
            }
            Some("tool/call") if self.timed && data["name"] == ASK => {
                let Some(call) = data["callId"].as_str().filter(|call| !call.is_empty()) else {
                    return;
                };
                let Some(arguments) = data["arguments"]
                    .as_str()
                    .and_then(|arguments| serde_json::from_str::<Value>(arguments).ok())
                else {
                    return;
                };
                if let Some(questions) = questions_of(&arguments) {
                    self.activate(call, questions, Phase::Open);
                }
            }
            Some("tool/result") => {
                let Some((call, content, is_error)) = tool_result(data) else {
                    return;
                };
                if !self
                    .questions
                    .active
                    .iter()
                    .any(|question| question.call_id == call)
                {
                    return;
                }
                if pending(content) || data["error"]["code"] == OUTCOME_UNKNOWN {
                    for question in &mut Arc::make_mut(&mut self.questions).active {
                        if question.call_id == call {
                            question.state = Phase::Continued;
                        }
                    }
                } else if data.get("error").is_none() && !is_error {
                    if let Some(answers) = answers_of(content) {
                        self.settle(call, answers);
                    } else {
                        Arc::make_mut(&mut self.questions)
                            .active
                            .retain(|question| question.call_id != call);
                    }
                } else {
                    Arc::make_mut(&mut self.questions)
                        .active
                        .retain(|question| question.call_id != call);
                }
            }
            Some("tool/ptc-dispatch" | "tool/code-dispatch")
                if data["name"] == ASK && data["isError"] != true && pending(&data["content"]) =>
            {
                let Some(call) = data["subCallId"].as_str().filter(|call| !call.is_empty()) else {
                    return;
                };
                if let Some(questions) = questions_of(&data["arguments"]) {
                    self.activate(call, questions, Phase::Continued);
                }
            }
            Some("user/message") if data["source"]["kind"] == "user-question-reply" => {
                if let Some(call) = data["source"]["callId"].as_str() {
                    self.settle(call, answers_of(&data["content"]).unwrap_or_default());
                }
            }
            _ => {}
        }
    }

    fn activate(&mut self, call: &str, questions: Vec<Value>, state: Phase) {
        self.relevant = true;
        let view = Arc::make_mut(&mut self.questions);
        view.active.retain(|question| question.call_id != call);
        view.active.push(Pending {
            call_id: call.into(),
            questions,
            state,
        });
    }

    fn settle(&mut self, call: &str, answers: Vec<Value>) {
        if !self
            .questions
            .active
            .iter()
            .any(|question| question.call_id == call)
        {
            return;
        }
        let view = Arc::make_mut(&mut self.questions);
        view.active.retain(|question| question.call_id != call);
        view.settled.push(Settled {
            call_id: call.into(),
            answers,
        });
    }
}

fn pending_dispatch(event: &Value) -> bool {
    matches!(
        event["type"].as_str(),
        Some("tool/ptc-dispatch" | "tool/code-dispatch")
    ) && event["data"]["name"] == ASK
        && event["data"]["isError"] != true
        && pending(&event["data"]["content"])
}

fn optional_string(
    source: &Map<String, Value>,
    key: &str,
    target: &mut Map<String, Value>,
) -> Option<()> {
    if let Some(value) = source.get(key) {
        value.as_str()?;
        target.insert(key.into(), value.clone());
    }
    Some(())
}

fn questions_of(arguments: &Value) -> Option<Vec<Value>> {
    let questions = arguments["questions"]
        .as_array()
        .filter(|questions| !questions.is_empty())?;
    questions
        .iter()
        .map(|question| {
            let source = question.as_object()?;
            let mut target = Map::new();
            target.insert("id".into(), json!(source.get("id")?.as_str()?));
            target.insert("question".into(), json!(source.get("question")?.as_str()?));
            optional_string(source, "header", &mut target)?;
            if let Some(options) = source.get("options") {
                let options = options
                    .as_array()?
                    .iter()
                    .map(|option| {
                        let source = option.as_object()?;
                        let mut target = Map::new();
                        target.insert("label".into(), json!(source.get("label")?.as_str()?));
                        optional_string(source, "description", &mut target)?;
                        Some(Value::Object(target))
                    })
                    .collect::<Option<Vec<_>>>()?;
                target.insert("options".into(), json!(options));
            }
            if let Some(multi) = source.get("multi_select") {
                target.insert("multiSelect".into(), json!(multi.as_bool()?));
            }
            Some(Value::Object(target))
        })
        .collect()
}

fn first_text(content: &Value) -> Option<Value> {
    let text = content
        .as_array()?
        .iter()
        .find(|block| block["type"] == "text")?["text"]
        .as_str()?;
    serde_json::from_str(text).ok()
}

fn pending(content: &Value) -> bool {
    first_text(content).is_some_and(|value| value["pending"] == true)
}

fn answers_of(content: &Value) -> Option<Vec<Value>> {
    let value = first_text(content)?;
    let answers = value["answers"].as_array()?;
    for answer in answers {
        let fields = answer.as_object()?;
        if fields
            .keys()
            .any(|key| !matches!(key.as_str(), "id" | "selected" | "custom"))
        {
            return None;
        }
        fields.get("id")?.as_str()?;
        if !fields
            .get("selected")?
            .as_array()?
            .iter()
            .all(Value::is_string)
        {
            return None;
        }
        if let Some(custom) = fields.get("custom") {
            custom.as_str()?;
        }
    }
    Some(answers.clone())
}

fn tool_result(data: &Value) -> Option<(&str, &Value, bool)> {
    let message = &data["message"];
    if let Some(call) = message["toolCallId"].as_str() {
        return Some((call, &message["content"], message["isError"] == true));
    }
    let block = message["content"]
        .as_array()?
        .iter()
        .find(|block| block["type"] == "tool-result")?;
    let call = block["toolCallId"].as_str()?;
    if message["source"]["callId"]
        .as_str()
        .is_some_and(|source| source != call)
    {
        return None;
    }
    Some((call, &block["content"], block["isError"] == true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(timed: bool) -> Value {
        let properties = if timed {
            json!({"questions":{},"timeout":{"type":"number"}})
        } else {
            json!({"questions":{}})
        };
        json!({"system":"system","tools":[{"name":ASK,"parameters":{"properties":properties}}],
            "config":{"provider":"fixture","model":"fixture"}})
    }

    fn args() -> Value {
        json!({"timeout":0,"questions":[{"id":"choice","question":"Choose a path?","header":"Path",
            "options":[{"label":"A","description":"First path","ignored":true}],
            "multi_select":true,"detail":"Ignored model-only field","extra":true}]})
    }

    fn event(seq: u64, kind: &str, data: Value) -> Value {
        json!({"seq":seq,"time":0,"type":kind,"data":data})
    }

    fn call(seq: u64, id: &str) -> Value {
        event(
            seq,
            "tool/call",
            json!({"callId":id,"name":ASK,"arguments":args().to_string()}),
        )
    }

    fn content(value: Value) -> Value {
        json!([{"type":"text","text":value.to_string()}])
    }

    fn result(seq: u64, id: &str, value: Value) -> Value {
        event(
            seq,
            "tool/result",
            json!({"message":{"toolCallId":id,"content":content(value)}}),
        )
    }

    fn answers() -> Value {
        json!({"answers":[{"id":"choice","selected":["A"],"custom":"Keep the original"}]})
    }

    #[test]
    fn blocking_schema_and_unreadable_arguments_never_open_timed_questions() {
        let mut state = State::default();
        state.fold(&event(0, "request/header", json!({"header":header(false)})));
        state.fold(&call(1, "blocking"));
        state.fold(&result(2, "blocking", json!({"pending":true})));
        assert!(!state.relevant());
        assert_eq!(state.view(), json!({"active":[],"settled":[]}));
        state.fold(&event(3, "request/header", json!({"header":header(true)})));
        for arguments in [
            "not JSON".to_owned(),
            json!({"questions":[]}).to_string(),
            json!({"questions":[{"id":"q","question":"?","options":null}]}).to_string(),
        ] {
            state.fold(&event(
                4,
                "tool/call",
                json!({"callId":"invalid","name":ASK,"arguments":arguments}),
            ));
        }
        assert!(state.relevant());
        assert_eq!(state.view(), json!({"active":[],"settled":[]}));
        assert!(!is_timed_header(
            &json!({"tools":[{"name":"run_code","parameters":{"properties":{"timeout":{}}}}]})
        ));
    }

    #[test]
    fn direct_call_continues_on_pending_then_settles_with_the_recorded_batch() {
        let mut state = State::default();
        state.fold(&event(0, "request/header", json!({"header":header(true)})));
        state.fold(&call(1, "timed"));
        assert!(state.opened("timed").is_some());
        assert!(state.continued("timed").is_none());
        state.fold(&result(2, "timed", json!({"pending":true})));
        assert!(state.opened("timed").is_none());
        assert_eq!(
            state.continued("timed").unwrap(),
            &[
                json!({"id":"choice","question":"Choose a path?","header":"Path",
            "options":[{"label":"A","description":"First path"}],"multiSelect":true})
            ]
        );
        state.fold(&result(3, "timed", answers()));
        assert_eq!(
            state.view(),
            json!({"active":[],"settled":[{"callId":"timed","answers":answers()["answers"]}]})
        );
        state.fold(&result(4, "timed", answers()));
        assert_eq!(state.view()["settled"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn interrupted_native_result_continues_only_with_authoritative_unknown_outcome() {
        let mut state = State::default();
        state.fold(&event(0, "request/header", json!({"header":header(true)})));
        for (index, call_id) in ["ordinary-failure", "interrupted"].into_iter().enumerate() {
            state.fold(&call(1 + index as u64, call_id));
        }
        for (index, id) in ["ordinary-failure", "interrupted"].into_iter().enumerate() {
            let mut data = json!({"message":{"source":{"kind":"tool","callId":id},"content":[{
                "type":"tool-result","toolCallId":id,"isError":true,
                "content":[{"type":"text","text":"Host stopped before the tool reported an outcome"}]
            }]}});
            if id == "interrupted" {
                data["error"] = json!({"code":OUTCOME_UNKNOWN});
            }
            state.fold(&event(3 + index as u64, "tool/result", data));
        }
        assert!(state.continued("ordinary-failure").is_none());
        assert!(state.continued("interrupted").is_some());
        assert_eq!(state.view()["settled"], json!([]));
    }

    #[test]
    fn pending_ptc_dispatch_is_authoritative_under_both_logged_names() {
        for name in ["tool/ptc-dispatch", "tool/code-dispatch"] {
            let mut state = State::default();
            state.fold(&event(
                0,
                name,
                json!({"subCallId":"inner","name":ASK,"arguments":args(),
                "content":content(json!({"pending":true})),"isError":false}),
            ));
            assert!(state.continued("inner").is_some());
            state.fold(&event(
                1,
                name,
                json!({"subCallId":"refused","name":ASK,"arguments":args(),
                "content":content(json!({"pending":true})),"isError":true}),
            ));
            assert!(state.continued("refused").is_none());
        }
    }

    #[test]
    fn queued_late_reply_does_not_settle_until_its_user_message_is_admitted() {
        let mut state = State::default();
        for row in [
            event(0, "request/header", json!({"header":header(true)})),
            call(1, "late"),
            result(2, "late", json!({"pending":true})),
        ] {
            state.fold(&row);
        }
        let message = json!({"source":{"kind":"user-question-reply","callId":"late"},"content":content(answers())});
        state.fold(&event(
            3,
            "agent/inbox/spliced",
            json!({"inserted":[message.clone()]}),
        ));
        assert!(state.continued("late").is_some());
        state.fold(&event(4, "user/message", message.clone()));
        assert!(state.continued("late").is_none());
        assert_eq!(
            state.view()["settled"],
            json!([{"callId":"late","answers":answers()["answers"]}])
        );
        state.fold(&event(5, "user/message", message));
        assert_eq!(state.view()["settled"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn malformed_answer_batches_drop_failures_but_admitted_late_text_settles_empty() {
        let mut state = State::default();
        state.fold(&event(0, "request/header", json!({"header":header(true)})));
        state.fold(&call(1, "failure"));
        state.fold(&result(
            2,
            "failure",
            json!({"answers":[{"id":"choice","selected":[],"unknown":true}]}),
        ));
        assert_eq!(state.view(), json!({"active":[],"settled":[]}));
        state.fold(&call(3, "empty-late"));
        state.fold(&result(4, "empty-late", json!({"pending":true})));
        state.fold(&event(
            5,
            "user/message",
            json!({"source":{"kind":"user-question-reply","callId":"empty-late"},
            "content":[{"type":"text","text":"No answer batch"}]}),
        ));
        assert_eq!(
            state.view()["settled"],
            json!([{"callId":"empty-late","answers":[]}])
        );
    }

    #[test]
    fn replay_selects_versions_excludes_fork_seeds_and_retains_empty_view_relevance() {
        let mut rows = vec![
            event(0, "request/header", json!({"header":header(true)})),
            call(1, "old"),
            result(2, "old", json!({"pending":true})),
            event(
                3,
                "session/version",
                json!({"versionId":"replacement","parentVersionId":"original","beforeSeq":1}),
            ),
            call(4, "new"),
            result(5, "new", json!({"pending":true})),
        ];
        let state = State::replay(&rows, 0).unwrap();
        assert!(state.continued("new").is_some());
        assert!(state.continued("old").is_none());
        rows.push(event(
            6,
            "session/version-selected",
            json!({"versionId":"original"}),
        ));
        let restored = State::replay(&rows, 0).unwrap();
        assert!(restored.continued("old").is_some());
        assert!(restored.continued("new").is_none());
        let seed = State::replay(&rows[..3], 3).unwrap();
        assert!(!seed.relevant());
        assert_eq!(seed.view(), json!({"active":[],"settled":[]}));
        let empty = vec![
            rows[0].clone(),
            event(
                1,
                "session/version",
                json!({"versionId":"empty","parentVersionId":"original","beforeSeq":0}),
            ),
        ];
        let cleared = State::replay(&empty, 0).unwrap();
        assert!(cleared.relevant());
        assert_eq!(cleared.view(), json!({"active":[],"settled":[]}));
    }

    #[test]
    fn native_context_live_projection_matches_replay_without_surface_operations() {
        let rows = vec![
            event(0, "request/header", json!({"header":header(true)})),
            call(1, "context"),
            result(2, "context", json!({"pending":true})),
        ];
        let mut context = super::super::context::Context::default();
        for row in &rows {
            let prepared = context
                .prepare(std::slice::from_ref(row))
                .unwrap()
                .expect("question event changes context");
            context.apply(prepared);
        }
        let replayed = super::super::context::Context::replay(&rows).unwrap();
        assert_eq!(
            context.projections()["userQuestions"],
            replayed.projections()["userQuestions"]
        );
        assert!(context.user_questions.continued("context").is_some());
        assert!(super::super::context::Context::default()
            .projections()
            .get("userQuestions")
            .is_none());
    }
}
