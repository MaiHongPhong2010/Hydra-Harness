//! Lazy discovery and supervised invocation of enabled MCP servers.

use super::mcp_connectors::{self, ToolLoading};
use futures_util::{stream, StreamExt};
use process_wrap::tokio::{CommandWrap, KillOnDrop};
use reqwest::{header, redirect, Url};
use rmcp::{
    model::CallToolRequestParams,
    service::RunningService,
    transport::{
        streamable_http_client::StreamableHttpClientTransportConfig, StreamableHttpClientTransport,
        TokioChildProcess,
    },
    RoleClient, ServiceExt,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env, io,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::Duration,
};
use tokio::{
    process::Command,
    sync::{watch, Mutex},
    time::timeout,
};

#[path = "host_mcp_oauth.rs"]
pub(super) mod oauth;
#[path = "host_mcp_oauth_protocol.rs"]
mod oauth_protocol;
#[path = "host_mcp_oauth_transport.rs"]
mod oauth_transport;
#[path = "host_mcp_resource_runtime.rs"]
mod resource_runtime;

const MAX_MATCHES: usize = 6;
const MAX_PAGES: usize = 8;
const MAX_TOOL_BYTES: usize = 32 * 1024;
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_CALL_TIMEOUT_MS: u64 = 60_000;
pub(super) const NAMESPACE: &str = "mcp-servers";

pub(super) type Scope = Option<String>;
type SlotKey = (Owner, String);

#[derive(Clone, Default, Eq, Hash, PartialEq)]
enum Owner {
    #[default]
    Global,
    Workspace(String),
    Connector,
    Imported(String),
    External(String),
}

