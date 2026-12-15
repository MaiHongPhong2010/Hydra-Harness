//! Serialized, durable prompt revisions and user-selected transcript paths.

use super::super::session_branches::{self as branches, ForkRequest, RevisionRequest};
use super::*;

#[derive(Default)]
pub(super) struct Runtime {
    pending: Mutex<HashMap<String, Arc<Pending>>>,
}

struct Pending {
    key: String,
    fingerprint: String,
    result: watch::Sender<Option<Value>>,
}

struct Completion {
    chat: Arc<Chat>,
    id: String,
    pending: Arc<Pending>,
}

impl Completion {
    fn finish(&self, value: Value) {
        self.pending.result.send_replace(Some(value));
        let mut active = self.chat.versions.pending.lock().unwrap();
        if active
            .get(&self.id)
            .is_some_and(|entry| Arc::ptr_eq(entry, &self.pending))
        {
            active.remove(&self.id);
        }
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        let missing = self.pending.result.borrow().is_none();
        if missing {
            self.finish(internal("revision admission stopped"));
        }
    }
}

impl Runtime {
    pub fn busy(&self, id: &str) -> bool {
        self.pending.lock().unwrap().contains_key(id)
    }
}

struct Source {
    header: Header,
    events: Vec<Value>,
    policy: Policy,
}

impl Chat {
    pub async fn fork_session(self: &Arc<Self>, payload: &Value) -> Value {
        if payload
            .get("worktree")
            .is_some_and(|value| !value.is_boolean())
        {
            return bad_request("worktree must be a boolean");
        }
        if ["atSeq", "beforeSeq"]
            .into_iter()
            .any(|key| payload.get(key).is_some_and(Value::is_null))
        {
            return bad_request("turn boundaries must be safe integers");
        }
        let Ok(request) = serde_json::from_value::<ForkRequest>(payload.clone()) else {
            return bad_request("invalid session.fork request");
        };
        if !valid_id(&request.session_id) {
            return bad_request("expected a session ID");
        }
        let chat = Arc::clone(self);
        self.managed(async move {
            match chat.fork_session_owned(request).await {
                Ok(value) => value,
                Err(_) => internal("could not fork the session"),
            }
        })
        .await
    }

    pub async fn select_version(self: &Arc<Self>, payload: &Value) -> Value {
        if !payload.as_object().is_some_and(|fields| {
            fields
                .keys()
                .all(|key| matches!(key.as_str(), "sessionId" | "versionId" | "mode"))
        }) {
            return bad_request("invalid session.selectVersion request");
        }
        let Some(id) = payload["sessionId"].as_str().filter(|id| valid_id(id)) else {
            return bad_request("expected a session ID");
        };
        let Some(version) = payload["versionId"].as_str().filter(|id| valid_id(id)) else {
            return bad_request("expected a version ID");
        };
        let Some(mode) = payload["mode"]
            .as_str()
            .filter(|mode| matches!(*mode, "view" | "reference"))
        else {
            return bad_request("expected view or reference mode");
        };
        let (id, version, reference) = (id.to_owned(), version.to_owned(), mode == "reference");
        let chat = Arc::clone(self);
        self.managed(async move {
            match chat.select_version_owned(id, version, reference).await {
                Ok(value) => value,
                Err(_) => internal("could not select the session version"),
            }
        })
        .await
    }

    pub async fn revise_session(self: &Arc<Self>, payload: &Value) -> Value {
        if payload.get("workspaceId").is_none() || payload.get("edit").is_some_and(Value::is_null) {
            return bad_request("invalid session.revise request");
        }
        let Ok(request) = serde_json::from_value::<RevisionRequest>(payload.clone()) else {
            return bad_request("invalid session.revise request");
        };
        if !valid_id(&request.session_id)
            || request.idempotency_key.is_empty()
            || request.idempotency_key.encode_utf16().count() > 200
        {
            return bad_request("expected a session ID and revision idempotency key");
        }
        let fingerprint = request.fingerprint();
        let (pending, owner) = {
            let mut active = self.versions.pending.lock().unwrap();
            match active.get(&request.session_id) {
                Some(pending)
                    if pending.key == request.idempotency_key
                        && pending.fingerprint == fingerprint =>
                {
                    (Arc::clone(pending), false)
                }
                Some(_) => {
                    return failure(
                        "fork-unavailable",
                        "Another prompt version is being admitted for this session.",
                        json!({"sessionId":request.session_id}),
                    )
                }
                None => {
                    let pending = Arc::new(Pending {
                        key: request.idempotency_key.clone(),
                        fingerprint,
                        result: watch::channel(None).0,
                    });
                    active.insert(request.session_id.clone(), Arc::clone(&pending));
                    (pending, true)
                }
            }
        };
        let mut completed = pending.result.subscribe();
        if owner {
            let chat = Arc::clone(self);
            let completion = Completion {
                chat: Arc::clone(self),
                id: request.session_id.clone(),
                pending,
            };
            let operation = async move {
                let value = match chat.revise_session_owned(request).await {
                    Ok(value) => value,
                    Err(_) => internal("could not durably revise the session"),
                };
                completion.finish(value.clone());
                value
            };
            return self.managed(operation).await;
        }
        loop {
            if let Some(value) = completed.borrow().clone() {
                return value;
            }
            if completed.changed().await.is_err() {
                return internal("revision admission stopped");
            }
        }
    }

