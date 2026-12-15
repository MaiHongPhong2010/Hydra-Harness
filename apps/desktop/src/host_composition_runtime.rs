//! Bind explicit Agent compositions to the currently available native Host providers.

use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::{Arc, Mutex},
};

use super::{
    code, composition,
    migration::{self, ResolvedGraph},
    native_plugins::{Id, Registry},
    profile, tools,
};

/// Retains the latest Host compilation while settings and available providers match.
#[derive(Default)]
pub(super) struct Cache {
    current: Mutex<Option<(CacheKey, Arc<Environment>)>>,
}

#[derive(PartialEq)]
struct CacheKey {
    sections: Map<String, Value>,
    default_model: profile::Selection,
    enabled: BTreeSet<Id>,
    browser: bool,
    lsp: bool,
}

impl Cache {
    /// Reuse one environment only while all composition inputs still match.
    pub fn resolve(
        &self,
        snapshot: &profile::Snapshot,
        native: &Registry,
        browser: bool,
    ) -> io::Result<Arc<Environment>> {
        let key = CacheKey {
            sections: snapshot.composition_sections(),
            default_model: snapshot.default.clone(),
            enabled: Id::ALL
                .into_iter()
                .filter(|id| native.enabled(*id))
                .collect(),
            browser,
            lsp: super::lsp::configured(),
        };
        let mut current = self.current.lock().unwrap();
        if let Some((prior, environment)) = &*current {
            if prior == &key {
                return Ok(Arc::clone(environment));
            }
        }
        let environment = Arc::new(Environment::from_providers(snapshot, &key.enabled, browser)?);
        *current = Some((key, Arc::clone(&environment)));
        Ok(environment)
    }
}

struct CompiledAgent {
    id: String,
    document: String,
    disabled_providers: BTreeSet<Id>,
    plan: Arc<composition::AgentPlan>,
}

pub(super) struct Environment {
    pub host: ResolvedGraph,
    pub deployment: composition::Deployment,
    host_plan: composition::HostPlan,
    host_settings: profile::Snapshot,
    builtin_documents: BTreeMap<&'static str, String>,
    disabled_providers: BTreeSet<Id>,
    compiled_agent: Mutex<Option<CompiledAgent>>,
}

impl Environment {
    pub fn builtin(
        snapshot: &profile::Snapshot,
        native: &Registry,
        browser: bool,
    ) -> io::Result<Self> {
        let providers = Id::ALL.into_iter().filter(|id| native.enabled(*id)).collect();
        Self::from_providers(snapshot, &providers, browser)
    }

    fn from_providers(
        snapshot: &profile::Snapshot,
        providers: &BTreeSet<Id>,
        browser: bool,
    ) -> io::Result<Self> {
        let enabled = providers
            .iter()
            .copied()
            .filter(|id| available_on_host(*id, browser))
            .collect();
        let builtin_documents = [code::Mode::Native, code::Mode::Code, code::Mode::Both]
            .into_iter()
            .map(|mode| {
                Ok((
                    mode_key(mode),
                    agent_document(mode, snapshot, &enabled)?,
                ))
            })
            .collect::<io::Result<_>>()?;
        environment(
            snapshot,
            &enabled,
            browser,
            builtin_documents,
            Id::ALL
                .into_iter()
                .filter(|id| !providers.contains(id))
                .collect(),
        )
    }

    pub fn host_plan(&self) -> &composition::HostPlan {
        &self.host_plan
    }

    pub fn agent_team_config(&self) -> Option<super::agent_team::Config> {
        self.host_plan
            .providers
            .contains(&Id::AgentTeam)
            .then(|| self.host_settings.agent_team())
    }

    pub fn schedule_config(&self) -> Option<super::schedule_config::Config> {
        self.host_plan
            .providers
            .contains(&Id::Schedule)
            .then(|| self.host_settings.schedule())
    }

    pub fn host_settings(&self) -> &profile::Snapshot {
        &self.host_settings
    }

    pub fn builtin_document(&self, mode: code::Mode) -> &str {
        &self.builtin_documents[mode_key(mode)]
    }

    pub fn builtin_preset_document(&self, id: &str) -> Option<&str> {
        match id {
            "standard" => Some(self.builtin_document(code::Mode::Native)),
            "code" => Some(self.builtin_document(code::Mode::Code)),
            "chat" | "minimal" | "cordis" => self.builtin_documents.get(id).map(String::as_str),
            _ => None,
        }
    }

    pub fn compile(
        &self,
        id: &str,
        content: &str,
    ) -> Result<Arc<composition::AgentPlan>, Vec<composition::Diagnostic>> {
        let mut compiled = self.compiled_agent.lock().unwrap();
        if let Some(cached) = compiled.as_ref().filter(|cached| {
            cached.id == id
                && cached.document == content
                && cached.disabled_providers == self.disabled_providers
        }) {
            return Ok(Arc::clone(&cached.plan));
        }
        let mut graph = migration::from_entries("web", "agent-composition", content)
            .map_err(|_| vec![diagnostic("invalid-agent-composition")])?;
        composition::disable_agent_consumers(&mut graph, &self.disabled_providers);
        let mut analysis = composition::analyze(
            &self.host,
            &BTreeMap::from([(id.into(), graph)]),
            &self.deployment,
        );
        let plan = match analysis.plan {
            Some(mut plan) => plan
                .agents
                .remove(id)
                .map(Arc::new)
                .ok_or_else(|| vec![diagnostic("agent-plan-unavailable")]),
            None => {
                for diagnostic in &mut analysis.diagnostics {
                    if diagnostic.scope != "host" {
                        diagnostic.scope = "agent".into();
                    }
                }
                Err(analysis.diagnostics)
            }
        }?;
        *compiled = Some(CompiledAgent {
            id: id.into(),
            document: content.into(),
            disabled_providers: self.disabled_providers.clone(),
            plan: Arc::clone(&plan),
        });
        Ok(plan)
    }
}

fn diagnostic(code: &'static str) -> composition::Diagnostic {
    composition::Diagnostic {
        code,
        scope: "agent".into(),
        entry_key: None,
        source: Some("agent-composition".into()),
        row: None,
    }
}

// Desktop chooses a platform backend. The supervised Host consumes its validated pipe.
fn available_on_host(id: Id, browser: bool) -> bool {
    id != Id::Browser || browser
}

fn enabled(native: &Registry, browser: bool) -> BTreeSet<Id> {
    Id::ALL
        .into_iter()
        .filter(|id| native.enabled(*id) && available_on_host(*id, browser))
        .collect()
}

