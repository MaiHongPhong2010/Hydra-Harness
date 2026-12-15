//! Tool discovery and execution share one immutable registry view per model step.

use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashSet, sync::Arc};

use super::chat::{plan, questions};
use super::{
    agent_team_tools, browser, cordis_tools, deliverables, fs_tools, goal_tools, jobs, knowledge,
    mcp, mcp_connectors, mcp_resources, media, office_tools, schedule_tools, session_control,
    shell, skills, subagents, todo, version_tools, wasm, workflow_contract, workflow_structured,
    workspace_dependencies_tool,
};

fn media_slot(name: &str) -> &'static str {
    match name {
        "gemini_web_retrieve" => "gemini_web_retrieve",
        "image_generate" => "image_generate",
        "image_generate_google" => "image_generate_google",
        "video_generate" => "video_generate",
        _ => unreachable!("the media consumer owns four canonical tool names"),
    }
}

#[cfg(test)]
mod optional_tool_tests {
    use super::*;

    fn empty() -> Offered {
        Offered {
            native: Vec::new(),
            composition: None,
            workflow_output: None,
            discovered: Vec::new(),
            external: Vec::new(),
            connectors: Vec::new(),
            skills: None,
        }
    }

    #[test]
    fn session_control_has_one_opt_in_independent_registration() {
        let snapshot = super::super::profile::composition_snapshot(
            &serde_json::Map::new(),
            &super::super::profile::Selection::new("fixture", "model"),
        )
        .unwrap();
        assert_eq!(
            owned_registrations(super::super::native_plugins::Id::SessionControl, &snapshot),
            vec![(
                session_control::NAME.into(),
                Tool::SessionSendMessage.registration().unwrap(),
            )]
        );
        assert!(empty()
            .with_session_control(false)
            .resolve(session_control::NAME)
            .is_none());
        let offered = empty().with_session_control(true);
        assert_eq!(offered.schemas().len(), 1);
        let tool = offered.resolve(session_control::NAME).unwrap();
        assert!(matches!(tool, Tool::SessionSendMessage));
        assert!(tool.direct_in_code());
        assert_eq!(
            tool.registration().unwrap().module(),
            super::super::native_plugins::Id::SessionControl
        );
    }

    #[test]
    fn decision_tools_share_one_provider_and_follow_live_enablement() {
        let snapshot = super::super::profile::composition_snapshot(
            &serde_json::Map::new(),
            &super::super::profile::Selection::new("fixture", "model"),
        )
        .unwrap();
        let module = super::super::native_plugins::Id::Decisions;
        assert!(!snapshot.decisions().enabled);
        let owned = owned_registrations(module, &snapshot);
        assert_eq!(owned.len(), 2);
        let offered = empty().with_decisions(true).with_decisions(true);
        assert_eq!(offered.schemas().len(), 2);
        for (name, registration) in owned {
            let tool = offered.resolve(&name).unwrap();
            assert!(matches!(tool, Tool::Decision(_)));
            assert_eq!(tool.registration(), Some(registration));
            assert!(tool.direct_in_code());
            let schema = offered
                .schemas()
                .into_iter()
                .find(|schema| schema["name"] == name)
                .unwrap();
            assert_eq!(schema["parameters"]["properties"]["choices"]["minItems"], 2);
            assert_eq!(schema["parameters"]["properties"]["choices"]["uniqueItems"], true);
            assert_eq!(schema["parameters"]["additionalProperties"], false);
        }
        let off = offered.with_decisions(false);
        assert!(off.schemas().is_empty());
        assert!(off.resolve("process_decide").is_none());
        assert!(off.resolve("browser_decide").is_none());
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Registration {
    module: super::native_plugins::Id,
    slot: &'static str,
}

impl Registration {
    pub fn module(self) -> super::native_plugins::Id {
        self.module
    }
    pub fn slot(self) -> &'static str {
        self.slot
    }
}

fn subagent_slot(tool: subagents::Tool) -> &'static str {
    match tool {
        subagents::Tool::Spawn => "spawn",
        subagents::Tool::Fork => "fork",
        subagents::Tool::Send => "send",
        subagents::Tool::Interrupt => "interrupt",
        subagents::Tool::List => "list",
        subagents::Tool::Wait => "wait",
        subagents::Tool::Report => "report",
    }
}

