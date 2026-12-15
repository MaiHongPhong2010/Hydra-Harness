//! Revision-fenced auxiliary title calls and standalone log writes.

use super::super::{
    call_log,
    title_llm::{self, Mode},
    titles,
};
use super::*;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;

#[derive(Default)]
pub(super) struct Runtime {
    states: Mutex<HashMap<String, State>>,
    tasks: AsyncMutex<JoinSet<()>>,
    closed: AtomicBool,
    settled: Notify,
}

#[derive(Default)]
struct State {
    revision: u64,
    pending: Option<Pending>,
    active: Option<watch::Sender<bool>>,
    running: HashSet<u64>,
    first_started: bool,
    pinned: bool,
}

#[derive(Clone)]
struct Pending {
    revision: u64,
    through: u64,
    mode: Mode,
}

struct TitleCompletion {
    chat: Arc<Chat>,
    session: String,
    revision: u64,
}

impl Drop for TitleCompletion {
    fn drop(&mut self) {
        self.chat.title_jobs.finish(&self.session, self.revision);
    }
}

impl Runtime {
    pub(super) fn observe(&self, id: &str, mode: Option<Mode>, events: &[Value]) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        let mut states = self.states.lock().unwrap();
        for event in events {
            if event["type"] == "session/title" && event["data"]["source"]["kind"] == "user" {
                let state = states.entry(id.to_owned()).or_default();
                state.revision += 1;
                state.pending = None;
                state.pinned = true;
                if let Some(active) = state.active.take() {
                    active.send_replace(true);
                }
            } else if let Some(mode) = mode.filter(|_| titles::human(event).is_some()) {
                let state = states.entry(id.to_owned()).or_default();
                if state.pinned
                    || mode == Mode::FirstPrompt && (state.first_started || state.pending.is_some())
                {
                    continue;
                }
                state.revision += 1;
                if let Some(active) = state.active.take() {
                    active.send_replace(true);
                }
                state.pending = Some(Pending {
                    revision: state.revision,
                    through: event["seq"].as_u64().unwrap(),
                    mode,
                });
            }
        }
    }

    fn activate(
        &self,
        id: &str,
        first: Option<u64>,
        pinned: bool,
    ) -> Option<(Pending, watch::Receiver<bool>)> {
        if self.closed.load(Ordering::Acquire) {
            return None;
        }
        let mut states = self.states.lock().unwrap();
        let state = states.get_mut(id)?;
        let pending = state.pending.take()?;
        if pinned || pending.mode == Mode::FirstPrompt && first != Some(pending.through) {
            return None;
        }
        let (cancel, receive) = watch::channel(false);
        state.active = Some(cancel);
        state.running.insert(pending.revision);
        state.first_started |= pending.mode == Mode::FirstPrompt;
        Some((pending, receive))
    }

    fn valid(&self, id: &str, revision: u64) -> bool {
        !self.closed.load(Ordering::Acquire)
            && self.states.lock().unwrap().get(id).is_some_and(|state| {
                state.revision == revision
                    && state
                        .active
                        .as_ref()
                        .is_some_and(|signal| !*signal.borrow())
            })
    }

    fn finish(&self, id: &str, revision: u64) {
        if let Some(state) = self.states.lock().unwrap().get_mut(id) {
            state.running.remove(&revision);
            if state.revision == revision {
                state.active = None;
            }
        }
        self.settled.notify_waiters();
    }

    /// Fence every older generation and await its last diagnostic write before deletion.
    pub(super) async fn retire(&self, id: &str) {
        {
            let mut states = self.states.lock().unwrap();
            if let Some(state) = states.get_mut(id) {
                state.revision = state.revision.saturating_add(1);
                state.pending = None;
                state.first_started = false;
                state.pinned = false;
                if let Some(active) = state.active.take() {
                    active.send_replace(true);
                }
            }
        }
        loop {
            let settled = self.settled.notified();
            tokio::pin!(settled);
            settled.as_mut().enable();
            if !self
                .states
                .lock()
                .unwrap()
                .get(id)
                .is_some_and(|state| !state.running.is_empty())
            {
                return;
            }
            settled.await;
        }
    }

    async fn spawn(&self, operation: impl Future<Output = ()> + Send + 'static) -> bool {
        let mut tasks = self.tasks.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        while tasks.try_join_next().is_some() {}
        tasks.spawn(operation);
        true
    }

    pub(super) async fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        for state in self.states.lock().unwrap().values_mut() {
            state.pending = None;
            if let Some(active) = state.active.take() {
                active.send_replace(true);
            }
        }
        let mut tasks = self.tasks.lock().await;
        while tasks.join_next().await.is_some() {}
    }
}