    async fn version_source_locked(&self, id: &str) -> io::Result<Option<Source>> {
        if self.deleting.lock().unwrap().contains(id) {
            return Ok(None);
        }
        let profile = self.profile.clone();
        let session = id.to_owned();
        let owner = Arc::clone(&self.owner);
        let source = tokio::task::spawn_blocking(move || -> io::Result<Option<Source>> {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let Some(artifact) = store.artifacts(Some(&session))?.pop() else {
                return Ok(None);
            };
            let log = store.read_owned(&artifact)?;
            let policy = Policy::fold(&log.events, Preset::composition_default());
            Ok(Some(Source {
                header: artifact.header,
                events: log.events,
                policy,
            }))
        })
        .await??;
        Ok(source.or_else(|| {
            self.live
                .lock()
                .unwrap()
                .get(id)
                .filter(|live| live.next_seq == 0)
                .map(|live| Source {
                    header: live.seed().header(id.to_owned()),
                    events: Vec::new(),
                    policy: live.policy,
                })
        }))
    }

    fn version_refusal_locked(&self, id: &str, source: &Source) -> Option<Value> {
        if source.header.origin.is_some() || source.header.delegation_depth() != 0 {
            return Some(failure(
                "agent-busy",
                "Subagent messages must be controlled by their owning session.",
                json!({"sessionId":id}),
            ));
        }
        if self
            .live
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|live| live.activity.is_some())
        {
            return Some(failure(
                "agent-busy",
                "Wait for this session to finish before selecting a version.",
                json!({"sessionId":id}),
            ));
        }
        None
    }

    async fn select_version_owned(
        self: &Arc<Self>,
        id: String,
        version: String,
        reference: bool,
    ) -> io::Result<Value> {
        let _disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed) {
            return Ok(internal("chat is shutting down"));
        }
        if self.deleting.lock().unwrap().contains(&id) {
            return Ok(missing(&id));
        }
        if self.versions.busy(&id) {
            return Ok(failure(
                "agent-busy",
                "A prompt version is being admitted.",
                json!({"sessionId":id}),
            ));
        }
        let Some(source) = self.version_source_locked(&id).await? else {
            return Ok(missing(&id));
        };
        if let Some(refusal) = self.version_refusal_locked(&id, &source) {
            return Ok(refusal);
        }
        if let Err(refusal) = self.ensure_version_agent_locked(&id, &source) {
            return Ok(refusal);
        }
        let path = match super::super::session_events::selected_version(&source.events, &version) {
            Ok(path) => path,
            Err(_) => {
                return Ok(unavailable(
                    &id,
                    "The selected session version does not exist.",
                ))
            }
        };
        if reference {
            let text = branches::reference(
                &path,
                &version,
                self.settings
                    .snapshot()
                    .session_versions()
                    .max_reference_bytes,
            )?;
            let state = SessionState::recover(&source.header, &source.events)?;
            if !self.live.lock().unwrap().contains_key(&id) {
                self.attach(&id, state);
            }
            let message = json!({"id":Uuid::new_v4().to_string(),"role":"user","content":[{"type":"text","text":text}],
                "source":{"kind":"plugin","plugin":"@hydraharness/harness-session","form":"recall"}});
            let splice = self
                .live
                .lock()
                .unwrap()
                .get(&id)
                .unwrap()
                .inbox
                .append(Target::NextStep, message);
            self.version_append_locked(&id, &source, vec![inbox_row(&splice)])
                .await?;
        } else if super::super::session_events::current_version(&source.events)? != version {
            self.version_append_locked(
                &id,
                &source,
                vec![row(
                    "session/version-selected",
                    json!({"versionId":version}),
                )],
            )
            .await?;
        }
        Ok(ok(json!({"versionId":version})))
    }

    async fn version_append_locked(
        &self,
        id: &str,
        source: &Source,
        rows: Vec<Row>,
    ) -> io::Result<Arc<Mutex<Writer>>> {
        let changes_version = rows
            .iter()
            .any(|(kind, _, _)| matches!(*kind, "session/version" | "session/version-selected"));
        let profile = self.profile.clone();
        let session = id.to_owned();
        let owner = Arc::clone(&self.owner);
        let prior = source.events.clone();
        let source_header = source.header.clone();
        let source_policy = source.policy;
        let (writer, events, all) = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let Some(artifact) = store.artifacts(Some(&session))?.pop() else {
                if !prior.is_empty() {
                    return Err(io::Error::other("session disappeared"));
                }
                let mut initial = permission_rows(
                    source_policy.preset().ok_or_else(|| {
                        io::Error::other("blank session has no permission preset")
                    })?,
                    "default",
                );
                initial.extend(rows);
                let (writer, events) = store.create_with(&source_header, now(), &initial)?;
                return Ok((Arc::new(Mutex::new(writer)), events.clone(), events));
            };
            let transcript = store.read_owned(&artifact)?;
            if transcript.events != prior {
                return Err(io::Error::other("session changed before version commit"));
            }
            let mut writer = store.resume_writer(&artifact, &transcript)?;
            let events = writer.append_replaying(now(), &rows, &prior)?;
            let mut all = prior;
            all.extend(events.iter().cloned());
            Ok::<_, io::Error>((Arc::new(Mutex::new(writer)), events, all))
        })
        .await??;
        if !self.live.lock().unwrap().contains_key(id) {
            self.attach(id, SessionState::recover(&source.header, &source.events)?);
        }
        for event in &events {
            if matches!(
                event["type"].as_str(),
                Some("session/version" | "session/version-selected")
            ) {
                let through = event["seq"].as_u64().expect("committed event sequence") as usize + 1;
                let inbox = super::super::session_events::restore_inbox(
                    &all[..through],
                    source.header.seed_length(),
                )?;
                self.live
                    .lock()
                    .unwrap()
                    .get_mut(id)
                    .expect("version writer is attached")
                    .inbox = inbox;
            }
            self.publish_committed(id, std::slice::from_ref(event));
        }
        if changes_version {
            self.plan.forget(id);
            let restored = SessionState::recover(&source.header, &all)?;
            let mut live = self.live.lock().unwrap();
            let live = live.get_mut(id).expect("version writer is attached");
            live.next_seq = restored.next_seq;
            live.inbox = restored.inbox.expect("restored version has an inbox");
            live.blank = restored.blank;
            live.policy = restored.seed.policy;
            live.agent_preset = restored.seed.agent_preset;
            live.tool_views.clear();
            live.instruction_touches.clear();
            live.repeat_guard.reset();
            live.goal.disarm();
            let _ = self.mux.send(live.inbox.frame(id));
        }
        let values = {
            let writer = writer.lock().unwrap();
            let mut values = writer.context.projections();
            if self.action_cards_available() {
                values["actionCards"] = writer.context.action_cards.projection();
            }
            values
        };
        let seq = all.len() as i64 - 1;
        for (key, value) in values.as_object().unwrap() {
            let _=self.mux.send(json!({"type":"session/projection","sessionId":id,"key":key,"value":value,"seq":seq}));
        }
        if changes_version {
            let _ = self
                .host
                .send(json!({"type":"host/session-versions","sessionId":id,
                "state":super::super::session_events::version_state(&all)?}));
        }
        Ok(writer)
    }

    async fn revise_session_owned(self: &Arc<Self>, request: RevisionRequest) -> io::Result<Value> {
        let id = &request.session_id;
        let fingerprint = request.fingerprint();
        let version = request.version_id();
        let disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed) {
            return Ok(internal("chat is shutting down"));
        }
        if self.deleting.lock().unwrap().contains(id) {
            return Ok(missing(id));
        }
        let Some(source) = self.version_source_locked(id).await? else {
            return Ok(missing(id));
        };
        if source.header.origin.is_some() || source.header.delegation_depth() != 0 {
            return Ok(unavailable(
                id,
                "Subagent messages must be controlled by their owning session.",
            ));
        }
        let workspace = workspace_for_session(&self.profile, id)?;
        if workspace.as_deref() != request.workspace_id.as_deref() {
            return Ok(unavailable(
                id,
                "The message does not belong to the addressed workspace.",
            ));
        }
        if let Err(refusal) = self.ensure_version_agent_locked(id, &source) {
            return Ok(refusal);
        }
        if let Some(existing) = source.events.iter().find(|event| {
            event["type"] == "session/revision" && event["data"]["versionId"] == version
        }) {
            let revision = existing["data"].clone();
            if revision["admission"]["fingerprint"] != fingerprint {
                return Ok(unavailable(
                    id,
                    "This idempotency key has already been used for a different edit.",
                ));
            }
            if super::super::session_events::current_version(&source.events)? != version {
                return Ok(unavailable(
                    id,
                    "This admitted prompt belongs to another version.",
                ));
            }
            self.start_version_locked(id, &source, &revision).await?;
            return Ok(ok(json!({"sessionId":id,"revision":revision})));
        }
        let running = self
            .live
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|live| live.activity.is_some());
        let plan = match branches::revision_plan(&source.events, &request, running) {
            Ok(plan) => plan,
            Err(error) => return Ok(unavailable(id, &error.to_string())),
        };
        let catalog = match self.catalog().await {
            Ok(catalog) => catalog,
            Err(_) => return Ok(unavailable(id, "The model catalog is unavailable.")),
        };
        let selection = self
            .selected(id)
            .or_else(|| saved_model(&source.events))
            .unwrap_or_else(|| catalog.default.clone());
        if let Some(refusal) = prompt_model_refusal(&catalog, &selection, &plan.message) {
            return Ok(unavailable(
                id,
                refusal["error"]["message"]
                    .as_str()
                    .unwrap_or("Select a model before sending a message."),
            ));
        }
        if let Err(error) = validate_images(&self.profile, &plan.message, self.attachment_config()) {
            return Ok(unavailable(id, &error.to_string()));
        }
        let selected_version = super::super::session_events::current_version(&source.events)?;
        if let Some(live) = self.live.lock().unwrap().get_mut(id) {
            if let Some(activity) = live.activity.as_mut() {
                if activity.maintenance {
                    return Ok(failure(
                        "agent-busy",
                        "Session maintenance is in progress.",
                        json!({"sessionId":id}),
                    ));
                }
                activity.wake_after_cancel = false;
                activity.cancel.send_replace(true);
            } else {
                live.goal.request_cancel();
            }
        }
        drop(disk);
        self.wake_goals();
        self.deliver_goal_round(id).await?;
        loop {
            if self.closing.load(Ordering::Relaxed) {
                return Ok(internal("chat is shutting down"));
            }
            if !self
                .live
                .lock()
                .unwrap()
                .get(id)
                .is_some_and(|live| live.activity.is_some())
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let _disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed) {
            return Ok(internal("chat is shutting down"));
        }
        if self.deleting.lock().unwrap().contains(id) {
            return Ok(missing(id));
        }
        let Some(current) = self.version_source_locked(id).await? else {
            return Ok(missing(id));
        };
        if super::super::session_events::current_version(&current.events)? != selected_version {
            return Ok(unavailable(
                id,
                "The selected version changed before admission.",
            ));
        }
        let time = now();
        let prior = plan.previous.as_ref();
        let revision = json!({"sessionId":id,"conversationId":id,"previousSessionId":id,
            "versionId":version,"previousVersionId":selected_version,"beforeSeq":plan.before_seq,
            "turn":plan.turn,"createdAt":prior.and_then(|prior|prior["createdAt"].as_u64()).unwrap_or(time),
            "revisionId":prior.and_then(|prior|prior["revisionId"].as_str()).unwrap_or(id),
            "attempt":prior.and_then(|prior|prior["attempt"].as_u64()).unwrap_or(0)+1,
            "admission":{"fingerprint":fingerprint,"messageId":plan.message["id"],"message":plan.message}});
        let mut rows = vec![row(
            "session/version",
            json!({"versionId":version,"parentVersionId":selected_version,"beforeSeq":plan.before_seq}),
        )];
        let mut planned = current.events.clone();
        append_preview(&mut planned, time, &rows);
        let selected = super::super::session_events::selected(&planned)?
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        let mut inbox =
            super::super::session_events::restore_inbox(&planned, current.header.seed_length())?;
        loop {
            let next = inbox.pending().next().cloned();
            let Some(message) = next else { break };
            let message_id = message["id"].as_str().unwrap();
            let (target, index, _) = inbox.locate(message_id).unwrap();
            let splice = inbox.replace(target, index, None);
            let data = splice.data();
            inbox.apply_event(&json!({"type":super::super::inbox::EVENT,"data":data}))?;
            rows.push(inbox_row(&splice));
        }
        if plan.steering {
            rows.extend(interrupted_turn(&selected).1);
        }
        if let Some(header) = selected
            .iter()
            .rev()
            .find(|event| event["type"] == "request/header")
        {
            rows.push(row(
                "request/header",
                json!({"header":header["data"]["header"],"reason":"initial"}),
            ));
        }
        rows.push(row("session/revision", revision.clone()));
        rows.push(inbox_row(&inbox.append(
            Target::NextTurn,
            revision["admission"]["message"].clone(),
        )));
        self.version_append_locked(id, &current, rows).await?;
        let source = self
            .version_source_locked(id)
            .await?
            .ok_or_else(|| io::Error::other("admitted version disappeared"))?;
        self.selections
            .lock()
            .unwrap()
            .insert(id.to_owned(), selection);
        self.start_version_locked(id, &source, &revision).await?;
        Ok(ok(json!({"sessionId":id,"revision":revision})))
    }

    async fn start_version_locked(
        self: &Arc<Self>,
        id: &str,
        source: &Source,
        revision: &Value,
    ) -> io::Result<()> {
        let version = revision["versionId"]
            .as_str()
            .ok_or_else(|| io::Error::other("invalid revision version"))?;
        let selected = super::super::session_events::selected_version(&source.events, version)?;
        let message_id = &revision["admission"]["messageId"];
        let revision_seq = selected
            .iter()
            .rev()
            .find(|event| {
                event["type"] == "session/revision" && event["data"]["versionId"] == version
            })
            .and_then(|event| event["seq"].as_u64())
            .ok_or_else(|| io::Error::other("revision receipt is absent"))?;
        if selected.iter().any(|event| {
            event["type"] == "user/message" && event["data"]["id"] == *message_id
                || event["type"] == "turn/start"
                    && event["seq"].as_u64().is_some_and(|seq| seq > revision_seq)
        }) {
            return Ok(());
        }
        if self
            .live
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|live| live.activity.is_some())
        {
            return Ok(());
        }
        let profile = self.profile.clone();
        let session = id.to_owned();
        let owner = Arc::clone(&self.owner);
        let writer = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let artifact = store
                .artifacts(Some(&session))?
                .pop()
                .ok_or_else(|| io::Error::other("session disappeared"))?;
            let transcript = store.read_owned(&artifact)?;
            store.resume_writer(&artifact, &transcript)
        })
        .await??;
        let mut state = SessionState::recover(&source.header, &source.events)?;
        if let Some(live) = self.live.lock().unwrap().get(id) {
            state.seed.preset_composition = live.seed().preset_composition;
        }
        agent_preset_runtime::resolve_composition(
            &self.profile,
            &self.settings,
            &self.composition_environment()?,
            id,
            &mut state.seed,
        )
        .map_err(|_| io::Error::other("The selected agent preset is unavailable."))?;
        let agent_preset = state.seed.preset_composition.clone();
        if !self.live.lock().unwrap().contains_key(id) {
            self.attach(id, state);
        }
        let path = selected.into_iter().cloned().collect::<Vec<_>>();
        let turn = path
            .iter()
            .rev()
            .find(|event| event["type"] == "turn/start")
            .and_then(|event| event["data"]["turn"].as_u64())
            .unwrap_or(0);
        let header = writer.context.header.clone();
        let writer = Arc::new(Mutex::new(writer));
        self.plan.forget(id);
        let driver = Driver {
            writer: Arc::clone(&writer),
            command_hooks: Default::default(),
            agent_preset,
            settings: None,
            turn,
            turn_seq: 0,
            step_seq: 0,
            step_route: None,
            header,
            restored: true,
            skill_inputs: Vec::new(),
            tools: Registry::default(),
            call_ids: prior_call_ids(&source.events),
            preview_inspection: Mutex::new(None),
            wait_reported: Mutex::new(subagent_wait::Reported::default()),
        };
        {
            let mut live = self.live.lock().unwrap();
            let live = live.get_mut(id).expect("revision is attached");
            live.activity = Some(Activity {
                done: watch::channel(()).0,
                writer,
                cancel: watch::channel(false).0,
                wake_after_cancel: false,
                owned_prompt: None,
                maintenance: false,
            });
        }
        self.publish_status(id, true);
        let chat = Arc::clone(self);
        let id = id.to_owned();
        self.spawn(async move { chat.run(id, driver).await }).await;
        Ok(())
    }

    async fn fork_session_owned(self: &Arc<Self>, request: ForkRequest) -> io::Result<Value> {
        let _disk = self.disk.lock().await;
        if self.closing.load(Ordering::Relaxed) {
            return Ok(internal("chat is shutting down"));
        }
        if self.deleting.lock().unwrap().contains(&request.session_id) {
            return Ok(missing(&request.session_id));
        }
        let Some(source) = self.version_source_locked(&request.session_id).await? else {
            return Ok(missing(&request.session_id));
        };
        let plan = match branches::fork_plan(&source.events, &request) {
            Ok(plan) => plan,
            Err(error) => return Ok(unavailable(&request.session_id, &error.to_string())),
        };
        let child = format!("session-{}", Uuid::new_v4());
        let mut composition = SessionSeed::recover(&source.header, &source.events)?;
        if let Some(live) = self.live.lock().unwrap().get(&request.session_id) {
            composition.preset_composition = live.seed().preset_composition;
        }
        if let Err(refusal) = agent_preset_runtime::resolve_composition(
            &self.profile,
            &self.settings,
            &self.composition_environment()?,
            &request.session_id,
            &mut composition,
        ) {
            return Ok(refusal);
        }
        let mut seed = source.events[..plan.cut].to_vec();
        let source_version = super::super::session_events::current_version(&source.events)?;
        if super::super::session_events::current_version(&seed)? != source_version
            && super::super::session_events::selected_version(&seed, &source_version).is_ok()
        {
            let seq = seed.len();
            seed.push(json!({"seq":seq,"time":now(),"type":"session/version-selected","data":{"versionId":source_version}}));
        }
        let conversation = super::super::session_events::selected(&source.events)?
            .into_iter()
            .rev()
            .find(|event| {
                event["type"] == "session/revision"
                    && event["data"]["sessionId"] == request.session_id
            })
            .and_then(|event| event["data"]["conversationId"].as_str())
            .unwrap_or(&request.session_id);
        let revision = plan.turn.map(|turn| {
            json!({"sessionId":child,"conversationId":conversation,
            "previousSessionId":request.session_id,"turn":turn,"createdAt":now()})
        });
        if let Some(revision) = &revision {
            let seq = seed.len();
            seed.push(json!({"seq":seq,"time":revision["createdAt"],"type":"session/revision","data":revision,"ignorable":true}));
            if let Some(title) = source.events.iter().rev().find(|event| {
                matches!(
                    event["type"].as_str(),
                    Some("session/title" | "session/title-inherited")
                )
            }) {
                if title["seq"]
                    .as_u64()
                    .is_some_and(|seq| seq >= plan.cut as u64)
                {
                    let data = super::super::titles::inherited(&request.session_id, title)?;
                    seed.push(json!({"type":"session/title-inherited","data":data,
                        "seq":seed.len(),"time":now(),"ignorable":true}));
                }
            }
        }
        let source_cwd = source
            .header
            .cwd
            .as_ref()
            .ok_or_else(|| io::Error::other("fork source has no cwd"))?
            .clone();
        let checkout = if request.worktree == Some(false) {
            None
        } else {
            match branches::checkout(&self.profile, &source_cwd, &child, &self.closing).await {
                Ok(None) if request.worktree == Some(true) => {
                    return Ok(unavailable(
                        &request.session_id,
                        "A Git repository is required to fork into a worktree.",
                    ));
                }
                Ok(checkout) => checkout,
                Err(error) => return Ok(unavailable(&request.session_id, &error.to_string())),
            }
        };
        let distinct = checkout.is_some();
        let cwd = checkout.unwrap_or(source_cwd);
        if self.closing.load(Ordering::Relaxed) {
            return Ok(internal("chat is shutting down"));
        }
        if self.deleting.lock().unwrap().contains(&request.session_id) {
            return Ok(missing(&request.session_id));
        }
        let preset = agent_presets::effective(&source.header, &source.events)?.map(str::to_owned);
        let header = Header::child(
            child.clone(),
            cwd.clone(),
            now(),
            request.session_id.clone(),
            preset,
            0,
            seed.len() as u64,
            None,
        );
        let profile = self.profile.clone();
        let owner = Arc::clone(&self.owner);
        let environment = self.composition_environment()?;
        let mut rows = vec![row("session/end-seed", json!({}))];
        rows.extend(agent_team_runtime::new_root_team_mode(&environment));
        let (header, seed) = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            let store = Store::open(&profile)?;
            let (_writer, owned) = store.create_seeded(&header, now(), &seed, &rows)?;
            let mut all = seed;
            all.extend(owned);
            Ok::<_, io::Error>((header, all))
        })
        .await??;
        let mut state = SessionState::recover(&header, &seed)?;
        state.seed.preset_composition = composition.preset_composition;
        self.attach(&child, state);
        if let Some(selection) = self
            .selected(&request.session_id)
            .or_else(|| saved_model(&source.events))
        {
            self.selections
                .lock()
                .unwrap()
                .insert(child.clone(), selection);
        }
        let mut registry = workspace::Owned::open(&self.profile)?;
        if distinct {
            let (workspace, _) = registry.create(cwd.clone())?;
            match registry.attach(&workspace.workspace_id, &child, &cwd) {
                Ok(updated) => self.workspace_changed(
                    updated.as_ref().unwrap_or(&workspace),
                    Some(registry.orders()),
                ),
                Err(_) => {
                    return Ok(failure(
                        "workspace-attach-failed",
                        "The fork checkout exists but its workspace membership could not be saved.",
                        json!({"sessionId":child,"workspaceId":workspace.workspace_id}),
                    ))
                }
            }
            let mut value = json!({"sessionId":child});
            if let Some(revision) = revision {
                value["revision"] = revision;
            }
            return Ok(ok(value));
        }
        let mut ancestor = Some(request.session_id.clone());
        let mut seen = HashSet::new();
        while let Some(id) = ancestor.take() {
            if !seen.insert(id.clone()) {
                return Ok(internal("fork source lineage is cyclic"));
            }
            let owner = registry
                .orders()
                .iter()
                .filter_map(|id| registry.select(id))
                .find(|item| {
                    serde_json::to_value(item).ok().is_some_and(|item| {
                        item["sessionIds"].as_array().is_some_and(|members| {
                            members
                                .iter()
                                .any(|member| member.as_str() == Some(id.as_str()))
                        })
                    })
                });
            if let Some(workspace) = owner {
                match registry.attach(&workspace.workspace_id, &child, &cwd) {
                    Ok(Some(updated)) => self.workspace_changed(&updated, None),
                    Ok(None) => {}
                    Err(_) => return Ok(failure(
                        "workspace-attach-failed",
                        "The session was forked but its workspace membership could not be saved.",
                        json!({"sessionId":child,"workspaceId":workspace.workspace_id}),
                    )),
                }
                break;
            }
            ancestor = if id == source.header.id {
                source.header.parent_session.clone()
            } else {
                self.version_source_locked(&id)
                    .await?
                    .and_then(|source| source.header.parent_session)
            };
        }
        Ok(ok(json!({"sessionId":child})
            .as_object()
            .map(|base| {
                let mut value = base.clone();
                if let Some(revision) = revision {
                    value.insert("revision".into(), revision);
                }
                Value::Object(value)
            })
            .unwrap()))
    }

    fn ensure_version_agent_locked(&self, id: &str, source: &Source) -> Result<(), Value> {
        let mut state = SessionState::recover(&source.header, &source.events)
            .map_err(|_| internal("could not restore the session"))?;
        if let Some(live) = self.live.lock().unwrap().get(id) {
            state.seed.preset_composition = live.seed().preset_composition;
        }
        let environment = self
            .composition_environment()
            .map_err(|_| internal("Agent preset composition environment is unavailable"))?;
        agent_preset_runtime::resolve_composition(
            &self.profile,
            &self.settings,
            &environment,
            id,
            &mut state.seed,
        )?;
        if !self.live.lock().unwrap().contains_key(id) {
            self.attach(id, state);
        }
        Ok(())
    }
}