/// Return only registrations actually implemented by the named native module.
pub(super) fn owned_registrations(
    module: super::native_plugins::Id,
    settings: &super::profile::Snapshot,
) -> Vec<(String, Registration)> {
    use super::native_plugins::Id;
    let pairs: Vec<(String, &'static str)> = match module {
        Id::Runtime => Control::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::Todo => vec![(todo::NAME.into(), todo::NAME)],
        Id::VersionTools => version_tools::Tool::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::Knowledge => knowledge::Tool::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::MediaTools => media::schemas(&settings.media(), settings.request_image())
            .into_iter()
            .map(|schema| {
                let name = media_slot(schema["name"].as_str().expect("media schema name"));
                (name.into(), name)
            })
            .collect(),
        Id::Files => fs_tools::Tool::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::Browser => browser::Tool::ALL
            .into_iter()
            .map(|tool| tool.name())
            .chain(browser::debug::Tool::ALL.into_iter().map(|tool| tool.name()))
            .chain(["browser_task", "browser_tab"])
            .map(|name| (name.into(), name))
            .collect(),
        Id::SkillTools => skills::Tool::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::WorkspaceDependencies => vec![(
            workspace_dependencies_tool::NAME.into(),
            workspace_dependencies_tool::NAME,
        )],
        Id::OfficeKit => office_tools::Tool::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::Shell => vec![(shell::name().into(), "shell")],
        Id::Jobs => jobs::Tool::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::GoalTools => goal_tools::Tool::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::AgentTeam => agent_team_tools::Tool::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::CordisInspection => vec![(cordis_tools::NAME.into(), cordis_tools::NAME)],
        Id::Deliverables => vec![(deliverables::NAME.into(), deliverables::NAME)],
        Id::Schedule => schedule_tools::Tool::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::Workflow => vec![(settings.workflow_tool().tool_name, "workflow")],
        Id::Ralph => vec![(super::ralph::NAME.into(), super::ralph::NAME)],
        Id::Lsp => vec![(super::lsp::NAME.into(), super::lsp::NAME)],
        Id::Questions => vec![(questions::ASK.into(), questions::ASK)],
        Id::SessionControl => vec![(session_control::NAME.into(), session_control::NAME)],
        Id::Decisions => ["process_decide", "browser_decide"]
            .into_iter()
            .map(|name| (name.into(), name))
            .collect(),
        Id::Plan => vec![(plan::NAME.into(), plan::NAME)],
        Id::McpResources => mcp_resources::Tool::ALL
            .into_iter()
            .map(|tool| (tool.name().into(), tool.name()))
            .collect(),
        Id::ToolWeb => vec![
            ("web_search".into(), "web_search"),
            ("web_fetch".into(), "web_fetch"),
        ],
        Id::Subagents => {
            let config = settings.subagents();
            subagents::Tool::ALL
                .into_iter()
                .map(|tool| (tool.name(&config).into(), subagent_slot(tool)))
                .collect()
        }
        _ => Vec::new(),
    };
    pairs
        .into_iter()
        .map(|(name, slot)| (name, Registration { module, slot }))
        .collect()
}

const MAX_LOADED_TOOLS: usize = 12;
const MAX_DISCOVERED_TOOLS: usize = 36;
const MAX_QUERY_BYTES: usize = 256;
const MAX_SEARCH_RESULTS: usize = 6;

pub(super) struct Sources {
    pub mcp: Vec<Arc<mcp::Server>>,
    pub wasm: wasm::Catalog,
}

impl Sources {
    /// Keep Host hooks while restricting searchable tools to the selected Agent's consumers.
    pub fn for_composition(mut self, plan: &super::composition::AgentPlan) -> Self {
        use super::native_plugins::Id;
        if !plan.deferred_providers.contains(&Id::Mcp) {
            self.mcp.clear();
        }
        if !plan.deferred_providers.contains(&Id::Wasm) {
            self.wasm.tools.clear();
        }
        self
    }
}

#[derive(Clone)]
pub(super) enum Deferred {
    Mcp(mcp::Tool),
    Wasm(wasm::Tool),
}

impl Deferred {
    fn name(&self) -> &str {
        match self {
            Self::Mcp(tool) => &tool.name,
            Self::Wasm(tool) => &tool.name,
        }
    }

    fn schema(&self) -> &Value {
        match self {
            Self::Mcp(tool) => &tool.schema,
            Self::Wasm(tool) => &tool.schema,
        }
    }

    fn available(&self, sources: &Sources) -> bool {
        match self {
            Self::Mcp(tool) => tool.available(&sources.mcp),
            Self::Wasm(tool) => sources.wasm.contains(tool),
        }
    }
}

#[derive(Default)]
pub(super) struct Registry {
    discovered: Vec<Deferred>,
    external: Vec<Deferred>,
}

pub(super) struct Offered {
    native: Vec<NativeEntry>,
    composition: Option<Arc<super::composition::AgentPlan>>,
    workflow_output: Option<Value>,
    discovered: Vec<Deferred>,
    external: Vec<Deferred>,
    connectors: Vec<ConnectorCatalog>,
    pub skills: Option<skills::Scope>,
}

/// One model step's named connector tools and the server generation that supplied them.
pub(super) struct ConnectorCatalog {
    server: Arc<mcp::Server>,
    tools: Vec<Deferred>,
    loader_name: String,
    loader_schema: Value,
    loading: mcp_connectors::ToolLoading,
}