impl Owner {
    fn user(scope: &Scope) -> Self {
        scope.clone().map_or(Self::Global, Self::Workspace)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum ToolApproval {
    #[default]
    Ask,
    Allow,
    Deny,
}

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct PluginPolicy {
    #[serde(default)]
    pub default_tools_approval_mode: ToolApproval,
    #[serde(default)]
    pub tool_approval: BTreeMap<String, ToolApproval>,
}

type Client = RunningService<RoleClient, ()>;
pub(super) struct Runtime {
    profile: PathBuf,
    reload: Mutex<()>,
    slots: Mutex<HashMap<SlotKey, Arc<Slot>>>,
    settings: Arc<super::profile::Settings>,
    connectors: mcp_connectors::Config,
    pub(super) oauth: Arc<oauth::Manager>,
    oauth_watcher: StdMutex<Option<(watch::Sender<bool>, tokio::task::JoinHandle<()>)>>,
    imported_account_labels: StdMutex<BTreeMap<String, String>>,
}

struct Slot {
    server: Arc<Server>,
    client: Arc<Mutex<Option<Client>>>,
    retired: watch::Sender<bool>,
    tools: StdMutex<Vec<String>>,
    attempted: AtomicBool,
    connector_catalog: Mutex<Option<Vec<Tool>>>,
}

/// A discovered tool bound to the server definition that supplied its schema.
#[derive(Clone)]
pub(super) struct Tool {
    pub name: String,
    pub schema: Arc<Value>,
    raw_name: String,
    server: Arc<Server>,
}

pub(super) struct Discovery {
    pub tools: Vec<Tool>,
    pub unavailable_servers: usize,
}

pub(super) fn resource_servers(servers: &[Arc<Server>]) -> BTreeMap<String, Arc<Server>> {
    let mut bindings = BTreeMap::new();
    for server in servers {
        // Confined external bundles declare an allowlist of tool calls.
        if matches!(&server.owner, Owner::External(_)) {
            continue;
        }
        bindings
            .entry(server.name())
            .and_modify(|binding| *binding = None)
            .or_insert(Some(server));
    }
    bindings
        .into_iter()
        .filter_map(|(name, server)| Some((name.to_owned(), Arc::clone(server?))))
        .collect()
}

impl Tool {
    pub fn raw_name(&self) -> &str {
        &self.raw_name
    }
    pub fn available(&self, current: &[Arc<Server>]) -> bool {
        current
            .iter()
            .any(|server| Arc::ptr_eq(server, &self.server))
    }

    pub fn approval_reason(&self) -> String {
        match &self.server.transport {
            Transport::Confined { spec } => format!(
                "Allow one call to confined plugin {}{} with bundle SHA-256 {}?",
                spec.identity,
                if spec.windows_capabilities.is_empty() {
                    ""
                } else {
                    " (Windows registry access)"
                },
                spec.bundle_sha256
            ),
            _ => format!("Allow one call to MCP server {}?", self.server.name),
        }
    }

    pub fn approval(&self) -> ToolApproval {
        let Some(policy) = &self.server.policy else {
            return ToolApproval::Ask;
        };
        if matches!(&self.server.owner, Owner::External(_)) {
            return policy
                .tool_approval
                .get(&self.raw_name)
                .copied()
                .unwrap_or(ToolApproval::Ask);
        }
        let mut selected = None;
        // Conflicting raw and qualified keys cannot weaken a denial.
        for (raw, approval) in &policy.tool_approval {
            if raw != &self.name && qualified(&self.server.name, raw) != self.name {
                continue;
            }
            match approval {
                ToolApproval::Deny => return ToolApproval::Deny,
                ToolApproval::Ask => selected = Some(ToolApproval::Ask),
                ToolApproval::Allow if selected.is_none() => selected = Some(ToolApproval::Allow),
                _ => {}
            }
        }
        selected.unwrap_or(policy.default_tools_approval_mode)
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Server {
    name: String,
    #[serde(skip)]
    owner: Owner,
    #[serde(skip)]
    policy: Option<PluginPolicy>,
    #[serde(skip)]
    revision: String,
    #[serde(skip)]
    grant_id: Option<uuid::Uuid>,
    #[serde(skip)]
    connector: Option<(oauth::Connector, ToolLoading)>,
    #[serde(skip)]
    imported_label: Option<String>,
    #[serde(flatten)]
    transport: Transport,
    #[serde(default = "default_call_timeout")]
    tool_call_timeout_ms: u64,
}

impl Server {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn connector(&self) -> Option<(oauth::Connector, ToolLoading)> {
        self.connector
    }

    pub(super) fn oauth_binding(&self) -> Option<oauth::Binding> {
        match &self.transport {
            Transport::StreamableHttp {
                url,
                oauth: Some(config),
                ..
            } => Some(oauth::Binding::new(
                self.name.clone(),
                url.clone(),
                config.clone(),
            )),
            _ => None,
        }
    }

    fn connection_eq(&self, other: &Self) -> bool {
        self.owner == other.owner
            && self.name == other.name
            && self.transport == other.transport
            && self.revision == other.revision
            && self.grant_id == other.grant_id
            && self.tool_call_timeout_ms == other.tool_call_timeout_ms
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(tag = "transport", rename_all = "kebab-case")]
enum Transport {
    #[serde(skip)]
    Confined { spec: super::sandbox::Spec },
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default)]
        cwd: String,
    },
    StreamableHttp {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        #[serde(default, rename = "bearerTokenEnvVar", alias = "bearer_token_env_var")]
        bearer_token_env_var: Option<String>,
        #[serde(default)]
        oauth: Option<oauth::Config>,
    },
}

fn default_call_timeout() -> u64 {
    DEFAULT_CALL_TIMEOUT_MS
}

pub(super) fn rows(section: &Value) -> io::Result<Option<&[Value]>> {
    if !section.is_null() && !section.is_object() {
        return Err(invalid_settings());
    }
    section
        .get("servers")
        .map(|rows| {
            rows.as_array()
                .filter(|rows| rows.len() <= 50)
                .map(Vec::as_slice)
                .ok_or_else(invalid_settings)
        })
        .transpose()
}

pub(super) fn servers(rows: &[Value], scope: &Scope) -> io::Result<Vec<Server>> {
    if !unique_oauth_keys(rows) {
        return Err(invalid_settings());
    }
    let mut names = HashSet::new();
    let mut servers = Vec::new();
    for row in rows {
        match row.get("enabled") {
            None | Some(Value::Bool(false)) if row.is_object() => continue,
            Some(Value::Bool(true)) => {
                let server = definition(row, scope)?;
                if !names.insert(server.name.clone()) {
                    return Err(invalid_settings());
                }
                servers.push(server);
            }
            _ => return Err(invalid_settings()),
        }
    }
    Ok(servers)
}

pub(super) fn unique_oauth_keys(rows: &[Value]) -> bool {
    let mut keys = HashSet::new();
    rows.iter()
        .filter_map(|row| row["oauth"]["credentialKey"].as_str())
        .all(|key| keys.insert(key))
}

pub(super) fn definition(row: &Value, scope: &Scope) -> io::Result<Server> {
    if row["oauth"]["credentialKey"]
        .as_str()
        .is_some_and(imported_credential_key)
    {
        return Err(invalid_settings());
    }
    parse_definition(row, scope)
}

fn imported_credential_key(key: &str) -> bool {
    key.strip_prefix("mcp-client/plugin-")
        .is_some_and(|suffix| {
            suffix.len() == 64
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

fn parse_definition(row: &Value, scope: &Scope) -> io::Result<Server> {
    if !row.is_object() {
        return Err(invalid_settings());
    }
    let mut normalized = row.clone();
    if normalized.get("transport").is_none() {
        normalized["transport"] = json!("stdio");
    }
    let mut server: Server = serde_json::from_value(normalized).map_err(|_| invalid_settings())?;
    if !valid_name(&server.name) || !(1..=i32::MAX as u64).contains(&server.tool_call_timeout_ms) {
        return Err(invalid_settings());
    }
    server.owner = Owner::user(scope);
    match &mut server.transport {
        Transport::Confined { .. } => return Err(invalid_settings()),
        Transport::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            if row.get("oauth").is_some_and(|value| !value.is_null())
                || command.trim().is_empty()
                || command.contains('\0')
                || cwd.contains('\0')
                || args.len() > 64
                || args.iter().any(|arg| arg.contains('\0'))
                || !valid_entries(env)
                || env.keys().any(|key| key.contains(['=', '\0']))
                || env.values().any(|value| value.contains('\0'))
            {
                return Err(invalid_settings());
            }
            if let Some(root) = scope {
                if !Path::new(cwd).is_absolute() {
                    *cwd = Path::new(root)
                        .join(&cwd)
                        .into_os_string()
                        .into_string()
                        .map_err(|_| invalid_settings())?;
                }
            }
        }
        Transport::StreamableHttp {
            url,
            headers,
            bearer_token_env_var,
            oauth,
        } => {
            let address = endpoint(url).ok_or_else(invalid_settings)?;
            if !valid_entries(headers)
                || headers.keys().any(|name| header_name(name).is_none())
                || headers
                    .values()
                    .any(|value| header::HeaderValue::from_str(value).is_err())
                || bearer_token_env_var
                    .as_ref()
                    .is_some_and(|name| !super::credentials::valid_reference(name))
                || oauth.as_ref().is_some_and(|config| {
                    !config.valid()
                        || !oauth_endpoint(&address)
                        || bearer_token_env_var.is_some()
                        || headers
                            .keys()
                            .any(|name| name.eq_ignore_ascii_case("authorization"))
                })
            {
                return Err(invalid_settings());
            }
            if oauth.is_some() {
                *url = address.into();
            }
        }
    }
    Ok(server)
}

pub(super) fn registered_connector(
    vendor: oauth::Connector,
    loading: ToolLoading,
    url: &str,
) -> Server {
    let mut server = definition(
        &json!({
            "name":vendor.server_name(), "transport":"streamable-http", "url":url,
            "oauth":{"credentialKey":vendor.credential_key()}
        }),
        &None,
    )
    .expect("validated managed MCP connector");
    server.owner = Owner::Connector;
    server.connector = Some((vendor, loading));
    server
}

pub(super) fn imported(
    row: &Value,
    identity: &str,
    revision: &str,
    policy: PluginPolicy,
) -> io::Result<Server> {
    let mut server = parse_definition(row, &None)?;
    if server
        .oauth_binding()
        .is_some_and(|binding| !imported_credential_key(binding.key()))
    {
        return Err(invalid_settings());
    }
    server.owner = Owner::Imported(identity.to_owned());
    server.imported_label = row["pluginServerName"].as_str().map(|name| {
        format!(
            "{} · {name}",
            identity.split('@').next().unwrap_or(identity)
        )
    });
    server.policy = Some(policy);
    server.revision = revision.to_owned();
    Ok(server)
}

pub(super) fn external(
    name: String,
    identity: String,
    revision: String,
    spec: super::sandbox::Spec,
    tool_call_timeout_ms: u64,
    policy: PluginPolicy,
) -> Server {
    Server {
        name,
        owner: Owner::External(identity),
        policy: Some(policy),
        revision,
        grant_id: None,
        connector: None,
        imported_label: None,
        transport: Transport::Confined { spec },
        tool_call_timeout_ms,
    }
}

fn valid_entries(values: &BTreeMap<String, String>) -> bool {
    values
        .iter()
        .all(|(key, value)| !key.trim().is_empty() && value.len() <= 4_096)
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && name.bytes().all(name_char)
}

pub(super) fn invalid_settings() -> io::Error {
    io::Error::other("invalid MCP server settings")
}

impl Runtime {
    pub fn new(
        profile: PathBuf,
        settings: Arc<super::profile::Settings>,
        credentials: Arc<super::credentials::Credentials>,
        connectors: mcp_connectors::Config,
        account_changes: watch::Sender<()>,
    ) -> io::Result<Self> {
        if !connectors.is_empty() {
            connectors.check_rows(&settings.mcp_rows()?)?;
        }
        Ok(Self {
            profile,
            reload: Mutex::new(()),
            slots: Mutex::new(HashMap::new()),
            settings,
            connectors,
            oauth: oauth::Manager::new(credentials, account_changes),
            oauth_watcher: StdMutex::new(None),
            imported_account_labels: StdMutex::new(BTreeMap::new()),
        })
    }

    pub fn connectors(&self) -> &mcp_connectors::Config {
        &self.connectors
    }

    fn observe_imported_account_labels(&self, servers: &[Server]) {
        *self.imported_account_labels.lock().unwrap() = servers
            .iter()
            .filter_map(|server| Some((server.name.clone(), server.imported_label.clone()?)))
            .collect();
    }

    /// Project imported account provenance over the shared resource-bound authorization state.
    pub async fn account_view(&self, binding: &oauth::Binding) -> Value {
        let mut view = self.oauth.account_view(binding).await;
        if let Some(label) = self
            .imported_account_labels
            .lock()
            .unwrap()
            .get(binding.name())
        {
            view["title"] = json!(label);
            view["hint"] = json!("MCP account supplied by an installed plugin");
        }
        view
    }

    /// Return observed authorization without exposing a grant or an authorization link.
    pub async fn imported_authentication(&self, server: &Server) -> &'static str {
        let Some(binding) = server.oauth_binding() else {
            return match &server.transport {
                Transport::Stdio { .. } => "not-applicable",
                _ => "unknown",
            };
        };
        let view = self.oauth.account_view(&binding).await;
        if view["active"].is_object() {
            return "connecting";
        }
        match view["state"].as_str() {
            Some("connected") => "connected",
            Some("disconnected") => "reconnect",
            _ => "required",
        }
    }

    pub fn watch_oauth(self: &Arc<Self>) {
        let Ok(executor) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let runtime = Arc::downgrade(self);
        let mut changes = self.oauth.subscribe();
        let (stop, stopped) = watch::channel(false);
        let mut initial = !self.connectors.is_empty();
        let task = executor.spawn(async move {
            let mut stopped = stopped;
            loop {
                if !initial {
                    tokio::select! {
                        _ = stopped.wait_for(|stop| *stop) => return,
                        notice = changes.changed() => if notice.is_err() { return },
                    }
                }
                let Some(runtime) = runtime.upgrade() else {
                    return;
                };
                let connectors = {
                    let _reload = runtime.reload.lock().await;
                    if initial {
                        let _ = runtime.refresh_oauth().await;
                        initial = false;
                    }
                    runtime.retire_stale_oauth().await;
                    runtime
                        .sync_connectors(runtime.connectors.definitions())
                        .await
                };
                let eager: Vec<_> = connectors
                    .into_iter()
                    .filter(|server| {
                        server
                            .connector()
                            .is_some_and(|(_, loading)| loading == ToolLoading::Eager)
                    })
                    .collect();
                if !eager.is_empty() {
                    runtime.connector_catalog(&eager, &stopped).await;
                }
            }
        });
        *self.oauth_watcher.lock().unwrap() = Some((stop, task));
    }

    pub async fn oauth_bindings(&self) -> io::Result<Vec<oauth::Binding>> {
        let _reload = self.reload.lock().await;
        let bindings = self.refresh_oauth().await;
        self.retire_stale_oauth().await;
        bindings
    }

    async fn refresh_oauth(&self) -> io::Result<Vec<oauth::Binding>> {
        let settings = Arc::clone(&self.settings);
        let connectors = self.connectors.clone();
        let profile = self.profile.clone();
        let current = tokio::task::spawn_blocking(move || {
            let mut servers = super::mcp_config::effective(&settings, &None, &connectors)?;
            servers.extend(connectors.definitions());
            servers.extend(super::imported::Catalog::read(&profile)?.servers()?);
            Ok::<_, io::Error>(servers)
        })
        .await?;
        if let Ok(servers) = &current {
            self.observe_imported_account_labels(servers);
        }
        let bindings: Vec<_> = current
            .as_ref()
            .into_iter()
            .flatten()
            .filter_map(Server::oauth_binding)
            .collect();
        let result = bindings.clone();
        self.oauth
            .reconcile(bindings)
            .await
            .map_err(io::Error::other)?;
        current.map(|_| result)
    }

    pub async fn refresh(
        &self,
        load: impl FnOnce() -> io::Result<(Scope, io::Result<Vec<Server>>)> + Send + 'static,
    ) -> io::Result<Vec<Arc<Server>>> {
        // Publish file reads in order, so an older snapshot cannot restore a retired definition.
        let _reload = self.reload.lock().await;
        let (scope, current) = tokio::task::spawn_blocking(load).await??;
        let registered = self.connectors.definitions();
        if scope.is_none() {
            let profile = self.profile.clone();
            let imported = tokio::task::spawn_blocking(move || {
                super::imported::Catalog::read(&profile)?.servers()
            })
            .await??;
            self.observe_imported_account_labels(&imported);
            let bindings = current
                .as_ref()
                .into_iter()
                .flatten()
                .chain(&registered)
                .chain(&imported)
                .filter_map(Server::oauth_binding)
                .collect();
            self.oauth
                .reconcile(bindings)
                .await
                .map_err(io::Error::other)?;
        } else {
            // Scratch and workspace rows can select a profile grant only by its exact binding.
            let _ = self.refresh_oauth().await;
        }
        self.retire_stale_oauth().await;
        match current {
            Ok(mut current) => {
                for server in &mut current {
                    if let Some(binding) = server.oauth_binding() {
                        server.grant_id = self.oauth.generation(&binding).await;
                    }
                }
                let mut active = self.reconcile(&scope, current).await;
                active.extend(self.sync_connectors(registered).await);
                Ok(active)
            }
            Err(error) => {
                self.reconcile(&scope, Vec::new()).await;
                Err(error)
            }
        }
    }

    async fn sync_connectors(&self, mut registered: Vec<Server>) -> Vec<Arc<Server>> {
        for server in &mut registered {
            let binding = server
                .oauth_binding()
                .expect("named MCP connector has OAuth");
            server.grant_id = self.oauth.generation(&binding).await;
        }
        self.reconcile_where(|server| server.owner == Owner::Connector, registered)
            .await
    }

    pub async fn shutdown(&self) {
        let watcher = self.oauth_watcher.lock().unwrap().take();
        if let Some((stop, watcher)) = watcher {
            stop.send_replace(true);
            let _ = watcher.await;
        }
        let _reload = self.reload.lock().await;
        self.oauth.shutdown().await;
        let retired = self
            .slots
            .lock()
            .await
            .drain()
            .map(|(_, slot)| slot)
            .collect();
        close_slots(retired).await;
    }

    pub async fn retire(&self, scope: &Scope) {
        let _reload = self.reload.lock().await;
        self.reconcile(scope, Vec::new()).await;
    }

    pub async fn retire_oauth(&self, binding: &oauth::Binding) {
        let _reload = self.reload.lock().await;
        self.reconcile_where(
            |server| server.oauth_binding().as_ref() == Some(binding),
            Vec::new(),
        )
        .await;
    }

    pub async fn retry_oauth(&self, binding: &oauth::Binding) -> Result<(), &'static str> {
        if self.oauth.generation(binding).await.is_none() {
            return Err("Connect to the MCP server before retrying.");
        }
        self.retire_oauth(binding).await;
        let settings = Arc::clone(&self.settings);
        let connectors = self.connectors.clone();
        let mut servers = self
            .refresh(move || {
                Ok((
                    None,
                    super::mcp_config::effective(&settings, &None, &connectors),
                ))
            })
            .await
            .map_err(|_| "Unable to load MCP server settings.")?;
        let profile = self.profile.clone();
        let (_, imported) = self
            .refresh_imported(move || {
                Ok(((), super::imported::Catalog::read(&profile)?.servers()?))
            })
            .await
            .map_err(|_| "Unable to load imported MCP servers.")?;
        servers.extend(imported);
        let server = servers
            .into_iter()
            .find(|server| server.oauth_binding().as_ref() == Some(binding))
            .ok_or("MCP server settings changed.")?;
        let (_signal, cancel) = watch::channel(false);
        if server.connector().is_some() {
            return if self.connector_catalog(&[server], &cancel).await.is_empty() {
                Err("Unable to list MCP tools")
            } else {
                Ok(())
            };
        }
        self.discover(server, &cancel).await.map(|_| ())
    }

    async fn retire_stale_oauth(&self) {
        let servers: Vec<_> = self
            .slots
            .lock()
            .await
            .values()
            .filter_map(|slot| Some((Arc::clone(&slot.server), slot.server.oauth_binding()?)))
            .collect();
        let mut stale = Vec::new();
        for (server, binding) in servers {
            if server.grant_id != self.oauth.generation(&binding).await {
                stale.push(server);
            }
        }
        if !stale.is_empty() {
            self.reconcile_where(
                |server| stale.iter().any(|old| std::ptr::eq(old.as_ref(), server)),
                Vec::new(),
            )
            .await;
        }
    }

    pub async fn refresh_imported<T: Send + 'static>(
        &self,
        load: impl FnOnce() -> io::Result<(T, Vec<Server>)> + Send + 'static,
    ) -> io::Result<(T, Vec<Arc<Server>>)> {
        let _reload = self.reload.lock().await;
        let loaded = tokio::task::spawn_blocking(load)
            .await?
            .and_then(|(value, servers)| {
                self.connectors
                    .check_names(servers.iter().map(Server::name))?;
                Ok((value, servers))
            });
        match loaded {
            Ok((value, mut servers)) => {
                self.observe_imported_account_labels(&servers);
                let settings = Arc::clone(&self.settings);
                let connectors = self.connectors.clone();
                let profile = tokio::task::spawn_blocking(move || {
                    let mut servers = super::mcp_config::effective(&settings, &None, &connectors)?;
                    servers.extend(connectors.definitions());
                    Ok::<_, io::Error>(servers)
                })
                .await??;
                let bindings = profile
                    .iter()
                    .chain(&servers)
                    .filter_map(Server::oauth_binding)
                    .collect();
                self.oauth
                    .reconcile(bindings)
                    .await
                    .map_err(io::Error::other)?;
                self.retire_stale_oauth().await;
                for server in &mut servers {
                    if let Some(binding) = server.oauth_binding() {
                        server.grant_id = self.oauth.generation(&binding).await;
                    }
                }
                Ok((
                    value,
                    self.reconcile_where(
                        |server| matches!(server.owner, Owner::Imported(_)),
                        servers,
                    )
                    .await,
                ))
            }
            Err(error) => {
                self.reconcile_where(
                    |server| matches!(server.owner, Owner::Imported(_)),
                    Vec::new(),
                )
                .await;
                Err(error)
            }
        }
    }

    pub async fn prime(&self, servers: Vec<Arc<Server>>) {
        let (_signal, cancel) = watch::channel(false);
        stream::iter(servers)
            .for_each_concurrent(4, |server| {
                let cancel = cancel.clone();
                async move {
                    let _ = self.discover(server, &cancel).await;
                }
            })
            .await;
    }

    pub async fn refresh_external(
        &self,
        profile: std::path::PathBuf,
    ) -> io::Result<Vec<Arc<Server>>> {
        let _reload = self.reload.lock().await;
        let loaded = tokio::task::spawn_blocking(move || super::external::scan(&profile))
            .await?
            .and_then(|servers| {
                self.connectors
                    .check_names(servers.iter().map(Server::name))?;
                Ok(servers)
            });
        match loaded {
            Ok(servers) => Ok(self
                .reconcile_where(|server| matches!(server.owner, Owner::External(_)), servers)
                .await),
            Err(error) => {
                self.reconcile_where(
                    |server| matches!(server.owner, Owner::External(_)),
                    Vec::new(),
                )
                .await;
                Err(error)
            }
        }
    }

    pub async fn scopes(&self) -> Vec<Scope> {
        self.slots
            .lock()
            .await
            .keys()
            .filter_map(|(owner, _)| match owner {
                Owner::Global => Some(None),
                Owner::Workspace(root) => Some(Some(root.clone())),
                Owner::Connector | Owner::Imported(_) | Owner::External(_) => None,
            })
            .collect::<HashSet<_>>()
            .into_iter()
            .collect()
    }

    async fn reconcile(&self, scope: &Scope, current: Vec<Server>) -> Vec<Arc<Server>> {
        let owner = Owner::user(scope);
        self.reconcile_where(|server| server.owner == owner, current)
            .await
    }

    async fn reconcile_where(
        &self,
        owns: impl Fn(&Server) -> bool,
        current: Vec<Server>,
    ) -> Vec<Arc<Server>> {
        let mut retired = Vec::new();
        let active = {
            let mut slots = self.slots.lock().await;
            let mut reusable = HashMap::new();
            slots.retain(|_, slot| {
                let keep = !owns(&slot.server) || current.contains(slot.server.as_ref());
                if !keep {
                    slot.retired.send_replace(true);
                    // An idle connection can retain its process while its policy instance is revoked.
                    if current.iter().any(|server| {
                        server.oauth_binding().is_none() && server.connection_eq(&slot.server)
                    }) && slot.client.try_lock().is_ok()
                    {
                        reusable.insert(
                            (slot.server.owner.clone(), slot.server.name.clone()),
                            Arc::clone(slot),
                        );
                    } else {
                        retired.push(Arc::clone(slot));
                    }
                }
                keep
            });
            current
                .into_iter()
                .map(|server| {
                    let key = (server.owner.clone(), server.name.clone());
                    let slot = slots.entry(key.clone()).or_insert_with(|| {
                        let previous = reusable.remove(&key);
                        Arc::new(Slot {
                            server: Arc::new(server),
                            client: previous
                                .as_ref()
                                .map_or_else(Arc::default, |slot| Arc::clone(&slot.client)),
                            retired: watch::channel(false).0,
                            tools: StdMutex::new(
                                previous.as_ref().map_or_else(Vec::new, |slot| {
                                    slot.tools.lock().unwrap().clone()
                                }),
                            ),
                            attempted: AtomicBool::new(
                                previous
                                    .as_ref()
                                    .is_some_and(|slot| slot.attempted.load(Ordering::Relaxed)),
                            ),
                            connector_catalog: Mutex::new(None),
                        })
                    });
                    Arc::clone(&slot.server)
                })
                .collect()
        };
        close_slots(retired).await;
        active
    }

    pub async fn status(&self, server: &Server) -> (&'static str, Vec<String>) {
        let slots = self.slots.lock().await;
        let Some(slot) = slots
            .get(&(server.owner.clone(), server.name.clone()))
            .filter(|slot| {
                slot.server.as_ref() == server
                    || server.oauth_binding().is_some_and(|binding| {
                        slot.server.oauth_binding().as_ref() == Some(&binding)
                    })
            })
        else {
            return ("stopped", Vec::new());
        };
        let tools = slot.tools.lock().unwrap().clone();
        let started = slot.client.try_lock().map_or(!tools.is_empty(), |client| {
            client.as_ref().is_some_and(|client| !client.is_closed())
        });
        if started {
            ("started", tools)
        } else {
            ("stopped", Vec::new())
        }
    }

    pub async fn imported_status(&self, server: &Server) -> (&'static str, Vec<String>) {
        let (status, tools) = self.status(server).await;
        if status == "started" {
            return ("started", tools);
        }
        let attempted = self
            .slots
            .lock()
            .await
            .get(&(server.owner.clone(), server.name.clone()))
            .filter(|slot| slot.server.as_ref() == server)
            .is_some_and(|slot| slot.attempted.load(Ordering::Relaxed));
        (if attempted { "failed" } else { "not-started" }, tools)
    }

    pub async fn search(
        &self,
        servers: Vec<Arc<Server>>,
        query: &str,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Discovery, &'static str> {
        let query = query.trim().to_lowercase();
        let mut matches = Vec::new();
        let mut names = HashSet::new();
        let mut ambiguous = HashSet::new();
        let mut sources = stream::iter(servers)
            .map(|server| self.discover(server, cancel))
            .buffered(4);
        let mut unavailable = 0;
        while let Some(result) = sources.next().await {
            let Ok(tools) = result else {
                unavailable += 1;
                continue;
            };
            for tool in tools {
                if !names.insert(tool.name.clone()) {
                    ambiguous.insert(tool.name.clone());
                }
                let label = tool.name.to_ascii_lowercase();
                let description = tool.schema["description"].as_str().unwrap_or_default();
                let document = format!("{label} {}", description.to_lowercase());
                if query.split_whitespace().all(|word| document.contains(word)) {
                    let rank = if label.contains(&query) { 0 } else { 1 };
                    matches.push((rank, tool));
                }
            }
        }
        if *cancel.borrow() {
            return Err("Tool search canceled");
        }
        matches.retain(|(_, tool)| !ambiguous.contains(&tool.name));
        matches.sort_by(|a, b| (a.0, &a.1.name).cmp(&(b.0, &b.1.name)));
        let tools = matches
            .into_iter()
            .take(MAX_MATCHES)
            .map(|(_, tool)| tool)
            .collect();
        Ok(Discovery {
            tools,
            unavailable_servers: unavailable,
        })
    }

    pub async fn call(
        &self,
        current: &[Arc<Server>],
        tool: &Tool,
        arguments: &str,
        cancel: &watch::Receiver<bool>,
        image_response_limit: usize,
    ) -> Result<Value, &'static str> {
        if !tool.available(current) {
            return Err("MCP server settings changed. Search for the tool again.");
        }
        let arguments = serde_json::from_str(arguments)
            .map_err(|_| "MCP tool arguments must be a JSON object")?;
        let deadline = Duration::from_millis(tool.server.tool_call_timeout_ms);
        let slot = self.slot(&tool.server).await?;
        let mut retired = slot.retired.subscribe();
        let mut client = connect(&slot, &self.oauth, cancel, &mut retired).await?;
        let service = client.as_ref().expect("the slot has a live client");
        let request = CallToolRequestParams::new(tool.raw_name.clone()).with_arguments(arguments);
        let result = cancellable(cancel, &mut retired, deadline, service.call_tool(request)).await;
        let result = match result {
            Ok(Ok(result)) => result,
            _ => {
                close(&mut client).await;
                return Err("MCP tool failed, timed out or was canceled");
            }
        };
        let value = serde_json::to_value(result).map_err(|_| "Cannot encode MCP tool result")?;
        let images = value["content"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["type"] == "image"));
        let limit = if images {
            image_response_limit
        } else {
            MAX_TOOL_BYTES
        };
        if value.to_string().len() > limit {
            return Err("MCP tool result exceeds the Host limit");
        }
        Ok(value)
    }

    pub async fn revocation(&self, tool: &Tool) -> Result<watch::Receiver<bool>, &'static str> {
        Ok(self.slot(&tool.server).await?.retired.subscribe())
    }

    async fn discover(
        &self,
        server: Arc<Server>,
        cancel: &watch::Receiver<bool>,
    ) -> Result<Vec<Tool>, &'static str> {
        let slot = self.slot(&server).await?;
        let mut retired = slot.retired.subscribe();
        let mut client = connect(&slot, &self.oauth, cancel, &mut retired).await?;
        let service = client.as_ref().expect("the slot has a live client");
        let response = cancellable(
            cancel,
            &mut retired,
            DISCOVERY_TIMEOUT,
            service.list_all_tools_with_max_pages(MAX_PAGES),
        )
        .await;
        let entries = match response {
            Ok(Ok(entries)) => entries,
            _ => {
                close(&mut client).await;
                return Err("Unable to list MCP tools");
            }
        };
        let mut names = HashSet::new();
        let mut tools = Vec::new();
        for entry in entries.items {
            let raw_name = entry.name.into_owned();
            let name = qualified(&server.name, &raw_name);
            if server
                .connector
                .is_some_and(|(_, loading)| loading == ToolLoading::OnDemand)
                && name == qualified(&server.name, "load_tools")
            {
                return Err("MCP server uses its reserved connector loader name");
            }
            if !names.insert(name.clone()) {
                return Err("Duplicate MCP tool name");
            }
            let description: String = entry
                .description
                .unwrap_or_default()
                .chars()
                .take(1024)
                .collect();
            let schema =
                json!({"name":name,"description":description,"parameters":entry.input_schema});
            if schema.to_string().len() <= MAX_TOOL_BYTES {
                tools.push(Tool {
                    name,
                    schema: Arc::new(schema),
                    raw_name,
                    server: Arc::clone(&server),
                });
            }
        }
        *slot.tools.lock().unwrap() = tools.iter().map(|tool| tool.name.clone()).collect();
        Ok(tools)
    }

    async fn slot(&self, server: &Arc<Server>) -> Result<Arc<Slot>, &'static str> {
        self.slots
            .lock()
            .await
            .get(&(server.owner.clone(), server.name.clone()))
            .filter(|slot| Arc::ptr_eq(&slot.server, server))
            .cloned()
            .ok_or("MCP server settings changed. Search for the tool again.")
    }

    /// Read the registered tools once per connected grant generation.
    pub async fn connector_catalog(
        &self,
        servers: &[Arc<Server>],
        cancel: &watch::Receiver<bool>,
    ) -> Vec<(Arc<Server>, Vec<Tool>)> {
        let granted: Vec<_> = servers
            .iter()
            .filter(|server| server.connector.is_some() && server.grant_id.is_some())
            .cloned()
            .collect();
        stream::iter(granted)
            .map(|server| async move {
                let slot = self.slot(&server).await.ok()?;
                let mut catalog = slot.connector_catalog.lock().await;
                let connected = slot.client.try_lock().map_or(true, |client| {
                    client.as_ref().is_some_and(|client| !client.is_closed())
                });
                if catalog.is_none() || !connected {
                    *catalog = Some(self.discover(Arc::clone(&server), cancel).await.ok()?);
                }
                Some((server, catalog.as_ref()?.clone()))
            })
            .buffered(4)
            .filter_map(|entry| async { entry })
            .collect()
            .await
    }
}

