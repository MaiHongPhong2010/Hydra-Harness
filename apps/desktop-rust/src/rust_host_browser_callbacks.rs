//! Bind Browser approvals and PageAgent requests to the current Desktop connection and live turn.

use super::*;
use browser::Permission;
use std::sync::Weak;

#[derive(Clone, Default)]
pub(super) struct Runs(Arc<Mutex<HashMap<Uuid, (Selection, Weak<Mutex<Writer>>)>>>);

impl Runs {
    pub(super) fn pin(&self, id: Uuid, selection: Selection, writer: &Arc<Mutex<Writer>>) {
        self.0
            .lock()
            .unwrap()
            .insert(id, (selection, Arc::downgrade(writer)));
    }
    fn resolve(&self, id: Uuid, writer: &Arc<Mutex<Writer>>) -> Option<Selection> {
        let map = self.0.lock().unwrap();
        let (selected, owner) = map.get(&id)?;
        Arc::ptr_eq(writer, &owner.upgrade()?).then(|| selected.clone())
    }
}

type Pending = Arc<Mutex<HashMap<(bool, u64), watch::Sender<bool>>>>;

struct Listener {
    connection: Uuid,
    runs: Runs,
    pending: Pending,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.runs.0.lock().unwrap().remove(&self.connection);
        for (_, cancel) in self.pending.lock().unwrap().drain() {
            let _ = cancel.send(true);
        }
    }
}

fn site_request(request: &Value) -> Option<(&str, &str, Option<&str>)> {
    let kind = request["kind"].as_str()?;
    let origin = request["origin"].as_str()?;
    let url = reqwest::Url::parse(origin).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.origin().ascii_serialization() != origin {
        return None;
    }
    match (kind, request.get("scope")) {
        ("navigation" | "download" | "notifications" | "geolocation" | "media", None) => (),
        ("navigation", Some(scope)) if scope == "page-agent" => (),
        ("notifications" | "geolocation", Some(scope)) if scope == "site" => (),
        _ => return None,
    }
    let filename = match request.get("filename") {
        None => None,
        Some(name) if kind == "download" => Some(
            name.as_str()
                .filter(|s| s.len() <= 512 && !s.contains(char::is_control))?,
        ),
        _ => return None,
    };
    Some((kind, origin, filename))
}

impl Chat {
    pub(super) fn browser_listen(self: &Arc<Self>, session: &str) -> Result<Uuid, String> {
        let desktop = self.browser.as_ref().ok_or("Browser unavailable")?;
        let handle = tokio::runtime::Handle::current();
        let chat = Arc::downgrade(self);
        let session = session.to_owned();
        let id = desktop.listen(&session, |connection| {
            let listener = Listener {
                connection,
                runs: self.browser_runs.clone(),
                pending: Default::default(),
            };
            let session = session.clone();
            Arc::new(move |event| {
                let (model, cancelled) = match event["event"].as_str() {
                    Some("browser:permission") => (false, false),
                    Some("browser:permission-cancelled") => (false, true),
                    Some("page-agent:llm") => (true, false),
                    Some("page-agent:llm-cancelled") => (true, true),
                    _ => return,
                };
                let Some(id) = event["id"].as_u64() else {
                    return;
                };
                let Some(chat) = chat.upgrade() else { return };
                let key = (model, id);
                let pending = listener.pending.clone();
                let (stop, signal) = watch::channel(false);
                {
                    let mut map = pending.lock().unwrap();
                    if cancelled {
                        if let Some(s) = map.get(&key) {
                            let _ = s.send(true);
                        }
                        return;
                    }
                    if map.contains_key(&key) {
                        return;
                    }
                    map.insert(key, stop.clone());
                }
                let session = session.clone();
                handle.spawn(async move {
                    let reply = chat
                        .answer_browser_event(&session, connection, &event, model, stop, &signal)
                        .await;
                    let active = pending.lock().unwrap().remove(&key).is_some();
                    if active {
                        if let Some(desktop) = &chat.browser {
                            let _ = desktop.reply(connection, reply);
                        }
                    }
                });
            })
        })?;
        desktop.debug_policy(&session, id, || {
            self.settings.read_snapshot(|s| s.browser_debug())
        })?;
        Ok(id)
    }

