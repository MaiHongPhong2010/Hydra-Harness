//! Bind Web operations to current Host settings, credentials and the durable Chat writer.

use super::super::web;
use super::*;

pub(super) struct Probes {
    closing: AtomicBool,
    cancel: watch::Sender<bool>,
    tasks: AsyncMutex<JoinSet<()>>,
}

impl Default for Probes {
    fn default() -> Self {
        Self {
            closing: AtomicBool::new(false),
            cancel: watch::channel(false).0,
            tasks: AsyncMutex::new(JoinSet::new()),
        }
    }
}

struct CancelProbe(watch::Sender<bool>);
impl Drop for CancelProbe {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

impl Probes {
    async fn run(&self, runtime: web::Runtime, provider: String) -> Value {
        let mut tasks = self.tasks.lock().await;
        if self.closing.load(Ordering::Acquire) {
            return web::Error::config("Host is shutting down.").connection(&provider);
        }
        while tasks.try_join_next().is_some() {}
        let (reply, result) = oneshot::channel();
        let mut shutdown = self.cancel.subscribe();
        let (stop, cancel) = watch::channel(false);
        let _caller = CancelProbe(stop.clone());
        let requested = provider.clone();
        tasks.spawn(async move {
            let operation = runtime.test_connection(&provider, &cancel);
            tokio::pin!(operation);
            let value = tokio::select! {
                biased;
                _ = async { let _ = shutdown.wait_for(|closed| *closed).await; } => { stop.send_replace(true); operation.await },
                value = &mut operation => value,
            };
            let _ = reply.send(value);
        });
        drop(tasks);
        result.await.unwrap_or_else(|_| {
            web::Error::new("UNKNOWN", "Search probe did not complete.").connection(&requested)
        })
    }

    pub async fn shutdown(&self) {
        self.closing.store(true, Ordering::Release);
        self.cancel.send_replace(true);
        let mut tasks = self.tasks.lock().await;
        while let Some(result) = tasks.join_next().await {
            if result.is_err() {
                eprintln!("hydra: Web search probe task failed during shutdown");
            }
        }
    }
}

impl Chat {
    fn web_enabled(&self) -> web::Enabled {
        web::Enabled {
            web: self.native_plugins.enabled(NativePlugin::Web),
            tool_web: self.native_plugins.enabled(NativePlugin::ToolWeb),
            deepseek: self.native_plugins.enabled(NativePlugin::DeepSeekSearch),
            http_search: self.native_plugins.enabled(NativePlugin::HttpSearch),
            http_fetch: self.native_plugins.enabled(NativePlugin::HttpFetch),
            exa: self.native_plugins.enabled(NativePlugin::ExaSearch),
            perplexity: self.native_plugins.enabled(NativePlugin::PerplexitySearch),
        }
    }

    fn web_runtime(&self) -> Result<web::Runtime, web::Error> {
        self.web_runtime_with(&self.settings.snapshot())
    }

    fn web_runtime_with(
        &self,
        settings: &super::super::profile::Snapshot,
    ) -> Result<web::Runtime, web::Error> {
        let config = web::Config::parse(&settings.web_sections(), &self.web_enabled())?;
        web::Runtime::resolve(config, &self.credentials.snapshot(), &self.web_formatter)
    }

    pub(super) fn web_offer(
        &self,
        settings: &super::super::profile::Snapshot,
    ) -> io::Result<(Vec<Value>, String)> {
        let runtime = self.web_runtime_with(settings).map_err(io::Error::other)?;
        Ok((runtime.schemas(), runtime.instruction()))
    }

    pub(super) async fn web_call(
        &self,
        step: &Step<'_>,
        writer: &Arc<Mutex<Writer>>,
        settings: &super::super::profile::Snapshot,
        name: &str,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<web::Output, web::Error> {
        if self.closing.load(Ordering::Acquire) || *cancel.borrow() {
            return Err(web::Error::new("WEB_ABORTED", "Web operation aborted"));
        }
        let mut sections = self.settings.snapshot().web_sections();
        let consumer = settings
            .web_sections()
            .remove("tool-web")
            .expect("registered Web consumer settings");
        sections.insert("tool-web".into(), consumer);
        let config = web::Config::parse(&sections, &self.web_enabled())?;
        let operation =
            web::Runtime::resolve(config, &self.credentials.snapshot(), &self.web_formatter)?
                .prepare_tool(name, arguments)?;
        operation
            .run(cancel, |data| async move {
                self.commit(
                    step.session,
                    writer,
                    vec![row("web/deepseek-search-llm-request", data)],
                )
                .await
                .map(|_| ())
                .map_err(|_| {
                    web::Error::new(
                        "WEB_RECORD_FAILED",
                        "Unable to durably record the Web search request.",
                    )
                })
            })
            .await
    }

    pub async fn web_search_rpc(&self, payload: &Value, test: bool) -> Value {
        let Some(fields) = payload.as_object() else {
            return bad_request("invalid Web Search request");
        };
        if !test {
            if !fields.is_empty() {
                return bad_request("Web Search provider listing accepts no fields");
            }
            return match self.web_runtime() {
                Ok(runtime) => json!({"ok":true,"value":runtime.providers()}),
                Err(error) => failure("web-search-unavailable", &error.message, error.details()),
            };
        }
        let Some(provider) = fields
            .get("provider")
            .and_then(Value::as_str)
            .filter(|provider| !provider.is_empty())
        else {
            return bad_request("Web Search test requires a provider");
        };
        if fields.len() != 1 {
            return bad_request("unknown Web Search test fields");
        }
        if self.closing.load(Ordering::Acquire) {
            return internal("chat is shutting down");
        }
        let value = match self.web_runtime() {
            Ok(runtime) => self.web_probes.run(runtime, provider.to_owned()).await,
            Err(error) => error.connection(provider),
        };
        json!({"ok":true,"value":value})
    }
}