async fn close_slots(slots: Vec<Arc<Slot>>) {
    for slot in &slots {
        slot.retired.send_replace(true);
    }
    stream::iter(slots)
        .for_each_concurrent(4, |slot| async move {
            close(&mut *slot.client.lock().await).await;
        })
        .await;
}

fn endpoint(url: &str) -> Option<Url> {
    Url::parse(url).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && url.host().is_some()
    })
}

fn oauth_endpoint(url: &Url) -> bool {
    url.scheme() == "https"
        || url
            .host_str()
            .map(|host| host.trim_matches(['[', ']']))
            .and_then(|host| host.parse::<std::net::IpAddr>().ok())
            .is_some_and(|host| host.is_loopback())
}

pub(super) fn managed_endpoint(url: &str) -> Option<String> {
    endpoint(url).filter(oauth_endpoint).map(Into::into)
}

fn header_name(name: &str) -> Option<header::HeaderName> {
    header::HeaderName::from_bytes(name.as_bytes())
        .ok()
        .filter(|name| {
            !matches!(
                name.as_str(),
                "host"
                    | "content-length"
                    | "transfer-encoding"
                    | "connection"
                    | "mcp-session-id"
                    | "mcp-protocol-version"
                    | "accept"
                    | "content-type"
            )
        })
}