impl ConnectorCatalog {
    pub fn new(server: Arc<mcp::Server>, tools: Vec<mcp::Tool>) -> Option<Self> {
        let (_, loading) = server.connector()?;
        if loading == mcp_connectors::ToolLoading::OnDemand
            && tools.iter().any(|tool| tool.raw_name() == "load_tools")
        {
            return None;
        }
        let loader_name = mcp::qualified(server.name(), "load_tools");
        let loader_schema = json!({"name":loader_name,
            "description":format!("Load tools from the {} plugin using their names in its tool catalog.", server.name()),
            "parameters":{"type":"object","additionalProperties":false,"properties":{
                "tools":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":MAX_LOADED_TOOLS}},
                "required":["tools"]}});
        Some(Self {
            server,
            tools: tools.into_iter().map(Deferred::Mcp).collect(),
            loader_name,
            loader_schema,
            loading,
        })
    }

    fn available(&self, sources: &Sources) -> bool {
        sources
            .mcp
            .iter()
            .any(|server| Arc::ptr_eq(server, &self.server))
    }

    pub fn section_name(&self) -> String {
        format!("mcp-{}-tools", self.server.name())
    }

    pub fn guidance(&self) -> Option<String> {
        if self.loading != mcp_connectors::ToolLoading::OnDemand {
            return None;
        }
        let mut text = format!("Tools from the {} plugin", self.server.name());
        text.push_str(&format!(
            "\nLoad a listed tool with {} before calling it. Pass its raw name in the tools array.",
            self.loader_name
        ));
        for tool in &self.tools {
            let Deferred::Mcp(tool) = tool else { continue };
            let description = tool.schema["description"].as_str().unwrap_or_default();
            let summary = description.lines().next().unwrap_or_default();
            text.push_str(&format!("\n- {} — {}", tool.raw_name(), summary));
        }
        Some(text)
    }
}

#[cfg(test)]
mod connector_tests {
    use super::*;

    fn server(loading: mcp_connectors::ToolLoading) -> Arc<mcp::Server> {
        Arc::new(mcp::registered_connector(
            mcp::oauth::Connector::Notion,
            loading,
            "https://mcp.example.test/mcp",
        ))
    }

    fn offered() -> Offered {
        Offered {
            native: Vec::new(),
            composition: None,
            workflow_output: None,
            discovered: Vec::new(),
            external: Vec::new(),
            connectors: Vec::new(),
            skills: None,
        }
    }

