//! Compile explicit Host and Agent graphs without evaluating code or admitting runtime effects.

use serde::Serialize;
use serde_json::{json, Map, Number, Value};
use std::collections::{BTreeMap, BTreeSet};

use super::{
    code,
    migration::{ResolvedEntry, ResolvedGraph, SourceLocation},
    migration_yaml::Node,
    native_plugins::Id,
    profile,
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Platform {
    Windows,
    Linux,
    Macos,
}

pub(super) struct Deployment {
    pub default_model: profile::Selection,
    pub platform: Platform,
    /// Exact modules supplied by the verified frontend artifact.
    pub sealed_client_modules: BTreeSet<String>,
    /// Compiled providers whose required transport is present, including the Browser bridge.
    pub available_providers: BTreeSet<Id>,
}

pub(super) struct Analysis {
    pub plan: Option<CompiledComposition>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Diagnostic {
    pub code: &'static str,
    pub scope: String,
    pub entry_key: Option<usize>,
    pub source: Option<String>,
    pub row: Option<usize>,
}

#[derive(Clone)]
pub(super) struct CompiledComposition {
    pub host: HostPlan,
    pub agents: BTreeMap<String, AgentPlan>,
    pub client: ClientArtifactPlan,
    pub provenance: Vec<EntryProvenance>,
}

#[derive(Clone, Default)]
pub(super) struct HostPlan {
    pub providers: BTreeSet<Id>,
    pub settings: Map<String, Value>,
    /// Only declared bindings authorize fresh or resumed delegation; configuration defaults do not.
    pub subagent_providers: BTreeMap<String, super::subagents::ProviderKind>,
    pub report_setup: bool,
}

#[derive(Clone)]
pub(super) struct AgentPlan {
    pub presentation: code::Mode,
    pub persona: Option<super::persona::Config>,
    pub persistent_shell: Option<super::shell::PersistentConfig>,
    /// Selected request-clock contribution, independent of the Agent's tool selection.
    pub time_context: bool,
    /// Localized input metadata selected for this Agent's admitted human messages.
    pub latest_reminder: Option<super::latest_reminder::Config>,
    /// Independently configured compaction selected by this Agent's composition.
    pub scoped_compaction: Option<super::compaction::Config>,
    /// Explicit budgets for this Agent. A selected pruner without overrides uses live Host settings.
    pub scoped_pruner: Option<super::pruner::Config>,
    /// Exact static registrations; aliases never grant an unselected sibling registration.
    pub tools: BTreeMap<String, super::tools::Registration>,
    /// Effective private sections, including collision-free names for unselected native slots.
    pub settings: Map<String, Value>,
    pub required_providers: BTreeSet<Id>,
    /// Searchable sources; the runtime still requires explicit capability loading before dispatch.
    pub deferred_providers: BTreeSet<Id>,
}

#[derive(Clone, Default)]
pub(super) struct ClientArtifactPlan {
    pub modules: BTreeSet<String>,
}

#[derive(Clone)]
pub(super) struct EntryProvenance {
    pub scope: String,
    pub key: usize,
    pub source: String,
    pub row: usize,
    pub updates: Vec<SourceLocation>,
}

/// Analyze complete Host and per-preset graphs. Any refusal leaves no executable plan.
pub(super) fn analyze(
    host: &ResolvedGraph,
    agents: &BTreeMap<String, ResolvedGraph>,
    deployment: &Deployment,
) -> Analysis {
    let mut compiler = Compiler {
        deployment,
        diagnostics: Vec::new(),
        host: HostPlan::default(),
        agents: BTreeMap::new(),
        client: ClientArtifactPlan::default(),
        provenance: Vec::new(),
        dependencies: Vec::new(),
    };
    compiler.host_graph(host);
    for (id, graph) in agents {
        compiler.agent_graph(id, graph);
    }
    compiler.finish()
}

struct Compiler<'a> {
    deployment: &'a Deployment,
    diagnostics: Vec<Diagnostic>,
    host: HostPlan,
    agents: BTreeMap<String, AgentPlan>,
    client: ClientArtifactPlan,
    provenance: Vec<EntryProvenance>,
    dependencies: Vec<(EntryProvenance, String)>,
}

impl Compiler<'_> {
    fn diagnostic(&mut self, code: &'static str, scope: &str, entry: Option<&ResolvedEntry>) {
        let location = entry.and_then(|entry| entry.updates.last());
        self.diagnostics.push(Diagnostic {
            code,
            scope: scope.into(),
            entry_key: entry.map(|entry| entry.key),
            source: location
                .map(|location| location.source.clone())
                .or_else(|| entry.map(|entry| entry.source.clone())),
            row: location
                .map(|location| location.row)
                .or_else(|| entry.map(|entry| entry.row)),
        });
    }

    fn graph_entries<'a>(
        &mut self,
        scope: &str,
        graph: &'a ResolvedGraph,
    ) -> Vec<&'a ResolvedEntry> {
        for finding in &graph.findings {
            self.diagnostics.push(Diagnostic {
                code: "unresolved-layer-patch",
                scope: scope.into(),
                entry_key: None,
                source: Some(finding.source.clone()),
                row: Some(finding.row),
            });
        }
        fn collect<'a>(
            compiler: &mut Compiler<'_>,
            scope: &str,
            graph: &'a ResolvedGraph,
            keys: &[usize],
            disabled: bool,
            output: &mut Vec<&'a ResolvedEntry>,
        ) {
            for &key in keys {
                let entry = &graph.entries[key];
                let own_disabled = match &entry.disabled {
                    Node::Null => false,
                    Node::Bool(value) => *value,
                    _ if disabled && !entry.group => true,
                    _ => {
                        compiler.diagnostic(
                            "activation-expression-not-supported",
                            scope,
                            Some(entry),
                        );
                        continue;
                    }
                };
                if !entry.group && (disabled || own_disabled) {
                    continue;
                }
                compiler.provenance.push(EntryProvenance {
                    scope: scope.into(),
                    key: entry.key,
                    source: entry.source.clone(),
                    row: entry.row,
                    updates: entry.updates.clone(),
                });
                if !compiler.metadata(scope, entry) {
                    continue;
                }
                if entry.group {
                    if entry
                        .package
                        .as_deref()
                        .is_some_and(|package| package != "cordis:group")
                    {
                        compiler.diagnostic("group-carrier-not-supported", scope, Some(entry));
                        continue;
                    }
                    if !matches!(entry.config, Node::List(_) | Node::Null) {
                        compiler.diagnostic("group-config-not-supported", scope, Some(entry));
                        continue;
                    }
                    collect(
                        compiler,
                        scope,
                        graph,
                        &entry.children,
                        disabled || own_disabled,
                        output,
                    );
                } else {
                    output.push(entry);
                }
            }
        }
        let mut entries = Vec::new();
        collect(self, scope, graph, &graph.roots, false, &mut entries);
        entries
    }

    fn metadata(&mut self, scope: &str, entry: &ResolvedEntry) -> bool {
        let mut valid = true;
        if entry.required
            && !(scope == "host" && entry.package.as_deref() == Some("hydra-native:runtime"))
        {
            self.diagnostic("required-lifecycle-not-supported", scope, Some(entry));
            valid = false;
        }
        if !empty(&entry.isolate) {
            self.diagnostic("service-isolation-not-supported", scope, Some(entry));
            valid = false;
        }
        if !empty(&entry.intercept) {
            self.diagnostic("service-interception-not-supported", scope, Some(entry));
            valid = false;
        }
        // These fields carry inventory labels and never alter runtime activation.
        for (name, value) in &entry.metadata {
            if !(matches!(name.as_str(), "description" | "application")
                && matches!(value, Node::Text(_) | Node::Null))
                && !(name == "pluginType" && matches!(value, Node::Text(kind) if kind == "core"))
            {
                self.diagnostic("entry-metadata-not-supported", scope, Some(entry));
                valid = false;
            }
        }
        let injections = match &entry.inject {
            Node::Null => Some(Vec::new()),
            Node::List(names) => names
                .iter()
                .map(|name| match name {
                    Node::Text(name) => Some(name.clone()),
                    _ => None,
                })
                .collect(),
            Node::Map(names) if names.values().all(|value| matches!(value, Node::Null)) => {
                Some(names.keys().cloned().collect())
            }
            _ => None,
        };
        if let Some(injections) = injections {
            for name in injections {
                self.dependencies.push((
                    EntryProvenance {
                        scope: scope.into(),
                        key: entry.key,
                        source: entry.source.clone(),
                        row: entry.row,
                        updates: entry.updates.clone(),
                    },
                    name,
                ));
            }
        } else {
            self.diagnostic("injection-config-not-supported", scope, Some(entry));
            valid = false;
        }
        valid
    }

    fn host_graph(&mut self, graph: &ResolvedGraph) {
        let mut team_consumer = None;
        let mut cli_connectors = BTreeMap::new();
        let mut mcp_connectors = BTreeMap::new();
        for entry in self.graph_entries("host", graph) {
            let Some(package) = &entry.package else {
                self.diagnostic("missing-entry-module", "host", Some(entry));
                continue;
            };
            let raw = match config(entry) {
                Ok(raw) => raw,
                Err(code) => {
                    self.diagnostic(code, "host", Some(entry));
                    continue;
                }
            };
            if let Some(id) = Id::parse(package) {
                self.native_host(entry, id, &raw);
                continue;
            }
            if let Some((id, _)) = config_free_tool(package) {
                if !raw.is_empty() {
                    self.diagnostic("consumer-config-not-supported", "host", Some(entry));
                } else if !self.deployment.available_providers.contains(&id) {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if !self.host.providers.insert(id) {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if matches!(
                package.as_str(),
                "@hydraharness/harness-compaction-image-offload"
                    | "@deepseek-ai/dsh-compaction-image-offload"
            ) {
                if !raw.is_empty() {
                    self.diagnostic("provider-config-not-supported", "host", Some(entry));
                } else if !self
                    .deployment
                    .available_providers
                    .contains(&Id::ImageOffload)
                {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if !self.host.providers.insert(Id::ImageOffload) {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if package == "@hydraharness/harness-tool-agent-team" {
                if !raw.is_empty() {
                    self.diagnostic("consumer-config-not-supported", "host", Some(entry));
                } else if team_consumer.replace(entry).is_some() {
                    self.diagnostic("duplicate-consumer-config", "host", Some(entry));
                }
                continue;
            }
            if package == "@hydraharness/harness-time-context" {
                if !self
                    .deployment
                    .available_providers
                    .contains(&Id::TimeContext)
                {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if self.host_section(entry, "time-context", Value::Object(raw))
                    && !self.host.providers.insert(Id::TimeContext)
                {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if matches!(
                package.as_str(),
                "@deepseek-ai/dsh-latest-reminder" | "@hydraharness/harness-latest-reminder"
            ) {
                if !self
                    .deployment
                    .available_providers
                    .contains(&Id::LatestReminder)
                {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if self.host_section(entry, "latest-reminder", Value::Object(raw))
                    && !self.host.providers.insert(Id::LatestReminder)
                {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if package == "@deepseek-ai/dsh-device-hub" {
                if !self.deployment.available_providers.contains(&Id::DeviceHub) {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if self.host_section(entry, "device-hub", Value::Object(raw))
                    && !self.host.providers.insert(Id::DeviceHub)
                {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if package == "@deepseek-ai/dsh-action-cards" {
                if !self
                    .deployment
                    .available_providers
                    .contains(&Id::ActionCards)
                {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if self.host_section(entry, "action-cards", Value::Object(raw))
                    && !self.host.providers.insert(Id::ActionCards)
                {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if package == "@deepseek-ai/dsh-deepseek-chat-import" {
                if !self
                    .deployment
                    .available_providers
                    .contains(&Id::DeepSeekChatImport)
                {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if self.host_section(entry, "deepseek-chat-import", Value::Object(raw))
                    && !self.host.providers.insert(Id::DeepSeekChatImport)
                {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if package == "@deepseek-ai/dsh-cli-account" {
                if !self.deployment.available_providers.contains(&Id::CliAccounts) {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if self.host_section(entry, "cli-accounts", Value::Object(raw))
                    && !self.host.providers.insert(Id::CliAccounts)
                {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            let connector = match package.as_str() {
                super::cli_account_config::WECOM_PACKAGE => Some("wecom"),
                super::cli_account_config::FEISHU_PACKAGE => Some("feishu"),
                _ => None,
            };
            if let Some(connector) = connector {
                if cli_connectors.insert(connector, (entry, raw)).is_some() {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if let Some(connector) = super::mcp_connectors::vendor_for_package(package) {
                if mcp_connectors.insert(connector, (entry, raw)).is_some() {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if package == "@hydraharness/harness-agent-team" {
                if !self.deployment.available_providers.contains(&Id::AgentTeam) {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if self.host_section(entry, "agent-team", Value::Object(raw))
                    && !self.host.providers.insert(Id::AgentTeam)
                {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if package == "@hydraharness/harness-schedule" {
                if !self.deployment.available_providers.contains(&Id::Schedule) {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if self.host_section(
                    entry,
                    super::schedule_config::NAMESPACE,
                    Value::Object(raw),
                ) && !self.host.providers.insert(Id::Schedule)
                {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if let Some((id, namespace)) = legacy_consumer(package) {
                if !self.deployment.available_providers.contains(&id) {
                    self.diagnostic("provider-unavailable", "host", Some(entry));
                } else if self.host_section(entry, namespace, Value::Object(raw))
                    && !self.host.providers.insert(id)
                {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
                continue;
            }
            if self.deployment.sealed_client_modules.contains(package) {
                if !raw.is_empty() {
                    self.diagnostic("client-config-not-supported", "host", Some(entry));
                } else if !self.client.modules.insert(package.clone()) {
                    self.diagnostic("duplicate-client-module", "host", Some(entry));
                }
                continue;
            }
            let namespace = match package.as_str() {
                "@hydraharness/harness-subagent" => Some("subagent"),
                "@hydraharness/harness-subagent-spawn-in-process" => {
                    Some("subagent-spawn-in-process")
                }
                "@hydraharness/harness-subagent-fork-in-process" => {
                    Some("subagent-fork-in-process")
                }
                "@hydraharness/harness-tool-subagent-report" => Some("tool-subagent-report"),
                _ => None,
            };
            let Some(namespace) = namespace else {
                self.diagnostic("host-module-not-supported", "host", Some(entry));
                continue;
            };
            if !self.deployment.available_providers.contains(&Id::Subagents) {
                self.diagnostic("provider-unavailable", "host", Some(entry));
                continue;
            }
            if self.host_section(entry, namespace, Value::Object(raw)) {
                match namespace {
                    "subagent" => {
                        self.host.providers.insert(Id::Subagents);
                    }
                    "tool-subagent-report" => self.host.report_setup = true,
                    _ => self.provider_binding(entry, namespace),
                }
            }
        }
        if let Some(entry) = team_consumer {
            if !self.host.providers.contains(&Id::AgentTeam) {
                self.diagnostic("consumer-provider-not-declared", "host", Some(entry));
            }
        }
        for (connector, (entry, config)) in cli_connectors {
            if !self.host.providers.contains(&Id::CliAccounts) {
                self.diagnostic("consumer-provider-not-declared", "host", Some(entry));
            } else {
                let accounts = self.host.settings.entry("cli-accounts").or_insert_with(|| json!({}));
                let accounts = accounts.as_object_mut().expect("validated CLI account section");
                if accounts.insert(connector.into(), Value::Object(config)).is_some() {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
            }
        }
        for (connector, (entry, config)) in mcp_connectors {
            if !self.host.providers.contains(&Id::Mcp) {
                self.diagnostic("consumer-provider-not-declared", "host", Some(entry));
            } else {
                let connectors = self
                    .host
                    .settings
                    .entry(super::mcp_connectors::NAMESPACE)
                    .or_insert_with(|| json!({}));
                let connectors = connectors
                    .as_object_mut()
                    .expect("validated MCP connector section");
                if connectors.insert(connector.into(), Value::Object(config)).is_some() {
                    self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
                }
            }
        }
        latent_subagent_slots(&mut self.host.settings, &self.deployment.default_model);
        if profile::validate_composition_settings(
            &self.host.settings,
            &self.deployment.default_model,
        )
        .is_err()
        {
            self.diagnostic("invalid-combined-host-settings", "host", None);
        }
    }

    fn native_host(&mut self, entry: &ResolvedEntry, id: Id, raw: &Map<String, Value>) {
        if !self.deployment.available_providers.contains(&id) {
            self.diagnostic("provider-unavailable", "host", Some(entry));
            return;
        }
        let namespaces = match envelope(raw, false) {
            Ok((namespaces, _, _)) => namespaces,
            Err(code) => {
                self.diagnostic(code, "host", Some(entry));
                return;
            }
        };
        if !self.host.providers.insert(id) {
            self.diagnostic("duplicate-provider-declaration", "host", Some(entry));
        }
        for (name, value) in namespaces {
            if !id.namespaces().contains(&name.as_str()) {
                self.diagnostic("namespace-not-owned", "host", Some(entry));
                continue;
            }
            if self.host_section(entry, &name, value) && id == Id::Subagents {
                match name.as_str() {
                    "subagent-spawn-in-process" | "subagent-fork-in-process" => {
                        self.provider_binding(entry, &name)
                    }
                    "tool-subagent-report" => self.host.report_setup = true,
                    _ => {}
                }
            }
        }
    }

    fn host_section(&mut self, entry: &ResolvedEntry, name: &str, raw: Value) -> bool {
        if self.host.settings.contains_key(name) {
            self.diagnostic("duplicate-config-section", "host", Some(entry));
            return false;
        }
        if profile::resolve_namespace(name, &raw, &self.deployment.default_model).is_err() {
            self.diagnostic("invalid-namespace-config", "host", Some(entry));
            return false;
        }
        self.host.settings.insert(name.into(), raw);
        true
    }

    fn provider_binding(&mut self, entry: &ResolvedEntry, namespace: &str) {
        let resolved = profile::resolve_namespace(
            namespace,
            &self.host.settings[namespace],
            &self.deployment.default_model,
        )
        .expect("provider section was validated");
        let name = resolved["providerName"]
            .as_str()
            .expect("provider name is validated");
        let kind = if namespace == "subagent-spawn-in-process" {
            super::subagents::ProviderKind::Spawn
        } else {
            super::subagents::ProviderKind::Fork
        };
        if self
            .host
            .subagent_providers
            .insert(name.into(), kind)
            .is_some()
        {
            self.diagnostic("duplicate-subagent-provider", "host", Some(entry));
        }
    }

    fn agent_graph(&mut self, id: &str, graph: &ResolvedGraph) {
        let scope = format!("agent:{id}");
        let mut plan = AgentPlan {
            presentation: code::Mode::Native,
            persona: None,
            persistent_shell: None,
            time_context: false,
            latest_reminder: None,
            scoped_compaction: None,
            scoped_pruner: None,
            tools: BTreeMap::new(),
            settings: self.host.settings.clone(),
            required_providers: BTreeSet::new(),
            deferred_providers: BTreeSet::new(),
        };
        let mut sections = BTreeSet::new();
        let mut presentation = false;
        for entry in self.graph_entries(&scope, graph) {
            let Some(package) = &entry.package else {
                self.diagnostic("missing-entry-module", &scope, Some(entry));
                continue;
            };
            let mut raw = match config(entry) {
                Ok(raw) => raw,
                Err(code) => {
                    self.diagnostic(code, &scope, Some(entry));
                    continue;
                }
            };
            if let Some(provider) = Id::parse(package) {
                self.native_agent(&scope, entry, provider, &raw, &mut sections, &mut plan);
                continue;
            }
            if let Some((provider, slot)) = config_free_tool(package) {
                if !raw.is_empty() {
                    self.diagnostic("consumer-config-not-supported", &scope, Some(entry));
                } else {
                    self.canonical_tool(&scope, entry, &mut plan, provider, slot);
                }
                continue;
            }
            if let Some(windows) = persistent_shell_platform(package) {
                if (self.deployment.platform == Platform::Windows) != windows {
                    self.diagnostic("incompatible-shell-platform", &scope, Some(entry));
                } else if plan.persistent_shell.is_some() {
                    self.diagnostic("duplicate-consumer-config", &scope, Some(entry));
                } else {
                    match super::shell::PersistentConfig::parse(&Value::Object(raw)) {
                        Ok(persistent) => {
                            plan.persistent_shell = Some(persistent);
                            self.canonical_tool(&scope, entry, &mut plan, Id::Shell, "shell");
                        }
                        Err(_) => {
                            self.diagnostic("invalid-persistent-shell-config", &scope, Some(entry))
                        }
                    }
                }
                continue;
            }
            if let Some((provider, namespace)) = legacy_consumer(package) {
                if matches!(
                    provider,
                    Id::Knowledge | Id::MediaTools | Id::Schedule | Id::AgentTeam
                ) {
                    if !raw.is_empty() {
                        self.diagnostic("consumer-config-not-supported", &scope, Some(entry));
                        continue;
                    }
                } else if !self.agent_section(
                    &scope,
                    entry,
                    namespace,
                    Value::Object(raw),
                    &mut sections,
                    &mut plan,
                ) {
                    continue;
                }
                let snapshot = match self.snapshot_for(&plan, &selected_kinds(&plan.tools)) {
                    Ok(snapshot) => snapshot,
                    Err(_) => {
                        self.diagnostic("invalid-consumer-settings", &scope, Some(entry));
                        continue;
                    }
                };
                for (_, registration) in super::tools::owned_registrations(provider, &snapshot) {
                    self.canonical_tool(&scope, entry, &mut plan, provider, registration.slot());
                }
                continue;
            }
            match package.as_str() {
                "@deepseek-ai/dsh-command-goal" | "@hydraharness/harness-command-goal" => {
                    if !raw.is_empty() {
                        self.diagnostic("invalid-goal-command-config", &scope, Some(entry));
                    } else if !plan.required_providers.insert(Id::Goal) {
                        self.diagnostic("duplicate-consumer-config", &scope, Some(entry));
                    }
                }
                "@hydraharness/harness-persona" | "@deepseek-ai/dsh-persona" => {
                    if plan.persona.is_some() {
                        self.diagnostic("duplicate-consumer-config", &scope, Some(entry));
                    } else {
                        match super::persona::Config::parse(&Value::Object(raw)) {
                            Ok(persona) => plan.persona = Some(persona),
                            Err(_) => {
                                self.diagnostic("invalid-persona-config", &scope, Some(entry))
                            }
                        }
                    }
                }
                "@hydraharness/harness-time-context" => {
                    if plan.time_context {
                        self.diagnostic("duplicate-consumer-config", &scope, Some(entry));
                    } else if self.agent_section(
                        &scope,
                        entry,
                        "time-context",
                        Value::Object(raw),
                        &mut sections,
                        &mut plan,
                    ) {
                        plan.time_context = true;
                        plan.required_providers.insert(Id::TimeContext);
                    }
                }
                "@deepseek-ai/dsh-latest-reminder" | "@hydraharness/harness-latest-reminder" => {
                    if self.agent_section(
                        &scope,
                        entry,
                        "latest-reminder",
                        Value::Object(raw),
                        &mut sections,
                        &mut plan,
                    ) {
                        plan.required_providers.insert(Id::LatestReminder);
                    }
                }
                "@deepseek-ai/dsh-compaction-basic" | "@hydraharness/harness-compaction-basic" => {
                    self.scoped_compaction(
                        &scope,
                        entry,
                        Value::Object(raw),
                        &mut sections,
                        &mut plan,
                    );
                }
                "@deepseek-ai/dsh-compaction-tool-result-pruner"
                | "@hydraharness/harness-compaction-tool-result-pruner" => {
                    self.scoped_pruner(
                        &scope,
                        entry,
                        Value::Object(raw),
                        &mut sections,
                        &mut plan,
                    );
                }
                "@hydraharness/harness-workflow-ptc" => {
                    self.agent_section(
                        &scope,
                        entry,
                        "workflow-ptc",
                        Value::Object(raw),
                        &mut sections,
                        &mut plan,
                    );
                    plan.required_providers.insert(Id::Workflow);
                }
                "@hydraharness/harness-agent-tool-presentation" => {
                    if presentation || raw.len() != 1 {
                        self.diagnostic("invalid-tool-presentation", &scope, Some(entry));
                    } else if let Some(mode) = raw
                        .remove("mode")
                        .and_then(|value| serde_json::from_value(value).ok())
                    {
                        presentation = true;
                        plan.presentation = mode;
                    } else {
                        self.diagnostic("invalid-tool-presentation", &scope, Some(entry));
                    }
                }
                "@hydraharness/harness-tool-todo" => {
                    if !raw
                        .get("allowParallelInProgress")
                        .is_some_and(Value::is_boolean)
                    {
                        self.diagnostic("todo-parallel-policy-required", &scope, Some(entry));
                        continue;
                    }
                    if self.agent_section(
                        &scope,
                        entry,
                        "tool-todo",
                        Value::Object(raw),
                        &mut sections,
                        &mut plan,
                    ) {
                        self.canonical_tool(&scope, entry, &mut plan, Id::Todo, super::todo::NAME);
                    }
                }
                "@hydraharness/harness-tool-subagent" => {
                    let Some(provider) = raw.get("provider").and_then(Value::as_str) else {
                        self.diagnostic("subagent-provider-required", &scope, Some(entry));
                        continue;
                    };
                    let Some(kind) = self.host.subagent_providers.get(provider).copied() else {
                        self.diagnostic("subagent-provider-not-declared", &scope, Some(entry));
                        continue;
                    };
                    let namespace = match kind {
                        super::subagents::ProviderKind::Spawn => "tool-subagent",
                        super::subagents::ProviderKind::Fork => "tool-subagent-fork",
                    };
                    raw.entry("toolName")
                        .or_insert_with(|| Value::String("subagent".into()));
                    raw.entry("backgroundMode")
                        .or_insert_with(|| Value::String("one-shot".into()));
                    if self.agent_section(
                        &scope,
                        entry,
                        namespace,
                        Value::Object(raw),
                        &mut sections,
                        &mut plan,
                    ) {
                        self.canonical_tool(
                            &scope,
                            entry,
                            &mut plan,
                            Id::Subagents,
                            match kind {
                                super::subagents::ProviderKind::Spawn => "spawn",
                                super::subagents::ProviderKind::Fork => "fork",
                            },
                        );
                    }
                }
                "@hydraharness/harness-tool-subagent-control"
                | "@hydraharness/harness-tool-subagent-control/list-agents" => {
                    let slots: &[&str] = if package.ends_with("/list-agents") {
                        if !raw.is_empty() {
                            self.diagnostic("consumer-config-not-supported", &scope, Some(entry));
                            continue;
                        }
                        &["list"]
                    } else {
                        let interrupt = raw.get("interrupt").map_or(Some(true), Value::as_bool);
                        if raw.keys().any(|key| key != "interrupt") || interrupt.is_none() {
                            self.diagnostic("consumer-config-not-supported", &scope, Some(entry));
                            continue;
                        }
                        if interrupt == Some(true) {
                            &["send", "list", "wait", "interrupt"]
                        } else {
                            &["send", "list", "wait"]
                        }
                    };
                    for slot in slots {
                        // Legacy control graphs also mount the list-only companion.
                        if *slot == "list"
                            && plan.tools.get("list_agents").is_some_and(|registration| {
                                registration.module() == Id::Subagents
                                    && registration.slot() == "list"
                            })
                        {
                            continue;
                        }
                        self.canonical_tool(&scope, entry, &mut plan, Id::Subagents, slot);
                    }
                }
                _ => self.diagnostic("agent-module-not-supported", &scope, Some(entry)),
            }
        }
        latent_subagent_slots(&mut plan.settings, &self.deployment.default_model);
        inactive_subagent_slots(
            &mut plan.settings,
            &selected_kinds(&plan.tools),
            &self.deployment.default_model,
        );
        if profile::validate_composition_settings(&plan.settings, &self.deployment.default_model)
            .is_err()
        {
            self.diagnostic("invalid-combined-agent-settings", &scope, None);
        }
        if plan.required_providers.contains(&Id::LatestReminder) {
            match super::latest_reminder::Config::parse(
                plan.settings.get("latest-reminder").unwrap_or(&json!({})),
            ) {
                Ok(config) => plan.latest_reminder = Some(config),
                Err(_) => self.diagnostic("invalid-latest-reminder-config", &scope, None),
            }
        }
        for provider in &plan.required_providers {
            if !self.host.providers.contains(provider) {
                self.diagnostic("consumer-provider-not-declared", &scope, None);
            }
        }
        self.check_delegation_bindings(&scope, &plan);
        self.agents.insert(id.into(), plan);
    }

    fn native_agent(
        &mut self,
        scope: &str,
        entry: &ResolvedEntry,
        id: Id,
        raw: &Map<String, Value>,
        sections: &mut BTreeSet<String>,
        plan: &mut AgentPlan,
    ) {
        if !tool_bearing(id)
            && !matches!(id, Id::TimeContext | Id::LatestReminder | Id::Compaction | Id::Pruner | Id::Goal)
        {
            self.diagnostic("native-agent-provider-not-supported", scope, Some(entry));
            return;
        }
        let (namespaces, tools, deferred) = match envelope(raw, true) {
            Ok((namespaces, Some(tools), deferred)) => (namespaces, tools, deferred),
            Ok(_) => {
                self.diagnostic("explicit-tool-selection-required", scope, Some(entry));
                return;
            }
            Err(code) => {
                self.diagnostic(code, scope, Some(entry));
                return;
            }
        };
        if deferred.is_some() && !matches!(id, Id::Mcp | Id::Wasm) {
            self.diagnostic("deferred-consumer-not-supported", scope, Some(entry));
            return;
        }
        if deferred == Some(true) {
            plan.deferred_providers.insert(id);
        }
        if id == Id::Goal {
            if !namespaces.is_empty() || !tools.is_empty() {
                self.diagnostic("invalid-goal-command-config", scope, Some(entry));
            } else if !plan.required_providers.insert(Id::Goal) {
                self.diagnostic("duplicate-consumer-config", scope, Some(entry));
            }
            return;
        }
        if matches!(id, Id::Compaction | Id::Pruner) {
            let namespace = if id == Id::Pruner {
                super::pruner::NAMESPACE
            } else {
                super::compaction::NAMESPACE
            };
            if namespaces.keys().any(|name| name != namespace) {
                self.diagnostic("namespace-not-owned-by-consumer", scope, Some(entry));
                return;
            }
            let raw = namespaces.get(namespace).cloned().unwrap_or_else(|| json!({}));
            if id == Id::Pruner {
                self.scoped_pruner(scope, entry, raw, sections, plan);
            } else {
                self.scoped_compaction(scope, entry, raw, sections, plan);
            }
            if !tools.is_empty() {
                self.diagnostic("tool-not-owned-by-consumer", scope, Some(entry));
            }
            return;
        }
        if id == Id::LatestReminder {
            if namespaces.keys().any(|name| name != "latest-reminder") {
                self.diagnostic("namespace-not-owned-by-consumer", scope, Some(entry));
                return;
            }
            if self.agent_section(
                scope,
                entry,
                "latest-reminder",
                namespaces
                    .get("latest-reminder")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
                sections,
                plan,
            ) {
                plan.required_providers.insert(Id::LatestReminder);
            }
            if !tools.is_empty() {
                self.diagnostic("tool-not-owned-by-consumer", scope, Some(entry));
            }
            return;
        }
        for (name, value) in namespaces {
            if !id.namespaces().contains(&name.as_str()) || !agent_namespace(id, &name) {
                self.diagnostic("namespace-not-owned-by-consumer", scope, Some(entry));
                continue;
            }
            self.agent_section(scope, entry, &name, value, sections, plan);
        }
        let mut kinds = selected_kinds(&plan.tools);
        if id == Id::Subagents {
            for (namespace, slot) in [("tool-subagent", "spawn"), ("tool-subagent-fork", "fork")] {
                if let Ok(config) = profile::resolve_namespace(
                    namespace,
                    plan.settings
                        .get(namespace)
                        .unwrap_or(&Value::Object(Map::new())),
                    &self.deployment.default_model,
                ) {
                    if config["toolName"]
                        .as_str()
                        .is_some_and(|name| tools.iter().any(|selected| selected == name))
                    {
                        kinds.insert(slot);
                    }
                }
            }
        }
        let snapshot = match self.snapshot_for(plan, &kinds) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                self.diagnostic("invalid-consumer-settings", scope, Some(entry));
                return;
            }
        };
        let owned = super::tools::owned_registrations(id, &snapshot);
        plan.required_providers.insert(id);
        if id == Id::TimeContext {
            if plan.time_context {
                self.diagnostic("duplicate-consumer-config", scope, Some(entry));
            }
            plan.time_context = true;
        }
        for name in tools {
            let matches: Vec<_> = owned.iter().filter(|(owned, _)| *owned == name).collect();
            if matches.is_empty() {
                self.diagnostic("tool-not-owned-by-consumer", scope, Some(entry));
                continue;
            }
            if matches.len() != 1 {
                self.diagnostic("ambiguous-native-tool-selector", scope, Some(entry));
                continue;
            }
            self.tool(scope, entry, plan, &name, matches[0].1);
        }
    }

    fn scoped_compaction(
        &mut self,
        scope: &str,
        entry: &ResolvedEntry,
        raw: Value,
        sections: &mut BTreeSet<String>,
        plan: &mut AgentPlan,
    ) {
        let name = super::compaction::NAMESPACE;
        if sections.contains(name) {
            self.diagnostic("duplicate-consumer-config", scope, Some(entry));
            return;
        }
        plan.settings.remove(name);
        if self.agent_section(scope, entry, name, raw, sections, plan) {
            match super::compaction::Config::parse(&plan.settings[name]) {
                Ok(config) => {
                    plan.scoped_compaction = Some(config);
                    plan.required_providers.insert(Id::Compaction);
                }
                Err(_) => self.diagnostic("invalid-compaction-config", scope, Some(entry)),
            }
        }
    }

    fn scoped_pruner(
        &mut self,
        scope: &str,
        entry: &ResolvedEntry,
        raw: Value,
        sections: &mut BTreeSet<String>,
        plan: &mut AgentPlan,
    ) {
        let name = super::pruner::NAMESPACE;
        if !sections.insert(name.into()) {
            self.diagnostic("duplicate-consumer-config", scope, Some(entry));
            return;
        }
        if !raw.as_object().is_some_and(Map::is_empty) {
            let Ok(config) = super::pruner::Config::parse(&raw) else {
                self.diagnostic("invalid-pruner-config", scope, Some(entry));
                return;
            };
            plan.settings.insert(name.into(), raw);
            plan.scoped_pruner = Some(config);
        }
        plan.required_providers.insert(Id::Pruner);
    }

    fn agent_section(
        &mut self,
        scope: &str,
        entry: &ResolvedEntry,
        name: &str,
        raw: Value,
        sections: &mut BTreeSet<String>,
        plan: &mut AgentPlan,
    ) -> bool {
        if !sections.insert(name.into()) {
            self.diagnostic("duplicate-consumer-config", scope, Some(entry));
            return false;
        }
        if profile::resolve_namespace(name, &raw, &self.deployment.default_model).is_err() {
            self.diagnostic("invalid-namespace-config", scope, Some(entry));
            return false;
        }
        let mut combined = plan
            .settings
            .get(name)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        combined.extend(raw.as_object().expect("section is validated").clone());
        plan.settings.insert(name.into(), Value::Object(combined));
        true
    }

    fn canonical_tool(
        &mut self,
        scope: &str,
        entry: &ResolvedEntry,
        plan: &mut AgentPlan,
        id: Id,
        slot: &str,
    ) {
        let mut kinds = selected_kinds(&plan.tools);
        if id == Id::Subagents && matches!(slot, "spawn" | "fork") {
            kinds.insert(if slot == "spawn" { "spawn" } else { "fork" });
            let namespace = if slot == "spawn" {
                "tool-subagent"
            } else {
                "tool-subagent-fork"
            };
            if let Ok(config) = profile::resolve_namespace(
                namespace,
                &plan.settings[namespace],
                &self.deployment.default_model,
            ) {
                if config["toolName"]
                    .as_str()
                    .is_some_and(|name| plan.tools.contains_key(name))
                {
                    self.diagnostic("duplicate-tool-name", scope, Some(entry));
                    return;
                }
            }
        }
        let snapshot = match self.snapshot_for(plan, &kinds) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                self.diagnostic("invalid-consumer-settings", scope, Some(entry));
                return;
            }
        };
        let owned = super::tools::owned_registrations(id, &snapshot);
        let Some((name, registration)) = owned
            .into_iter()
            .find(|(_, registration)| registration.slot() == slot)
        else {
            self.diagnostic("consumer-registration-not-supported", scope, Some(entry));
            return;
        };
        self.tool(scope, entry, plan, &name, registration);
    }

    fn snapshot_for(
        &self,
        plan: &AgentPlan,
        kinds: &BTreeSet<&'static str>,
    ) -> std::io::Result<profile::Snapshot> {
        let mut settings = plan.settings.clone();
        latent_subagent_slots(&mut settings, &self.deployment.default_model);
        inactive_subagent_slots(&mut settings, kinds, &self.deployment.default_model);
        profile::composition_snapshot(&settings, &self.deployment.default_model)
    }

    fn tool(
        &mut self,
        scope: &str,
        entry: &ResolvedEntry,
        plan: &mut AgentPlan,
        name: &str,
        registration: super::tools::Registration,
    ) {
        if registration.module() == Id::Subagents && registration.slot() == "report" {
            self.diagnostic("report-is-child-setup-only", scope, Some(entry));
            return;
        }
        if plan.tools.insert(name.into(), registration).is_some() {
            self.diagnostic("duplicate-tool-name", scope, Some(entry));
        }
        plan.required_providers.insert(registration.module());
        plan.required_providers.extend(tool_dependencies(registration.module()));
    }

    fn check_delegation_bindings(&mut self, scope: &str, plan: &AgentPlan) {
        if plan.required_providers.contains(&Id::Ralph) {
            let raw = plan.settings.get(super::ralph::NAMESPACE).cloned().unwrap_or_else(|| serde_json::json!({}));
            if let Ok(config) = super::ralph::Config::parse(&raw) {
                if self.host.subagent_providers.get(&config.subagent_provider)
                    != Some(&super::subagents::ProviderKind::Spawn)
                {
                    self.diagnostic("ralph-requires-fresh-provider", scope, None);
                }
            }
        }
        if plan
            .tools
            .values()
            .any(|registration| registration.module() == Id::Workflow)
        {
            let raw = plan
                .settings
                .get("workflow-ptc")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            if let Ok(resolved) =
                profile::resolve_namespace("workflow-ptc", &raw, &self.deployment.default_model)
            {
                if resolved["provider"]
                    .as_str()
                    .is_none_or(|provider| !self.host.subagent_providers.contains_key(provider))
                {
                    self.diagnostic("workflow-provider-not-declared", scope, None);
                }
            }
        }
        let mut kinds = BTreeSet::new();
        for registration in plan
            .tools
            .values()
            .filter(|registration| registration.module() == Id::Subagents)
        {
            let namespace = match registration.slot() {
                "spawn" => "tool-subagent",
                "fork" => "tool-subagent-fork",
                _ => continue,
            };
            let Some(raw) = plan.settings.get(namespace) else {
                continue;
            };
            let Ok(resolved) =
                profile::resolve_namespace(namespace, raw, &self.deployment.default_model)
            else {
                continue;
            };
            let kind = resolved["provider"]
                .as_str()
                .and_then(|name| self.host.subagent_providers.get(name));
            let Some(kind) = kind else {
                self.diagnostic("subagent-provider-not-declared", scope, None);
                continue;
            };
            let key = match kind {
                super::subagents::ProviderKind::Spawn => "spawn",
                super::subagents::ProviderKind::Fork => "fork",
            };
            if !kinds.insert(key) {
                self.diagnostic("duplicate-subagent-consumer-kind", scope, None);
            }
        }
    }

    fn finish(mut self) -> Analysis {
        let states = Id::ALL
            .into_iter()
            .map(|id| {
                (
                    id.module().into(),
                    Value::Bool(self.host.providers.contains(&id)),
                )
            })
            .collect();
        if super::native_plugins::validate(&states).is_err() {
            self.diagnostic("provider-dependency-not-declared", "host", None);
        }
        if (!self.host.subagent_providers.is_empty() || self.host.report_setup)
            && !self.host.providers.contains(&Id::Subagents)
        {
            self.diagnostic("subagent-service-not-declared", "host", None);
        }
        for (entry, service) in &self.dependencies {
            let provided =
                logical_provider(service).is_some_and(|id| self.host.providers.contains(&id));
            if !provided {
                self.diagnostics.push(Diagnostic {
                    code: "injected-service-not-declared",
                    scope: entry.scope.clone(),
                    entry_key: Some(entry.key),
                    source: Some(entry.source.clone()),
                    row: Some(entry.row),
                });
            }
        }
        let plan = self.diagnostics.is_empty().then_some(CompiledComposition {
            host: self.host,
            agents: self.agents,
            client: self.client,
            provenance: self.provenance,
        });
        Analysis {
            plan,
            diagnostics: self.diagnostics,
        }
    }
}

fn empty(node: &Node) -> bool {
    matches!(node, Node::Null) || matches!(node, Node::Map(fields) if fields.is_empty())
}

fn config(entry: &ResolvedEntry) -> Result<Map<String, Value>, &'static str> {
    if matches!(entry.config, Node::Null) {
        return Ok(Map::new());
    }
    literal(&entry.config)?
        .as_object()
        .cloned()
        .ok_or("config-must-be-object")
}

fn envelope(
    raw: &Map<String, Value>,
    agent: bool,
) -> Result<(Map<String, Value>, Option<Vec<String>>, Option<bool>), &'static str> {
    if raw
        .keys()
        .any(|key| key != "namespaces" && !(agent && matches!(key.as_str(), "tools" | "deferred")))
    {
        return Err("native-config-field-not-supported");
    }
    let namespaces = match raw.get("namespaces") {
        None => Map::new(),
        Some(Value::Object(namespaces)) => namespaces.clone(),
        Some(_) => return Err("native-namespaces-must-be-object"),
    };
    let tools = raw
        .get("tools")
        .map(|value| {
            value
                .as_array()
                .and_then(|names| {
                    names
                        .iter()
                        .map(|name| name.as_str().map(str::to_owned))
                        .collect()
                })
                .ok_or("native-tools-must-be-array")
        })
        .transpose()?;
    let deferred = raw
        .get("deferred")
        .map(|value| value.as_bool().ok_or("native-deferred-must-be-boolean"))
        .transpose()?;
    Ok((namespaces, tools, deferred))
}

fn latent_subagent_slots(sections: &mut Map<String, Value>, base: &profile::Selection) {
    for (provider, tool) in [
        ("subagent-spawn-in-process", "tool-subagent"),
        ("subagent-fork-in-process", "tool-subagent-fork"),
    ] {
        let Some(raw) = sections.get(provider) else {
            continue;
        };
        let Ok(value) = profile::resolve_namespace(provider, raw, base) else {
            continue;
        };
        if let Some(name) = value.get("providerName") {
            let entry = sections
                .entry(tool)
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(fields) = entry.as_object_mut() {
                fields.entry("provider").or_insert_with(|| name.clone());
            }
        }
    }
}

fn selected_kinds(tools: &BTreeMap<String, super::tools::Registration>) -> BTreeSet<&'static str> {
    tools
        .values()
        .filter(|registration| registration.module() == Id::Subagents)
        .filter_map(|registration| match registration.slot() {
            "spawn" => Some("spawn"),
            "fork" => Some("fork"),
            _ => None,
        })
        .collect()
}

/// Unselected native slots exist only to satisfy the owned combined configuration validator.
fn inactive_subagent_slots(
    sections: &mut Map<String, Value>,
    selected: &BTreeSet<&'static str>,
    base: &profile::Selection,
) {
    let mut occupied: BTreeSet<String> =
        ["send_message", "interrupt_agent", "list_agents", "report"]
            .into_iter()
            .map(str::to_owned)
            .collect();
    for (namespace, slot) in [("tool-subagent", "spawn"), ("tool-subagent-fork", "fork")] {
        if selected.contains(slot) {
            if let Ok(value) = profile::resolve_namespace(
                namespace,
                sections
                    .get(namespace)
                    .unwrap_or(&Value::Object(Map::new())),
                base,
            ) {
                if let Some(name) = value["toolName"].as_str() {
                    occupied.insert(name.into());
                }
            }
        }
    }
    for (namespace, slot) in [("tool-subagent", "spawn"), ("tool-subagent-fork", "fork")] {
        if selected.contains(slot) {
            continue;
        }
        let mut name = format!("__hydra_unselected_{slot}");
        while !occupied.insert(name.clone()) {
            name.push('_');
        }
        let fields = sections
            .entry(namespace)
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(fields) = fields.as_object_mut() {
            fields.insert("toolName".into(), Value::String(name));
        }
    }
}

fn tool_bearing(id: Id) -> bool {
    matches!(
        id,
        Id::Runtime
            | Id::Shell
            | Id::Jobs
            | Id::Todo
            | Id::Files
            | Id::Browser
            | Id::SkillTools
            | Id::WorkspaceDependencies
            | Id::Mcp
            | Id::Wasm
            | Id::GoalTools
            | Id::ToolWeb
            | Id::Subagents
            | Id::VersionTools
            | Id::Knowledge
            | Id::MediaTools
            | Id::Questions
            | Id::SessionControl
            | Id::Decisions
            | Id::Plan
            | Id::McpResources
            | Id::Workflow
            | Id::Ralph
            | Id::Lsp
            | Id::Schedule
            | Id::AgentTeam
            | Id::CordisInspection
            | Id::Deliverables
            | Id::OfficeKit
    )
}

fn agent_namespace(id: Id, name: &str) -> bool {
    match id {
        Id::Todo => name == "tool-todo",
        Id::Subagents => matches!(name, "tool-subagent" | "tool-subagent-fork"),
        Id::Shell => name == super::shell::NAMESPACE,
        Id::GoalTools => name == "tool-goal",
        Id::TimeContext => name == "time-context",
        Id::LatestReminder => name == "latest-reminder",
        Id::Plan => name == "plan-mode",
        Id::Questions => name == super::ask_user_config::NAMESPACE,
        Id::Workflow => matches!(name, "tool-workflow" | "workflow-ptc"),
        Id::Ralph => name == super::ralph::NAMESPACE,
        Id::Lsp => name == super::lsp::NAMESPACE,
        Id::ToolWeb => name == "tool-web",
        Id::VersionTools => name == super::version_tools::NAMESPACE,
        Id::Deliverables => name == super::deliverables::NAMESPACE,
        Id::OfficeKit => name == "tool-document",
        _ => false,
    }
}

fn legacy_consumer(package: &str) -> Option<(Id, &'static str)> {
    Some(match package {
        "@hydraharness/harness-tool-ask-user" | "@deepseek-ai/dsh-tool-ask-user" => {
            (Id::Questions, super::ask_user_config::NAMESPACE)
        }
        "@hydraharness/harness-tool-session-version" => {
            (Id::VersionTools, super::version_tools::NAMESPACE)
        }
        "@hydraharness/harness-obsidian-knowledge" => (Id::Knowledge, super::knowledge::NAMESPACE),
        "@hydraharness/harness-tool-media" => (Id::MediaTools, super::media::NAMESPACE),
        "@hydraharness/harness-tool-workflow" => (Id::Workflow, "tool-workflow"),
        "@hydraharness/harness-tool-ralph" => (Id::Ralph, super::ralph::NAMESPACE),
        "@hydraharness/harness-tool-lsp" => (Id::Lsp, super::lsp::NAMESPACE),
        "@hydraharness/harness-tool-agent-team" => (Id::AgentTeam, "agent-team"),
        "@hydraharness/harness-tool-schedule" => (Id::Schedule, super::schedule_config::NAMESPACE),
        "@deepseek-ai/dsh-tool-present" | "@hydraharness/harness-tool-present" => {
            (Id::Deliverables, super::deliverables::NAMESPACE)
        }
        "@deepseek-ai/dsh-tool-document" => (Id::OfficeKit, "tool-document"),
        _ => return None,
    })
}

fn config_free_tool(package: &str) -> Option<(Id, &'static str)> {
    match package {
        "@deepseek-ai/dsh-tool-session-control" | "@hydraharness/harness-tool-session-control" => {
            Some((Id::SessionControl, super::session_control::NAME))
        }
        "@deepseek-ai/dsh-tool-workspace-dependencies" => Some((
            Id::WorkspaceDependencies,
            super::workspace_dependencies_tool::NAME,
        )),
        _ => None,
    }
}

fn persistent_shell_platform(package: &str) -> Option<bool> {
    match package {
        "@hydraharness/harness-tool-pwsh-persistent" | "@deepseek-ai/dsh-tool-pwsh-persistent" => {
            Some(true)
        }
        "@hydraharness/harness-tool-bash-persistent" | "@deepseek-ai/dsh-tool-bash-persistent" => {
            Some(false)
        }
        _ => None,
    }
}

fn tool_dependencies(owner: Id) -> &'static [Id] {
    match owner {
        Id::Ralph => &[Id::Workflow, Id::Subagents],
        Id::Lsp => &[Id::Files],
        _ => &[],
    }
}

/// Apply Host plugin enablement to a resolved Agent graph without changing its saved source.
pub(super) fn disable_agent_consumers(graph: &mut ResolvedGraph, disabled: &BTreeSet<Id>) {
    for entry in graph.entries.iter_mut().filter(|entry| !entry.group) {
        let Some(package) = entry.package.as_deref() else {
            continue;
        };
        let owner = Id::parse(package)
            .filter(|id| {
                tool_bearing(*id)
                    || matches!(id, Id::TimeContext | Id::LatestReminder | Id::Compaction | Id::Pruner | Id::Goal)
            })
            .or_else(|| legacy_consumer(package).map(|(id, _)| id))
            .or_else(|| config_free_tool(package).map(|(id, _)| id))
            .or_else(|| persistent_shell_platform(package).map(|_| Id::Shell))
            .or(match package {
                "@hydraharness/harness-time-context" => Some(Id::TimeContext),
                "@deepseek-ai/dsh-latest-reminder" | "@hydraharness/harness-latest-reminder" => {
                    Some(Id::LatestReminder)
                }
                "@deepseek-ai/dsh-compaction-basic" | "@hydraharness/harness-compaction-basic" => {
                    Some(Id::Compaction)
                }
                "@deepseek-ai/dsh-compaction-tool-result-pruner"
                | "@hydraharness/harness-compaction-tool-result-pruner" => Some(Id::Pruner),
                "@deepseek-ai/dsh-command-goal" | "@hydraharness/harness-command-goal" => Some(Id::Goal),
                "@hydraharness/harness-workflow-ptc" => Some(Id::Workflow),
                "@hydraharness/harness-tool-todo" => Some(Id::Todo),
                "@hydraharness/harness-tool-subagent"
                | "@hydraharness/harness-tool-subagent-control"
                | "@hydraharness/harness-tool-subagent-control/list-agents" => Some(Id::Subagents),
                _ => None,
            });
        if owner.is_some_and(|id| {
            disabled.contains(&id) || tool_dependencies(id).iter().any(|dep| disabled.contains(dep))
        }) {
            entry.disabled = Node::Bool(true);
        }
    }
}

fn logical_provider(service: &str) -> Option<Id> {
    Some(match service {
        "agents" | "tools" | "systemPrompt" | "sessions" | "settings" | "credentials" | "llm"
        | "attachments" => Id::Runtime,
        "subagents" => Id::Subagents,
        "userQuestions" => Id::Questions,
        "planMode" => Id::Plan,
        "mcpResources" => Id::McpResources,
        "workflowEngine" => Id::Workflow,
        "lsp" => Id::Lsp,
        "schedule" => Id::Schedule,
        "agentTeams" => Id::AgentTeam,
        "shell" => Id::Shell,
        "jobs" => Id::Jobs,
        "skills" => Id::SkillTools,
        "fs" => Id::Files,
        "goals" => Id::Goal,
        "web" => Id::Web,
        _ => return None,
    })
}

/// Convert literal YAML values without evaluating expressions or accepting nonfinite numbers.
fn literal(node: &Node) -> Result<Value, &'static str> {
    Ok(match node {
        Node::Null => Value::Null,
        Node::Bool(value) => Value::Bool(*value),
        Node::Text(value) => Value::String(value.clone()),
        Node::Integer(value) => Value::Number(Number::from(*value)),
        Node::Real(value) => Value::Number(
            value
                .parse::<f64>()
                .ok()
                .and_then(Number::from_f64)
                .ok_or("unsupported-number")?,
        ),
        Node::Expression(_) => return Err("expression-not-supported"),
        Node::List(values) => Value::Array(values.iter().map(literal).collect::<Result<_, _>>()?),
        Node::Map(values) => Value::Object(
            values
                .iter()
                .map(|(key, value)| Ok((key.clone(), literal(value)?)))
                .collect::<Result<_, &'static str>>()?,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn latest_reminder_requires_one_scoped_selection_and_uses_the_shared_provider() {
        let host = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: reminder, name: 'hydra-native:latest-reminder', config: {namespaces: {latest-reminder: {language: en, timeZone: UTC}}}}\n";
        let alias = "- insert:\n  - {id: reminder, name: '@deepseek-ai/dsh-latest-reminder', config: {language: ja}}\n";
        let native = "- insert:\n  - {id: reminder, name: 'hydra-native:latest-reminder', config: {tools: []}}\n";
        assert!(plan(compile(host, "[]")).agents["test"]
            .latest_reminder
            .is_none());
        for source in [alias, native] {
            let compiled = plan(compile(host, source));
            let selected = &compiled.agents["test"];
            assert!(selected.latest_reminder.is_some());
            assert!(selected.tools.is_empty());
            assert!(selected.required_providers.contains(&Id::LatestReminder));
            let mut disabled = graph(source);
            disable_agent_consumers(&mut disabled, &BTreeSet::from([Id::LatestReminder]));
            let compiled = plan(analyze(
                &graph(host),
                &BTreeMap::from([("test".into(), disabled)]),
                &deployment(),
            ));
            assert!(compiled.agents["test"].latest_reminder.is_none());
        }
        let repeated = "- insert:\n  - {id: first, name: 'hydra-native:latest-reminder', config: {tools: []}}\n  - {id: second, name: '@deepseek-ai/dsh-latest-reminder'}\n";
        assert!(compile(host, repeated).plan.is_none());
        assert!(compile(host, "- insert:\n  - {id: invalid, name: '@deepseek-ai/dsh-latest-reminder', config: {timeZone: invalid/zone}}\n").plan.is_none());
    }

    #[test]
    fn scoped_compaction_starts_from_independent_defaults_and_rejects_duplicate_selection() {
        let host = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: compaction, name: 'hydra-native:compaction', config: {namespaces: {compaction-basic: {auto: false, maxTokens: 99}}}}\n";
        for consumer in [
            "{id: compact, name: '@deepseek-ai/dsh-compaction-basic'}",
            "{id: compact, name: 'hydra-native:compaction', config: {tools: []}}",
        ] {
            let source = format!("- insert:\n  - {consumer}\n");
            let compiled = plan(compile(host, &source));
            let selected = &compiled.agents["test"];
            let config = selected.scoped_compaction.as_ref().unwrap();
            assert!(config.automatic);
            assert_eq!(config.policy("fixture", "fixture").max_tokens, 65_536);
            assert_eq!(compiled.host.settings["compaction-basic"]["auto"], false);
            assert!(selected.tools.is_empty());
            assert!(selected.required_providers.contains(&Id::Compaction));
        }
        let repeated = "- insert:\n  - {id: first, name: '@deepseek-ai/dsh-compaction-basic'}\n  - {id: second, name: 'hydra-native:compaction', config: {tools: []}}\n";
        assert!(compile(host, repeated).plan.is_none());
        assert!(compile(host, "- insert:\n  - {id: invalid, name: '@deepseek-ai/dsh-compaction-basic', config: {maxTokens: 0}}\n").plan.is_none());
    }

    #[test]
    fn action_cards_are_one_host_effect_without_an_agent_tool() {
        for provider in [
            "{id: cards, name: 'hydra-native:action-cards', config: {namespaces: {action-cards: {enabled: false}}}}",
            "{id: cards, name: '@deepseek-ai/dsh-action-cards', config: {enabled: false}}",
        ] {
            let host = format!("- insert:\n  - {{id: runtime, name: 'hydra-native:runtime'}}\n  - {provider}\n");
            let compiled = plan(compile(&host, "[]"));
            assert!(compiled.host.providers.contains(&Id::ActionCards));
            assert_eq!(compiled.host.settings["action-cards"], json!({"enabled":false}));
            assert!(compiled.agents["test"].tools.is_empty());
        }
        let repeated = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: cards, name: 'hydra-native:action-cards'}\n  - {id: duplicate, name: '@deepseek-ai/dsh-action-cards'}\n";
        assert!(compile(repeated, "[]").plan.is_none());
    }

    #[test]
    fn device_hub_is_one_host_provider_with_private_settings() {
        for provider in [
            "{id: devices, name: 'hydra-native:device-hub', config: {namespaces: {device-hub: {maxDevices: 8}}}}",
            "{id: devices, name: '@deepseek-ai/dsh-device-hub', config: {maxDevices: 8}}",
        ] {
            let host = format!("- insert:\n  - {{id: runtime, name: 'hydra-native:runtime'}}\n  - {provider}\n");
            let compiled = plan(compile(&host, "[]"));
            assert!(compiled.host.providers.contains(&Id::DeviceHub));
            assert_eq!(compiled.host.settings["device-hub"], json!({"maxDevices":8}));
            assert!(compiled.agents["test"].tools.is_empty());
        }
        let host = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: devices, name: 'hydra-native:device-hub'}\n";
        let repeated =
            format!("{host}  - {{id: duplicate, name: '@deepseek-ai/dsh-device-hub'}}\n");
        assert!(compile(&repeated, "[]").plan.is_none());
        assert!(compile(
            host,
            "- insert:\n  - {id: devices, name: 'hydra-native:device-hub', config: {tools: []}}\n"
        )
        .plan
        .is_none());
        assert!(compile("- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: devices, name: '@deepseek-ai/dsh-device-hub', config: {maxDevices: 0}}\n", "[]").plan.is_none());
    }

    #[test]
    fn deepseek_chat_import_is_one_host_provider_with_private_settings() {
        for provider in [
            "{id: importer, name: 'hydra-native:deepseek-chat-import', config: {namespaces: {deepseek-chat-import: {maxSessions: 8}}}}",
            "{id: importer, name: '@deepseek-ai/dsh-deepseek-chat-import', config: {maxSessions: 8}}",
        ] {
            let host = format!("- insert:\n  - {{id: runtime, name: 'hydra-native:runtime'}}\n  - {provider}\n");
            let compiled = plan(compile(&host, "[]"));
            assert!(compiled.host.providers.contains(&Id::DeepSeekChatImport));
            assert_eq!(
                compiled.host.settings["deepseek-chat-import"],
                json!({"maxSessions":8})
            );
            assert!(compiled.agents["test"].tools.is_empty());
        }
        let host = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: importer, name: 'hydra-native:deepseek-chat-import'}\n";
        let repeated =
            format!("{host}  - {{id: duplicate, name: '@deepseek-ai/dsh-deepseek-chat-import'}}\n");
        assert!(compile(&repeated, "[]").plan.is_none());
        assert!(compile(
            host,
            "- insert:\n  - {id: importer, name: 'hydra-native:deepseek-chat-import', config: {tools: []}}\n"
        )
        .plan
        .is_none());
        assert!(compile("- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: importer, name: '@deepseek-ai/dsh-deepseek-chat-import', config: {maxSessions: 0}}\n", "[]").plan.is_none());
    }

    #[test]
    fn cli_account_alias_selects_one_host_registry_and_refuses_agent_scope() {
        let runtime = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n";
        let alias = format!("{runtime}  - {{id: accounts, name: '@deepseek-ai/dsh-cli-account', config: {{commandTimeoutMs: 80}}}}\n");
        let compiled = plan(compile(&alias, "[]"));
        assert!(compiled.host.providers.contains(&Id::CliAccounts));
        assert_eq!(compiled.host.settings["cli-accounts"], json!({"commandTimeoutMs":80}));
        let native = "  - {id: native-accounts, name: 'hydra-native:cli-accounts'}\n";
        assert!(compile(&format!("{alias}{native}"), "[]").plan.is_none());
        assert!(compile(&alias, &format!("- insert:\n{native}")).plan.is_none());
    }

    #[test]
    fn wecom_and_feishu_aliases_configure_the_shared_cli_registry_once() {
        let runtime = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n";
        let vendor = "  - {id: wecom, name: '@deepseek-ai/dsh-wecom'}\n";
        let feishu = "  - {id: feishu, name: '@deepseek-ai/dsh-feishu'}\n";
        let service = "  - {id: accounts, name: '@deepseek-ai/dsh-cli-account', config: {commandTimeoutMs: 80}}\n";
        let graph = format!("{runtime}{vendor}{service}{feishu}");
        let compiled = plan(compile(&graph, "[]"));
        assert_eq!(compiled.host.settings["cli-accounts"], json!({"commandTimeoutMs":80,"wecom":{},"feishu":{}}));
        assert_eq!(compiled.host.providers, BTreeSet::from([Id::Runtime, Id::CliAccounts]));
        assert!(!compiled.agents["test"].tools.keys().any(|name| name.contains("wecom")));
        assert!(compile(&format!("{runtime}{vendor}"), "[]").plan.is_none());
        assert!(compile(&format!("{graph}  - {{id: duplicate, name: '@deepseek-ai/dsh-wecom'}}\n"), "[]").plan.is_none());
        assert!(compile(&format!("{graph}  - {{id: duplicate, name: '@deepseek-ai/dsh-feishu'}}\n"), "[]").plan.is_none());
    }

    #[test]
    fn linear_and_notion_aliases_configure_one_shared_mcp_provider() {
        let runtime = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n";
        let linear = "  - {id: linear, name: '@deepseek-ai/dsh-linear'}\n";
        let notion =
            "  - {id: notion, name: '@deepseek-ai/dsh-notion', config: {toolLoading: eager}}\n";
        let service = "  - {id: mcp, name: 'hydra-native:mcp'}\n";
        let graph = format!("{runtime}{linear}{service}{notion}");
        let compiled = plan(compile(&graph, "[]"));
        assert_eq!(
            compiled.host.settings["mcp-connectors"],
            json!({"linear":{},"notion":{"toolLoading":"eager"}})
        );
        assert_eq!(
            compiled.host.providers,
            BTreeSet::from([Id::Runtime, Id::Mcp])
        );
        for package in ["@deepseek-ai/dsh-linear", "@deepseek-ai/dsh-notion"] {
            assert!(compile(
                &format!("{graph}  - {{id: duplicate, name: '{package}'}}\n"),
                "[]"
            )
            .plan
            .is_none());
            assert!(compile(
                &graph,
                &format!("- insert:\n  - {{id: connector, name: '{package}'}}\n")
            )
            .plan
            .is_none());
        }
        assert!(compile(&format!("{runtime}{linear}"), "[]").plan.is_none());
        let native = [runtime,
            "  - {id: mcp, name: 'hydra-native:mcp', config: {namespaces: {mcp-connectors: {linear: {}}}}}\n",
            linear,
        ].concat();
        assert!(compile(&native, "[]").plan.is_none());
        let malformed = format!("{runtime}{service}  - {{id: linear, name: '@deepseek-ai/dsh-linear', config: {{toolLoading: invalid}}}}\n");
        assert!(compile(&malformed, "[]").plan.is_none());
    }

    #[test]
    fn session_control_is_explicit_and_aliases_share_one_registration() {
        let host = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: messages, name: 'hydra-native:session-control'}\n";
        for package in [
            "@deepseek-ai/dsh-tool-session-control",
            "@hydraharness/harness-tool-session-control",
        ] {
            let agent =
                format!("- insert:\n  - {{id: messages, name: '{package}', config: {{}}}}\n");
            let compiled = plan(compile(host, &agent));
            let selected = &compiled.agents["test"];
            assert_eq!(selected.tools.len(), 1);
            assert_eq!(
                selected.tools[super::super::session_control::NAME].module(),
                Id::SessionControl
            );
            assert_eq!(
                selected.required_providers,
                BTreeSet::from([Id::SessionControl])
            );
            let alias_host = format!("- insert:\n  - {{id: runtime, name: 'hydra-native:runtime'}}\n  - {{id: messages, name: '{package}'}}\n");
            assert!(compile(&alias_host, &agent_source()).plan.is_some());
            let mut disabled = graph(&agent);
            disable_agent_consumers(&mut disabled, &BTreeSet::from([Id::SessionControl]));
            let compiled = analyze(
                &graph(host),
                &BTreeMap::from([("test".into(), disabled)]),
                &deployment(),
            );
            assert!(plan(compiled).agents["test"].tools.is_empty());
            let invalid = format!("- insert:\n  - {{id: messages, name: '{package}', config: {{sender: fabricated}}}}\n");
            assert!(compile(host, &invalid).plan.is_none());
        }
        assert!(plan(compile(host, "[]")).agents["test"].tools.is_empty());
        let explicit = plan(compile(host, &agent_source()));
        assert_eq!(explicit.agents["test"].tools.len(), 1);
        let duplicate = "- insert:\n  - {id: first, name: '@deepseek-ai/dsh-tool-session-control'}\n  - {id: second, name: '@hydraharness/harness-tool-session-control'}\n";
        assert!(compile(host, duplicate).plan.is_none());
        assert!(compile(
            "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n",
            &agent_source()
        )
        .plan
        .is_none());
    }

    fn agent_source() -> String {
        format!("- insert:\n  - {{id: messages, name: 'hydra-native:session-control', config: {{tools: [{}]}}}}\n", super::super::session_control::NAME)
    }

    const HOST: &str = r#"
- insert:
  - {id: runtime, name: 'hydra-native:runtime'}
  - {id: todo, name: 'hydra-native:todo'}
  - {id: files, name: 'hydra-native:workspace-files'}
  - id: subagents
    name: '@hydraharness/harness-subagent'
    config: {maxActivePerTree: 4, maxChildrenPerTree: 8}
  - id: spawn
    name: '@hydraharness/harness-subagent-spawn-in-process'
    config: {providerName: worker}
  - id: fork
    name: '@hydraharness/harness-subagent-fork-in-process'
    config: {providerName: archiver}
  - id: report
    name: '@hydraharness/harness-tool-subagent-report'
    config: {reportDelivery: quiet}
"#;

    fn graph(source: &str) -> ResolvedGraph {
        super::super::migration::from_patches("web", &[("fixture", source)]).unwrap()
    }

    fn deployment() -> Deployment {
        Deployment {
            default_model: profile::Selection::new("fixture", "model"),
            platform: if cfg!(windows) {
                Platform::Windows
            } else if cfg!(target_os = "macos") {
                Platform::Macos
            } else {
                Platform::Linux
            },
            sealed_client_modules: BTreeSet::new(),
            available_providers: Id::ALL.into_iter().collect(),
        }
    }

    fn compile(host: &str, agent: &str) -> Analysis {
        analyze(
            &graph(host),
            &BTreeMap::from([("test".into(), graph(agent))]),
            &deployment(),
        )
    }

    fn plan(analysis: Analysis) -> CompiledComposition {
        match analysis.plan {
            Some(plan) => plan,
            None => panic!(
                "compilation refused: {}",
                serde_json::to_string(&analysis.diagnostics).unwrap()
            ),
        }
    }

    #[test]
    fn question_consumer_modes_compile_into_one_owned_tool_and_private_settings() {
        let host = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: questions, name: 'hydra-native:user-questions'}\n";
        for package in [
            "@hydraharness/harness-tool-ask-user",
            "@deepseek-ai/dsh-tool-ask-user",
        ] {
            for mode in ["legacy", "timed"] {
                let agent = format!(
                    "- insert:\n  - {{id: tool-ask-user, name: '{package}', config: {{mode: {mode}, timeout: -1}}}}\n"
                );
                let compiled = plan(compile(host, &agent));
                let agent = &compiled.agents["test"];
                let settings =
                    profile::composition_snapshot(&agent.settings, &deployment().default_model)
                        .unwrap();
                assert_eq!(settings.ask_user().timeout, -1);
                assert_eq!(
                    settings.ask_user().mode,
                    if mode == "timed" {
                        super::super::ask_user_config::Mode::Timed
                    } else {
                        super::super::ask_user_config::Mode::Legacy
                    }
                );
                assert_eq!(
                    agent.tools.keys().map(String::as_str).collect::<Vec<_>>(),
                    ["ask_user_question"]
                );
                assert_eq!(agent.required_providers, BTreeSet::from([Id::Questions]));
            }
        }
        let native = "- insert:\n  - id: questions\n    name: 'hydra-native:user-questions'\n    config:\n      namespaces:\n        tool-ask-user: {mode: timed, timeout: 7}\n      tools: [ask_user_question]\n";
        let defaults = plan(compile(
            host,
            "- insert:\n  - {id: tool-ask-user, name: '@hydraharness/harness-tool-ask-user'}\n",
        ));
        assert_eq!(
            profile::composition_snapshot(
                &defaults.agents["test"].settings,
                &deployment().default_model
            )
            .unwrap()
            .ask_user(),
            super::super::ask_user_config::Config::default()
        );
        let compiled = plan(compile(host, native));
        let settings = profile::composition_snapshot(
            &compiled.agents["test"].settings,
            &deployment().default_model,
        )
        .unwrap();
        assert_eq!(
            settings.ask_user(),
            super::super::ask_user_config::Config {
                mode: super::super::ask_user_config::Mode::Timed,
                timeout: 7
            }
        );
    }

    #[test]
    fn duplicate_question_modes_and_invalid_wait_configuration_are_refused() {
        let host = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: questions, name: 'hydra-native:user-questions'}\n";
        let duplicate = "- insert:\n  - {id: first, name: '@hydraharness/harness-tool-ask-user', config: {mode: legacy}}\n  - {id: second, name: '@deepseek-ai/dsh-tool-ask-user', config: {mode: timed}}\n";
        let analysis = compile(host, duplicate);
        assert!(analysis.plan.is_none());
        assert!(analysis
            .diagnostics
            .iter()
            .any(|error| error.code == "duplicate-consumer-config"));
        let mixed = "- insert:\n  - {id: first, name: 'hydra-native:user-questions', config: {tools: [ask_user_question]}}\n  - {id: second, name: '@hydraharness/harness-tool-ask-user', config: {mode: timed}}\n";
        let analysis = compile(host, mixed);
        assert!(analysis.plan.is_none());
        assert!(analysis
            .diagnostics
            .iter()
            .any(|error| error.code == "duplicate-tool-name"));
        let invalid = "- insert:\n  - {id: questions, name: '@hydraharness/harness-tool-ask-user', config: {mode: timed, timeout: 0}}\n";
        let analysis = compile(host, invalid);
        assert!(analysis.plan.is_none());
        assert!(analysis
            .diagnostics
            .iter()
            .any(|error| error.code == "invalid-namespace-config"));
    }

    #[test]
    fn image_offload_mounts_once_in_the_host_and_is_inherited_by_authored_agents() {
        for package in [
            "hydra-native:compaction-image-offload",
            "@hydraharness/harness-compaction-image-offload",
            "@deepseek-ai/dsh-compaction-image-offload",
        ] {
            let host = format!(
                "- insert:\n  - {{id: runtime, name: 'hydra-native:runtime'}}\n  - {{id: offload, name: '{package}'}}\n"
            );
            let compiled = plan(compile(&host, "[]"));
            assert_eq!(
                compiled
                    .host
                    .providers
                    .iter()
                    .filter(|id| **id == Id::ImageOffload)
                    .count(),
                1
            );
            assert!(compiled.agents["test"].tools.is_empty());
            assert!(!compiled.agents["test"]
                .required_providers
                .contains(&Id::ImageOffload));
            let duplicate = format!(
                "{host}  - {{id: duplicate, name: 'hydra-native:compaction-image-offload'}}\n"
            );
            let refused = compile(&duplicate, "[]");
            assert!(refused.plan.is_none());
            assert!(refused
                .diagnostics
                .iter()
                .any(|error| error.code == "duplicate-provider-declaration"));
            let invalid = format!(
                "- insert:\n  - {{id: runtime, name: 'hydra-native:runtime'}}\n  - {{id: offload, name: '{package}', config: {{enabled: true}}}}\n"
            );
            assert!(compile(&invalid, "[]").plan.is_none());
        }
        let host = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: offload, name: 'hydra-native:compaction-image-offload'}\n";
        for agent in [
            "- insert:\n  - {id: offload, name: 'hydra-native:compaction-image-offload', config: {tools: []}}\n",
            "- insert:\n  - {id: offload, name: '@hydraharness/harness-compaction-image-offload'}\n",
        ] {
            assert!(compile(host, agent).plan.is_none());
        }
        let unavailable = Deployment {
            available_providers: BTreeSet::from([Id::Runtime]),
            ..deployment()
        };
        assert!(analyze(&graph(host), &BTreeMap::new(), &unavailable)
            .plan
            .is_none());
    }

    #[test]
    fn pinned_team_service_and_consumer_share_a_single_native_owner() {
        for rows in [
            "  - {id: team, name: '@hydraharness/harness-agent-team', config: {maxTasks: 17}}\n  - {id: tools, name: '@hydraharness/harness-tool-agent-team'}\n",
            "  - {id: tools, name: '@hydraharness/harness-tool-agent-team'}\n  - {id: team, name: '@hydraharness/harness-agent-team', config: {maxTasks: 17}}\n",
        ] {
            let host =
                format!("- insert:\n  - {{id: runtime, name: 'hydra-native:runtime'}}\n{rows}");
            let compiled = plan(compile(
                &host,
                "- insert:\n  - {id: team, name: '@hydraharness/harness-tool-agent-team'}\n",
            ));
            assert_eq!(
                compiled
                    .host
                    .providers
                    .iter()
                    .filter(|id| **id == Id::AgentTeam)
                    .count(),
                1
            );
            let agent = &compiled.agents["test"];
            assert_eq!(agent.tools.len(), 4);
            assert!(
                agent
                    .tools
                    .values()
                    .all(|row| row.module() == Id::AgentTeam)
            );
            assert_eq!(agent.settings["agent-team"]["maxTasks"], 17);
            let duplicate = format!(
                "{host}  - {{id: duplicate, name: '@hydraharness/harness-tool-agent-team'}}\n"
            );
            assert!(compile(&duplicate, "[]").plan.is_none());
            assert!(compile(&host,"- insert:\n  - {id: team, name: '@hydraharness/harness-tool-agent-team', config: {interrupt: false}}\n").plan.is_none());
        }
        assert!(compile(
            "- insert:\n  - {id: tools, name: '@hydraharness/harness-tool-agent-team'}\n",
            "[]"
        )
        .plan
        .is_none());
    }

    #[test]
    fn legacy_consumers_keep_host_owned_providers_and_capture_agent_read_limits() {
        let host = r#"
- insert:
  - {id: runtime, name: 'hydra-native:runtime'}
  - id: versions
    name: '@hydraharness/harness-tool-session-version'
    config: {maxReferenceBytes: 65536, catalogPageSize: 50}
  - id: knowledge
    name: '@hydraharness/harness-obsidian-knowledge'
    config: {mcpUrl: 'http://127.0.0.1:27123/mcp/'}
  - id: media
    name: '@hydraharness/harness-tool-media'
    config: {openai: {maxImages: 2}}
"#;
        let agent = r#"
- insert:
  - id: versions
    name: '@hydraharness/harness-tool-session-version'
    config: {maxReferenceBytes: 256, catalogPageSize: 1}
  - {id: knowledge, name: '@hydraharness/harness-obsidian-knowledge'}
  - {id: media, name: '@hydraharness/harness-tool-media'}
"#;
        let compiled = plan(compile(host, agent));
        let selected = &compiled.agents["test"];
        assert_eq!(selected.tools.len(), 9);
        assert_eq!(
            selected.settings["tool-session-version"],
            json!({"maxReferenceBytes":256,"catalogPageSize":1})
        );
        assert_eq!(
            compiled.host.settings["tool-session-version"],
            json!({"maxReferenceBytes":65536,"catalogPageSize":50})
        );
        assert_eq!(
            selected.settings["obsidian-knowledge"],
            compiled.host.settings["obsidian-knowledge"]
        );
        assert_eq!(
            selected.settings["tool-media"],
            compiled.host.settings["tool-media"]
        );
        assert_eq!(selected.settings["tool-media"]["openai"]["maxImages"], 2);
        assert!(selected.required_providers.contains(&Id::VersionTools));
        assert!(selected.required_providers.contains(&Id::Knowledge));
        assert!(selected.required_providers.contains(&Id::MediaTools));
        assert!(!selected.tools.contains_key("todo_write"));

        for rejected in [
            "- insert:\n  - id: knowledge\n    name: '@hydraharness/harness-obsidian-knowledge'\n    config: {mcpUrl: 'http://private_endpoint_marker.invalid/'}\n",
            "- insert:\n  - id: knowledge\n    name: 'hydra-native:obsidian-knowledge'\n    config: {namespaces: {obsidian-knowledge: {mcpUrl: 'http://private_endpoint_marker.invalid/'}}, tools: [obsidian_knowledge_read]}\n",
            "- insert:\n  - id: media\n    name: '@hydraharness/harness-tool-media'\n    config: {openai: {baseURL: 'http://private_endpoint_marker.invalid/', apiKeyEnv: private_provider_marker}}\n",
            "- insert:\n  - id: media\n    name: 'hydra-native:tool-media'\n    config: {namespaces: {tool-media: {openai: {baseURL: 'http://private_endpoint_marker.invalid/', apiKeyEnv: private_provider_marker}}}, tools: [image_generate]}\n",
        ] {
            let analysis = compile(host, rejected);
            assert!(analysis.plan.is_none());
            assert!(analysis.diagnostics.iter().any(|item| matches!(
                item.code,
                "consumer-config-not-supported" | "namespace-not-owned-by-consumer"
            )));
            assert!(
                !serde_json::to_string(&analysis.diagnostics)
                    .unwrap()
                    .contains("private_endpoint_marker")
            );
            assert!(
                !serde_json::to_string(&analysis.diagnostics)
                    .unwrap()
                    .contains("private_provider_marker")
            );
        }
        let missing = compile(
            "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n",
            "- insert:\n  - {id: knowledge, name: '@hydraharness/harness-obsidian-knowledge'}\n",
        );
        assert!(missing.plan.is_none());
        assert!(missing
            .diagnostics
            .iter()
            .any(|item| item.code == "consumer-provider-not-declared"));
    }

    #[test]
    fn separate_agents_keep_parallel_policy_and_do_not_inherit_host_tools() {
        let agents = BTreeMap::from([
            (
                "parallel".into(),
                graph(
                    "- insert:\n  - {id: todo, name: '@hydraharness/harness-tool-todo', config: {allowParallelInProgress: true}}\n  - {id: delegate, name: '@hydraharness/harness-tool-subagent', config: {provider: worker, toolName: write}}\n",
                ),
            ),
            (
                "serial".into(),
                graph(
                    "- insert:\n  - id: todo\n    name: 'hydra-native:todo'\n    config: {namespaces: {tool-todo: {allowParallelInProgress: false}}, tools: [todo_write]}\n",
                ),
            ),
            (
                "presentation".into(),
                graph(
                    "- insert:\n  - {id: presentation, name: '@hydraharness/harness-agent-tool-presentation', config: {mode: both}}\n",
                ),
            ),
        ]);
        let plan = plan(analyze(&graph(HOST), &agents, &deployment()));
        assert_eq!(plan.host.settings["subagent"]["maxActivePerTree"], 4);
        assert_eq!(plan.host.settings["subagent"]["maxChildrenPerTree"], 8);
        assert!(plan.host.report_setup);
        assert_eq!(
            plan.agents["parallel"].settings["tool-todo"]["allowParallelInProgress"],
            true
        );
        assert_eq!(
            plan.agents["serial"].settings["tool-todo"]["allowParallelInProgress"],
            false
        );
        assert_eq!(
            plan.agents["serial"]
                .tools
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["todo_write"]
        );
        let registration = plan.agents["parallel"].tools["write"];
        assert!(registration.module() == Id::Subagents && registration.slot() == "spawn");
        assert_eq!(
            plan.agents["parallel"].settings["tool-subagent"]["backgroundMode"],
            "one-shot"
        );
        assert!(plan.agents["presentation"].presentation == code::Mode::Both);
        assert!(plan.agents["presentation"].tools.is_empty());
    }

    #[test]
    fn canonical_fork_defaults_do_not_activate_the_unused_spawn_slot() {
        let plan = plan(compile(
            HOST,
            "- insert:\n  - {id: delegate, name: '@hydraharness/harness-tool-subagent', config: {provider: archiver}}\n",
        ));
        let agent = &plan.agents["test"];
        assert_eq!(agent.tools.len(), 1);
        assert_eq!(agent.tools["subagent"].slot(), "fork");
        assert_eq!(
            agent.settings["tool-subagent-fork"]["backgroundMode"],
            "one-shot"
        );
        assert_eq!(agent.settings["tool-subagent-fork"]["provider"], "archiver");
        assert!(agent
            .tools
            .keys()
            .all(|name| !name.starts_with("__hydra_unselected_")));
        assert!(agent.settings["tool-subagent"]["toolName"]
            .as_str()
            .unwrap()
            .starts_with("__hydra_unselected_"));
    }

    #[test]
    fn validator_defaults_never_supply_an_undeclared_subagent_provider() {
        let host = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: subagents, name: '@hydraharness/harness-subagent'}\n  - {id: spawn, name: '@hydraharness/harness-subagent-spawn-in-process'}\n";
        let analysis = compile(
            host,
            "- insert:\n  - {id: delegate, name: '@hydraharness/harness-tool-subagent', config: {provider: fork}}\n",
        );
        assert!(analysis.plan.is_none());
        assert!(analysis
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "subagent-provider-not-declared"));
        let plan = plan(compile(
            host,
            "- insert:\n  - {id: controls, name: '@hydraharness/harness-tool-subagent-control/list-agents'}\n",
        ));
        assert!(plan.host.subagent_providers.contains_key("spawn"));
        assert!(!plan.host.subagent_providers.contains_key("fork"));
        assert_eq!(plan.agents["test"].tools["list_agents"].slot(), "list");
    }

    #[test]
    fn native_consumers_require_owned_namespaces_and_exact_tool_selection() {
        let plan = plan(compile(
            HOST,
            "- insert:\n  - {id: todo, name: 'hydra-native:todo', config: {tools: []}}\n",
        ));
        assert!(plan.agents["test"].tools.is_empty());
        for entry in [
            "{id: todo, name: 'hydra-native:todo'}",
            "{id: todo, name: 'hydra-native:todo', config: {tools: [write]}}",
            "{id: todo, name: 'hydra-native:todo', config: {namespaces: {permission: {defaultPreset: danger-full-access}}, tools: [todo_write]}}",
            "{id: title, name: 'hydra-native:session-titles', config: {tools: []}}",
            "{id: todo, name: '@hydraharness/harness-tool-todo'}",
        ] {
            assert!(
                compile(HOST, &format!("- insert:\n  - {entry}\n"))
                    .plan
                    .is_none()
            );
        }
    }

    #[test]
    fn agent_namespaces_require_an_implemented_scoped_effect_owner() {
        let host = graph(&format!(
            "{HOST}\n- insert:\n  - {{id: browser, name: 'hydra-native:browser'}}\n"
        ));
        let mut deployment = deployment();
        deployment.platform = Platform::Windows;
        let no_override = BTreeMap::from([(
            "test".into(),
            graph(
                "- insert:\n  - {id: browser, name: 'hydra-native:browser', config: {tools: []}}\n",
            ),
        )]);
        assert!(analyze(&host, &no_override, &deployment).plan.is_some());
        let ignored_override = BTreeMap::from([(
            "test".into(),
            graph(
                "- insert:\n  - {id: browser, name: 'hydra-native:browser', config: {tools: [], namespaces: {browser-electron: {controlEnabled: false}}}}\n",
            ),
        )]);
        let analysis = analyze(&host, &ignored_override, &deployment);
        assert!(analysis.plan.is_none());
        assert!(analysis
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "namespace-not-owned-by-consumer"));
        let provider_only = compile(
            HOST,
            "- insert:\n  - {id: personalization, name: 'hydra-native:personalization', config: {tools: [], namespaces: {personalization: {personality: friendly}}}}\n",
        );
        assert!(provider_only.plan.is_none());
        assert!(provider_only
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "native-agent-provider-not-supported"));
        let jobs_host = graph(&format!(
            "{HOST}\n- insert:\n  - {{id: jobs, name: 'hydra-native:jobs'}}\n"
        ));
        let jobs = BTreeMap::from([(
            "test".into(),
            graph(
                "- insert:\n  - {id: jobs, name: 'hydra-native:jobs', config: {tools: [], namespaces: {tool-jobs: {waitTimeoutMs: 100}}}}\n",
            ),
        )]);
        let analysis = analyze(&jobs_host, &jobs, &deployment);
        assert!(analysis.plan.is_none());
        assert!(analysis
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "namespace-not-owned-by-consumer"));
    }

    #[test]
    fn duplicate_selected_names_and_consumer_kinds_are_refused() {
        for entries in [
            "  - {id: spawn, name: '@hydraharness/harness-tool-subagent', config: {provider: worker}}\n  - {id: fork, name: '@hydraharness/harness-tool-subagent', config: {provider: archiver}}\n",
            "  - {id: first, name: '@hydraharness/harness-tool-subagent', config: {provider: worker, toolName: first}}\n  - {id: second, name: '@hydraharness/harness-tool-subagent', config: {provider: worker, toolName: second}}\n",
            "  - {id: files, name: 'hydra-native:workspace-files', config: {tools: [write]}}\n  - {id: delegate, name: '@hydraharness/harness-tool-subagent', config: {provider: worker, toolName: write}}\n",
        ] {
            assert!(
                compile(HOST, &format!("- insert:\n{entries}"))
                    .plan
                    .is_none()
            );
        }
    }

    #[test]
    fn report_is_host_child_setup_and_reserved_control_aliases_stay_unsupported() {
        let report = compile(
            HOST,
            "- insert:\n  - {id: report, name: 'hydra-native:subagents', config: {tools: [report]}}\n",
        );
        assert!(report.plan.is_none());
        assert!(report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "report-is-child-setup-only"));
        assert!(compile(HOST, "- insert:\n  - {id: delegate, name: '@hydraharness/harness-tool-subagent', config: {provider: worker, toolName: send_message}}\n").plan.is_none());
    }

    #[test]
    fn disabled_unsupported_rows_are_inert_but_enabled_values_never_leak_diagnostics() {
        let disabled = "- insert:\n  - {id: dormant, name: '@fixture/unsupported', disabled: true, config: {secret: !!js process.env.private_marker}}\n";
        assert!(compile(HOST, disabled).plan.is_some());
        for entry in [
            "{id: unsupported, name: '@fixture/private_marker'}",
            "{id: todo, name: 'hydra-native:todo', config: {private_marker: true, tools: [todo_write]}}",
            "{id: todo, name: 'hydra-native:todo', config: {tools: [todo_write]}, inject: [private_marker]}",
            "{id: todo, name: 'hydra-native:todo', config: {tools: [todo_write]}, isolate: {private_marker: true}}",
            "{id: todo, name: 'hydra-native:todo', config: {tools: [todo_write]}, intercept: {private_marker: true}}",
            "{id: todo, name: 'hydra-native:todo', config: {tools: [todo_write], namespaces: {tool-todo: {allowParallelInProgress: !!js process.env.private_marker}}}}",
        ] {
            let analysis = compile(HOST, &format!("- insert:\n  - {entry}\n"));
            assert!(analysis.plan.is_none());
            assert!(
                !serde_json::to_string(&analysis.diagnostics)
                    .unwrap()
                    .contains("private_marker")
            );
        }
    }

    #[test]
    fn providers_require_declared_dependencies_and_actual_carrier_availability() {
        let analysis = compile(
            "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: web, name: 'hydra-native:tool-web'}\n",
            "[]",
        );
        assert!(analysis.plan.is_none());
        assert!(analysis
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "provider-dependency-not-declared"));
        let mut deployment = deployment();
        let host = graph(
            "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: browser, name: 'hydra-native:browser'}\n",
        );
        for platform in [Platform::Windows, Platform::Linux, Platform::Macos] {
            deployment.platform = platform;
            deployment.available_providers.remove(&Id::Browser);
            let absent = analyze(&host, &BTreeMap::new(), &deployment);
            assert!(absent.plan.is_none());
            assert!(absent
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "provider-unavailable"));
            deployment.available_providers.insert(Id::Browser);
            assert!(analyze(&host, &BTreeMap::new(), &deployment).plan.is_some());
        }
    }

    #[test]
    fn required_lifecycle_metadata_is_not_silently_reduced_to_availability() {
        assert!(compile(
            "- insert:\n  - {id: runtime, name: 'hydra-native:runtime', pluginRequired: true}\n",
            "[]"
        )
        .plan
        .is_some());
        let analysis = compile(
            "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: todo, name: 'hydra-native:todo', pluginRequired: true}\n",
            "[]",
        );
        assert!(analysis.plan.is_none());
        assert!(analysis
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "required-lifecycle-not-supported"));
    }

    #[test]
    fn client_rows_require_exact_sealed_products_and_no_unconsumed_configuration() {
        let mut deployment = deployment();
        deployment
            .sealed_client_modules
            .insert("@fixture/client".into());
        let host = graph(
            "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: client, name: '@fixture/client'}\n",
        );
        let plan = plan(analyze(&host, &BTreeMap::new(), &deployment));
        assert!(plan.client.modules.contains("@fixture/client"));
        let host = graph(
            "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: client, name: '@fixture/client', config: {enabled: true}}\n",
        );
        assert!(analyze(&host, &BTreeMap::new(), &deployment).plan.is_none());
    }

    #[test]
    fn deferred_consumers_require_explicit_opt_in_and_do_not_load_or_grant_static_tools() {
        let host = "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: mcp, name: 'hydra-native:mcp'}\n  - {id: wasm, name: 'hydra-native:wasm'}\n";
        let plan = plan(compile(
            host,
            "- insert:\n  - {id: mcp, name: 'hydra-native:mcp', config: {tools: [], deferred: true}}\n  - {id: wasm, name: 'hydra-native:wasm', config: {tools: []}}\n  - {id: controls, name: 'hydra-native:runtime', config: {tools: [capability_search]}}\n",
        ));
        let agent = &plan.agents["test"];
        assert!(agent.deferred_providers.contains(&Id::Mcp));
        assert!(!agent.deferred_providers.contains(&Id::Wasm));
        assert_eq!(
            agent.tools.keys().map(String::as_str).collect::<Vec<_>>(),
            ["capability_search"]
        );
        assert!(!agent.tools.contains_key("capability_load"));
        for (host, agent) in [
            (
                HOST,
                "- insert:\n  - {id: todo, name: 'hydra-native:todo', config: {tools: [], deferred: true}}\n",
            ),
            (
                HOST,
                "- insert:\n  - {id: mcp, name: 'hydra-native:mcp', config: {tools: [], deferred: true}}\n",
            ),
            (
                host,
                "- insert:\n  - {id: mcp, name: 'hydra-native:mcp', config: {tools: [arbitrary_plugin_tool], deferred: true}}\n",
            ),
            (
                "- insert:\n  - {id: runtime, name: 'hydra-native:runtime'}\n  - {id: mcp, name: 'hydra-native:mcp', config: {deferred: true}}\n",
                "[]",
            ),
        ] {
            assert!(compile(host, agent).plan.is_none());
        }
    }

    #[test]
    fn finite_numbers_keep_numeric_meaning_and_unsupported_values_stay_private() {
        assert_eq!(literal(&Node::Integer(45000)).unwrap(), json!(45000));
        assert_eq!(literal(&Node::Real("1.25".into())).unwrap(), json!(1.25));
        assert_eq!(
            literal(&Node::Real("6.02e23".into())).unwrap(),
            json!(6.02e23)
        );
        for value in [".nan", ".inf", "1e999", "private-marker"] {
            assert_eq!(
                literal(&Node::Real(value.into())).unwrap_err(),
                "unsupported-number"
            );
        }
        assert_eq!(
            literal(&Node::Expression("process.env.private_marker".into())).unwrap_err(),
            "expression-not-supported"
        );
    }
}
