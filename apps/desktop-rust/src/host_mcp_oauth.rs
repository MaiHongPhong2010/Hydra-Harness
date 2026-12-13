//! Host-owned MCP authorization attempts and atomic, resource-bound credential grants.

use super::oauth_protocol::{self, ClientOptions, Grant, Pending, Registration};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, sync::Arc, time::Duration};
use tokio::{
    sync::{oneshot, watch, Mutex},
    task::JoinHandle,
    time::{timeout, Instant},
};
use uuid::Uuid;

pub(in super::super) const CALLBACK_PREFIX: &str = "/mcp/oauth/callback/";
const UNAVAILABLE: &str = "oauth-server-unavailable";
const STALE: &str = "oauth-operation-stale";

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in super::super) struct Config {
    pub credential_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default = "request_timeout")]
    pub request_timeout_ms: u64,
    #[serde(default = "authorization_timeout")]
    pub authorization_timeout_ms: u64,
}

fn request_timeout() -> u64 {
    10_000
}
fn authorization_timeout() -> u64 {
    600_000
}

impl Config {
    pub fn valid(&self) -> bool {
        self.credential_key.starts_with("mcp-client/")
            && super::super::credentials::valid_record_key(&self.credential_key)
            && self.client_id.as_ref().is_none_or(|value| {
                !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)
            })
            && self.scope.as_deref().is_none_or(|scope| oauth_protocol::parse_scopes(scope).is_some())
            && (1..=i32::MAX as u64).contains(&self.request_timeout_ms)
            && (1..=i32::MAX as u64).contains(&self.authorization_timeout_ms)
    }

    pub fn key(&self) -> &str {
        &self.credential_key
    }

    fn options(&self) -> ClientOptions {
        ClientOptions {
            client_id: self.client_id.clone(),
            scopes: self
                .scope
                .as_deref()
                .and_then(oauth_protocol::parse_scopes)
                .unwrap_or_default(),
            request_timeout_ms: self.request_timeout_ms,
            ..ClientOptions::default()
        }
    }
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in super::super) struct Binding {
    name: String,
    endpoint: String,
    config: Config,
}

/// Presentation selected by a hosted connector registration owned by the current Host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in super::super) enum Connector {
    Linear,
    Notion,
}

impl Connector {
    fn display_name(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::Notion => "Notion",
        }
    }

    fn disconnected_hint(self) -> &'static str {
        match self {
            Self::Linear => "Connect Linear to work with issues, projects and comments in a conversation.",
            Self::Notion => "Connect Notion to work with the pages and databases you authorize in a conversation.",
        }
    }
}