async fn connect<'a>(
    slot: &'a Slot,
    oauth: &Arc<oauth::Manager>,
    cancel: &watch::Receiver<bool>,
    retired: &mut watch::Receiver<bool>,
) -> Result<tokio::sync::MutexGuard<'a, Option<Client>>, &'static str> {
    let mut client = cancellable(cancel, retired, DISCOVERY_TIMEOUT, slot.client.lock()).await?;
    if client.as_ref().is_none_or(|client| client.is_closed()) {
        slot.attempted.store(true, Ordering::Relaxed);
        *client = Some(
            cancellable(
                cancel,
                retired,
                DISCOVERY_TIMEOUT,
                open(&slot.server, oauth),
            )
            .await??,
        );
    }
    Ok(client)
}

async fn open(server: &Server, manager: &Arc<oauth::Manager>) -> Result<Client, &'static str> {
    let failure = "Unable to connect to MCP server";
    match &server.transport {
        Transport::Confined { spec } => {
            let mut command =
                CommandWrap::from(super::sandbox::command(spec).map_err(|_| failure)?);
            #[cfg(windows)]
            command
                .wrap(process_wrap::tokio::CreationFlags(0x0800_0000))
                .wrap(process_wrap::tokio::JobObject);
            command.wrap(KillOnDrop);
            let (transport, _) = TokioChildProcess::builder(command)
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| failure)?;
            ().serve(transport).await.map_err(|_| failure)
        }
        Transport::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            if command.trim().is_empty() {
                return Err(failure);
            }
            let program = executable(command, cwd).map_err(|_| failure)?;
            let mut command = Command::new(program);
            command.args(args);
            for (name, _) in env::vars_os() {
                if let Some(name_text) = name.to_str() {
                    let name_upper = name_text.to_ascii_uppercase();
                    if name_upper.starts_with("HYDRA_")
                        || ["KEY", "PASSWORD", "SECRET", "TOKEN"]
                            .iter()
                            .any(|part| name_upper.contains(part))
                    {
                        command.env_remove(name);
                    }
                }
            }
            command.envs(env);
            if !cwd.is_empty() {
                command.current_dir(Path::new(cwd));
            }
            let mut command = CommandWrap::from(command);
            #[cfg(windows)]
            command
                .wrap(process_wrap::tokio::CreationFlags(0x0800_0000))
                .wrap(process_wrap::tokio::JobObject);
            #[cfg(unix)]
            command.wrap(process_wrap::tokio::ProcessGroup::leader());
            command.wrap(KillOnDrop);
            let (transport, _) = TokioChildProcess::builder(command)
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| failure)?;
            ().serve(transport).await.map_err(|_| failure)
        }
        Transport::StreamableHttp {
            url,
            headers,
            bearer_token_env_var,
            ..
        } => {
            let endpoint = endpoint(url).ok_or(failure)?;
            let mut config = StreamableHttpClientTransportConfig::with_uri(endpoint.as_str());
            for (name, value) in headers {
                let name = header_name(name).ok_or(failure)?;
                let mut value = header::HeaderValue::from_str(value).map_err(|_| failure)?;
                value.set_sensitive(true);
                config.custom_headers.insert(name, value);
            }
            if let Some(name) = bearer_token_env_var {
                let token = env::var(name)
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or(failure)?;
                let mut value = header::HeaderValue::from_str(&format!("Bearer {token}"))
                    .map_err(|_| failure)?;
                value.set_sensitive(true);
                config.custom_headers.insert(header::AUTHORIZATION, value);
            }
            config.max_sse_event_size = MAX_RESPONSE_BYTES;
            config.max_json_response_size = MAX_RESPONSE_BYTES;
            config.reinit_on_expired_session = false;
            if let Some(binding) = server.oauth_binding() {
                let generation = server.grant_id.ok_or("MCP server requires authorization")?;
                let http = oauth_protocol::resource_http(&endpoint, DISCOVERY_TIMEOUT).await?;
                let client =
                    oauth_transport::Client::new(http, Arc::clone(manager), binding, generation);
                let transport = StreamableHttpClientTransport::with_client(client, config);
                return ().serve(transport).await.map_err(|_| failure);
            }
            let http = reqwest::Client::builder()
                .redirect(redirect::Policy::none())
                .no_proxy()
                .build()
                .map_err(|_| failure)?;
            let transport = StreamableHttpClientTransport::with_client(http, config);
            ().serve(transport).await.map_err(|_| failure)
        }
    }
}