impl Chat {
    /// A background call selects its writer again for every durable mutation.
    pub(super) async fn title_writer_locked(
        &self,
        id: &str,
    ) -> io::Result<Option<Arc<Mutex<Writer>>>> {
        if self.deleting.lock().unwrap().contains(id) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "session is being deleted",
            ));
        }
        let (active, seed) = {
            let live = self.live.lock().unwrap();
            let session = live.get(id);
            (
                session
                    .and_then(|session| session.activity.as_ref())
                    .map(|activity| Arc::clone(&activity.writer)),
                session.filter(|session| session.blank).map(Live::seed),
            )
        };
        if let Some(writer) = active {
            return Ok(Some(writer));
        }
        let profile = self.profile.clone();
        let session = id.to_owned();
        let owner = Arc::clone(&self.owner);
        let opened = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            open_command_writer(&profile, &session, seed)
        })
        .await??;
        let Some((state, writer, events)) = opened else {
            return Ok(None);
        };
        self.attach(id, state);
        self.publish_committed(id, &events);
        Ok(Some(Arc::new(Mutex::new(writer))))
    }

    pub(super) async fn start_title(
        self: &Arc<Self>,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        route: (&str, &str),
    ) {
        if self.closing.load(Ordering::Relaxed) || self.native_plugins.title_provider().is_none() {
            return;
        }
        let (first, pinned) = {
            let writer = writer.lock().unwrap();
            (
                writer
                    .context
                    .titles
                    .latest
                    .as_ref()
                    .is_none_or(|title| title["source"]["kind"] == "fallback")
                    .then(|| writer.context.titles.first_human_seq())
                    .flatten(),
                writer
                    .context
                    .titles
                    .latest
                    .as_ref()
                    .is_some_and(|title| title["source"]["kind"] == "user"),
            )
        };
        let Some((pending, cancel)) = self.title_jobs.activate(id, first, pinned) else {
            return;
        };
        let config = self.settings.snapshot().title_llm(pending.mode);
        let route = config
            .route
            .clone()
            .unwrap_or_else(|| (route.0.to_owned(), route.1.to_owned()));
        let chat = Arc::clone(self);
        let session = id.to_owned();
        let revision = pending.revision;
        if !self
            .title_jobs
            .spawn(async move {
                let _completion = TitleCompletion {
                    chat: Arc::clone(&chat),
                    session: session.clone(),
                    revision: pending.revision,
                };
                let result = chat
                    .title_job(&session, &pending, config, route, cancel)
                    .await;
                if let Err(error) = result {
                    if error.kind() != io::ErrorKind::Interrupted
                        && !chat.closing.load(Ordering::Relaxed)
                    {
                        eprintln!(
                            "session {session}: automatic title generation failed: {}",
                            super::super::model_failure::facts(&error)["code"]
                        );
                    }
                }
            })
            .await
        {
            self.title_jobs.finish(id, revision);
        }
    }

    async fn title_sources(&self, id: &str, pending: &Pending) -> io::Result<Vec<(u64, String)>> {
        let snapshot = {
            let _disk = self.disk.lock().await;
            self.title_current(id, pending)?;
            let profile = self.profile.clone();
            let session = id.to_owned();
            let owner = Arc::clone(&self.owner);
            let mode = pending.mode;
            tokio::task::spawn_blocking(move || {
                let _owner = owner;
                let store = Store::open(&profile)?;
                let artifact = store
                    .artifacts(Some(&session))?
                    .pop()
                    .ok_or_else(|| io::Error::other("title session is unavailable"))?;
                if pending_first_fork(mode, &artifact.header) {
                    return Err(title_cancelled());
                }
                store.snapshot(artifact)
            })
            .await??
        };
        let owner = Arc::clone(&self.owner);
        let events = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            snapshot.read()
        })
        .await??;
        let mut sources: Vec<_> = events
            .iter()
            .filter(|event| {
                event["seq"]
                    .as_u64()
                    .is_some_and(|seq| seq <= pending.through)
            })
            .filter_map(|event| {
                titles::human(event).map(|text| (event["seq"].as_u64().unwrap(), text))
            })
            .collect();
        if pending.mode == Mode::FirstPrompt {
            if sources.len() != 1 {
                return Err(title_cancelled());
            }
            sources.truncate(1);
        }
        self.title_current(id, pending)?;
        Ok(sources)
    }

    fn title_current(&self, id: &str, pending: &Pending) -> io::Result<()> {
        if self.closing.load(Ordering::Relaxed) || !self.title_jobs.valid(id, pending.revision) {
            Err(title_cancelled())
        } else {
            Ok(())
        }
    }

    async fn title_append(&self, id: &str, rows: Vec<Row>) -> io::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let _disk = self.disk.lock().await;
        let writer = self
            .title_writer_locked(id)
            .await?
            .ok_or_else(|| io::Error::other("title session is unavailable"))?;
        self.commit_locked(id, &writer, rows).await?;
        Ok(())
    }

    async fn title_job(
        &self,
        id: &str,
        pending: &Pending,
        config: title_llm::Config,
        route: (String, String),
        mut cancel: watch::Receiver<bool>,
    ) -> io::Result<()> {
        let sources = self.title_sources(id, pending).await?;
        let input = config.frame(&sources)?;
        let system = config.system();
        let seqs: Vec<_> = sources.iter().map(|(seq, _)| *seq).collect();
        let messages = json!([{"id":Uuid::new_v4().to_string(),"role":"user","content":[{"type":"text","text":input}],"source":{"kind":"plugin","plugin":"hydra-session-title-llm"}}]);
        let deadline = Instant::now() + Duration::from_millis(config.timeout_ms);
        {
            let _disk = self.disk.lock().await;
            self.title_current(id, pending)?;
            let writer = self
                .title_writer_locked(id)
                .await?
                .ok_or_else(|| io::Error::other("title session is unavailable"))?;
            self.commit_locked(id, &writer, vec![row("session/title-llm-request", json!({"titleProvider":pending.mode.id(),"messageSeqs":seqs,"route":{"provider":route.0,"model":route.1},"system":system,"messages":messages,"maxTokens":config.max_tokens}))]).await?;
        }
        let catalog = tokio::select! {biased;
            _=cancel.wait_for(|value|*value)=>return Err(title_cancelled()),
            _=tokio::time::sleep_until(deadline)=>return Err(title_timeout()),
            catalog=self.catalog()=>catalog?,
        };
        let mut model = catalog.resolve(&Selection::new(&route.0, &route.1))?;
        model.prepare_title(config.max_tokens)?;
        let mut record = {
            let _disk = self.disk.lock().await;
            self.title_current(id, pending)?;
            if Instant::now() >= deadline {
                return Err(title_timeout());
            }
            if self.native_plugins.enabled(NativePlugin::Calls) {
                let writer = self
                    .title_writer_locked(id)
                    .await?
                    .ok_or_else(|| io::Error::other("title session is unavailable"))?;
                let seq = writer.lock().unwrap().next_seq();
                let (record, row) = call_log::Record::start(
                    &model,
                    call_log::Purpose::SessionTitle,
                    1,
                    &[],
                    Some(&system),
                    seq,
                );
                self.commit_locked(id, &writer, vec![row]).await?;
                Some(record)
            } else {
                None
            }
        };
        let wire = [json!({"role":"user","content":input})];
        let (send, mut receive) = tokio::sync::mpsc::channel(8);
        let (invalid, mut invalid_rx) = oneshot::channel();
        let mut invalid = Some(invalid);
        let mut blocks = Vec::new();
        let mut bytes = 0;
        let mut ids = HashSet::new();
        let mut usage = None;
        let collect = async {
            let result = async {
                while let Some(update) = receive.recv().await {
                    let rows =
                        append_delta(&mut blocks, update, 0, 0, &mut bytes, &mut ids, &mut usage)?;
                    let mut next = record.clone();
                    if let Some(row) = next.as_mut().and_then(|record| record.observe(&rows)) {
                        self.title_append(id, vec![row]).await?;
                    }
                    record = next;
                }
                Ok::<(), io::Error>(())
            }
            .await;
            if result.is_err() {
                let _ = invalid.take().unwrap().send(());
            }
            result
        };
        let session = self.model_request_session(id, Some("session-title"));
        let fetch = async {
            tokio::select! {biased;
                _=cancel.wait_for(|value|*value)=>Err(title_cancelled()),
                _=tokio::time::sleep_until(deadline)=>Err(title_timeout()),
                Ok(())=&mut invalid_rx=>Err(super::super::model_failure::new("PROTOCOL","invalid title model delta")),
                result=model.stream(&self.profile,&session,&wire,&[],Some(&system),send)=>result,
            }
        };
        // Durable appends in the collector settle even when the network future is cancelled.
        let (result, collected) = tokio::join!(fetch, collect);
        let result = collected.and(result);
        let end = match &result {
            Ok(completed) => call_log::End::Finished(completed.reason),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => call_log::End::Cancelled,
            Err(error) => call_log::End::provider_error(error),
        };
        if let Some(record) = record {
            self.title_append(id, vec![record.end(end, usage.as_ref())])
                .await?;
        }
        let completed = result?;
        if *cancel.borrow() {
            return Err(title_cancelled());
        }
        if Instant::now() >= deadline {
            return Err(title_timeout());
        }
        if completed.reason != "stop"
            || blocks
                .iter()
                .any(|block| block.content()["type"] == "tool-call")
        {
            return Err(io::Error::other(
                "title model must stop with text and no tool requests",
            ));
        }
        let text = blocks
            .iter()
            .filter_map(|block| {
                let value = block.content();
                (value["type"] == "text").then(|| value["text"].as_str().unwrap().to_owned())
            })
            .collect::<Vec<_>>()
            .join(" ");
        let title = titles::normalize(&text, self.settings.snapshot().titles().max_bytes);
        if title.is_empty() {
            return Err(io::Error::other("title model produced no visible text"));
        }
        let _disk = self.disk.lock().await;
        self.title_current(id, pending)?;
        if Instant::now() >= deadline {
            return Err(title_timeout());
        }
        let writer = self
            .title_writer_locked(id)
            .await?
            .ok_or_else(|| io::Error::other("title session is unavailable"))?;
        if Instant::now() >= deadline {
            return Err(title_timeout());
        }
        if writer
            .lock()
            .unwrap()
            .context
            .titles
            .latest
            .as_ref()
            .is_some_and(|title| title["source"]["kind"] == "user")
        {
            return Err(title_cancelled());
        }
        self.commit_locked(id,&writer,vec![row("session/title",json!({"title":title,"messageSeqs":seqs,"source":{"kind":"provider","provider":pending.mode.id(),"model":{"provider":route.0,"model":route.1}}}))]).await?;
        Ok(())
    }
}