fn environment(
    snapshot: &profile::Snapshot,
    enabled: &BTreeSet<Id>,
    browser: bool,
    mut builtin_documents: BTreeMap<&'static str, String>,
    disabled_providers: BTreeSet<Id>,
) -> io::Result<Environment> {
    builtin_documents.insert("chat", chat_document(enabled)?);
    builtin_documents.insert("minimal", minimal_document(enabled)?);
    builtin_documents.insert("cordis", cordis_document(snapshot, enabled)?);
    let raw = snapshot.composition_sections();
    let rows: Vec<_> = enabled.iter().enumerate().map(|(index, id)| {
        let mut namespaces: Map<_, _> = id.namespaces().iter().filter_map(|name| raw.get(*name).cloned().map(|value| ((*name).into(), value))).collect();
        if *id == Id::Subagents {
            let mut limits = json!({"maxActivePerTree":8});
            if let Some(Value::Object(overrides)) = raw.get("subagent") {
                limits.as_object_mut().unwrap().extend(overrides.clone());
            }
            namespaces.insert("subagent".into(), limits);
            for name in ["subagent-spawn-in-process", "subagent-fork-in-process", "tool-subagent-report"] {
                namespaces.entry(name).or_insert_with(|| json!({}));
            }
        }
        json!({"id":format!("builtin-host-{index}"),"name":id.module(),"config":{"namespaces":namespaces}})
    }).collect();
    let document = encode(rows)?;
    let host = migration::from_entries("web", "builtin-host", &document)
        .map_err(|_| io::Error::other("invalid built-in Host composition"))?;
    let deployment = composition::Deployment {
        default_model: snapshot.default.clone(),
        platform: if cfg!(windows) {
            composition::Platform::Windows
        } else if cfg!(target_os = "macos") {
            composition::Platform::Macos
        } else {
            composition::Platform::Linux
        },
        sealed_client_modules: BTreeSet::new(),
        available_providers: Id::ALL
            .into_iter()
            .filter(|id| available_on_host(*id, browser))
            .collect(),
    };
    let analysis = composition::analyze(&host, &BTreeMap::new(), &deployment);
    let host_plan = analysis
        .plan
        .map(|plan| plan.host)
        .ok_or_else(|| io::Error::other("invalid built-in Host composition"))?;
    let host_settings = profile::composition_snapshot(&host_plan.settings, &snapshot.default)
        .map_err(|_| io::Error::other("invalid built-in Host settings"))?;
    Ok(Environment {
        host,
        deployment,
        host_plan,
        host_settings,
        builtin_documents,
        disabled_providers,
        compiled_agent: Mutex::default(),
    })
}

fn mode_key(mode: code::Mode) -> &'static str {
    match mode {
        code::Mode::Native => "standard",
        code::Mode::Code => "code",
        code::Mode::Both => "both",
    }
}

fn encode(rows: Vec<Value>) -> io::Result<String> {
    serde_json::to_string(&rows)
        .map_err(|_| io::Error::other("built-in composition could not be encoded"))
}

pub(super) fn builtin_agent(
    mode: code::Mode,
    snapshot: &profile::Snapshot,
    native: &Registry,
    browser: bool,
) -> io::Result<String> {
    agent_document(mode, snapshot, &enabled(native, browser))
}

fn agent_document(
    mode: code::Mode,
    snapshot: &profile::Snapshot,
    enabled: &BTreeSet<Id>,
) -> io::Result<String> {
    let mut selected = enabled.clone();
    if !mode.native() {
        selected.remove(&Id::CordisInspection);
    }
    encode(agent_rows(mode, snapshot, &selected))
}

fn cordis_document(snapshot: &profile::Snapshot, enabled: &BTreeSet<Id>) -> io::Result<String> {
    let allowed = BTreeSet::from([
        Id::CordisInspection,
        Id::Pruner,
        Id::TimeContext,
        Id::Shell,
        Id::Files,
        Id::Jobs,
        Id::Schedule,
        Id::Goal,
        Id::GoalTools,
        Id::Plan,
        Id::Subagents,
        Id::Workflow,
        Id::Ralph,
        Id::Questions,
        Id::SessionControl,
        Id::Decisions,
        Id::ToolWeb,
        Id::SkillTools,
        Id::WorkspaceDependencies,
        Id::AgentTeam,
        Id::Deliverables,
    ]);
    let selected = enabled.intersection(&allowed).copied().collect();
    let mut rows = agent_rows(code::Mode::Native, snapshot, &selected);
    rows.push(json!({"id":"persona","name":"@hydraharness/harness-persona","config":{
        "prefix":"You are a coding agent powered by the {{model}} model. You help the user customize Hydra Harness itself."
    }}));
    if enabled.contains(&Id::Todo) {
        rows.push(
            json!({"id":"todo","name":"@hydraharness/harness-tool-todo","config":{
                "allowParallelInProgress":true
            }}),
        );
    }
    encode(rows)
}

fn chat_document(enabled: &BTreeSet<Id>) -> io::Result<String> {
    let mut rows = vec![json!({"id":"persona","name":"@hydraharness/harness-persona","config":{
        "prefix":"You are an assistant running in Hydra Harness.",
        "complete":true,"includeRuntimeContext":false
    }})];
    if enabled.contains(&Id::LatestReminder) {
        rows.push(
            json!({"id":"latest-reminder","name":Id::LatestReminder.module(),"config":{"tools":[]}}),
        );
    }
    if enabled.contains(&Id::Decisions) {
        rows.push(json!({"id":"decisions","name":Id::Decisions.module(),"config":{"tools":["process_decide","browser_decide"]}}));
    }
    if enabled.contains(&Id::ToolWeb) {
        rows.push(json!({"id":"tool-web","name":Id::ToolWeb.module(),"config":{
            "tools":["web_search","web_fetch"],
            "namespaces":{"tool-web":{"fetch":true,"searchTimeoutMs":60_000}}
        }}));
    }
    if enabled.contains(&Id::Compaction) {
        rows.push(
            json!({"id":"compaction","name":Id::Compaction.module(),"config":{"tools":[]}}),
        );
    }
    encode(rows)
}

fn minimal_document(enabled: &BTreeSet<Id>) -> io::Result<String> {
    let mut rows = vec![
        json!({"id":"persona","name":"@hydraharness/harness-persona","config":{
            "prefix":"You are a helpful software engineer assistant.",
            "complete":true,"includeRuntimeContext":false
        }}),
    ];
    if enabled.contains(&Id::Files) {
        rows.push(
            json!({"id":"image","name":Id::Files.module(),"config":{"tools":["read_image"]}}),
        );
    }
    if enabled.contains(&Id::Decisions) {
        rows.push(json!({"id":"decisions","name":Id::Decisions.module(),"config":{"tools":["process_decide","browser_decide"]}}));
    }
    if enabled.contains(&Id::Shell) {
        let shell = if cfg!(windows) {
            "@hydraharness/harness-tool-pwsh-persistent"
        } else {
            "@hydraharness/harness-tool-bash-persistent"
        };
        rows.push(
            json!({"id":"shell","name":shell,"config":super::shell::PersistentConfig::defaults()}),
        );
    }
    if enabled.contains(&Id::SessionControl) {
        rows.push(json!({"id":"session-control","name":Id::SessionControl.module(),"config":{"tools":[super::session_control::NAME]}}));
    }
    if enabled.contains(&Id::WorkspaceDependencies) {
        rows.push(json!({"id":"workspace-dependencies","name":Id::WorkspaceDependencies.module(),"config":{"tools":[super::workspace_dependencies_tool::NAME]}}));
    }
    encode(rows)
}