async fn close(slot: &mut Option<Client>) {
    if let Some(mut service) = slot.take() {
        // The SDK closes stdio and awaits child shutdown, including termination on timeout.
        let _ = service.close().await;
    }
}

// Windows resolves a relative executable before applying Command's current_dir.
fn executable(command: &str, cwd: &str) -> io::Result<PathBuf> {
    let program = Path::new(command);
    if program.components().count() <= 1
        || program
            .components()
            .any(|part| matches!(part, Component::Prefix(_) | Component::RootDir))
    {
        return Ok(program.to_path_buf());
    }
    let directory = if cwd.is_empty() {
        env::current_dir()?
    } else {
        std::fs::canonicalize(cwd)?
    };
    let mut resolved = PathBuf::new();
    for part in directory.join(program).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            _ => resolved.push(part.as_os_str()),
        }
    }
    Ok(resolved)
}

async fn cancellable<T>(
    cancel: &watch::Receiver<bool>,
    retired: &mut watch::Receiver<bool>,
    deadline: Duration,
    operation: impl std::future::Future<Output = T>,
) -> Result<T, &'static str> {
    let mut cancel = cancel.clone();
    tokio::select! {
        biased;
        _ = cancel.wait_for(|cancelled| *cancelled) => Err("MCP operation canceled"),
        _ = retired.wait_for(|retired| *retired) => Err("MCP server retired"),
        result = timeout(deadline, operation) => result.map_err(|_| "MCP operation timed out"),
    }
}