    #[test]
    fn named_loader_requires_its_offered_server_generation() {
        let server = server(mcp_connectors::ToolLoading::OnDemand);
        let catalog = ConnectorCatalog::new(Arc::clone(&server), Vec::new()).unwrap();
        let offered = offered().with_connectors(vec![catalog]);
        let loader = "mcp__notion__load_tools";
        assert_eq!(offered.schemas()[0]["name"], loader);
        let Some(Tool::ConnectorLoader(catalog)) = offered.resolve(loader) else {
            panic!("the catalog supplies its named loader");
        };
        let replaced = Sources {
            mcp: vec![self::server(mcp_connectors::ToolLoading::OnDemand)],
            wasm: wasm::Catalog::default(),
        };
        assert_eq!(
            Registry::default()
                .load_connector(&offered, &replaced, catalog, r#"{"tools":["lookup"]}"#)
                .err(),
            Some("The connector changed. Read its current tool catalog again."),
        );
        let current = Sources {
            mcp: vec![server],
            wasm: wasm::Catalog::default(),
        };
        assert_eq!(
            Registry::default()
                .load_connector(&offered, &current, catalog, r#"{"tools":["lookup"]}"#)
                .err(),
            Some("The connector does not offer that tool. Use a name from its tool catalog."),
        );
    }

    #[test]
    fn eager_connector_does_not_offer_the_on_demand_loader() {
        let catalog =
            ConnectorCatalog::new(server(mcp_connectors::ToolLoading::Eager), Vec::new()).unwrap();
        let offered = offered().with_connectors(vec![catalog]);
        assert!(offered.schemas().is_empty());
        assert!(offered.resolve("mcp__notion__load_tools").is_none());
    }
}

struct NativeEntry {
    registration: Registration,
    tool: Tool<'static>,
    schema: Value,
}

impl NativeEntry {
    fn new(tool: Tool<'static>, schema: Value) -> Self {
        Self {
            registration: tool.registration().expect("native registration"),
            tool,
            schema,
        }
    }

    fn name(&self) -> &str {
        self.schema["name"]
            .as_str()
            .expect("native tool schema has a name")
    }
}

#[derive(Clone, Copy)]
pub(super) enum WorkspaceAccess {
    Read,
    Write,
}

impl WorkspaceAccess {
    pub fn allows(self, tool: fs_tools::Tool) -> bool {
        matches!(self, Self::Write) || !tool.mutates()
    }
}

#[derive(Clone, Copy)]
pub(super) enum Tool<'a> {
    Subagent(subagents::Tool),
    Todo(todo::Config),
    Control(Control),
    ConnectorLoader(&'a ConnectorCatalog),
    External(&'a Deferred),
    File(fs_tools::Tool),
    Browser(browser::Tool),
    BrowserDebug(browser::debug::Tool),
    BrowserTask,
    BrowserTab,
    Skill(skills::Tool),
    WorkspaceDependencies,
    Office(office_tools::Tool),
    Shell,
    PersistentShell,
    Job(jobs::Tool),
    Goal(goal_tools::Tool),
    Schedule(schedule_tools::Tool),
    AgentTeam(agent_team_tools::Tool),
    CordisInspection,
    Present(deliverables::Config),
    AskUser,
    SessionSendMessage,
    Decision(&'static str),
    ExitPlan,
    McpResource(mcp_resources::Tool),
    Workflow,
    Ralph,
    Lsp(super::lsp::Config),
    WorkflowOutput,
    Web(&'static str),
    Version(version_tools::Tool, version_tools::Config),
    Knowledge(knowledge::Tool),
    Media(&'static str),
}

impl Tool<'_> {
    pub fn direct_in_code(self) -> bool {
        matches!(
            self,
            Self::AskUser
                | Self::SessionSendMessage
                | Self::Decision(_)
                | Self::ExitPlan
                | Self::WorkflowOutput
        )
    }

    fn registration(self) -> Option<Registration> {
        use super::native_plugins::Id;
        let (module, slot) = match self {
            Self::Subagent(tool) => (Id::Subagents, subagent_slot(tool)),
            Self::Todo(_) => (Id::Todo, todo::NAME),
            Self::Control(tool) => (Id::Runtime, tool.name()),
            Self::External(_) | Self::ConnectorLoader(_) => return None,
            Self::File(tool) => (Id::Files, tool.name()),
            Self::Browser(tool) => (Id::Browser, tool.name()),
            Self::BrowserDebug(tool) => (Id::Browser, tool.name()),
            Self::BrowserTask => (Id::Browser, "browser_task"),
            Self::BrowserTab => (Id::Browser, "browser_tab"),
            Self::Skill(tool) => (Id::SkillTools, tool.name()),
            Self::WorkspaceDependencies => {
                (Id::WorkspaceDependencies, workspace_dependencies_tool::NAME)
            }
            Self::Office(tool) => (Id::OfficeKit, tool.name()),
            Self::Shell | Self::PersistentShell => (Id::Shell, "shell"),
            Self::Job(tool) => (Id::Jobs, tool.name()),
            Self::Goal(tool) => (Id::GoalTools, tool.name()),
            Self::Schedule(tool) => (Id::Schedule, tool.name()),
            Self::AgentTeam(tool) => (Id::AgentTeam, tool.name()),
            Self::CordisInspection => (Id::CordisInspection, cordis_tools::NAME),
            Self::Present(_) => (Id::Deliverables, deliverables::NAME),
            Self::AskUser => (Id::Questions, questions::ASK),
            Self::SessionSendMessage => (Id::SessionControl, session_control::NAME),
            Self::Decision(name) => (Id::Decisions, name),
            Self::ExitPlan => (Id::Plan, plan::NAME),
            Self::McpResource(tool) => (Id::McpResources, tool.name()),
            Self::Workflow => (Id::Workflow, "workflow"),
            Self::Ralph => (Id::Ralph, super::ralph::NAME),
            Self::Lsp(_) => (Id::Lsp, super::lsp::NAME),
            Self::WorkflowOutput => return None,
            Self::Web(name) => (Id::ToolWeb, name),
            Self::Version(tool, _) => (Id::VersionTools, tool.name()),
            Self::Knowledge(tool) => (Id::Knowledge, tool.name()),
            Self::Media(name) => (Id::MediaTools, name),
        };
        Some(Registration { module, slot })
    }
}

#[derive(Clone, Copy)]
pub(super) enum Control {
    Search,
    Load,
    Unload,
    Status,
}

pub(super) enum Change {
    Discover(Vec<Deferred>),
    Load(Vec<Deferred>),
    Unload(HashSet<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    query: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Names {
    names: Vec<String>,
}

impl Control {
    const ALL: [Self; 4] = [Self::Search, Self::Load, Self::Unload, Self::Status];

    fn name(self) -> &'static str {
        match self {
            Self::Search => "capability_search",
            Self::Load => "capability_load",
            Self::Unload => "capability_unload",
            Self::Status => "capability_status",
        }
    }

    fn schema(self) -> Value {
        let (description, fields) = match self {
            Self::Search => (
                "Find plugin tools by name or description. Use capability_load with a returned name to reveal its schema.",
                json!({"query":{"type":"string","minLength":1,"maxLength":MAX_QUERY_BYTES}}),
            ),
            Self::Load => (
                "Load exact tool names from a previous search in this turn. Their schemas become available on the next model step.",
                names_schema(),
            ),
            Self::Unload => (
                "Remove selected tools by exact name from subsequent steps in this turn.",
                names_schema(),
            ),
            Self::Status => (
                "List the external tools whose schemas are available in this model step.",
                json!({}),
            ),
        };
        let required: Vec<_> = fields
            .as_object()
            .expect("control schema fields")
            .keys()
            .collect();
        json!({"name":self.name(),"description":description,"parameters":{
            "type":"object","additionalProperties":false,"properties":fields,"required":required}})
    }
}

fn names_schema() -> Value {
    json!({"names":{"type":"array","items":{"type":"string"},"minItems":1,
        "maxItems":MAX_LOADED_TOOLS,"uniqueItems":true}})
}

fn names(arguments: &str) -> Result<Vec<String>, &'static str> {
    let input: Names =
        serde_json::from_str(arguments).map_err(|_| "Expected an array of tool names")?;
    let unique: HashSet<_> = input.names.iter().collect();
    if input.names.is_empty()
        || input.names.len() > MAX_LOADED_TOOLS
        || input.names.len() != unique.len()
        || input
            .names
            .iter()
            .any(|name| name.is_empty() || name.len() > 64)
    {
        return Err("Expected 1 to 12 unique tool names");
    }
    Ok(input.names)
}

impl Registry {
    pub fn start_turn(&mut self) {
        self.discovered.clear();
        self.external.clear();
    }

    pub fn offer(
        &mut self,
        sources: &Sources,
        workspace: Option<WorkspaceAccess>,
        browser: Option<&super::browser_pipe::Desktop>,
        skills: Option<skills::Scope>,
        todo: Option<todo::Config>,
        shell: Option<bool>,
        jobs: bool,
        goals: bool,
        web: Vec<Value>,
    ) -> Offered {
        self.external.retain(|tool| tool.available(sources));
        self.discovered.retain(|tool| tool.available(sources));
        let mut native = Vec::new();
        let mut push = |tool, schema| native.push(NativeEntry::new(tool, schema));
        if let Some(config) = todo {
            push(Tool::Todo(config), todo::schema(&config));
        }
        if !sources.mcp.is_empty() || sources.wasm.has_entries() {
            for tool in Control::ALL {
                push(Tool::Control(tool), tool.schema());
            }
        }
        if skills.is_some() {
            for tool in skills::Tool::ALL {
                push(Tool::Skill(tool), tool.schema());
            }
        }
        if let Some(workspace) = workspace {
            for tool in fs_tools::Tool::ALL
                .into_iter()
                .filter(|tool| workspace.allows(*tool))
            {
                push(Tool::File(tool), tool.schema());
            }
        }
        if let Some(desktop) = browser {
            for tool in browser::Tool::available(desktop.cef()) {
                push(Tool::Browser(tool), tool.schema_for(desktop.cef()));
            }
        }
        if let Some(background) = shell {
            push(Tool::Shell, shell::schema(background));
        }
        if jobs {
            for tool in jobs::Tool::ALL {
                push(Tool::Job(tool), tool.schema());
            }
        }
        if goals {
            for tool in goal_tools::Tool::ALL {
                push(Tool::Goal(tool), tool.schema());
            }
        }
        for schema in web {
            let name = match schema["name"].as_str() {
                Some("web_search") => "web_search",
                Some("web_fetch") => "web_fetch",
                _ => unreachable!("the Web provider owns both registered tool names"),
            };
            push(Tool::Web(name), schema);
        }
        Offered {
            native,
            composition: None,
            workflow_output: None,
            discovered: self.discovered.clone(),
            external: self.external.clone(),
            connectors: Vec::new(),
            skills,
        }
    }

    pub fn apply(&mut self, change: Change) {
        match change {
            Change::Discover(tools) => {
                for tool in tools {
                    self.discovered.retain(|prior| prior.name() != tool.name());
                    if self.discovered.len() == MAX_DISCOVERED_TOOLS {
                        self.discovered.remove(0);
                    }
                    self.discovered.push(tool);
                }
            }
            Change::Load(tools) => {
                for tool in tools {
                    if !self
                        .external
                        .iter()
                        .any(|selected| selected.name() == tool.name())
                    {
                        self.external.push(tool);
                    }
                }
            }
            Change::Unload(names) => self.external.retain(|tool| !names.contains(tool.name())),
        }
    }

    pub async fn search(
        mcp: &mcp::Runtime,
        sources: Sources,
        arguments: &str,
        cancel: &tokio::sync::watch::Receiver<bool>,
    ) -> Result<(String, Option<Change>), &'static str> {
        let input: Search =
            serde_json::from_str(arguments).map_err(|_| "Expected a search query")?;
        if input.query.trim().is_empty() || input.query.len() > MAX_QUERY_BYTES {
            return Err("Expected a nonempty query of at most 256 bytes");
        }
        let query = input.query.trim().to_lowercase();
        let discovery = mcp.search(sources.mcp, &query, cancel).await?;
        let mut tools: Vec<_> = discovery.tools.into_iter().map(Deferred::Mcp).collect();
        for tool in sources.wasm.tools.into_values() {
            let name = tool.name.to_lowercase();
            let description = tool.schema["description"].as_str().unwrap_or_default();
            let document = format!("{name} {}", description.to_lowercase());
            if query.split_whitespace().all(|term| document.contains(term)) {
                tools.push(Deferred::Wasm(tool));
            }
        }
        tools.sort_by_key(|tool| (!tool.name().contains(&query), tool.name().to_owned()));
        tools.truncate(MAX_SEARCH_RESULTS);
        let matches: Vec<_> = tools
            .iter()
            .map(|tool| json!({"name":tool.name(),"description":tool.schema()["description"]}))
            .collect();
        let mut result =
            json!({"tools":matches,"unavailableServers":discovery.unavailable_servers});
        if sources.wasm.unavailable != 0 {
            result["unavailablePlugins"] = json!(sources.wasm.unavailable);
        }
        Ok((result.to_string(), Some(Change::Discover(tools))))
    }

    pub fn load(
        &self,
        offered: &Offered,
        sources: &Sources,
        arguments: &str,
    ) -> Result<(String, Option<Change>), &'static str> {
        let mut additions = Vec::new();
        let names = names(arguments)?;
        for name in &names {
            let tool = offered
                .discovered
                .iter()
                .chain(&offered.external)
                .find(|tool| tool.name() == name && tool.available(sources))
                .ok_or("Search for the tool in a previous step before loading it")?;
            if !offered.permits_deferred(tool) {
                return Err("The plugin tool is outside this Agent's composition");
            }
            if !offered
                .external
                .iter()
                .any(|selected| selected.name() == name)
            {
                additions.push(tool.clone());
            }
        }
        if self.external.len() + additions.len() > MAX_LOADED_TOOLS {
            return Err("Unload a selected tool before loading more");
        }
        Ok((
            json!({"loadedNextStep":names}).to_string(),
            Some(Change::Load(additions)),
        ))
    }

    pub fn unload(&self, arguments: &str) -> Result<(String, Option<Change>), &'static str> {
        let names = names(arguments)?.into_iter().collect::<HashSet<_>>();
        let removed: Vec<_> = self
            .external
            .iter()
            .filter(|tool| names.contains(tool.name()))
            .map(Deferred::name)
            .collect();
        Ok((
            json!({"unloadedNextStep":removed}).to_string(),
            Some(Change::Unload(names)),
        ))
    }

    pub fn load_connector(
        &self,
        offered: &Offered,
        sources: &Sources,
        connector: &ConnectorCatalog,
        arguments: &str,
    ) -> Result<(String, Option<Change>), &'static str> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Requested {
            tools: Vec<String>,
        }
        let requested: Requested = serde_json::from_str(arguments)
            .map_err(|_| "Expected an array of connector tool names")?;
        if !connector.available(sources) {
            return Err("The connector changed. Read its current tool catalog again.");
        }
        let mut selected = Vec::new();
        for name in requested.tools {
            let tool = connector
                .tools
                .iter()
                .find(|tool| matches!(tool, Deferred::Mcp(tool) if tool.raw_name() == name))
                .ok_or(
                    "The connector does not offer that tool. Use a name from its tool catalog.",
                )?;
            if !selected.iter().any(|selected| selected == tool.name()) {
                selected.push(tool.name().to_owned());
            }
        }
        self.load(offered, sources, &json!({"names":selected}).to_string())
    }
}

impl Offered {
    pub fn with_connectors(mut self, connectors: Vec<ConnectorCatalog>) -> Self {
        let mut visible: HashSet<_> = self
            .external
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect();
        for connector in &connectors {
            match connector.loading {
                mcp_connectors::ToolLoading::Eager => {
                    for tool in &connector.tools {
                        if visible.insert(tool.name().to_owned()) {
                            self.external.push(tool.clone());
                        }
                    }
                }
                mcp_connectors::ToolLoading::OnDemand => {
                    self.discovered.extend(connector.tools.clone());
                }
            }
        }
        self.connectors = connectors;
        self
    }

