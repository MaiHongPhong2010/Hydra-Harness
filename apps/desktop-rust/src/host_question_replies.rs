//! Validate answers against the continued tool call and enqueue them through the durable inbox.

use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Reply {
    session_id: String,
    call_id: String,
    answer: questions::Answer,
}

impl Chat {
    pub(crate) async fn answer_continued_question(self: &Arc<Self>, payload: Value) -> Value {
        let Ok(reply) = serde_json::from_value::<Reply>(payload) else {
            return bad_request("expected a session, question call and structured answer");
        };
        if !valid_id(&reply.session_id) || reply.call_id.is_empty() {
            return bad_request("expected a valid session and question call");
        }
        if self.surface != Surface::Web || !self.native_plugins.enabled(NativePlugin::Questions) {
            return ok(json!({"accepted":false}));
        }
        let chat = Arc::clone(self);
        self.managed(async move { chat.queue_continued_question_reply(reply).await })
            .await
    }

    async fn queue_continued_question_reply(self: &Arc<Self>, reply: Reply) -> Value {
        let Reply {
            session_id,
            call_id,
            answer,
        } = reply;
        let selection = self.selected(&session_id);
        let _ = self
            .refresh_deepseek_account(
                selection
                    .as_ref()
                    .map(|selected| selected.provider.as_str()),
                None,
            )
            .await;
        let _disk = self.disk.lock().await;
        if let Some(refusal) = self.mutation_refusal(&session_id) {
            return refusal;
        }
        let stopped = self
            .live
            .lock()
            .unwrap()
            .get(&session_id)
            .is_none_or(|session| session.activity.is_none());
        let profile = self.profile.clone();
        let session = session_id.clone();
        let call = call_id.clone();
        let question = tokio::task::spawn_blocking(move || {
            read_continued_question(&profile, &session, &call, stopped)
        })
        .await;
        let (items, queued) = match question {
            Ok(Ok(Some(question))) => question,
            Ok(Ok(None)) => return ok(json!({"accepted":false})),
            _ => return internal("the continued question could not be read"),
        };
        let details = json!({"sessionId":session_id,"callId":call_id});
        if queued {
            return failure(
                "REPLY_QUEUED",
                "a reply is already queued for this question",
                details,
            );
        }
        let Ok(asked) = serde_json::from_value::<Vec<questions::Item>>(json!(items)) else {
            return internal("the continued question has invalid stored questions");
        };
        let mut by_id: HashMap<_, _> = asked
            .into_iter()
            .map(|item| (item.id.clone(), item))
            .collect();
        let in_answer_order: Vec<_> = answer
            .answers
            .iter()
            .filter_map(|item| by_id.remove(&item.id))
            .collect();
        if !by_id.is_empty() || !questions::valid_answer(&in_answer_order, &answer) {
            return failure(
                "BAD_ANSWER",
                "the answer must name every question exactly once and use its offered choices",
                details,
            );
        }
        let text = json!({"kind":"answer_to_pending_question","tool":questions::ASK,
            "callId":call_id,"questions":items,"answers":answer.answers})
        .to_string();
        let message = json!({"id":Uuid::new_v4().to_string(),"role":"user",
            "source":{"kind":"user-question-reply","callId":call_id,"outcome":"answered"},
            "content":[{"type":"text","text":text}]});
        let result = self
            .admit_owned_prompt_locked(
                session_id,
                Target::NextStep,
                message,
                Objects::default(),
                None,
                None,
                false,
            )
            .await;
        if result["ok"] == true {
            ok(json!({"accepted":true}))
        } else {
            result
        }
    }
}

fn read_continued_question(
    profile: &Path,
    session: &str,
    call: &str,
    stopped: bool,
) -> io::Result<Option<(Vec<Value>, bool)>> {
    let store = Store::open(profile)?;
    let Some(artifact) = store.artifacts(Some(session))?.pop() else {
        return Ok(None);
    };
    if artifact.header.origin.is_some() || artifact.header.delegation_depth() != 0 {
        return Ok(None);
    }
    let transcript = store.read_owned(&artifact)?;
    let questions = &transcript.context.user_questions;
    let Some(items) = questions.continued(call).or_else(|| {
        let open = questions.opened(call).filter(|_| stopped)?;
        interrupted_turn(&transcript.events)
            .1
            .iter()
            .any(|(kind, result, _)| {
                *kind == "tool/result"
                    && result["message"]["source"]["callId"] == call
                    && result["error"]["code"] == "TOOL_OUTCOME_UNKNOWN"
            })
            .then_some(open)
    }) else {
        return Ok(None);
    };
    let events = super::super::session_events::selected(&transcript.events)?;
    let inbox = Inbox::replay(events)?;
    let queued = inbox.pending().any(|message| {
        message["source"]["kind"] == "user-question-reply" && message["source"]["callId"] == call
    });
    Ok(Some((items.to_owned(), queued)))
}