fn pending_first_fork(mode: Mode, header: &Header) -> bool {
    mode == Mode::FirstPrompt && header.parent_session.is_some()
}
fn title_cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "title generation cancelled")
}
fn title_timeout() -> io::Error {
    super::super::model_failure::new("SESSION_TITLE_TIMEOUT", "title request exceeded timeoutMs")
}

#[cfg(test)]
mod deletion_tests {
    use super::*;

    #[tokio::test]
    async fn retirement_waits_for_older_generations_without_cancelling_another_session() {
        let runtime = Arc::new(Runtime::default());
        let event = json!({"type":"user/message","seq":0,"data":{"content":[{"type":"text","text":"First prompt"}],"source":{"kind":"user"}}});
        for id in ["deleted", "other"] {
            runtime.observe(id, Some(Mode::FirstPrompt), std::slice::from_ref(&event));
        }
        let (first, mut cancelled) = runtime.activate("deleted", Some(0), false).unwrap();
        let (other, other_cancelled) = runtime.activate("other", Some(0), false).unwrap();
        let owner = Arc::clone(&runtime);
        let retired = tokio::spawn(async move { owner.retire("deleted").await });
        cancelled.wait_for(|cancelled| *cancelled).await.unwrap();
        assert!(!retired.is_finished());
        assert!(!runtime.valid("deleted", first.revision));
        assert!(runtime.valid("other", other.revision));
        assert!(!*other_cancelled.borrow());
        runtime.finish("deleted", first.revision);
        retired.await.unwrap();
        runtime.observe(
            "deleted",
            Some(Mode::FirstPrompt),
            std::slice::from_ref(&event),
        );
        let (next, _) = runtime.activate("deleted", Some(0), false).unwrap();
        assert!(next.revision > first.revision);
        runtime.finish("deleted", first.revision);
        assert!(runtime.valid("deleted", next.revision));
        runtime.finish("deleted", next.revision);
        runtime.finish("other", other.revision);
    }
}