    pub fn with_office(mut self, enabled: bool) -> Self {
        if enabled {
            self.native.extend(
                office_tools::Tool::ALL
                    .into_iter()
                    .map(|tool| NativeEntry::new(Tool::Office(tool), tool.schema())),
            );
        }
        self
    }

    pub fn with_workspace_dependencies(mut self, enabled: bool) -> Self {
        if enabled {
            self.native.push(NativeEntry::new(
                Tool::WorkspaceDependencies,
                workspace_dependencies_tool::schema(),
            ));
        }
        self
    }

    pub fn with_agent_team(mut self, enabled: bool) -> Self {
        if enabled {
            self.native.extend(
                agent_team_tools::Tool::ALL
                    .into_iter()
                    .map(|tool| NativeEntry::new(Tool::AgentTeam(tool), tool.schema())),
            );
        }
        self
    }

    pub fn with_schedule(mut self, new_session_interval_seconds: Option<u64>) -> Self {
        if let Some(seconds) = new_session_interval_seconds {
            self.native.extend(
                schedule_tools::Tool::ALL
                    .into_iter()
                    .map(|tool| NativeEntry::new(Tool::Schedule(tool), tool.schema(seconds))),
            );
        }
        self
    }

    pub fn with_cordis_inspection(mut self, enabled: bool) -> Self {
        if enabled {
            self.native.push(NativeEntry::new(
                Tool::CordisInspection,
                cordis_tools::schema(),
            ));
        }
        self
    }