impl Binding {
    pub fn new(name: String, endpoint: String, config: Config) -> Self {
        Self {
            name,
            endpoint,
            config,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
    pub fn key(&self) -> &str {
        self.config.key()
    }

    fn valid(&self) -> bool {
        super::valid_name(&self.name)
            && self.config.valid()
            && super::endpoint(&self.endpoint).is_some()
    }

    fn callback(&self, origin: &str) -> Option<String> {
        let mut origin = Url::parse(origin).ok()?;
        let numeric_loopback = origin
            .host_str()?
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|host| host.is_loopback());
        let listener = match origin.scheme() {
            "http" => numeric_loopback && origin.port().is_some(),
            "https" => {
                (numeric_loopback || origin.host_str() == Some("localhost"))
                    && origin.port_or_known_default().is_some()
            }
            _ => false,
        };
        if !listener
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.query().is_some()
            || origin.fragment().is_some()
            || origin.path() != "/"
        {
            return None;
        }
        origin.set_path(&format!(
            "{CALLBACK_PREFIX}{}",
            digest(self.key().as_bytes())
        ));
        Some(origin.into())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredGrant {
    version: u8,
    #[serde(rename = "type")]
    kind: String,
    id: Uuid,
    binding: Binding,
    grant: Grant,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredRegistration {
    version: u8,
    #[serde(rename = "type")]
    kind: String,
    binding: Binding,
    redirect: String,
    registration: Registration,
}

struct Active {
    id: Uuid,
    stage: &'static str,
    redirect: String,
    deadline: Instant,
    pending: Option<Pending>,
    baseline: Option<Value>,
    required_scopes: Vec<String>,
    task: Option<JoinHandle<()>>,
}

impl Active {
    fn view(&self) -> Value {
        let mut value = json!({"id":self.id,"operation":"connect","phase":"running",
            "stage":self.stage,"cancellable":true});
        if let Some(pending) = &self.pending {
            value["authorizationUrl"] = json!(pending.url());
        }
        value
    }

    fn abort(&mut self) -> Option<JoinHandle<()>> {
        self.pending = None;
        self.task.take().inspect(JoinHandle::abort)
    }
}

struct Entry {
    binding: Binding,
    active: Option<Active>,
    last: Option<Value>,
    issue: Option<(Uuid, AuthorizationIssue)>,
    refresh: Arc<Mutex<()>>,
}

impl Entry {
    fn issue(&self, generation: Uuid) -> Option<&AuthorizationIssue> {
        self.issue.as_ref().and_then(|(owner, issue)| (*owner == generation).then_some(issue))
    }
}

/// Why a durable grant cannot be used by the current MCP connection.
pub(super) enum AuthorizationIssue {
    Scope(Vec<String>),
    Rejected,
    Expired,
    Binding,
}

impl AuthorizationIssue {
    fn reason(&self) -> &'static str {
        match self {
            Self::Scope(_) => "scope",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Binding => "binding",
        }
    }
}

#[derive(Default)]
struct State {
    closed: bool,
    entries: BTreeMap<String, Entry>,
}

/// One manager owns grants and attempts for all presets in this Host profile.
pub(in super::super) struct Manager {
    credentials: Arc<super::super::credentials::Credentials>,
    state: Mutex<State>,
    changed: watch::Sender<u64>,
    account_changes: watch::Sender<()>,
    refreshes: std::sync::Mutex<Vec<JoinHandle<()>>>,
}

impl Manager {
    pub fn new(
        credentials: Arc<super::super::credentials::Credentials>,
        account_changes: watch::Sender<()>,
    ) -> Arc<Self> {
        Arc::new(Self {
            credentials,
            state: Mutex::new(State::default()),
            changed: watch::channel(0).0,
            account_changes,
            refreshes: std::sync::Mutex::new(Vec::new()),
        })
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn notify(&self) {
        self.changed
            .send_modify(|version| *version = version.wrapping_add(1));
        self.account_changes.send_replace(());
    }

    /// Reconcile the authoritative enabled servers before accepting account operations.
    pub async fn reconcile(&self, bindings: Vec<Binding>) -> Result<(), &'static str> {
        let mut current = BTreeMap::new();
        let mut names = std::collections::BTreeSet::new();
        for binding in bindings {
            if !binding.valid()
                || !names.insert(binding.name.clone())
                || current.insert(binding.key().to_owned(), binding).is_some()
            {
                return Err("oauth-configuration-invalid");
            }
        }
        let mut state = self.state.lock().await;
        if state.closed {
            return Err(UNAVAILABLE);
        }
        let mut retired = Vec::new();
        let original_count = state.entries.len();
        state.entries.retain(|key, entry| {
            if current.get(key) == Some(&entry.binding) {
                return true;
            }
            if let Some(active) = &mut entry.active {
                retired.extend(active.abort());
            }
            false
        });
        let mut changed = state.entries.len() != original_count;
        for (key, binding) in current {
            state.entries.entry(key).or_insert_with(|| {
                changed = true;
                Entry {
                    binding,
                    active: None,
                    last: None,
                    issue: None,
                    refresh: Arc::new(Mutex::new(())),
                }
            });
        }
        if changed {
            self.account_changes.send_replace(());
        }
        drop(state);
        for task in retired {
            let _ = task.await;
        }
        Ok(())
    }

    pub async fn account_view(&self, binding: &Binding) -> Value {
        let state = self.state.lock().await;
        let grant = self.stored(binding);
        let entry = state.entries.get(binding.key()).filter(|entry| entry.binding == *binding);
        let reason = match &grant {
            Some((_, grant)) => entry.and_then(|entry| entry.issue(grant.id)).map(AuthorizationIssue::reason),
            None if self.raw(binding).is_some() => Some("binding"),
            None => None,
        };
        let (state_label, connect) = match reason {
            Some("scope") => ("disconnected", "Grant additional access"),
            Some(_) => ("disconnected", "Reconnect"),
            None if grant.is_some() => ("connected", "Reconnect"),
            None => ("signed-out", "Connect"),
        };
        let mut operations = vec![json!({"id":"connect","label":connect})];
        if grant.is_some() {
            operations.push(json!({"id":"sign-out","label":"Sign out","confirmation":"sign-out"}));
            if reason.is_none() {
                operations.push(json!({"id":"retry","label":"Retry connection"}));
            }
        }
        let mut value = json!({"id":format!("mcp:{}",binding.name()),"packageName":"hydra-native:mcp",
            "title":binding.name(),"hint":"MCP account","state":state_label,
            "operations":operations});
        if let Some(reason) = reason {
            value["reauthorizationReason"] = json!(reason);
        }
        if let Some(entry) = entry {
            if let Some(active) = &entry.active {
                value["active"] = active.view();
            }
            if let Some(last) = &entry.last {
                value["lastOutcome"] = last.clone();
            }
        }
        value
    }

    /// Project connector copy over the same account, grant and authorization attempt.
    pub async fn connector_account_view(&self, binding: &Binding, connector: Connector) -> Value {
        let mut value = self.account_view(binding).await;
        let name = connector.display_name();
        value["title"] = json!(format!("{name} account"));
        value["hint"] = match value["active"]["stage"].as_str() {
            Some("authorizing") => json!(format!(
                "Complete {name} sign-in in your browser, then return to Hydra."
            )),
            Some("verifying") => json!(format!("Completing authorization with {name}.")),
            Some("preparing") => json!(format!("Preparing {name} authorization.")),
            _ if value["state"] == "connected" => {
                json!(format!("Ask the agent to use {name} in a conversation."))
            }
            _ if value["state"] == "disconnected" => json!(""),
            _ => json!(connector.disconnected_hint()),
        };
        if value["state"] == "signed-out" {
            value["operations"][0]["label"] = json!(format!("Connect {name}"));
        }
        value
    }

    pub async fn generation(&self, binding: &Binding) -> Option<Uuid> {
        let state = self.state.lock().await;
        let entry = current_entry(&state, binding).ok()?;
        let (_, grant) = self.stored(binding)?;
        entry.issue(grant.id).is_none().then_some(grant.id)
    }

    /// Discard a refusal from a resource call if its grant or access token was replaced.
    pub(super) async fn observe_issue(
        &self,
        binding: &Binding,
        generation: Uuid,
        token: &str,
        issue: AuthorizationIssue,
    ) {
        let mut state = self.state.lock().await;
        if !self.stored(binding).is_some_and(|(_, grant)| {
            grant.id == generation && grant.grant.matches_access_token(token)
        }) {
            return;
        }
        self.set_issue(&mut state, binding, generation, issue);
    }

    fn set_issue(&self, state: &mut State, binding: &Binding, generation: Uuid, issue: AuthorizationIssue) {
        let Ok(entry) = current_entry_mut(state, binding) else { return };
        if entry.issue(generation).is_none() {
            entry.issue = Some((generation, issue));
            self.notify();
        }
    }

    pub async fn start(
        self: &Arc<Self>,
        binding: &Binding,
        origin: &str,
    ) -> Result<Value, &'static str> {
        let redirect = binding.callback(origin).ok_or("oauth-origin-invalid")?;
        let mut state = self.state.lock().await;
        let entry = current_entry_mut(&mut state, binding)?;
        if let Some(active) = &entry.active {
            return Ok(active.view());
        }
        let configuration = binding.config.options();
        let mut options = configuration.clone();
        let mut required_scopes = Vec::new();
        if let Some((_, stored)) = self.stored(binding) {
            append_scopes(&mut options.scopes, stored.grant.authorization_scopes());
            if let Some(AuthorizationIssue::Scope(requested)) = entry.issue(stored.id) {
                if !requested.is_empty() {
                    append_scopes(&mut options.scopes, &stored.grant.granted_scopes());
                    append_scopes(&mut options.scopes, requested);
                    required_scopes = options.scopes.clone();
                }
            }
        }
        if !options.valid() {
            return Err("oauth-scope-request-limit");
        }
        let id = Uuid::new_v4();
        let baseline = self.raw(binding);
        let deadline =
            Instant::now() + Duration::from_millis(binding.config.authorization_timeout_ms);
        let manager = Arc::downgrade(self);
        let task_binding = binding.clone();
        let task_redirect = redirect.clone();
        let registration_key = registration_key(binding, &redirect);
        let registration_baseline = self.raw_key(&registration_key);
        let prior_registration = registration_baseline.as_ref().and_then(|value| {
            let stored: StoredRegistration =
                serde_json::from_value(value.get("payload")?.clone()).ok()?;
            (value["kind"] == "grant"
                && stored.version == 1
                && stored.kind == "mcp-oauth-client"
                && stored.binding == *binding
                && stored.redirect == redirect)
                .then_some(stored.registration)
        });
        let task = tokio::spawn(async move {
            let result = timeout(
                deadline.saturating_duration_since(Instant::now()),
                oauth_protocol::begin_registered(
                    &task_binding.endpoint,
                    &task_redirect,
                    &configuration,
                    &options.scopes,
                    prior_registration.as_ref(),
                ),
            )
            .await;
            let Some(manager) = manager.upgrade() else {
                return;
            };
            match result {
                Ok(Ok(pending)) => {
                    let mut state = manager.state.lock().await;
                    let Ok(entry) = current_entry_mut(&mut state, &task_binding) else {
                        return;
                    };
                    let Some(active) = entry.active.as_mut().filter(|active| active.id == id)
                    else {
                        return;
                    };
                    let stored_registration = StoredRegistration {
                        version: 1,
                        kind: "mcp-oauth-client".into(),
                        binding: task_binding.clone(),
                        redirect: task_redirect,
                        registration: pending.registration(),
                    };
                    if manager
                        .replace_key(
                            &registration_key,
                            registration_baseline,
                            Some(json!({"kind":"grant","payload":stored_registration})),
                        )
                        .await
                        .is_err()
                    {
                        entry.active = None;
                        entry.last = Some(
                            json!({"operation":"connect","status":"failed","error":{"code":"oauth-credential-write-failed"}}),
                        );
                        manager.account_changes.send_replace(());
                        return;
                    }
                    active.stage = "authorizing";
                    active.pending = Some(pending);
                    manager.account_changes.send_replace(());
                    drop(state);
                    tokio::time::sleep_until(deadline).await;
                    manager
                        .finish(&task_binding, id, Some("oauth-authorization-timeout"))
                        .await;
                }
                Ok(Err(error)) => manager.finish(&task_binding, id, Some(error)).await,
                Err(_) => {
                    manager
                        .finish(&task_binding, id, Some("oauth-authorization-timeout"))
                        .await
                }
            }
        });
        entry.last = None;
        entry.active = Some(Active {
            id,
            stage: "preparing",
            redirect,
            deadline,
            pending: None,
            baseline,
            required_scopes,
            task: Some(task),
        });
        self.account_changes.send_replace(());
        Ok(entry.active.as_ref().unwrap().view())
    }

    pub async fn cancel(&self, binding: &Binding, id: Uuid) -> Result<Value, &'static str> {
        let mut state = self.state.lock().await;
        let entry = current_entry_mut(&mut state, binding)?;
        let Some(mut active) = entry.active.take() else {
            return Err("operation-not-active");
        };
        if active.id != id {
            entry.active = Some(active);
            return Err("operation-not-active");
        }
        let task = active.abort();
        entry.last = Some(json!({"operation":"connect","status":"cancelled"}));
        self.account_changes.send_replace(());
        drop(state);
        if let Some(task) = task {
            let _ = task.await;
        }
        Ok(json!({"id":id,"phase":"cancelled"}))
    }

    /// Admit one matching callback, then exchange and publish the grant asynchronously.
    pub async fn callback(self: &Arc<Self>, callback_url: &str) -> bool {
        let Ok(url) = Url::parse(callback_url) else {
            return false;
        };
        if !url.path().starts_with(CALLBACK_PREFIX) || callback_url.len() > 32_768 {
            return false;
        }
        let mut state = self.state.lock().await;
        if state.closed {
            return false;
        }
        let Some(entry) = state.entries.values_mut().find(|entry| {
            entry.active.as_ref().is_some_and(|active| {
                active.pending.as_ref().is_some_and(|pending| {
                    pending.matches_callback(callback_url) || denied_callback(pending, &url)
                }) && Url::parse(&active.redirect).is_ok_and(|redirect| {
                    redirect.origin() == url.origin() && redirect.path() == url.path()
                }) && Instant::now() < active.deadline
            })
        }) else {
            return false;
        };
        if url.query_pairs().any(|(key, _)| key == "error") {
            let mut active = entry.active.take().unwrap();
            let task = active.abort();
            entry.last = Some(
                json!({"operation":"connect","status":"failed","error":{"code":"oauth-authorization-denied"}}),
            );
            self.account_changes.send_replace(());
            drop(state);
            if let Some(task) = task {
                let _ = task.await;
            }
            return true;
        }
        let binding = entry.binding.clone();
        let active = entry.active.as_mut().unwrap();
        let pending = active.pending.take().unwrap();
        let old = active.task.take();
        if let Some(task) = &old {
            task.abort();
        }
        active.stage = "verifying";
        let id = active.id;
        let deadline = active.deadline;
        let manager = Arc::downgrade(self);
        let callback_url = callback_url.to_owned();
        active.task = Some(tokio::spawn(async move {
            let result = timeout(
                deadline.saturating_duration_since(Instant::now()),
                pending.authorize(&callback_url),
            )
            .await;
            let Some(manager) = manager.upgrade() else {
                return;
            };
            match result {
                Ok(Ok(grant)) => {
                    if let Err(error) = manager.commit(&binding, id, grant).await {
                        manager.finish(&binding, id, Some(error)).await;
                    }
                }
                Ok(Err(error)) => manager.finish(&binding, id, Some(error)).await,
                Err(_) => {
                    manager
                        .finish(&binding, id, Some("oauth-authorization-timeout"))
                        .await
                }
            }
        }));
        self.account_changes.send_replace(());
        drop(state);
        if let Some(task) = old {
            let _ = task.await;
        }
        true
    }

    pub async fn sign_out(&self, binding: &Binding) -> Result<(), &'static str> {
        let mut state = self.state.lock().await;
        let entry = current_entry_mut(&mut state, binding)?;
        let task = entry.active.take().and_then(|mut active| {
            self.account_changes.send_replace(());
            active.abort()
        });
        let baseline = self.raw(binding);
        drop(state);
        if let Some(task) = task {
            let _ = task.await;
        }
        let mut state = self.state.lock().await;
        let entry = current_entry_mut(&mut state, binding)?;
        if entry.active.is_some() {
            return Err(STALE);
        }
        self.replace_generation(binding, baseline, None).await?;
        entry.issue = None;
        entry.last = Some(json!({"operation":"sign-out","status":"succeeded"}));
        self.notify();
        Ok(())
    }