fn append_preview(events: &mut Vec<Value>, time: u64, rows: &[Row]) {
    for (kind, data, extra) in rows {
        let mut event = json!({"seq":events.len(),"time":time,"type":kind,"data":data});
        if let Some(extra) = extra.as_object() {
            event.as_object_mut().unwrap().extend(extra.clone());
        }
        events.push(event);
    }
}

fn validate_images(profile: &Path, message: &Value, preparation: super::super::request_image::Config) -> io::Result<()> {
    let mut count = 0;
    let mut bytes = 0_u64;
    for part in message["content"]
        .as_array()
        .ok_or_else(|| io::Error::other("revision content is absent"))?
    {
        if part["type"] == "image" {
            count += 1;
            let image_bytes = part["attachment"]["bytes"]
                .as_u64()
                .ok_or_else(|| io::Error::other("invalid retained image size"))?;
            bytes = bytes.checked_add(image_bytes)
                .filter(|total| *total <= preparation.max_message_image_bytes as u64)
                .filter(|_| count <= preparation.max_images_per_message)
                .ok_or_else(|| io::Error::other("retained images exceed the message limits"))?;
            let reference = attachments::Reference::from_value(&part["attachment"])
                .map_err(io::Error::other)?;
            reference.read_verified(profile).map_err(io::Error::other)?;
        }
    }
    Ok(())
}