    async fn answer_browser_event(
        &self,
        session: &str,
        connection: Uuid,
        event: &Value,
        model: bool,
        stop: watch::Sender<bool>,
        signal: &watch::Receiver<bool>,
    ) -> Value {
        let activity = self
            .live
            .lock()
            .unwrap()
            .get(session)
            .and_then(|live| live.activity.as_ref())
            .map(|a| (a.writer.clone(), a.cancel.subscribe()));
        let method = if model {
            "page_agent_llm_response"
        } else {
            "browser_permission_response"
        };
        let denied = if model {
            json!({"callId":event["id"],"pageAgentOwner":event["pageAgentOwner"],"ok":false,
                "error":"PageAgent run is no longer active"})
        } else {
            json!({"id":event["id"]})
        };
        let mut args = denied.clone();
        if let Some((writer, mut turn)) = activity {
            let operation = async {
                if model {
                    if event["pageAgentOwner"] == json!(connection) {
                        if let Some(selection) = self.browser_runs.resolve(connection, &writer) {
                            match browser_pageagent::respond(
                                self, session, &writer, &selection, event, signal,
                            )
                            .await
                            {
                                Ok(reply) => args = reply,
                                Err(error) => args["error"] = json!(error),
                            }
                        }
                    }
                } else if self
                    .browser_site_permission(session, &writer, event, signal)
                    .await
                    .is_ok()
                {
                    args["choice"] = "once".into();
                }
            };
            tokio::pin!(operation);
            tokio::select! {
                biased;
                _ = async { let _ = turn.wait_for(|v| *v).await; } => {
                    let _ = stop.send(true);
                    operation.await;
                },
                _ = &mut operation => {}
            }
        }
        if *signal.borrow() {
            args = denied;
        }
        json!({"method":method,"args":args})
    }