    pub fn with_deliverables(mut self, config: Option<deliverables::Config>) -> Self {
        if let Some(config) = config {
            self.native.push(NativeEntry::new(
                Tool::Present(config),
                config.tool_schema(),
            ));
        }
        self
    }

    pub fn with_persistent_shell(mut self, config: Option<&shell::PersistentConfig>) -> Self {
        if let Some(config) = config {
            self.native
                .push(NativeEntry::new(Tool::PersistentShell, config.schema()));
        }
        self
    }

    pub fn with_workflow_output(mut self, schema: Option<&Value>) -> Self {
        self.workflow_output = schema.map(workflow_structured::schema);
        self
    }

    pub fn with_ralph(mut self, config: Option<&super::ralph::Config>) -> Self {
        if let Some(config) = config {
            self.native.push(NativeEntry::new(Tool::Ralph, super::ralph::schema(config)));
        }
        self
    }

    pub fn with_lsp(mut self, config: Option<super::lsp::Config>) -> Self {
        if let Some(config) = config {
            self.native.push(NativeEntry::new(Tool::Lsp(config), super::lsp::schema()));
        }
        self
    }

    pub fn with_workflow(mut self, config: Option<&workflow_contract::Config>) -> Self {
        if let Some(config) = config {
            self.native.push(NativeEntry::new(
                Tool::Workflow,
                workflow_contract::schema(config),
            ));
        }
        self
    }