fn name_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

pub(super) fn qualified(server: &str, raw_name: &str) -> String {
    let joined = format!("mcp__{server}__{raw_name}");
    let normalized: String = joined
        .encode_utf16()
        .map(|code| {
            u8::try_from(code)
                .ok()
                .filter(|byte| name_char(*byte))
                .map_or('_', char::from)
        })
        .collect();
    if normalized == joined && normalized.len() <= 64 {
        return normalized;
    }
    let hash = Sha256::digest(format!("{server}\0{raw_name}"));
    let hash: String = hash[..6].iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}_{hash}", &normalized[..normalized.len().min(51)])
}

#[cfg(test)]
mod imported_oauth_tests {
    use super::*;

    fn row(key: &str) -> Value {
        json!({"name":"p0123456789-0123456789","transport":"streamable-http",
            "url":"http://127.0.0.1:17171/mcp", "pluginServerName":"figma",
            "oauth":{"credentialKey":key}})
    }

    #[test]
    fn profile_and_workspace_definitions_cannot_claim_a_plugin_grant() {
        let key = format!("mcp-client/plugin-{}", "a".repeat(64));
        assert!(definition(&row(&key), &None).is_err());
        assert!(definition(&row(&key), &Some("/workspace".into())).is_err());
        let imported = imported(
            &row(&key),
            "design@source",
            "revision",
            PluginPolicy::default(),
        )
        .unwrap();
        assert_eq!(imported.oauth_binding().unwrap().key(), key);
        assert_eq!(imported.imported_label.as_deref(), Some("design · figma"));
    }