    pub async fn token(
        self: &Arc<Self>,
        binding: &Binding,
        generation: Uuid,
    ) -> Result<String, &'static str> {
        self.access(binding, generation, None).await
    }

    pub async fn refresh_token(
        self: &Arc<Self>,
        binding: &Binding,
        generation: Uuid,
        rejected_token: &str,
    ) -> Result<String, &'static str> {
        self.access(binding, generation, Some(rejected_token)).await
    }

    async fn access(
        self: &Arc<Self>,
        binding: &Binding,
        generation: Uuid,
        rejected: Option<&str>,
    ) -> Result<String, &'static str> {
        let state = self.state.lock().await;
        current_entry(&state, binding)?;
        let manager = Arc::clone(self);
        let binding = binding.clone();
        let rejected = rejected.map(str::to_owned);
        let (result, receive) = oneshot::channel();
        // A rotated refresh token must be persisted even if its original caller is cancelled.
        let task = tokio::spawn(async move {
            let value = manager
                .access_inner(&binding, generation, rejected.as_deref())
                .await;
            let _ = result.send(value);
        });
        {
            let mut refreshes = self.refreshes.lock().unwrap();
            refreshes.retain(|task| !task.is_finished());
            refreshes.push(task);
        }
        drop(state);
        receive.await.map_err(|_| "oauth-refresh-failed")?
    }

    async fn access_inner(
        &self,
        binding: &Binding,
        generation: Uuid,
        rejected: Option<&str>,
    ) -> Result<String, &'static str> {
        let state = self.state.lock().await;
        let serial = Arc::clone(&current_entry(&state, binding)?.refresh);
        drop(state);
        let _serial = serial.lock().await;
        let mut state = self.state.lock().await;
        let entry = current_entry(&state, binding)?;
        if entry.issue(generation).is_some() {
            return Err("oauth-authorization-required");
        }
        let (baseline, mut stored) = self
            .stored(binding)
            .filter(|(_, stored)| stored.id == generation)
            .ok_or("oauth-authorization-required")?;
        if !stored.grant.can_refresh() {
            let issue = match stored.grant.access_token() {
                Some(token) if rejected != Some(token) => return Ok(token.to_owned()),
                Some(_) => AuthorizationIssue::Rejected,
                None => AuthorizationIssue::Expired,
            };
            self.set_issue(&mut state, binding, generation, issue);
            return Err("oauth-authorization-required");
        }
        let refresh = stored.grant.needs_refresh()
            || rejected.is_some_and(|token| stored.grant.access_token() == Some(token));
        if !refresh {
            return stored
                .grant
                .access_token()
                .map(str::to_owned)
                .ok_or("oauth-authorization-required");
        }
        drop(state);
        stored.grant = match oauth_protocol::refresh(&binding.endpoint, &stored.grant).await {
            Ok(grant) => grant,
            Err(error) => {
                let issue = match error {
                    "oauth-authorization-required" if stored.grant.access_token().is_none() => {
                        Some(AuthorizationIssue::Expired)
                    }
                    "oauth-authorization-required" => Some(AuthorizationIssue::Rejected),
                    "oauth-issuer-changed" => Some(AuthorizationIssue::Binding),
                    _ => None,
                };
                if let Some(issue) = issue {
                    let mut state = self.state.lock().await;
                    if self.raw(binding).as_ref() == Some(&baseline) {
                        self.set_issue(&mut state, binding, generation, issue);
                    }
                }
                return Err(error);
            }
        };
        let token = stored
            .grant
            .access_token()
            .ok_or("oauth-authorization-required")?
            .to_owned();
        let state = self.state.lock().await;
        let entry = retained_entry(&state, binding)?;
        self.replace(
            binding,
            Some(baseline),
            Some(json!({"kind":"grant","payload":stored})),
        )
        .await?;
        entry.issue(generation).is_none().then_some(token).ok_or("oauth-authorization-required")
    }

    async fn commit(&self, binding: &Binding, id: Uuid, grant: Grant) -> Result<(), &'static str> {
        if !grant.matches(&binding.endpoint) || grant.access_token().is_none() {
            return Err("oauth-grant-invalid");
        }
        let mut state = self.state.lock().await;
        let entry = current_entry_mut(&mut state, binding)?;
        let active = entry
            .active
            .as_ref()
            .filter(|active| active.id == id && Instant::now() < active.deadline)
            .ok_or(STALE)?;
        if !active.required_scopes.is_empty() {
            let granted = grant.granted_scopes();
            if !active.required_scopes.iter().all(|scope| granted.contains(scope)) {
                return Err("oauth-scope-not-granted");
            }
        }
        let stored = StoredGrant {
            version: 1,
            kind: "mcp-oauth-grant".into(),
            id: Uuid::new_v4(),
            binding: binding.clone(),
            grant,
        };
        self.replace_generation(
            binding,
            active.baseline.clone(),
            Some(json!({"kind":"grant","payload":stored})),
        )
        .await?;
        entry.active = None;
        entry.issue = None;
        entry.last = Some(json!({"operation":"connect","status":"succeeded"}));
        self.notify();
        Ok(())
    }

    async fn finish(&self, binding: &Binding, id: Uuid, error: Option<&'static str>) {
        let mut state = self.state.lock().await;
        let Ok(entry) = current_entry_mut(&mut state, binding) else {
            return;
        };
        if entry.active.as_ref().is_none_or(|active| active.id != id) {
            return;
        }
        entry.active = None;
        entry.last = Some(match error {
            Some(error) => json!({"operation":"connect","status":"failed","error":{"code":error}}),
            None => json!({"operation":"connect","status":"succeeded"}),
        });
        self.account_changes.send_replace(());
    }

    fn raw(&self, binding: &Binding) -> Option<Value> {
        self.raw_key(binding.key())
    }

    fn raw_key(&self, key: &str) -> Option<Value> {
        let (scope, id) = key.split_once('/')?;
        self.credentials.snapshot().record(scope, id).cloned()
    }

    fn stored(&self, binding: &Binding) -> Option<(Value, StoredGrant)> {
        let raw = self.raw(binding)?;
        if raw["kind"] != "grant" {
            return None;
        }
        let stored: StoredGrant = serde_json::from_value(raw.get("payload")?.clone()).ok()?;
        (stored.version == 1
            && stored.kind == "mcp-oauth-grant"
            && stored.binding == *binding
            && stored.grant.matches(&binding.endpoint))
        .then_some((raw, stored))
    }

    async fn replace(
        &self,
        binding: &Binding,
        baseline: Option<Value>,
        value: Option<Value>,
    ) -> Result<(), &'static str> {
        self.replace_key(binding.key(), baseline, value).await
    }

    async fn replace_key(
        &self,
        key: &str,
        baseline: Option<Value>,
        value: Option<Value>,
    ) -> Result<(), &'static str> {
        self.replace_key_checked(key, baseline, value, None).await
    }

    async fn replace_generation(
        &self,
        binding: &Binding,
        baseline: Option<Value>,
        value: Option<Value>,
    ) -> Result<(), &'static str> {
        self.replace_key_checked(binding.key(), baseline, value, Some(binding.clone()))
            .await
    }

    async fn replace_key_checked(
        &self,
        key: &str,
        baseline: Option<Value>,
        value: Option<Value>,
        generation: Option<Binding>,
    ) -> Result<(), &'static str> {
        let credentials = Arc::clone(&self.credentials);
        let key = key.to_owned();
        tokio::task::spawn_blocking(move || {
            credentials.modify_record(&key, |current| {
                let unchanged = current == baseline.as_ref()
                    || generation.as_ref().is_some_and(|binding| {
                        same_generation(baseline.as_ref(), current, binding)
                    });
                if !unchanged {
                    return Err(io::Error::other(STALE));
                }
                Ok(value)
            })
        })
        .await
        .map_err(|_| "oauth-credential-write-failed")?
        .map_err(|_| "oauth-credential-write-failed")?;
        Ok(())
    }

    pub async fn shutdown(&self) {
        let mut state = self.state.lock().await;
        state.closed = true;
        let tasks: Vec<_> = state
            .entries
            .values_mut()
            .filter_map(|entry| entry.active.take().and_then(|mut active| active.abort()))
            .collect();
        drop(state);
        for task in tasks {
            let _ = task.await;
        }
        let refreshes = std::mem::take(&mut *self.refreshes.lock().unwrap());
        for task in refreshes {
            let _ = task.await;
        }
        self.state.lock().await.entries.clear();
    }
}