    pub fn with_questions(mut self, config: Option<super::ask_user_config::Config>) -> Self {
        if let Some(config) = config {
            let schema = match config.mode {
                super::ask_user_config::Mode::Legacy => questions::schema(),
                super::ask_user_config::Mode::Timed => questions::timed_schema(config.timeout),
            };
            self.native.push(NativeEntry::new(Tool::AskUser, schema));
        }
        self
    }

    pub fn with_plan(mut self, enabled: bool) -> Self {
        if enabled {
            self.native
                .push(NativeEntry::new(Tool::ExitPlan, plan::schema()));
        }
        self
    }

    pub fn with_session_control(mut self, enabled: bool) -> Self {
        if enabled {
            self.native.push(NativeEntry::new(
                Tool::SessionSendMessage,
                session_control::schema(),
            ));
        }
        self
    }

    pub fn with_decisions(mut self, enabled: bool) -> Self {
        self.native
            .retain(|entry| !matches!(entry.tool, Tool::Decision(_)));
        if enabled {
            for name in ["process_decide", "browser_decide"] {
                let description = if name == "browser_decide" {
                    "Ask the selected decision model to choose one supplied candidate action from the observed browser state. This tool only returns advice. It never executes actions or grants permissions."
                } else {
                    "Ask the selected decision model to choose one supplied candidate action for the current task. Use when a discrete choice needs advice. This tool only returns advice. It never executes actions or grants permissions."
                };
                let schema = json!({
                    "name":name,
                    "description":description,
                    "parameters":{
                        "type":"object",
                        "properties":{
                            "state":{"type":"string","minLength":1,"pattern":"\\S","description":"Observed task state relevant to the choice."},
                            "question":{"type":"string","minLength":1,"pattern":"\\S","description":"The decision to make."},
                            "choices":{"type":"array","minItems":2,"uniqueItems":true,"items":{"type":"string","minLength":1,"pattern":"\\S"}}
                        },
                        "required":["state","question","choices"],
                        "additionalProperties":false
                    }
                });
                self.native.push(NativeEntry::new(Tool::Decision(name), schema));
            }
        }
        self
    }

    pub fn with_mcp_resources(mut self, enabled: bool) -> Self {
        if enabled {
            self.native.extend(
                mcp_resources::Tool::ALL
                    .into_iter()
                    .map(|tool| NativeEntry::new(Tool::McpResource(tool), tool.schema())),
            );
        }
        self
    }

    pub fn with_version_tools(mut self, config: Option<version_tools::Config>) -> Self {
        if let Some(config) = config {
            self.native.extend(
                version_tools::Tool::ALL
                    .into_iter()
                    .map(|tool| NativeEntry::new(Tool::Version(tool, config), tool.schema())),
            );
        }
        self
    }

    pub fn with_knowledge(mut self, enabled: bool) -> Self {
        if enabled {
            self.native.extend(
                knowledge::Tool::ALL
                    .into_iter()
                    .map(|tool| NativeEntry::new(Tool::Knowledge(tool), tool.schema())),
            );
        }
        self
    }

    pub fn with_media(
        mut self,
        config: Option<&media::Config>,
        preparation: super::request_image::Config,
    ) -> Self {
        if let Some(config) = config {
            self.native.extend(
                media::schemas(config, preparation)
                    .into_iter()
                    .map(|schema| {
                        let name = media_slot(schema["name"].as_str().expect("media schema name"));
                        NativeEntry::new(Tool::Media(name), schema)
                    }),
            );
        }
        self
    }

    pub fn restrict_sources(&self, sources: Sources) -> Sources {
        match &self.composition {
            Some(plan) => sources.for_composition(plan),
            None => sources,
        }
    }