fn missing(id: &str) -> Value {
    failure(
        "session-not-found",
        "session not found",
        json!({"sessionId":id}),
    )
}
fn unavailable(id: &str, message: &str) -> Value {
    failure("fork-unavailable", message, json!({"sessionId":id}))
}

fn workspace_for_session(profile: &Path, session: &str) -> io::Result<Option<String>> {
    let registry = workspace::Owned::open(profile)?;
    for id in registry.orders() {
        if let Some(item) = registry.select(id) {
            let item = serde_json::to_value(item)?;
            if item["sessionIds"].as_array().is_some_and(|members| {
                members
                    .iter()
                    .any(|member| member.as_str() == Some(session))
            }) {
                return Ok(Some(id.clone()));
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn version_reference_preserves_the_live_agent_and_unadmitted_instruction_scope() {
        let profile = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        fs::create_dir(work.path().join("nested")).unwrap();
        fs::write(
            work.path().join("nested/AGENTS.md"),
            "NESTED_REFERENCE_TOUCH must enter the next request.",
        )
        .unwrap();
        fs::write(work.path().join("nested/file.txt"), "read evidence").unwrap();
        let chat = Chat::open(profile.path().to_owned(), None, true, None, Surface::Web).unwrap();
        let registered = chat.create_workspace(&json!({"path":work.path()})).await;
        assert_eq!(registered["ok"], true, "{registered}");
        let created = chat
            .create(&json!({"workspaceId":registered["value"]["workspace"]["workspaceId"]}))
            .await;
        assert_eq!(created["ok"], true, "{created}");
        let id = created["value"]["sessionId"].as_str().unwrap();
        let touch = work.path().join("nested/file.txt");
        chat.record_instruction_touches(id, vec![touch.clone()]);
        let observations = Arc::clone(&chat.live.lock().unwrap()[id].observations);
        let selected = chat
            .select_version(&json!({"sessionId":id,"versionId":"original","mode":"reference"}))
            .await;
        assert_eq!(selected["ok"], true, "{selected}");
        {
            let live = chat.live.lock().unwrap();
            assert_eq!(live[id].instruction_touches, [touch]);
            assert!(Arc::ptr_eq(&live[id].observations, &observations));
            assert!(live[id]
                .inbox
                .pending()
                .any(|message| message["source"]["form"] == "recall"));
        }
        {
            let _disk = chat.disk.lock().await;
            let store = Store::open(profile.path()).unwrap();
            let artifact = store.artifacts(Some(id)).unwrap().pop().unwrap();
            let log = store.read_owned(&artifact).unwrap();
            let writer = Arc::new(Mutex::new(store.resume_writer(&artifact, &log).unwrap()));
            let prepared = chat
                .prepare_personalization_locked(id, &writer, 1, false)
                .await
                .unwrap();
            assert!(
                json!(prepared.contexts)
                    .to_string()
                    .contains("NESTED_REFERENCE_TOUCH"),
                "the next real pre-step preparation must retain the discovered scope"
            );
        }
        chat.shutdown().await;
    }
}