fn append_scopes(scopes: &mut Vec<String>, additions: &[String]) {
    for scope in additions {
        if !scopes.contains(scope) {
            scopes.push(scope.clone());
        }
    }
}

fn registration_key(binding: &Binding, redirect: &str) -> String {
    let value = json!([binding, redirect]).to_string();
    format!("mcp-oauth-client/client-{}", digest(value.as_bytes()))
}

fn digest(value: &[u8]) -> String {
    Sha256::digest(value)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn same_generation(baseline: Option<&Value>, current: Option<&Value>, binding: &Binding) -> bool {
    let decode = |value: Option<&Value>| -> Option<StoredGrant> {
        let value = value?;
        if value["kind"] != "grant" {
            return None;
        }
        let stored: StoredGrant = serde_json::from_value(value.get("payload")?.clone()).ok()?;
        (stored.version == 1
            && stored.kind == "mcp-oauth-grant"
            && stored.binding == *binding
            && stored.grant.matches(binding.endpoint()))
        .then_some(stored)
    };
    match (decode(baseline), decode(current)) {
        (Some(before), Some(after)) => before.id == after.id,
        _ => false,
    }
}

fn current_entry<'a>(state: &'a State, binding: &Binding) -> Result<&'a Entry, &'static str> {
    if state.closed {
        return Err(UNAVAILABLE);
    }
    retained_entry(state, binding)
}