    pub fn with_subagents(mut self, tools: Vec<(subagents::Tool, Value)>) -> Self {
        self.native
            .retain(|entry| !matches!(entry.tool, Tool::Subagent(_)));
        self.native.extend(
            tools
                .into_iter()
                .map(|(tool, schema)| NativeEntry::new(Tool::Subagent(tool), schema)),
        );
        self
    }

    pub fn with_browser_debug(mut self, flags: Option<(bool,bool)>) -> Self {
        if let Some((script, cdp)) = flags {
            for tool in browser::debug::Tool::ALL {
                if tool.available(script, cdp) {
                    self.native.push(NativeEntry::new(Tool::BrowserDebug(tool), tool.schema()));
                }
            }
        }
        self
    }

    pub fn with_browser_lab(mut self, task: Option<Value>, child: bool, enabled: bool) -> Self {
        if child {
            self.native.clear();
            self.discovered.clear();
            self.external.clear();
            self.connectors.clear();
            self.skills = None;
            if enabled {
                self.native.push(NativeEntry::new(Tool::BrowserTab, browser::lab::schema()));
            }
        } else if let Some(schema) = task {
            self.native.push(NativeEntry::new(Tool::BrowserTask, schema));
        }
        self
    }

    pub fn with_composition(mut self, composition: Arc<super::composition::AgentPlan>) -> Self {
        self.composition = Some(composition);
        self
    }

    /// Expose only the assigned workspace files and the caller's structured result.
    pub fn for_creator(mut self) -> Self {
        self.native.retain(|entry| {
            matches!(entry.tool, Tool::File(fs_tools::Tool::Read | fs_tools::Tool::Write | fs_tools::Tool::Edit))
        });
        self.discovered.clear();
        self.external.clear();
        self.connectors.clear();
        self.skills = None;
        self
    }

    fn permits(&self, entry: &NativeEntry) -> bool {
        if self.workflow_output.is_some() && entry.name() == workflow_structured::NAME {
            return false;
        }
        self.composition
            .as_ref()
            .is_none_or(|plan| plan.tools.get(entry.name()) == Some(&entry.registration))
    }

    fn permits_deferred(&self, tool: &Deferred) -> bool {
        if self.workflow_output.is_some() && tool.name() == workflow_structured::NAME {
            return false;
        }
        self.composition.as_ref().is_none_or(|plan| {
            let module = match tool {
                Deferred::Mcp(_) => super::native_plugins::Id::Mcp,
                Deferred::Wasm(_) => super::native_plugins::Id::Wasm,
            };
            !plan.tools.contains_key(tool.name()) && plan.deferred_providers.contains(&module)
        })
    }

    fn permits_connector(&self, connector: &ConnectorCatalog) -> bool {
        connector.loading == mcp_connectors::ToolLoading::OnDemand
            && self
                .workflow_output
                .as_ref()
                .is_none_or(|output| output["name"] != connector.loader_name)
            && self.composition.as_ref().is_none_or(|plan| {
                plan.deferred_providers
                    .contains(&super::native_plugins::Id::Mcp)
                    && !plan.tools.contains_key(&connector.loader_name)
            })
    }

    pub fn schemas(&self) -> Vec<Value> {
        self.native
            .iter()
            .filter(|entry| self.permits(entry))
            .map(|entry| entry.schema.clone())
            .chain(
                self.external
                    .iter()
                    .filter(|tool| self.permits_deferred(tool))
                    .map(|tool| tool.schema().clone()),
            )
            .chain(
                self.connectors
                    .iter()
                    .filter(|connector| self.permits_connector(connector))
                    .map(|connector| connector.loader_schema.clone()),
            )
            .chain(self.workflow_output.iter().cloned())
            .collect()
    }

    pub fn resolve(&self, name: &str) -> Option<Tool<'_>> {
        if self.workflow_output.is_some() && name == workflow_structured::NAME {
            return Some(Tool::WorkflowOutput);
        }
        self.native
            .iter()
            .rev()
            .find(|entry| entry.name() == name && self.permits(entry))
            .map(|entry| entry.tool)
            .or_else(|| {
                self.connectors
                    .iter()
                    .find(|connector| {
                        connector.loader_name == name && self.permits_connector(connector)
                    })
                    .map(Tool::ConnectorLoader)
            })
            .or_else(|| {
                self.external
                    .iter()
                    .find(|tool| tool.name() == name && self.permits_deferred(tool))
                    .map(Tool::External)
            })
    }

    pub fn status(&self, arguments: &str) -> Result<(String, Option<Change>), &'static str> {
        let args: Value =
            serde_json::from_str(arguments).map_err(|_| "Expected an empty object")?;
        if !args.as_object().is_some_and(|fields| fields.is_empty()) {
            return Err("Expected an empty object");
        }
        let loaded: Vec<_> = self
            .external
            .iter()
            .filter(|tool| self.permits_deferred(tool))
            .map(Deferred::name)
            .collect();
        Ok((
            json!({"loaded":loaded,"limit":MAX_LOADED_TOOLS}).to_string(),
            None,
        ))
    }
}