fn agent_rows(
    mode: code::Mode,
    snapshot: &profile::Snapshot,
    enabled: &BTreeSet<Id>,
) -> Vec<Value> {
    let presentation = match mode {
        code::Mode::Native => "native",
        code::Mode::Code => "code",
        code::Mode::Both => "both",
    };
    let mut rows = vec![
        json!({"id":"tool-presentation","name":"@hydraharness/harness-agent-tool-presentation","config":{"mode":presentation}}),
    ];
    for id in enabled {
        if *id == Id::Lsp && (!enabled.contains(&Id::Files) || !super::lsp::configured()) {
            continue;
        }
        if *id == Id::Ralph
            && (!enabled.contains(&Id::Workflow)
                || !enabled.contains(&Id::Subagents)
                || snapshot.subagents().providers.resolve(&snapshot.ralph().subagent_provider)
                    != Some(super::subagents::ProviderKind::Spawn))
        {
            continue;
        }
        if *id == Id::Workflow
            && (mode != code::Mode::Native
                || !enabled.contains(&Id::Subagents)
                || snapshot
                    .subagents()
                    .providers
                    .resolve(&snapshot.workflow_engine().provider)
                    .is_none())
        {
            continue;
        }
        let names: Vec<_> = tools::owned_registrations(*id, snapshot)
            .into_iter()
            .filter(|(_, registration)| {
                registration.slot() != "report"
                    && (*id != Id::Subagents || matches!(registration.slot(), "spawn" | "fork"))
            })
            .map(|(name, _)| name)
            .collect();
        let deferred = matches!(id, Id::Mcp | Id::Wasm);
        if names.is_empty() && !deferred && !matches!(*id, Id::TimeContext | Id::Pruner | Id::Goal) {
            continue;
        }
        let mut config = json!({"namespaces":{},"tools":names});
        if deferred {
            config["deferred"] = json!(true);
        }
        rows.push(json!({"id":format!("builtin-agent-{}", rows.len()),"name":id.module(),"config":config}));
        if *id == Id::Subagents {
            rows.push(json!({"id":"builtin-subagent-controls","name":"@hydraharness/harness-tool-subagent-control","config":{"interrupt":false}}));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_host_settings_and_pinned_agent_reuse_their_compiled_plans() {
        let profile = tempfile::tempdir().unwrap();
        let settings =
            profile::Settings::open(profile.path(), profile::Selection::new("fixture", "model"))
                .unwrap();
        let native = Registry::open(&settings).unwrap();
        let cache = Cache::default();
        let snapshot = settings.snapshot();
        let first = cache.resolve(&snapshot, &native, false).unwrap();
        let same = cache.resolve(&settings.snapshot(), &native, false).unwrap();
        assert!(Arc::ptr_eq(&first, &same));
        let document = first.builtin_document(code::Mode::Native);
        let plan = first.compile("standard", document).ok().unwrap();
        let again = same.compile("standard", document).ok().unwrap();
        assert!(Arc::ptr_eq(&plan, &again));
        let empty = same.compile("standard", "[]").ok().unwrap();
        assert!(!Arc::ptr_eq(&plan, &empty));
        assert!(empty.tools.is_empty());
        assert!(same.compile("standard", "[invalid").is_err());
        assert!(Arc::ptr_eq(
            &empty,
            &same.compile("standard", "[]").ok().unwrap()
        ));
    }

    #[test]
    fn host_compilation_rechecks_settings_provider_identity_browser_and_plugin_changes() {
        let profile = tempfile::tempdir().unwrap();
        let settings = profile::Settings::open(
            profile.path(),
            profile::Selection::new("fixture", "same-model"),
        )
        .unwrap();
        let native = Registry::open(&settings).unwrap();
        let cache = Cache::default();
        let initial = settings.snapshot();
        let first = cache.resolve(&initial, &native, false).unwrap();
        let mut blocked = snapshot(json!({"browser-electron":{"controlEnabled":false}}));
        blocked.default = initial.default.clone();
        let blocked = cache.resolve(&blocked, &native, false).unwrap();
        assert!(!Arc::ptr_eq(&first, &blocked));
        let mut other_provider = initial.clone();
        other_provider.default.provider = "other-provider".into();
        let other_provider = cache.resolve(&other_provider, &native, false).unwrap();
        assert!(!Arc::ptr_eq(&first, &other_provider));
        assert_eq!(
            other_provider.deployment.default_model.provider,
            "other-provider"
        );
        let base = cache.resolve(&initial, &native, false).unwrap();
        let browser = cache.resolve(&initial, &native, true).unwrap();
        assert!(!Arc::ptr_eq(&base, &browser));
        assert!(!base.host_plan().providers.contains(&Id::Browser));
        assert!(browser.host_plan().providers.contains(&Id::Browser));
        native
            .set_enabled(
                &settings,
                &json!({"entryId":Id::Calls.module(),"enabled":false}),
            )
            .unwrap();
        let changed = cache.resolve(&initial, &native, true).unwrap();
        assert!(!Arc::ptr_eq(&browser, &changed));
        assert!(changed.disabled_providers.contains(&Id::Calls));
    }

    #[test]
    fn command_goal_aliases_share_one_effect_and_grant_no_goal_tools() {
        let mut env = fixture(
            &snapshot(json!({})),
            &BTreeSet::from([Id::Runtime, Id::Goal]),
        );
        let native = json!({"id":"native","name":Id::Goal.module(),"config":{"tools":[]}});
        let deepseek = json!({"id":"deepseek","name":"@deepseek-ai/dsh-command-goal"});
        let node = json!({"id":"node","name":"@hydraharness/harness-command-goal"});
        for entry in [&native, &deepseek, &node] {
            let single = json!([entry]).to_string();
            let plan = env.compile("custom", &single).ok().unwrap();
            assert!(plan.required_providers.contains(&Id::Goal));
            assert!(plan.tools.is_empty());
            let mut duplicate = native.clone();
            duplicate["id"] = json!("second");
            assert!(env
                .compile("custom", &json!([entry, duplicate]).to_string())
                .is_err());
        }
        let mut invalid = deepseek.clone();
        invalid["config"] = json!({"unknown":true});
        assert!(env
            .compile("custom", &json!([invalid]).to_string())
            .is_err());
        env.disabled_providers.insert(Id::Goal);
        let disabled = json!([native, deepseek, node]).to_string();
        let plan = env.compile("custom", &disabled).ok().unwrap();
        assert!(!plan.required_providers.contains(&Id::Goal));
    }

    #[test]
    fn pruner_selection_follows_the_agent_and_rejects_duplicate_aliases() {
        let base = snapshot(json!({}));
        let providers = BTreeSet::from([Id::Runtime, Id::Pruner]);
        let mut env = fixture(&base, &providers);
        for id in ["standard", "code", "cordis", "minimal", "chat"] {
            let plan = env
                .compile(id, env.builtin_preset_document(id).unwrap())
                .ok()
                .unwrap();
            assert_eq!(
                plan.required_providers.contains(&Id::Pruner),
                matches!(id, "standard" | "code" | "cordis"),
                "{id}",
            );
            assert!(plan.scoped_pruner.is_none());
        }
        let native = json!({"id":"a","name":Id::Pruner.module(),"config":{"tools":[]}});
        let alias = json!({"id":"b","name":"@deepseek-ai/dsh-compaction-tool-result-pruner",
            "config":{"thresholdChars":128,"headChars":16,"tailChars":16}});
        let direct = json!([alias]).to_string();
        let plan = env.compile("authored", &direct).ok().unwrap();
        assert_eq!(
            plan.scoped_pruner,
            Some(super::super::pruner::Config::parse(&alias["config"]).unwrap())
        );
        assert!(plan.tools.is_empty());
        let duplicate = env.compile("authored", &json!([native, alias]).to_string());
        assert!(duplicate
            .err()
            .unwrap()
            .iter()
            .any(|d| d.code == "duplicate-consumer-config"));
        for config in [
            json!({"thresholdChars":0}),
            json!({"tailChars":99999}),
            json!({"unknown":true}),
        ] {
            let content = json!([{"id":"b","name":"@hydraharness/harness-compaction-tool-result-pruner","config":config}]);
            assert!(env.compile("authored", &content.to_string()).is_err());
        }
        env.disabled_providers.insert(Id::Pruner);
        for document in [direct, json!([native]).to_string()] {
            let plan = env.compile("authored", &document).ok().unwrap();
            assert!(!plan.required_providers.contains(&Id::Pruner));
            assert!(plan.scoped_pruner.is_none());
        }
    }

    #[test]
    fn chat_selects_scoped_reminders_and_compaction_with_shared_web_tools() {
        let base = snapshot(json!({
            "compaction-basic":{"auto":false},
            "latest-reminder":{"language":"fr"},
            "tool-web":{"fetch":false,"searchTimeoutMs":20_000}
        }));
        let providers = BTreeSet::from([
            Id::Runtime, Id::LatestReminder, Id::Compaction, Id::Web, Id::ToolWeb, Id::Shell,
        ]);
        let environment = fixture(&base, &providers);
        let chat = environment
            .compile("chat", environment.builtin_preset_document("chat").unwrap())
            .ok()
            .unwrap();
        let standard = environment
            .compile("standard", environment.builtin_preset_document("standard").unwrap())
            .ok()
            .unwrap();
        let persona = chat.persona.as_ref().unwrap();
        assert!(persona.complete && !persona.include_runtime_context);
        assert_eq!(chat.tools.keys().map(String::as_str).collect::<Vec<_>>(), ["web_fetch", "web_search"]);
        for (name, registration) in &chat.tools {
            assert_eq!(Some(registration), standard.tools.get(name));
        }
        assert_eq!(chat.settings["tool-web"]["fetch"], true);
        assert_eq!(chat.settings["tool-web"]["searchTimeoutMs"], 60_000);
        assert_eq!(standard.settings["tool-web"]["searchTimeoutMs"], 20_000);
        assert!(chat.latest_reminder.is_some());
        assert!(chat.scoped_compaction.as_ref().unwrap().automatic);
        assert!(standard.latest_reminder.is_none());
        assert!(standard.scoped_compaction.is_none());
    }

    #[test]
    fn office_presets_and_authored_aliases_reference_the_same_three_tools() {
        let base = snapshot(json!({}));
        let environment = fixture(&base, &BTreeSet::from([Id::Runtime, Id::OfficeKit]));
        let alias = json!({"id":"documents","name":"@deepseek-ai/dsh-tool-document",
            "config":{"activationSkills":["office-review"]}});
        let authored = environment.compile("authored", &json!([alias.clone()]).to_string()).ok().unwrap();
        assert_eq!(authored.tools.len(), 3);
        for preset in ["standard", "chat", "code", "minimal", "cordis"] {
            let document = environment.builtin_preset_document(preset).unwrap();
            let plan = environment.compile(preset, document).ok().unwrap();
            for (name, registration) in &authored.tools {
                let expected = matches!(preset, "standard" | "code").then_some(registration);
                assert_eq!(plan.tools.get(name), expected, "{preset}: {name}");
            }
        }
        let duplicate = json!([alias, {"id":"native","name":Id::OfficeKit.module(),
            "config":{"tools":["document_convert"]}}]);
        let errors = environment.compile("duplicate", &duplicate.to_string()).err().unwrap();
        assert!(errors.iter().any(|error| error.code == "duplicate-tool-name"));
    }

    #[test]
    fn workspace_dependency_alias_selects_the_same_registration_as_builtin_presets() {
        let base = snapshot(json!({}));
        let environment = fixture(&base, &BTreeSet::from([Id::Runtime, Id::WorkspaceDependencies]));
        let alias = json!({"id":"legacy","name":"@deepseek-ai/dsh-tool-workspace-dependencies"});
        let authored = environment
            .compile("authored", &json!([alias.clone()]).to_string())
            .ok()
            .unwrap();
        let name = super::super::workspace_dependencies_tool::NAME;
        for preset in super::super::agent_presets::ALL {
            let document = environment.builtin_preset_document(preset.id).unwrap();
            let plan = environment.compile(preset.id, document).ok().unwrap();
            assert_eq!(plan.tools.get(name), (preset.id != "chat").then(|| &authored.tools[name]));
        }
        let duplicate = json!([alias, {"id":"native","name":Id::WorkspaceDependencies.module(),"config":{"tools":[name]}}]);
        let errors = environment.compile("duplicate", &duplicate.to_string()).err().unwrap();
        assert!(errors.iter().any(|error| error.code == "duplicate-tool-name"));

        let overrides = json!([{"id":"redirect","name":"@deepseek-ai/dsh-tool-workspace-dependencies","config":{"source":"source","root":"destination"}}]);
        let errors = environment.compile("redirect", &overrides.to_string()).err().unwrap();
        assert!(errors.iter().any(|error| error.code == "consumer-config-not-supported"));
    }

    #[test]
    fn session_control_is_shared_by_the_tool_presets_that_select_it() {
        let base = snapshot(json!({}));
        for enabled in [
            BTreeSet::from([Id::Runtime]),
            BTreeSet::from([Id::Runtime, Id::SessionControl]),
        ] {
            let environment = fixture(&base, &enabled);
            for preset in ["standard", "chat", "code", "minimal", "cordis"] {
                let plan = environment
                    .compile(preset, environment.builtin_preset_document(preset).unwrap())
                    .unwrap_or_else(|errors| panic!("{}", serde_json::to_string(&errors).unwrap()));
                assert_eq!(
                    plan.tools
                        .values()
                        .filter(|registration| registration.module() == Id::SessionControl)
                        .count(),
                    usize::from(preset != "chat" && enabled.contains(&Id::SessionControl)),
                    "{preset}"
                );
            }
            let authored = environment
                .compile("empty", "[]")
                .unwrap_or_else(|_| panic!("empty authored preset must compile"));
            assert!(authored.tools.is_empty());
        }
    }

    #[test]
    fn decision_tools_share_one_registration_across_all_presets_without_a_browser() {
        let base = snapshot(json!({}));
        for enabled in [
            BTreeSet::from([Id::Runtime]),
            BTreeSet::from([Id::Runtime, Id::Decisions]),
        ] {
            let environment = fixture(&base, &enabled);
            for preset in super::super::agent_presets::ALL {
                let plan = environment
                    .compile(
                        preset.id,
                        environment.builtin_preset_document(preset.id).unwrap(),
                    )
                    .unwrap_or_else(|errors| panic!("{}", serde_json::to_string(&errors).unwrap()));
                let registrations: Vec<_> = plan
                    .tools
                    .iter()
                    .filter(|(_, registration)| registration.module() == Id::Decisions)
                    .collect();
                assert_eq!(
                    registrations.len(),
                    if enabled.contains(&Id::Decisions) { 2 } else { 0 },
                    "{}",
                    preset.id
                );
                assert!(!plan.required_providers.contains(&Id::Browser));
                for (name, registration) in registrations {
                    assert_eq!(name.as_str(), registration.slot());
                    assert!(matches!(name.as_str(), "process_decide" | "browser_decide"));
                }
            }
            let duplicate = json!([
                {"id":"first","name":Id::Decisions.module(),"config":{"tools":["process_decide"]}},
                {"id":"second","name":Id::Decisions.module(),"config":{"tools":["process_decide"]}}
            ]);
            if enabled.contains(&Id::Decisions) {
                let errors = environment
                    .compile("duplicate", &duplicate.to_string())
                    .err()
                    .unwrap();
                assert!(errors.iter().any(|error| error.code == "duplicate-tool-name"));
            }
            assert!(environment
                .compile("empty", "[]")
                .unwrap_or_else(|_| panic!("empty authored preset must compile"))
                .tools
                .is_empty());
        }
    }

    #[test]
    fn builtins_inherit_one_question_consumer_with_legacy_default_or_explicit_timed_settings() {
        for sections in [
            json!({}),
            json!({"tool-ask-user":{"mode":"timed","timeout":17}}),
        ] {
            let base = snapshot(sections.clone());
            let environment = fixture(&base, &BTreeSet::from([Id::Runtime, Id::Questions]));
            for preset in ["standard", "code", "cordis"] {
                let document = environment.builtin_preset_document(preset).unwrap();
                let plan = environment
                    .compile(preset, document)
                    .unwrap_or_else(|errors| panic!("{}", serde_json::to_string(&errors).unwrap()));
                let effective =
                    profile::composition_snapshot(&plan.settings, &base.default).unwrap();
                assert_eq!(effective.ask_user(), base.ask_user());
                assert_eq!(
                    plan.tools
                        .values()
                        .filter(|registration| registration.module() == Id::Questions)
                        .count(),
                    1
                );
                assert!(plan.tools.contains_key("ask_user_question"));
                assert_eq!(
                    effective.ask_user().mode,
                    if sections.get("tool-ask-user").is_some() {
                        super::super::ask_user_config::Mode::Timed
                    } else {
                        super::super::ask_user_config::Mode::Legacy
                    }
                );
            }
        }
    }

    fn snapshot(sections: Value) -> profile::Snapshot {
        profile::composition_snapshot(
            sections.as_object().unwrap(),
            &profile::Selection::new("fixture", "model"),
        )
        .unwrap()
    }

    fn fixture(snapshot: &profile::Snapshot, enabled: &BTreeSet<Id>) -> Environment {
        let documents = [code::Mode::Native, code::Mode::Code, code::Mode::Both]
            .into_iter()
            .map(|mode| {
                (
                    mode_key(mode),
                    agent_document(mode, snapshot, enabled).unwrap(),
                )
            })
            .collect();
        environment(snapshot, enabled, false, documents, BTreeSet::new()).unwrap()
    }

    #[test]
    fn shell_presets_select_one_shared_shell_registration() {
        let base = snapshot(json!({}));
        let environment = fixture(&base, &BTreeSet::from([Id::Runtime, Id::Shell]));
        let name = super::super::shell::name();
        let (registered_name, shared) = tools::owned_registrations(Id::Shell, &base)
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(registered_name, name);

        for preset in super::super::agent_presets::ALL {
            let document = environment.builtin_preset_document(preset.id).unwrap();
            let plan = environment.compile(preset.id, document).ok().unwrap();
            let bindings: Vec<_> = plan
                .tools
                .iter()
                .filter(|(_, registration)| registration.module() == Id::Shell)
                .collect();
            assert_eq!(bindings.len(), usize::from(preset.id != "chat"), "{}", preset.id);
            if preset.id == "chat" {
                assert!(plan.persistent_shell.is_none());
                continue;
            }
            let (actual_name, actual_registration) = bindings[0];
            assert_eq!(
                (actual_name.as_str(), *actual_registration),
                (name, shared),
                "{}",
                preset.id
            );
            assert_eq!(plan.persistent_shell.is_some(), preset.id == "minimal");
        }

        let mut authored: Vec<Value> =
            serde_json::from_str(environment.builtin_preset_document("minimal").unwrap()).unwrap();
        let plan = environment
            .compile("authored", &serde_json::to_string(&authored).unwrap())
            .ok()
            .unwrap();
        assert_eq!(plan.tools.get(name), Some(&shared));
        authored.push(json!({
            "id": "native-shell",
            "name": Id::Shell.module(),
            "config": {"tools": [name]},
        }));
        let errors = environment
            .compile("authored", &serde_json::to_string(&authored).unwrap())
            .err()
            .unwrap();
        assert!(errors
            .iter()
            .any(|error| error.code == "duplicate-tool-name"));
    }

    #[test]
    fn present_selects_the_same_consumer_in_builtin_and_authored_presets() {
        let base = snapshot(json!({}));
        let environment = fixture(
            &base,
            &BTreeSet::from([Id::Runtime, Id::Files, Id::Deliverables]),
        );
        let authored = environment
            .compile(
                "authored",
                r#"[
            {"id":"present","name":"@deepseek-ai/dsh-tool-present","config":{"maxFiles":2}}
        ]"#,
            )
            .ok()
            .unwrap();
        let registration = authored.tools["present"];
        assert_eq!(registration.module(), Id::Deliverables);
        assert_eq!(authored.settings["tool-present"]["maxFiles"], 2);

        for preset in ["standard", "code", "cordis", "minimal"] {
            let content = environment.builtin_preset_document(preset).unwrap();
            let plan = environment.compile(preset, content).ok().unwrap();
            assert_eq!(
                plan.tools.get("present"),
                (preset != "minimal").then_some(&registration)
            );
        }

        let duplicated = environment
            .compile(
                "duplicate",
                r#"[
            {"id":"present","name":"@deepseek-ai/dsh-tool-present"},
            {"id":"native","name":"hydra-native:deliverables","config":{"tools":["present"]}}
        ]"#,
            )
            .err()
            .unwrap();
        assert!(duplicated
            .iter()
            .any(|error| error.code == "duplicate-tool-name"));
        assert!(environment
            .compile(
                "invalid",
                r#"[
            {"id":"present","name":"@deepseek-ai/dsh-tool-present","config":{"maxFiles":0}}
        ]"#
            )
            .is_err());
    }

    #[test]
    fn request_clock_is_an_explicit_agent_effect_with_scoped_configuration() {
        let base = snapshot(json!({"time-context":{"timeZone":"UTC","refreshIntervalMs":0}}));
        let environment = fixture(
            &base,
            &BTreeSet::from([Id::Runtime, Id::TimeContext, Id::Schedule]),
        );
        for mode in [code::Mode::Native, code::Mode::Code, code::Mode::Both] {
            let plan = environment
                .compile(mode_key(mode), environment.builtin_document(mode))
                .unwrap_or_else(|_| panic!("builtin request clock must compile"));
            assert!(plan.time_context);
            assert_eq!(plan.settings["time-context"]["refreshIntervalMs"], 0);
            assert!(!plan
                .tools
                .values()
                .any(|registration| registration.module() == Id::TimeContext));
        }
        let minimal = environment
            .compile("minimal", "[]")
            .unwrap_or_else(|_| panic!("minimal authored Agent must compile"));
        assert!(!minimal.time_context);
        let schedule_only = environment.compile("schedule-only", r#"[{"id":"schedule","name":"hydra-native:schedule","config":{"tools":["schedule_list"]}}]"#)
            .unwrap_or_else(|_| panic!("selecting an unrelated tool must not select the request clock"));
        assert!(!schedule_only.time_context);
        let authored = environment.compile("authored", r#"[{"id":"clock","name":"hydra-native:time-context","config":{"namespaces":{"time-context":{"refreshIntervalMs":600000}},"tools":[]}}]"#)
            .unwrap_or_else(|_| panic!("an authored Agent can select and configure its request clock"));
        assert!(authored.time_context);
        assert!(authored.tools.is_empty());
        assert_eq!(
            authored.settings["time-context"]["refreshIntervalMs"],
            600000
        );
        let legacy = environment.compile("legacy", "- id: clock\n  name: '@hydraharness/harness-time-context'\n  config: {timeZone: UTC, refreshIntervalMs: 0}\n")
            .unwrap_or_else(|_| panic!("the legacy request-clock declaration must retain its effect"));
        assert!(legacy.time_context);
        let invalid = environment.compile("invalid-clock", r#"[{"id":"clock","name":"hydra-native:time-context","config":{"namespaces":{"time-context":{"refreshIntervalMs":-1}},"tools":[]}}]"#);
        assert!(invalid.is_err());
        let mut disabled = fixture(&base, &BTreeSet::from([Id::Runtime]));
        disabled.disabled_providers.insert(Id::TimeContext);
        let plan = disabled
            .compile(
                "opted-out",
                "- id: clock\n  name: '@hydraharness/harness-time-context'\n",
            )
            .unwrap_or_else(|_| {
                panic!("disabled request clocks must leave the authored Agent usable")
            });
        assert!(!plan.time_context);
        assert!(!plan.required_providers.contains(&Id::TimeContext));
    }

    #[test]
    fn image_recovery_is_one_host_effect_for_every_builtin_without_agent_registrations() {
        let base = snapshot(json!({}));
        let environment = fixture(&base, &BTreeSet::from([Id::Runtime, Id::ImageOffload]));
        assert_eq!(
            environment
                .host_plan()
                .providers
                .iter()
                .filter(|id| **id == Id::ImageOffload)
                .count(),
            1
        );
        for preset in ["standard", "chat", "code", "minimal", "cordis"] {
            let document = environment.builtin_preset_document(preset).unwrap();
            let plan = environment
                .compile(preset, document)
                .unwrap_or_else(|_| panic!("builtin must inherit the shared Host effect"));
            assert!(plan
                .tools
                .values()
                .all(|registration| registration.module() != Id::ImageOffload));
            assert!(!document.contains(Id::ImageOffload.module()));
        }
        assert!(environment
            .compile("both", environment.builtin_document(code::Mode::Both))
            .is_ok());
        assert!(environment.compile("authored", "[]").is_ok());
        let disabled = fixture(&base, &BTreeSet::from([Id::Runtime]));
        assert!(!disabled.host_plan().providers.contains(&Id::ImageOffload));
    }

    #[test]
    fn team_board_configuration_has_one_provider_and_four_selectable_tools() {
        let base = snapshot(json!({"agent-team":{"maxTasks":17,"defaultEnabled":false}}));
        let environment = fixture(&base, &BTreeSet::from([Id::Runtime, Id::AgentTeam]));
        assert_eq!(environment.agent_team_config().unwrap().max_tasks, 17);
        assert!(!environment.agent_team_config().unwrap().default_enabled);
        for mode in [code::Mode::Native, code::Mode::Code, code::Mode::Both] {
            let plan = environment
                .compile(mode_key(mode), environment.builtin_document(mode))
                .unwrap_or_else(|_| panic!("Team builtin must compile"));
            let registrations: Vec<_> = plan
                .tools
                .values()
                .filter(|row| row.module() == Id::AgentTeam)
                .collect();
            assert_eq!(registrations.len(), 4);
            assert_eq!(
                plan.required_providers
                    .iter()
                    .filter(|id| **id == Id::AgentTeam)
                    .count(),
                1
            );
        }
        let isolated=environment.compile("reader",r#"[{"id":"team","name":"hydra-native:agent-team","config":{"tools":["team_task_list"]}}]"#).unwrap_or_else(|_| panic!("Team subset must compile"));
        assert_eq!(isolated.tools.len(), 1);
        assert_eq!(isolated.settings["agent-team"]["maxTasks"], 17);
        assert!(environment.compile("override",r#"[{"id":"team","name":"hydra-native:agent-team","config":{"tools":["team_task_list"],"namespaces":{"agent-team":{"maxTasks":2}}}}]"#).is_err());
        let disabled = fixture(&base, &BTreeSet::from([Id::Runtime]));
        assert!(disabled.agent_team_config().is_none());
        assert!(disabled.compile("reader",r#"[{"id":"team","name":"hydra-native:agent-team","config":{"tools":["team_task_list"]}}]"#).is_err());
    }

    #[test]
    fn schedule_tools_share_host_configuration_and_all_builtin_presentations() {
        let base = snapshot(json!({"schedule":{"deliveryHistoryRecords":17}}));
        let environment = fixture(&base, &BTreeSet::from([Id::Runtime, Id::Schedule]));
        assert_eq!(
            environment
                .schedule_config()
                .unwrap()
                .delivery_history_records,
            17
        );
        for mode in [code::Mode::Native, code::Mode::Code, code::Mode::Both] {
            let plan = environment
                .compile(mode_key(mode), environment.builtin_document(mode))
                .unwrap_or_else(|_| panic!("built-in Schedule tools must compile"));
            for name in [
                "schedule_create",
                "schedule_list",
                "schedule_view",
                "schedule_edit",
            ] {
                assert!(plan.tools.contains_key(name));
            }
            assert_eq!(plan.settings["schedule"]["deliveryHistoryRecords"], 17);
        }
        let isolated = environment.compile("reader", r#"[{"id":"schedule","name":"hydra-native:schedule","config":{"tools":["schedule_list"]}}]"#)
            .unwrap_or_else(|_| panic!("authored Schedule subset must compile"));
        assert_eq!(isolated.tools.len(), 1);
        let invalid = environment.compile("override", r#"[{"id":"schedule","name":"hydra-native:schedule","config":{"namespaces":{"schedule":{"deliveryHistoryRecords":1}},"tools":["schedule_list"]}}]"#)
            .err().unwrap();
        assert!(invalid
            .iter()
            .any(|error| error.code == "namespace-not-owned-by-consumer"));
        let disabled = fixture(&base, &BTreeSet::from([Id::Runtime]));
        assert!(disabled.schedule_config().is_none());
        let invalid = disabled.compile("reader", r#"[{"id":"schedule","name":"hydra-native:schedule","config":{"tools":["schedule_list"]}}]"#)
            .err().unwrap();
        assert!(invalid
            .iter()
            .any(|error| error.code == "consumer-provider-not-declared"));
    }

    #[test]
    fn ralph_requires_a_fresh_child_and_registers_once_per_eligible_preset() {
        let base = snapshot(json!({}));
        let ids = BTreeSet::from([Id::Runtime, Id::Subagents, Id::Workflow, Id::Ralph]);
        let env = fixture(&base, &ids);
        for preset in ["standard", "code", "cordis", "chat", "minimal"] {
            let document = env.builtin_preset_document(preset).unwrap();
            let plan = env.compile(preset, document).ok().unwrap();
            let count = plan.tools.values().filter(|r| r.module() == Id::Ralph).count();
            assert_eq!(count, usize::from(matches!(preset, "standard" | "code" | "cordis")));
        }
        let legacy = json!({"id":"old","name":"@hydraharness/harness-tool-ralph"});
        let native = json!({"id":"new","name":Id::Ralph.module(),"config":{"tools":["ralph"]}});
        assert!(env.compile("custom", &json!([legacy]).to_string()).is_ok());
        assert!(env.compile("custom", &json!([legacy,native]).to_string()).is_err());
        let inherited = json!([{"id":"bad","name":"@hydraharness/harness-tool-ralph",
            "config":{"subagentProvider":"fork"}}]);
        assert!(env.compile("custom", &inherited.to_string()).is_err());
        let mut no_engine = fixture(&base, &BTreeSet::from([Id::Runtime, Id::Ralph, Id::Subagents]));
        let standard = no_engine.builtin_preset_document("standard").unwrap();
        assert!(!no_engine.compile("standard", standard).ok().unwrap().tools.contains_key("ralph"));
        no_engine.disabled_providers.insert(Id::Workflow);
        let custom = no_engine.compile("custom", &json!([legacy]).to_string()).ok().unwrap();
        assert!(!custom.tools.contains_key("ralph"));
    }

    #[test]
    fn builtin_workflows_require_available_child_routes_and_stay_out_of_code_presets() {
        let base = snapshot(json!({"tool-workflow":{"toolName":"orchestrate"}}));
        let environment = fixture(
            &base,
            &BTreeSet::from([Id::Runtime, Id::Subagents, Id::Workflow]),
        );
        for mode in [code::Mode::Native, code::Mode::Code, code::Mode::Both] {
            let plan = environment
                .compile(mode_key(mode), environment.builtin_document(mode))
                .unwrap_or_else(|_| panic!("built-in workflow composition must compile"));
            assert_eq!(
                plan.tools.contains_key("orchestrate"),
                mode == code::Mode::Native
            );
        }
        let unavailable = fixture(&base, &BTreeSet::from([Id::Runtime, Id::Workflow]));
        let plan = unavailable
            .compile("standard", unavailable.builtin_document(code::Mode::Native))
            .unwrap_or_else(|_| {
                panic!("disabled child service must leave the built-in Agent usable")
            });
        assert!(!plan.tools.contains_key("orchestrate"));
        let explicit = r#"[{"id":"workflow","name":"hydra-native:workflow","config":{"tools":["orchestrate"]}}]"#;
        let errors = unavailable.compile("authored", explicit).err().unwrap();
        assert!(errors
            .iter()
            .any(|error| error.code == "workflow-provider-not-declared"));
        let authored_code = json!([
            {"id":"mode","name":"@hydraharness/harness-agent-tool-presentation","config":{"mode":"code"}},
            {"id":"workflow","name":"hydra-native:workflow","config":{"tools":["orchestrate"]}}
        ]).to_string();
        let selected = environment
            .compile("authored", &authored_code)
            .unwrap_or_else(|_| panic!("authored Code Mode can select workflow explicitly"));
        assert!(selected.tools.contains_key("orchestrate"));

        let mismatched = snapshot(json!({"workflow-ptc":{"provider":"undeclared"}}));
        let unavailable = fixture(
            &mismatched,
            &BTreeSet::from([Id::Runtime, Id::Subagents, Id::Workflow]),
        );
        let plan = unavailable
            .compile("standard", unavailable.builtin_document(code::Mode::Native))
            .unwrap_or_else(|_| {
                panic!("an unavailable workflow route must leave the built-in Agent usable")
            });
        assert!(!plan.tools.contains_key("workflow"));
    }

    #[test]
    fn builtin_tools_are_explicit_and_empty_authored_rows_never_inherit_them() {
        let snapshot = snapshot(json!({}));
        let environment = fixture(&snapshot, &BTreeSet::from([Id::Runtime, Id::Todo, Id::Mcp]));
        let plan = environment
            .compile("standard", environment.builtin_document(code::Mode::Native))
            .unwrap_or_else(|_| panic!("built-in composition must compile"));
        assert!(plan.tools.contains_key("todo_write"));
        assert!(plan.tools.contains_key("capability_search"));
        assert!(plan.deferred_providers.contains(&Id::Mcp));
        assert!(!plan.required_providers.contains(&Id::Browser));
        assert!(!environment.host_plan().providers.contains(&Id::Browser));
        let empty = environment
            .compile("empty", "[]")
            .unwrap_or_else(|_| panic!("empty graph must compile"));
        assert!(empty.tools.is_empty());
        assert!(empty.deferred_providers.is_empty());
        let empty_row = environment.compile("empty-row", r#"[{"id":"todo","name":"hydra-native:todo","config":{"namespaces":{},"tools":[]}}]"#)
            .unwrap_or_else(|_| panic!("empty tool selection must compile"));
        assert!(empty_row.tools.is_empty());
        let authored = environment.compile("authored", "- id: presentation\n  name: '@hydraharness/harness-agent-tool-presentation'\n  config: {mode: code}\n- id: todo\n  name: 'hydra-native:todo'\n  config: {namespaces: {}, tools: [todo_write]}\n")
            .unwrap_or_else(|_| panic!("direct authored entry list must compile"));
        assert!(authored.presentation == code::Mode::Code);
        assert_eq!(authored.tools.len(), 1);
        assert!(authored.tools.contains_key("todo_write"));
        let document: Value =
            serde_json::from_str(environment.builtin_document(code::Mode::Native)).unwrap();
        assert!(document
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("name").is_some() && row.get("insert").is_none()));
        assert!(environment.deployment.sealed_client_modules.is_empty());
    }

    #[test]
    fn skill_consumers_do_not_require_or_grant_local_discovery() {
        let snapshot = snapshot(json!({}));
        let environment = fixture(&snapshot, &BTreeSet::from([Id::Runtime, Id::SkillTools]));
        assert!(environment.host_plan().providers.contains(&Id::SkillTools));
        assert!(!environment.host_plan().providers.contains(&Id::Skills));
        assert!(tools::owned_registrations(Id::Skills, &snapshot).is_empty());
        let plan = environment
            .compile("standard", environment.builtin_document(code::Mode::Native))
            .unwrap_or_else(|_| panic!("skill consumer without local discovery must compile"));
        let expected: BTreeSet<_> = super::super::skills::Tool::ALL
            .into_iter()
            .map(|tool| tool.name().to_owned())
            .collect();
        let actual: BTreeSet<_> = plan
            .tools
            .iter()
            .filter(|(_, registration)| registration.module() == Id::SkillTools)
            .map(|(name, _)| name.clone())
            .collect();
        assert_eq!(actual, expected);
        assert!(plan.required_providers.contains(&Id::SkillTools));
        assert!(!plan.required_providers.contains(&Id::Skills));
        let local_only = fixture(&snapshot, &BTreeSet::from([Id::Runtime, Id::Skills]));
        let plan = local_only
            .compile("standard", local_only.builtin_document(code::Mode::Native))
            .unwrap_or_else(|_| panic!("local discovery must not grant skill consumers"));
        assert!(expected.iter().all(|name| !plan.tools.contains_key(name)));
    }

    #[test]
    fn builtin_media_knowledge_and_version_tools_remain_explicit_in_every_presentation() {
        let snapshot = snapshot(json!({"tool-media":{"openai":{"maxImages":2}}}));
        let environment = fixture(
            &snapshot,
            &BTreeSet::from([Id::Runtime, Id::VersionTools, Id::Knowledge, Id::MediaTools]),
        );
        let expected: BTreeSet<_> = [
            "capability_search",
            "capability_load",
            "capability_unload",
            "capability_status",
            "session_version_list",
            "session_version_read",
            "obsidian_knowledge_read",
            "obsidian_knowledge_recall",
            "obsidian_knowledge_save_approved",
            "gemini_web_retrieve",
            "image_generate",
            "image_generate_google",
            "video_generate",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        for mode in [code::Mode::Native, code::Mode::Code, code::Mode::Both] {
            let plan = environment
                .compile(mode_key(mode), environment.builtin_document(mode))
                .unwrap_or_else(|_| panic!("built-in consumers must compile"));
            assert_eq!(
                plan.tools.keys().cloned().collect::<BTreeSet<_>>(),
                expected
            );
            assert!(plan.required_providers.contains(&Id::VersionTools));
            assert!(plan.required_providers.contains(&Id::Knowledge));
            assert!(plan.required_providers.contains(&Id::MediaTools));
            assert_eq!(
                plan.settings["tool-media"],
                environment.host_plan().settings["tool-media"]
            );
            assert_eq!(plan.settings["tool-media"]["openai"]["maxImages"], 2);
        }
        let selected = environment
            .compile(
                "one-reader",
                "- id: versions\n  name: 'hydra-native:session-version-tools'\n  config: {tools: [session_version_list]}\n",
            )
            .unwrap_or_else(|_| panic!("an explicit tool subset must compile"));
        assert_eq!(selected.tools.len(), 1);
        assert!(selected.tools.contains_key("session_version_list"));
        for content in [
            "- id: media\n  name: '@hydraharness/harness-tool-media'\n  config: {openai: {maxImages: 1}}\n",
            "- id: media\n  name: 'hydra-native:tool-media'\n  config: {namespaces: {tool-media: {openai: {maxImages: 1}}}, tools: [image_generate]}\n",
        ] {
            assert!(environment.compile("media-override", content).is_err());
        }
        let empty = environment
            .compile("empty", "[]")
            .unwrap_or_else(|_| panic!("an empty Agent must compile"));
        assert!(empty.tools.is_empty());
    }

    #[test]
    fn builtin_delegation_has_explicit_bindings_limits_aliases_and_child_only_report_setup() {
        let snapshot = snapshot(
            json!({"subagent":{"maxActivePerTree":2},"tool-subagent":{"toolName":"delegate_work"},"tool-subagent-fork":{"toolName":"fork_work"}}),
        );
        assert_eq!(snapshot.subagents().limits.max_children_per_tree, None);
        assert!(!snapshot.composition_sections()["subagent"]
            .as_object()
            .unwrap()
            .contains_key("maxChildrenPerTree"));
        let environment = fixture(&snapshot, &BTreeSet::from([Id::Runtime, Id::Subagents]));
        assert_eq!(
            environment.host_plan().settings["subagent"],
            json!({"maxActivePerTree":2})
        );
        assert!(environment.host_plan().report_setup);
        assert_eq!(
            environment
                .host_settings()
                .subagents()
                .limits
                .max_active_per_tree,
            Some(2)
        );
        assert_eq!(
            environment
                .host_settings()
                .subagents()
                .limits
                .max_children_per_tree,
            None
        );
        assert_eq!(environment.host_plan().subagent_providers.len(), 2);
        let plan = environment
            .compile("code", environment.builtin_document(code::Mode::Code))
            .unwrap_or_else(|_| panic!("built-in delegation must compile"));
        assert!(plan.presentation == code::Mode::Code);
        assert_eq!(plan.tools["delegate_work"].slot(), "spawn");
        assert_eq!(plan.tools["fork_work"].slot(), "fork");
        assert!(!plan
            .tools
            .values()
            .any(|registration| registration.slot() == "report"));
        for mode in [code::Mode::Native, code::Mode::Code, code::Mode::Both] {
            let plan = environment
                .compile("shared-controls", environment.builtin_document(mode))
                .unwrap_or_else(|_| {
                    panic!("every built-in mode uses the shared subagent controls")
                });
            for name in [
                "delegate_work",
                "fork_work",
                "send_message",
                "list_agents",
                "wait_agent",
            ] {
                assert!(plan.tools.contains_key(name), "{name}");
            }
            assert!(!plan.tools.contains_key("interrupt_agent"));
            assert_eq!(
                plan.tools
                    .values()
                    .filter(|registration| registration.slot() == "list")
                    .count(),
                1
            );
            assert_eq!(plan.tools["wait_agent"].module(), Id::Subagents);
            assert_eq!(plan.tools["wait_agent"].slot(), "wait");
        }
    }

    #[test]
    fn authored_controls_select_interruption_and_accept_the_legacy_list_companion_once() {
        let snapshot = snapshot(json!({}));
        let environment = fixture(&snapshot, &BTreeSet::from([Id::Runtime, Id::Subagents]));
        for (config, interrupt) in [
            (json!({}), true),
            (json!({"interrupt":false}), false),
            (json!({"interrupt":true}), true),
        ] {
            let row = json!({"id":"controls","name":"@hydraharness/harness-tool-subagent-control","config":config});
            let companion = json!({"id":"list","name":"@hydraharness/harness-tool-subagent-control/list-agents"});
            for rows in [
                vec![row.clone()],
                vec![row.clone(), companion.clone()],
                vec![companion, row],
            ] {
                let plan = environment
                    .compile("authored-controls", &serde_json::to_string(&rows).unwrap())
                    .unwrap_or_else(|_| panic!("authored controls must compile"));
                assert_eq!(plan.tools.contains_key("interrupt_agent"), interrupt);
                for name in ["send_message", "list_agents", "wait_agent"] {
                    assert!(plan.tools.contains_key(name));
                }
                assert_eq!(
                    plan.tools
                        .values()
                        .filter(|registration| registration.slot() == "list")
                        .count(),
                    1
                );
                assert_eq!(plan.tools.len(), if interrupt { 4 } else { 3 });
            }
        }
        for config in [
            json!({"interrupt":"false"}),
            json!({"unexpected":true}),
            json!({"interrupt":null}),
        ] {
            let rows = json!([
                {"id":"invalid-first","name":"@hydraharness/harness-tool-subagent-control","config":config},
                {"id":"invalid-second","name":"@hydraharness/harness-tool-subagent-control","config":config}
            ]);
            let errors = environment
                .compile("invalid-controls", &rows.to_string())
                .err()
                .unwrap();
            assert_eq!(
                errors
                    .iter()
                    .filter(|error| error.code == "consumer-config-not-supported")
                    .count(),
                2
            );
        }
        let repeated = json!([
            {"id":"first","name":"@hydraharness/harness-tool-subagent-control"},
            {"id":"second","name":"@hydraharness/harness-tool-subagent-control"}
        ]);
        assert!(environment
            .compile("duplicate-controls", &repeated.to_string())
            .is_err());
        let explicit = environment.compile("native-interrupt", r#"[{"id":"controls","name":"hydra-native:subagents","config":{"tools":["interrupt_agent"]}}]"#)
            .unwrap_or_else(|_| panic!("an authored native tool binding retains explicit interruption authority"));
        assert_eq!(explicit.tools.len(), 1);
        assert!(explicit.tools.contains_key("interrupt_agent"));
        assert!(environment.compile("duplicate-native", r#"[{"id":"controls","name":"hydra-native:subagents","config":{"tools":["list_agents","list_agents"]}}]"#).is_err());
    }

    #[test]
    fn malformed_or_unavailable_compositions_return_static_diagnostics() {
        let snapshot = snapshot(json!({}));
        let environment = fixture(&snapshot, &BTreeSet::from([Id::Runtime]));
        for content in [
            "[private_api_value",
            "- {id: secret, name: private_api_value}\n",
            "- {id: todo, name: 'hydra-native:todo', config: {tools: [todo_write]}}\n",
        ] {
            let diagnostics = match environment.compile("private_api_value", content) {
                Ok(_) => panic!("unsupported graph must refuse"),
                Err(diagnostics) => diagnostics,
            };
            assert!(!diagnostics.is_empty());
            assert!(!serde_json::to_string(&diagnostics)
                .unwrap()
                .contains("private_api_value"));
        }
    }
}