    #[test]
    fn ordinary_existing_keys_remain_valid_and_cannot_be_used_by_plugins() {
        for key in [
            "mcp-client/plugin-personal",
            "mcp-client/plugin-",
            "mcp-client/personal",
        ] {
            assert!(definition(&row(key), &None).is_ok(), "{key}");
            assert!(imported(
                &row(key),
                "design@source",
                "revision",
                PluginPolicy::default()
            )
            .is_err());
        }
    }

    #[test]
    fn imported_grants_remain_bound_to_the_endpoint_and_options() {
        let key = format!("mcp-client/plugin-{}", "b".repeat(64));
        let configured = row(&key);
        let original = imported(
            &configured,
            "design@source",
            "revision",
            PluginPolicy::default(),
        )
        .unwrap()
        .oauth_binding()
        .unwrap();
        for (field, value) in [
            ("endpoint", json!("http://127.0.0.1:17172/mcp")),
            ("scope", json!("files.write")),
            ("clientId", json!("different-client")),
        ] {
            let mut changed = configured.clone();
            if field == "endpoint" {
                changed["url"] = value;
            } else {
                changed["oauth"][field] = value;
            }
            let changed = imported(
                &changed,
                "design@source",
                "revision",
                PluginPolicy::default(),
            )
            .unwrap()
            .oauth_binding()
            .unwrap();
            assert!(original != changed, "{field}");
        }
    }
}