fn retained_entry<'a>(state: &'a State, binding: &Binding) -> Result<&'a Entry, &'static str> {
    state
        .entries
        .get(binding.key())
        .filter(|entry| entry.binding == *binding)
        .ok_or(UNAVAILABLE)
}

fn current_entry_mut<'a>(
    state: &'a mut State,
    binding: &Binding,
) -> Result<&'a mut Entry, &'static str> {
    if state.closed {
        return Err(UNAVAILABLE);
    }
    state
        .entries
        .get_mut(binding.key())
        .filter(|entry| entry.binding == *binding)
        .ok_or(UNAVAILABLE)
}

fn denied_callback(pending: &Pending, callback: &Url) -> bool {
    let pairs: Vec<_> = callback
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let errors: Vec<_> = pairs.iter().filter(|(key, _)| key == "error").collect();
    if errors.len() != 1
        || errors[0].1.is_empty()
        || errors[0].1.len() > 512
        || errors[0].1.chars().any(char::is_control)
        || pairs.iter().any(|(key, _)| key == "code")
    {
        return false;
    }
    let mut validation = callback.clone();
    validation
        .query_pairs_mut()
        .clear()
        .extend_pairs(pairs.iter().map(|(key, value)| {
            if key == "error" {
                ("code", "authorization-denied")
            } else {
                (key.as_str(), value.as_str())
            }
        }));
    pending.matches_callback(validation.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(name: &str) -> Binding {
        Binding::new(
            name.into(),
            "http://127.0.0.1:9/mcp".into(),
            serde_json::from_value(json!({"credentialKey":format!("mcp-client/{name}")})).unwrap(),
        )
    }

    fn stored_grant(binding: &Binding, id: Uuid, token: &str) -> Value {
        json!({"kind":"grant","payload":{"version":1,"type":"mcp-oauth-grant","id":id,
            "binding":binding,"grant":{"resource":binding.endpoint(),
                "metadata":{"authorization_endpoint":"http://127.0.0.1:9/authorize",
                    "token_endpoint":"http://127.0.0.1:9/token","issuer":"http://127.0.0.1:9",
                    "code_challenge_methods_supported":["S256"]},
                "client":{"id":"fixture-client","secret":null,"redirectUri":"http://127.0.0.1:4321/mcp/oauth/callback/fixture",
                    "requestTimeoutMs":10000},
                "stored":{"client_id":"fixture-client","issuer":"http://127.0.0.1:9",
                    "token_response":{"access_token":token,"token_type":"bearer","refresh_token":"fixture-refresh"}},
                "options":{"clientId":null,"scopes":[],"requestTimeoutMs":10000}}}})
    }

    #[tokio::test]
    async fn refusals_follow_the_current_binding_grant_and_token() {
        let profile = tempfile::tempdir().unwrap();
        let credentials =
            Arc::new(super::super::super::credentials::Credentials::open(profile.path()).unwrap());
        let (notice, mut changes) = watch::channel(());
        let manager = Manager::new(Arc::clone(&credentials), notice);
        let binding = binding("current");
        manager.reconcile(vec![binding.clone()]).await.unwrap();
        changes.borrow_and_update();
        let id = Uuid::new_v4();
        let retained = stored_grant(&binding, id, "rotated-token");
        credentials.modify_record(binding.key(), |_| Ok(Some(retained.clone()))).unwrap();

        manager.observe_issue(&binding, id, "stale-token", AuthorizationIssue::Rejected).await;
        assert!(!changes.has_changed().unwrap());
        assert_eq!(manager.generation(&binding).await, Some(id));

        manager.observe_issue(&binding, id, "rotated-token", AuthorizationIssue::Scope(vec!["write".into()])).await;
        assert!(changes.has_changed().unwrap());
        assert_eq!(manager.generation(&binding).await, None);
        assert_eq!(manager.account_view(&binding).await["reauthorizationReason"], "scope");
        assert_eq!(manager.raw(&binding), Some(retained));

        let next = Uuid::new_v4();
        credentials.modify_record(binding.key(), |_| Ok(Some(stored_grant(&binding, next, "fresh-token")))).unwrap();
        manager.observe_issue(&binding, id, "rotated-token", AuthorizationIssue::Rejected).await;
        assert_eq!(manager.generation(&binding).await, Some(next));
        assert_eq!(manager.account_view(&binding).await["state"], "connected");
    }

    #[tokio::test]
    async fn a_grant_without_refresh_is_usable_until_expiry_and_reports_when_expired() {
        let profile = tempfile::tempdir().unwrap();
        let credentials =
            Arc::new(super::super::super::credentials::Credentials::open(profile.path()).unwrap());
        let manager = Manager::new(Arc::clone(&credentials), watch::channel(()).0);
        let binding = binding("no-refresh");
        manager.reconcile(vec![binding.clone()]).await.unwrap();
        let id = Uuid::new_v4();
        let mut record = stored_grant(&binding, id, "access-token");
        let stored = &mut record["payload"]["grant"]["stored"];
        stored["token_response"].as_object_mut().unwrap().remove("refresh_token");
        credentials.modify_record(binding.key(), |_| Ok(Some(record.clone()))).unwrap();
        assert_eq!(manager.token(&binding, id).await.unwrap(), "access-token");

        record["payload"]["grant"]["stored"]["token_response"]["expires_in"] = json!(1);
        record["payload"]["grant"]["stored"]["token_received_at"] = json!(1);
        credentials.modify_record(binding.key(), |_| Ok(Some(record.clone()))).unwrap();
        assert_eq!(manager.token(&binding, id).await.unwrap_err(), "oauth-authorization-required");
        assert_eq!(manager.account_view(&binding).await["reauthorizationReason"], "expired");
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn reauthorization_and_signout_accept_rotation_of_the_owned_generation() {
        let profile = tempfile::tempdir().unwrap();
        let credentials =
            Arc::new(super::super::super::credentials::Credentials::open(profile.path()).unwrap());
        let manager = Manager::new(Arc::clone(&credentials), watch::channel(()).0);
        let binding = binding("rotation");
        manager.reconcile(vec![binding.clone()]).await.unwrap();
        let old_id = Uuid::new_v4();
        let old = stored_grant(&binding, old_id, "first-token");
        let rotated = stored_grant(&binding, old_id, "rotated-token");
        credentials
            .modify_record(binding.key(), |_| Ok(Some(rotated)))
            .unwrap();
        assert_eq!(manager.generation(&binding).await, Some(old_id));
        let replacement_id = Uuid::new_v4();
        let replacement = stored_grant(&binding, replacement_id, "replacement-token");
        manager
            .replace_generation(&binding, Some(old.clone()), Some(replacement.clone()))
            .await
            .unwrap();
        assert_eq!(manager.generation(&binding).await, Some(replacement_id));
        assert!(manager
            .replace_generation(&binding, Some(old), None)
            .await
            .is_err());
        let rotated_replacement =
            stored_grant(&binding, replacement_id, "replacement-rotated-token");
        credentials
            .modify_record(binding.key(), |_| Ok(Some(rotated_replacement)))
            .unwrap();
        manager
            .replace_generation(&binding, Some(replacement), None)
            .await
            .unwrap();
        assert!(manager.generation(&binding).await.is_none());
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn connector_copy_projects_the_existing_account_and_grant() {
        let profile = tempfile::tempdir().unwrap();
        let credentials =
            Arc::new(super::super::super::credentials::Credentials::open(profile.path()).unwrap());
        let manager = Manager::new(Arc::clone(&credentials), watch::channel(()).0);
        for (name, connector) in [("linear", Connector::Linear), ("notion", Connector::Notion)] {
            let binding = binding(name);
            manager.reconcile(vec![binding.clone()]).await.unwrap();
            let generic = manager.account_view(&binding).await;
            let disconnected = manager.connector_account_view(&binding, connector).await;
            assert_eq!(disconnected["id"], generic["id"]);
            assert_eq!(disconnected["packageName"], generic["packageName"]);
            assert_eq!(disconnected["state"], "signed-out");
            assert_eq!(
                disconnected["operations"][0]["label"],
                format!("Connect {}", connector.display_name())
            );
            assert_eq!(generic["title"], name);
            let generation = Uuid::new_v4();
            credentials
                .modify_record(binding.key(), |_| {
                    Ok(Some(stored_grant(
                        &binding,
                        generation,
                        "private-connector-token",
                    )))
                })
                .unwrap();
            let connected = manager.connector_account_view(&binding, connector).await;
            assert_eq!(connected["state"], "connected");
            assert_eq!(connected["operations"][0]["label"], "Reconnect");
            assert_eq!(manager.generation(&binding).await, Some(generation));
            assert!(!connected.to_string().contains("private-connector-token"));
            manager.sign_out(&binding).await.unwrap();
            assert_eq!(
                manager.connector_account_view(&binding, connector).await["state"],
                "signed-out"
            );
            assert!(manager.generation(&binding).await.is_none());
        }
        manager.shutdown().await;
    }

    #[test]
    fn configured_credential_keys_scopes_and_callbacks_are_bound() {
        let binding = binding("test");
        assert!(binding.valid());
        let callback = binding.callback("http://127.0.0.1:4321").unwrap();
        assert!(callback.starts_with("http://127.0.0.1:4321/mcp/oauth/callback/"));
        for origin in [
            "https://127.0.0.1:4321",
            "https://127.0.0.1:443",
            "https://127.0.0.1",
            "https://[::1]:4321",
            "https://localhost:4321",
            "https://localhost",
        ] {
            let callback = Url::parse(&binding.callback(origin).unwrap()).unwrap();
            assert_eq!(callback.origin(), Url::parse(origin).unwrap().origin());
            assert!(callback.path().starts_with(CALLBACK_PREFIX));
        }
        for origin in [
            "http://127.0.0.1",
            "http://127.0.0.1:80",
            "http://localhost:4321",
            "http://example.com:4321",
            "https://example.com:4321",
            "https://localhost.example:4321",
            "https://localhost.:4321",
            "https://127.0.0.1.example:4321",
            "https://127.0.0.1:4321@example.com",
            "https://user:secret@127.0.0.1:4321",
            "https://127.0.0.1:4321 https://example.com",
            "https://127.0.0.1:4321/other",
            "https://127.0.0.1:4321/?code=x",
            "https://localhost:4321/#fragment",
            "http://127.0.0.1:4321/other",
            "http://127.0.0.1:4321/?code=x",
        ] {
            assert!(binding.callback(origin).is_none());
        }
        for value in [
            json!({"credentialKey":"other/key"}),
            json!({"credentialKey":"mcp-client/test","scope":"one  two"}),
            json!({"credentialKey":"mcp-client/test","authorizationTimeoutMs":0}),
        ] {
            assert!(!serde_json::from_value::<Config>(value).unwrap().valid());
        }
    }

    #[tokio::test]
    async fn configured_owners_are_unique_and_stale_cancellation_cannot_remove_an_attempt() {
        let profile = tempfile::tempdir().unwrap();
        let manager = Manager::new(
            Arc::new(super::super::super::credentials::Credentials::open(profile.path()).unwrap()),
            watch::channel(()).0,
        );
        let binding = binding("test");
        manager.reconcile(vec![binding.clone()]).await.unwrap();
        let started = manager
            .start(&binding, "http://127.0.0.1:4321")
            .await
            .unwrap();
        assert_eq!(
            manager
                .start(&binding, "http://127.0.0.1:4321")
                .await
                .unwrap()["id"],
            started["id"]
        );
        assert!(manager.cancel(&binding, Uuid::new_v4()).await.is_err());
        assert_eq!(
            manager.account_view(&binding).await["active"]["id"],
            started["id"]
        );
        assert!(manager
            .reconcile(vec![binding.clone(), binding.clone()])
            .await
            .is_err());
        manager
            .cancel(
                &binding,
                serde_json::from_value(started["id"].clone()).unwrap(),
            )
            .await
            .unwrap();
        assert!(manager.account_view(&binding).await.get("active").is_none());
        manager.reconcile(Vec::new()).await.unwrap();
        assert!(manager
            .start(&binding, "http://127.0.0.1:4321")
            .await
            .is_err());
        manager.shutdown().await;
    }
}
