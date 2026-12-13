//! Empty-chat maintenance with a cache owned by the exact live Agent and durable auxiliary input.

use super::super::{call_log, suggestions};
use super::*;
use tokio::time::{Duration, Instant};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    session_id: String,
    #[serde(default)]
    refresh: bool,
}

impl Chat {
    pub async fn suggestions(self: &Arc<Self>, payload: &Value) -> Value {
        let request: Request = match serde_json::from_value(payload.clone()) {
            Ok(request) => request,
            Err(_) => {
                return bad_request(
                    "session.suggestions requires a session ID and optional refresh boolean",
                )
            }
        };
        if !valid_id(&request.session_id) {
            return bad_request("invalid suggestions session ID");
        }
        let chat = Arc::clone(self);
        self.managed(async move {
            chat.suggestion_batch(&request.session_id, request.refresh)
                .await
        })
        .await
    }

    async fn suggestion_batch(&self, id: &str, refresh: bool) -> Value {
        let disk = self.disk.lock().await;
        if let Some(refusal) = self.mutation_refusal(id) {
            return refusal;
        }
        if self.closing.load(Ordering::Acquire) {
            return internal("chat is shutting down");
        }
        let config = self.settings.snapshot().suggestions();
        let empty = || ok(json!({"items":[]}));
        let enabled = config.enabled && self.native_plugins.enabled(NativePlugin::Suggestions);
        let (seed, cached, eligible) = {
            let live = self.live.lock().unwrap();
            match live.get(id) {
                Some(session) => (
                    Some(session.seed()),
                    session.suggestion_batch.clone(),
                    session.blank && session.activity.is_none() && !session.inbox.has_pending(),
                ),
                None => (None, None, true),
            }
        };
        if !eligible {
            return empty();
        }
        if let Some(cached) = cached.filter(|_| enabled && !refresh) {
            return ok(cached);
        }
        let profile = self.profile.clone();
        let session = id.to_owned();
        let owner = Arc::clone(&self.owner);
        let opened = tokio::task::spawn_blocking(move || {
            let _owner = owner;
            open_command_writer(&profile, &session, seed)
        })
        .await;
        let (state, writer, events) = match opened {
            Ok(Ok(Some(opened))) => opened,
            Ok(Ok(None)) => return session_not_found(id),
            _ => return internal("could not open suggestions session"),
        };
        self.attach(id, state);
        self.publish_committed(id, &events);
        if !enabled {
            return empty();
        }
        let writer = Arc::new(Mutex::new(writer));
        {
            let live = self.live.lock().unwrap();
            let session = &live[id];
            if !session.blank
                || session.activity.is_some()
                || session.inbox.has_pending()
                || writer
                    .lock()
                    .unwrap()
                    .context
                    .visible_events()
                    .iter()
                    .any(|event| {
                        matches!(
                            event["type"].as_str(),
                            Some("user/message" | "assistant/message")
                        )
                    })
            {
                return empty();
            }
        }
        let (stop, cancelled) = watch::channel(false);
        {
            let mut live = self.live.lock().unwrap();
            if self.closing.load(Ordering::Acquire) {
                return internal("chat is shutting down");
            }
            live.get_mut(id).unwrap().activity = Some(Activity {
                done: watch::channel(()).0,
                writer: Arc::clone(&writer),
                cancel: stop.clone(),
                maintenance: true,
                wake_after_cancel: false,
                owned_prompt: None,
            });
            self.publish_status(id, true);
        }
        drop(disk);
        let generated = self
            .generate_suggestions(id, &writer, config, stop, cancelled)
            .await;
        let _disk = self.disk.lock().await;
        let (batch, needs_result) = match generated {
            Ok((batch, recorded)) => (batch, !recorded),
            Err(error) => (json!({"items":[],"error":error.to_string()}), true),
        };
        let saved = if needs_result {
            self.commit_locked(id, &writer, vec![row("suggestions/result", batch.clone())])
                .await
                .map(|_| ())
        } else {
            Ok(())
        };
        if let Some(session) = self.live.lock().unwrap().get_mut(id) {
            if saved.is_ok() {
                session.suggestion_batch = Some(batch.clone());
            }
            self.set_idle(id, session);
        }
        if saved.is_err() {
            internal("could not persist suggestion result")
        } else {
            ok(batch)
        }
    }