    pub(super) async fn browser_debug_call(
        self: &Arc<Self>,
        session: &str,
        writer: &Arc<Mutex<Writer>>,
        tool: browser::debug::Tool,
        call: &str,
        raw: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, String> {
        let desktop = self
            .browser
            .as_ref()
            .filter(|d| d.cef())
            .ok_or("CEF debugging is unavailable")?;
        if self.subagents.descriptor(session).is_some()
            || self.session_policy(session).approval() == Approval::Never
        {
            return Err(
                "Browser debugging requires explicit user approval in the owning conversation"
                    .into(),
            );
        }
        let permitted = || async {
            let settings = self.browser_settings().await?;
            let (script, cdp) = browser::debug_flags(&settings);
            if *cancel.borrow() || !tool.available(script, cdp) {
                return Err("Browser debugging blocked by permissions".to_owned());
            }
            Ok((script, cdp))
        };
        let mut command = tool.prepare(raw)?;
        let flags = permitted().await?;
        let connection = self.browser_listen(session)?;
        let (scripts, cdp) = desktop.debug_policy(session, connection, || flags)?;
        if !tool.available(scripts, cdp) {
            return Err(
                "Close the Browser and reopen it to apply the new debugging permissions.".into(),
            );
        }
        let target = if command.cdp() {
            "get_cdp_target"
        } else {
            "get_page_identity"
        };
        let scope = desktop
            .call(session, target, command.target(), cancel)
            .await?;
        command.bind(&scope)?;
        self.browser_consent(
            session,
            writer,
            tool.name(),
            &command.reason(),
            call,
            cancel,
        )
        .await?;
        if let Err(error) = permitted().await {
            let _ = desktop.close(session);
            return Err(error);
        }
        desktop.debug_policy(session, connection, || (false, false))?;
        let mut args = command.args.clone();
        args["hostDebugApproved"] = true.into();
        let reply = desktop.call(session, command.method, args, cancel).await?;
        permitted().await?;
        let text = command.output(reply)?;
        Ok(json!([{"type":"text","text":text}]))
    }

    async fn browser_settings(&self) -> Result<Value, String> {
        let settings = self.settings.clone();
        let value = tokio::task::spawn_blocking(move || settings.browser_settings())
            .await
            .map_err(|_| "Browser settings unavailable")?
            .map_err(|e| e.to_string())?;
        if !self.native_plugins.enabled(NativePlugin::Browser)
            || matches!(browser::permission(&value), Ok(Permission::Block) | Err(_))
        {
            return Err("Browsing is blocked by Browser permissions.".into());
        }
        Ok(value)
    }

    async fn browser_site_permission(
        &self,
        session: &str,
        writer: &Arc<Mutex<Writer>>,
        event: &Value,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), String> {
        let (kind, origin, file) =
            site_request(&event["request"]).ok_or("Invalid Browser permission request")?;
        let check = |settings: &Value| {
            match kind {
                "download" => browser::policy(settings, "downloads"),
                "navigation" => browser::permission(settings),
                _ => Ok(Permission::Ask),
            }
            .map_err(|e| e.to_string())
        };
        let settings = self.browser_settings().await?;
        let permission = check(&settings)?;
        if permission == Permission::Block || *cancel.borrow() {
            return Err("Site permission denied".into());
        }
        let automatic =
            kind == "navigation" && self.session_policy(session).may_browse_automatically();
        if permission == Permission::Ask && !automatic {
            let target = file
                .map(|name| format!(" for {name:?}"))
                .unwrap_or_default();
            let reason = format!(
                "Allow {kind}{target} from {origin} once on tab {}?",
                event["tabId"]
            );
            self.browser_consent(
                session,
                writer,
                "browser_permission",
                &reason,
                &format!("site-{}", event["id"]),
                cancel,
            )
            .await?;
        }
        let current = check(&self.browser_settings().await?)?;
        if *cancel.borrow()
            || current == Permission::Block
            || (current == Permission::Ask && permission != Permission::Ask && !automatic)
        {
            return Err("Browser permission revoked".into());
        }
        Ok(())
    }

    pub(super) async fn browser_consent(
        &self,
        session: &str,
        writer: &Arc<Mutex<Writer>>,
        tool: &str,
        reason: &str,
        call: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), String> {
        if *cancel.borrow() || self.session_policy(session).approval() == Approval::Never {
            return Err("Browser permission denied by session policy".into());
        }
        let decision = self
            .approve_tool(session, writer, tool, reason, call, cancel)
            .await
            .map_err(|e| e.to_string())?;
        if decision != Decision::Allowed {
            return Err(decision.refusal().into());
        }
        Ok(())
    }

    pub(super) async fn browser_lab_access(
        &self,
        cancel: &watch::Receiver<bool>,
    ) -> Result<(), String> {
        if *cancel.borrow()
            || !self.native_plugins.enabled(NativePlugin::Subagents)
            || !self.browser.as_ref().is_some_and(|desktop| desktop.cef())
            || self.browser_settings().await?["browserLabEnabled"] != true
        {
            return Err("Browser Lab access denied".into());
        }
        Ok(())
    }

    pub(super) async fn browser_dispatch(
        self: &Arc<Self>,
        session: &str,
        writer: &Arc<Mutex<Writer>>,
        call: &str,
        tool: &str,
        method: &'static str,
        args: Value,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, String> {
        self.browser_lab_access(cancel).await?;
        let desktop = self.browser.as_ref().ok_or("Browser unavailable")?;
        let owner = if tool == "browser_tab" {
            self.browser_leases
                .owner(session)
                .ok_or("Browser tab assignment expired")?
        } else {
            session.to_owned()
        };
        let parent = if owner != session {
            self.live
                .lock()
                .unwrap()
                .get(&owner)
                .and_then(|l| l.activity.as_ref())
                .map(|a| a.writer.clone())
                .ok_or("Browser task parent closed")?
        } else {
            writer.clone()
        };
        let args = self
            .browser_arguments(&owner, &parent, call, tool, method, args, cancel)
            .await?;
        if !self.browser_leases.active(&owner) {
            return Err("Browser task assignment expired".into());
        }
        let reply = desktop.call(&owner, method, args, cancel).await?;
        self.browser_lab_access(cancel).await?;
        Ok(reply)
    }

    pub(super) async fn browser_arguments(
        &self,
        session: &str,
        writer: &Arc<Mutex<Writer>>,
        call: &str,
        tool: &str,
        method: &'static str,
        mut args: Value,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Value, String> {
        let key = match method {
            "upload_file" => "uploads",
            "drop" | "lab_act" if args["filePaths"].as_array().is_some_and(|a| !a.is_empty()) => {
                "uploads"
            }
            "search_browser_history" => "history",
            "lab_downloads" => "downloads",
            _ => return Ok(args),
        };
        let settings = self.browser_settings().await?;
        let decision = browser::policy(&settings, key).map_err(|e| e.to_string())?;
        if decision == Permission::Block || *cancel.borrow() {
            return Err(format!("Browser {key} blocked by permissions."));
        }
        if key == "downloads" {
            return Ok(args);
        }
        let reason = if key == "uploads" {
            if self.file_access(session).await.is_none() {
                return Err("Browser upload denied without workspace access".into());
            }
            let limits = browser::limits(&settings).map_err(|e| e.to_string())?;
            let profile = self.profile.clone();
            let cwd = self
                .session_cwd(session)
                .ok_or("Browser workspace unavailable")?;
            let use_cwd = self.surface != Surface::Web;
            let id = session.to_owned();
            let signal = cancel.clone();
            let staged = tokio::task::spawn_blocking(move || {
                let root = fs_tools::session_root(&profile, &id, &cwd, use_cwd)
                    .map_err(|e| e.to_string())?
                    .ok_or("Browser workspace unavailable")?;
                browser::transfer::stage(
                    &profile,
                    &root,
                    Path::new(&cwd),
                    method,
                    args,
                    limits,
                    &signal,
                )
            })
            .await
            .map_err(|_| "Browser file staging failed")??;
            let desktop = self.browser.as_ref().ok_or("Desktop unavailable")?;
            args = browser::transfer::authorize(staged.args, method, |m, a| {
                desktop.call(session, m, a, cancel)
            })
            .await?;
            let bytes: u64 = staged.references.iter().map(|r| r.bytes).sum();
            format!(
                "Upload {:?} ({bytes} bytes) to {} in tab {} once?",
                staged.names, args["expectedOrigin"], args["tabId"]
            )
        } else {
            args["limit"] = 20.into();
            args["hostHistoryApproved"] = true.into();
            format!(
                "Search this conversation's Browser history for {}?",
                args["query"]
            )
        };
        if decision == Permission::Ask {
            self.browser_consent(session, writer, tool, &reason, call, cancel)
                .await?;
        }
        let current = self.browser_settings().await?;
        let policy = browser::policy(&current, key).map_err(|e| e.to_string())?;
        if *cancel.borrow()
            || policy == Permission::Block
            || (policy == Permission::Ask && decision != Permission::Ask)
        {
            return Err(format!("Browser {key} permission was revoked."));
        }
        Ok(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permission_requests_require_an_exact_web_origin_and_specific_capability() {
        assert!(site_request(
            &json!({"kind":"download","filename":"test.txt","origin":"https://example.org"})
        )
        .is_some());
        for request in [
            json!({"kind":"download","origin":"file:///tmp"}),
            json!({"kind":"media","origin":"https://example.org/path"}),
            json!({"kind":"download","scope":"page-agent","origin":"https://example.org"}),
            json!({"kind":"download","origin":"https://example.org","filename":"bad\nname"}),
            json!({"kind":"unknown","origin":"https://example.org"}),
        ] {
            assert!(site_request(&request).is_none());
        }
    }
}