    async fn generate_suggestions(
        &self,
        id: &str,
        writer: &Arc<Mutex<Writer>>,
        config: suggestions::Config,
        stop: watch::Sender<bool>,
        mut cancel: watch::Receiver<bool>,
    ) -> io::Result<(Value, bool)> {
        let deadline = Instant::now()
            .checked_add(Duration::from_millis(config.timeout_ms))
            .ok_or_else(|| io::Error::other("suggestion deadline exceeds this platform"))?;
        let profile = self.profile.clone();
        let session = id.to_owned();
        let cwd = self
            .session_cwd(id)
            .ok_or_else(|| io::Error::other("suggestion session is unavailable"))?;
        let use_cwd = self.surface != Surface::Web;
        let source_config = config.clone();
        let source_cancel = cancel.clone();
        let mut source = tokio::task::spawn_blocking(move || {
            let root = fs_tools::session_root(&profile, &session, &cwd, use_cwd)?;
            match root {
                Some(root) => suggestions::project_context(&root, &source_config, &source_cancel),
                None => Ok(String::new()),
            }
        });
        let context = tokio::select! {biased;
            _=suggestion_cancellation(&mut cancel)=>{let _=source.await;return Err(suggestion_cancelled())},
            _=tokio::time::sleep_until(deadline)=>{stop.send_replace(true);let _=source.await;return Err(suggestion_timeout())},
            result=&mut source=>result??,
        };
        suggestions::check_cancel(&cancel)?;
        if context.is_empty() {
            // Native tool discovery does not implement canonical MCP resource list/read.
            if !self.mcp_servers(id).await?.is_empty() {
                return Err(io::Error::other("Native suggestions cannot yet read MCP resources; no authorized project source was available."));
            }
            return Ok((json!({"items":[]}), true));
        }
        let catalog = tokio::select! {biased;
            _=suggestion_cancellation(&mut cancel)=>return Err(suggestion_cancelled()),
            _=tokio::time::sleep_until(deadline)=>return Err(suggestion_timeout()),
            catalog=self.catalog()=>catalog?,
        };
        let selection = self.selected(id).unwrap_or_else(|| catalog.default.clone());
        let mut model = catalog.resolve(&selection)?;
        model.prepare_suggestions(config.max_tokens)?;
        model.require_ready()?;
        let system = config.system();
        let mut record = {
            let _disk = self.disk.lock().await;
            suggestions::check_cancel(&cancel)?;
            if Instant::now() >= deadline {
                return Err(suggestion_timeout());
            }
            let request = row(
                "suggestions/request",
                json!({"config":model.header(&[],Some(&system))["config"],"system":system,"context":context}),
            );
            let mut rows = vec![request];
            let record = if self.native_plugins.enabled(NativePlugin::Calls) {
                let seq = writer.lock().unwrap().next_seq() + 1;
                let (record, row) = call_log::Record::start(
                    &model,
                    call_log::Purpose::SuggestedPrompts,
                    1,
                    &[],
                    Some(&system),
                    seq,
                );
                rows.push(row);
                Some(record)
            } else {
                None
            };
            self.commit_locked(id, writer, rows).await?;
            record
        };
        let wire = [json!({"role":"user","content":context})];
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
                        self.commit(id, writer, vec![row]).await?;
                    }
                    record = next;
                }
                Ok::<_, io::Error>(())
            }
            .await;
            if result.is_err() {
                let _ = invalid.take().unwrap().send(());
            }
            result
        };
        let session = self.model_request_session(id, Some("auxiliary"));
        let fetch = async {
            tokio::select! {biased;
                _=suggestion_cancellation(&mut cancel)=>Err(suggestion_cancelled()),
                _=tokio::time::sleep_until(deadline)=>Err(suggestion_timeout()),
                Ok(())=&mut invalid_rx=>Err(super::super::model_failure::new("PROTOCOL","invalid suggestion model delta")),
                result=model.stream(&self.profile,&session,&wire,&[],Some(&system),send)=>result,
            }
        };
        // Collector appends remain awaited when the network stream is cancelled.
        let (result, collected) = tokio::join!(fetch, collect);
        let result = collected.and(result);
        let end = match &result {
            Ok(completed) => call_log::End::Finished(completed.reason),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => call_log::End::Cancelled,
            Err(error) => call_log::End::provider_error(error),
        };
        if let Some(record) = record {
            self.commit(id, writer, vec![record.end(end, usage.as_ref())])
                .await?;
        }
        let completed = result?;
        suggestions::check_cancel(&cancel)?;
        if Instant::now() >= deadline {
            return Err(suggestion_timeout());
        }
        if completed.reason != "stop"
            || blocks
                .iter()
                .any(|block| block.content()["type"] == "tool-call")
        {
            return Err(io::Error::other("Could not generate suggestions"));
        }
        let text = blocks
            .iter()
            .filter_map(|block| {
                let content = block.content();
                (content["type"] == "text").then(|| content["text"].as_str().unwrap().to_owned())
            })
            .collect::<Vec<_>>()
            .join("");
        let batch = suggestions::parse_result(&text, &config)?;
        self.commit(id, writer, vec![row("suggestions/result", batch.clone())])
            .await?;
        Ok((batch, true))
    }
}

async fn suggestion_cancellation(cancel: &mut watch::Receiver<bool>) {
    // Losing the cancellation owner also ends the operation; the watch Ref is dropped here.
    let _ = cancel.wait_for(|value| *value).await;
}

fn suggestion_cancelled() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "suggestion generation cancelled",
    )
}
fn suggestion_timeout() -> io::Error {
    super::super::model_failure::new(
        "SUGGESTIONS_TIMEOUT",
        "suggestion generation exceeded timeoutMs",
    )
}
