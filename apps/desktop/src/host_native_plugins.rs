//! Inventory and startup composition of the Rust Host's built-in capability providers.

use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{collections::BTreeMap, io, sync::Arc};
use tokio::sync::watch;

use super::{documents::invalid, profile::Settings, workspace_dependencies_tool};

#[derive(Clone, Copy)]
pub(super) enum Operation {
    List,
    Enable,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Id {
    Runtime,
    Shell,
    Jobs,
    Todo,
    Files,
    Browser,
    Decisions,
    Skills,
    Mcp,
    Wasm,
    Retry,
    Compaction,
    Pruner,
    Mutations,
    Calls,
    DeepSeek,
    DeepSeekAccount,
    Titles,
    TitleFirst,
    TitleAll,
    Repeat,
    Goal,
    GoalDriver,
    GoalTools,
    Web,
    ToolWeb,
    DeepSeekSearch,
    HttpSearch,
    HttpFetch,
    ExaSearch,
    PerplexitySearch,
    Personalization,
    Instructions,
    Subagents,
    Suggestions,
    SkillTools,
    VersionTools,
    Knowledge,
    MediaTools,
    Questions,
    SessionControl,
    Plan,
    SessionExport,
    Feedback,
    ActionCards,
    McpResources,
    Workflow,
    Ralph,
    Lsp,
    ResearchPolicy,
    Schedule,
    TimeContext,
    LatestReminder,
    WorkingDirectoryContext,
    DeviceHub,
    DeepSeekChatImport,
    CliAccounts,
    AgentTeam,
    CordisInspection,
    Deliverables,
    ImageOffload,
    WorkspaceDependencies,
    OfficeKit,
    SharedTexture,
}

impl Id {
    pub const ALL: [Self; 64] = [
        Self::Runtime,
        Self::Shell,
        Self::Jobs,
        Self::Todo,
        Self::Files,
        Self::Browser,
        Self::Decisions,
        Self::Skills,
        Self::Mcp,
        Self::Wasm,
        Self::Retry,
        Self::Compaction,
        Self::Pruner,
        Self::Mutations,
        Self::Calls,
        Self::DeepSeek,
        Self::DeepSeekAccount,
        Self::Titles,
        Self::TitleFirst,
        Self::TitleAll,
        Self::Repeat,
        Self::Goal,
        Self::GoalDriver,
        Self::GoalTools,
        Self::Web,
        Self::ToolWeb,
        Self::DeepSeekSearch,
        Self::HttpSearch,
        Self::HttpFetch,
        Self::ExaSearch,
        Self::PerplexitySearch,
        Self::Personalization,
        Self::Instructions,
        Self::Subagents,
        Self::Suggestions,
        Self::SkillTools,
        Self::VersionTools,
        Self::Knowledge,
        Self::MediaTools,
        Self::Questions,
        Self::SessionControl,
        Self::Plan,
        Self::SessionExport,
        Self::Feedback,
        Self::ActionCards,
        Self::McpResources,
        Self::Workflow,
        Self::Ralph,
        Self::Lsp,
        Self::ResearchPolicy,
        Self::Schedule,
        Self::TimeContext,
        Self::LatestReminder,
        Self::WorkingDirectoryContext,
        Self::DeviceHub,
        Self::DeepSeekChatImport,
        Self::CliAccounts,
        Self::AgentTeam,
        Self::CordisInspection,
        Self::Deliverables,
        Self::ImageOffload,
        Self::WorkspaceDependencies,
        Self::OfficeKit,
        Self::SharedTexture,
    ];

    pub fn module(self) -> &'static str {
        match self {
            Self::Subagents => "hydra-native:subagents",
            Self::Suggestions => "hydra-native:suggested-prompts",
            Self::Personalization => "hydra-native:personalization",
            Self::Instructions => "hydra-native:agent-instructions",
            Self::Runtime => "hydra-native:runtime",
            Self::Shell => "hydra-native:shell",
            Self::Jobs => "hydra-native:jobs",
            Self::Todo => "hydra-native:todo",
            Self::Files => "hydra-native:workspace-files",
            Self::Browser => "hydra-native:browser",
            Self::Decisions => "hydra-native:browser-decisions",
            Self::Skills => "hydra-native:local-skills",
            Self::SkillTools => "hydra-native:tool-skills",
            Self::VersionTools => "hydra-native:session-version-tools",
            Self::Knowledge => "hydra-native:obsidian-knowledge",
            Self::MediaTools => "hydra-native:tool-media",
            Self::Questions => "hydra-native:user-questions",
            Self::SessionControl => "hydra-native:session-control",
            Self::Plan => "hydra-native:plan-mode",
            Self::SessionExport => "hydra-native:session-export",
            Self::Feedback => "hydra-native:feedback",
            Self::ActionCards => "hydra-native:action-cards",
            Self::McpResources => "hydra-native:mcp-resources",
            Self::Workflow => "hydra-native:workflow",
            Self::Ralph => "hydra-native:ralph",
            Self::Lsp => "hydra-native:lsp",
            Self::ResearchPolicy => "hydra-native:research-policy",
            Self::Schedule => "hydra-native:schedule",
            Self::TimeContext => "hydra-native:time-context",
            Self::LatestReminder => "hydra-native:latest-reminder",
            Self::WorkingDirectoryContext => "hydra-native:working-directory-context",
            Self::DeviceHub => "hydra-native:device-hub",
            Self::DeepSeekChatImport => "hydra-native:deepseek-chat-import",
            Self::CliAccounts => "hydra-native:cli-accounts",
            Self::AgentTeam => "hydra-native:agent-team",
            Self::CordisInspection => "hydra-native:cordis-inspect",
            Self::Deliverables => "hydra-native:deliverables",
            Self::ImageOffload => "hydra-native:compaction-image-offload",
            Self::WorkspaceDependencies => "hydra-native:workspace-dependencies",
            Self::OfficeKit => "hydra-native:office-kit",
            Self::SharedTexture => "hydra-native:shared-texture",
            Self::Mcp => "hydra-native:mcp",
            Self::Wasm => "hydra-native:wasm",
            Self::Retry => "hydra-native:llm-retry",
            Self::Compaction => "hydra-native:compaction",
            Self::Pruner => "hydra-native:tool-result-pruner",
            Self::Mutations => "hydra-native:mutations",
            Self::Calls => "hydra-native:model-call-log",
            Self::DeepSeek => "hydra-native:deepseek",
            Self::DeepSeekAccount => "hydra-native:deepseek-account",
            Self::Titles => "hydra-native:session-titles",
            Self::TitleFirst => "hydra-native:session-title-first-prompt-llm",
            Self::TitleAll => "hydra-native:session-title-all-prompts-llm",
            Self::Repeat => "hydra-native:repeat-tool-reminder",
            Self::Goal => "hydra-native:goal",
            Self::GoalDriver => "hydra-native:goal-round-driver",
            Self::GoalTools => "hydra-native:tool-goal",
            Self::Web => "hydra-native:web",
            Self::ToolWeb => "hydra-native:tool-web",
            Self::DeepSeekSearch => "hydra-native:web-search-deepseek",
            Self::HttpSearch => "hydra-native:web-search-http",
            Self::HttpFetch => "hydra-native:web-fetch-http",
            Self::ExaSearch => "hydra-native:web-search-exa",
            Self::PerplexitySearch => "hydra-native:web-search-perplexity",
        }
    }

    pub fn parse(module: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|id| id.module() == module)
    }

    pub fn namespaces(self) -> &'static [&'static str] {
        match self {
            Self::Runtime => &[
                "agent-default-model",
                "ui-onboarding",
                "llm-pi-ai",
                "permission",
                "workspace-config",
                "agent-presets",
                "authorization",
                super::chatgpt::NAMESPACE,
                super::service_tier::NAMESPACE,
                super::request_image::NAMESPACE,
                "host-actions",
                "session-versions",
            ],
            Self::Shell => &[super::shell::NAMESPACE],
            Self::Jobs => &["jobs", "tool-jobs"],
            Self::Todo => &[super::todo::NAMESPACE],
            Self::Browser => &["browser-electron"],
            Self::Decisions => &[
                super::decision_config::NAMESPACE,
                super::decision_config::JEV_NAMESPACE,
            ],
            Self::VersionTools => &[super::version_tools::NAMESPACE],
            Self::Knowledge => &[super::knowledge::NAMESPACE],
            Self::MediaTools => &[super::media::NAMESPACE],
            Self::Compaction => &[super::compaction::NAMESPACE],
            Self::Pruner => &[super::pruner::NAMESPACE],
            Self::Mutations => &[super::mutations::NAMESPACE],
            Self::DeepSeek => &[super::deepseek::NAMESPACE],
            Self::DeepSeekAccount => &[
                super::authorization::deepseek_account::NAMESPACE,
                super::deepseek_account_catalog::NAMESPACE,
            ],
            Self::Questions => &[super::ask_user_config::NAMESPACE],
            Self::Workflow => &["tool-workflow", "workflow-ptc"],
            Self::Ralph => &["tool-ralph"],
            Self::Lsp => &["tool-lsp"],
            Self::ResearchPolicy => &[super::research::NAMESPACE],
            Self::Schedule => &[super::schedule_config::NAMESPACE],
            Self::TimeContext => &["time-context"],
            Self::LatestReminder => &["latest-reminder"],
            Self::WorkingDirectoryContext => &[],
            Self::DeviceHub => &["device-hub"],
            Self::DeepSeekChatImport => &["deepseek-chat-import"],
            Self::CliAccounts => &["cli-accounts"],
            Self::Mcp => &[super::mcp_connectors::NAMESPACE],
            Self::AgentTeam => &[super::agent_team::NAMESPACE],
            Self::Deliverables => &[super::deliverables::NAMESPACE],
            Self::OfficeKit => &[super::office_config::NAMESPACE, "tool-document"],
            Self::Plan => &["plan-mode"],
            Self::SessionExport => &["api-proxy"],
            Self::Feedback => &["message-feedback"],
            Self::ActionCards => &["action-cards"],
            Self::Titles => &[super::titles::NAMESPACE],
            Self::TitleFirst => &["session-title-first-prompt-llm"],
            Self::TitleAll => &["session-title-all-prompts-llm"],
            Self::Repeat => &[super::repeat_guard::NAMESPACE],
            Self::Goal => &[super::goals::NAMESPACE],
            Self::GoalTools => &[super::goal_tools::NAMESPACE],
            Self::Web => &["web", "web-search", "web-formatter"],
            Self::ToolWeb => &["tool-web"],
            Self::DeepSeekSearch => &["web-search-deepseek"],
            Self::HttpSearch => &[
                "web-search-serper",
                "web-search-firecrawl",
                "web-search-tinyfish",
                "web-search-custom",
            ],
            Self::HttpFetch => &["web-fetch-http"],
            Self::ExaSearch => &["web-search-exa"],
            Self::PerplexitySearch => &["web-search-perplexity"],
            Self::Personalization => &["personalization", "memory"],
            Self::Instructions => &["agent-instructions"],
            Self::Subagents => &[
                "subagent",
                "subagent-spawn-in-process",
                "subagent-fork-in-process",
                "tool-subagent",
                "tool-subagent-fork",
                "tool-subagent-report",
            ],
            Self::Suggestions => &[
                super::suggestions::NAMESPACE,
                super::suggestions::PROVIDER_NAMESPACE,
            ],
            Self::Files
            | Self::Skills
            | Self::SkillTools
            | Self::Wasm
            | Self::Retry
            | Self::Calls
            | Self::McpResources
            | Self::CordisInspection
            | Self::ImageOffload
            | Self::WorkspaceDependencies
            | Self::SharedTexture
            | Self::GoalDriver => &[],
            Self::SessionControl => &[],
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Subagents => {
                "Delegate work to child Agents and deliver their messages and reports."
            }
            Self::Suggestions => {
                "Generate project prompts for empty chats when enabled in settings."
            }
            Self::Personalization => {
                "Apply saved response tone and explicit local memory preferences."
            }
            Self::Instructions => {
                "Load and reconcile workspace instructions in durable model history."
            }
            Self::Runtime => "Run conversations, models, persistence, permissions and transports.",
            Self::Shell => "Execute shell commands with bounded output and session permissions.",
            Self::Jobs => "Own, observe and stop the Agent's background processes.",
            Self::Todo => "Track the Agent's task list with todo_write.",
            Self::Files => "Read and edit files in the conversation's workspace.",
            Self::Browser => "Control the conversation's native Agent Browser.",
            Self::Skills => "Discover local SKILL.md files for registered skill tools.",
            Self::SkillTools => "Search registered skills and load their instructions.",
            Self::VersionTools => "Read stored versions in the calling Agent's conversation.",
            Self::Knowledge => "Read and recall Obsidian knowledge and save approved notes.",
            Self::MediaTools => {
                "Generate and retrieve images and videos through configured providers."
            }
            Self::Questions => "Ask the user a question through the active Web conversation.",
            Self::SessionControl => "Send user-requested messages to other ordinary Web chats.",
            Self::Plan => "Track Plan mode and present the Agent's plan for user review.",
            Self::SessionExport => "Download a session archive with its stored attachments.",
            Self::Feedback => "Record session and message feedback locally.",
            Self::SharedTexture => "Present GPU frames to the native Desktop document.",
            Self::ActionCards => "Offer personalized recommendations for future actions.",
            Self::McpResources => "List and read resources from configured MCP servers.",
            Self::Ralph => "Run one objective across fresh workflow agents with bounded handoffs.",
            Self::Lsp => "Navigate workspace symbols with a configured language server.",
            Self::ResearchPolicy => "Share search, fetch and browser limits across a task and its agents.",
            Self::AgentTeam => "Share a revisioned task board across the live subagent tree.",
            Self::CordisInspection => "Inspect the Host and connected Client plugin registries.",
            Self::Deliverables => {
                "Declare workspace files as final deliverables for a conversation."
            }
            Self::ImageOffload => {
                "Persist image-budget recovery selections and retry with older images offloaded."
            }
            Self::WorkspaceDependencies => {
                "Resolve paths and versions in the configured bundled script runtime."
            }
            Self::OfficeKit => {
                "Render, convert and recalculate documents using the configured Office engine."
            }
            Self::LatestReminder => "Add localized date metadata behind admitted human messages.",
            Self::WorkingDirectoryContext => {
                "Tell the model the current working directory of each session."
            }
            Self::DeviceHub => "Track admitted browser devices and their connection presence.",
            Self::DeepSeekChatImport => "Import DeepSeek chat exports into a selected workspace.",
            Self::CliAccounts => "Manage registered accounts backed by local connector CLIs.",
            Self::TimeContext => {
                "Record the current time and browser time zone in selected Agent requests."
            }
            Self::Schedule => {
                "Manage Host scheduled tasks and deliver their prompts to root chats."
            }
            Self::Workflow => {
                "Run orchestration scripts with managed child Agents and background jobs."
            }
            Self::Mcp => {
                "Run user-defined and imported MCP servers through the shared tool dispatcher."
            }
            Self::Decisions => "Advise Agent and browser actions with the selected decision model.",
            Self::Wasm => "Run local WASM tools and before-tool hooks.",
            Self::Retry => "Recover failed model requests with their provider's retry policy.",
            Self::Compaction => "Compact older conversation history and recover context overflow.",
            Self::Pruner => "Reduce text-heavy tool results before context compaction.",
            Self::Mutations => "Verify file writes and reuse matching observations within a turn.",
            Self::Calls => "Record model-call purpose, timing, usage and requested tool names.",
            Self::DeepSeek => "Run the dedicated DeepSeek model provider.",
            Self::DeepSeekAccount => {
                "Discover and run models available to the signed-in DeepSeek account."
            }
            Self::Titles => "Create fallback chat titles and accept explicit user renames.",
            Self::TitleFirst => "Generate a chat title from its first human message.",
            Self::TitleAll => "Generate a chat title from every human message revision.",
            Self::Repeat => "Add advisory context when the Agent repeats an identical tool call.",
            Self::Goal => "Persist one revisioned completion goal for each conversation.",
            Self::GoalDriver => {
                "Continue an armed goal in the same conversation after durable checkpoints."
            }
            Self::GoalTools => "Read and update goals with human and goal-round authority.",
            Self::Web => "Select and resolve the Agent's Web search and fetch providers.",
            Self::ToolWeb => "Search the Web and fetch cited page content through native tools.",
            Self::DeepSeekSearch => "Search the Web with the dedicated DeepSeek search provider.",
            Self::HttpSearch => {
                "Search through Serper, Firecrawl, TinyFish, or a custom HTTP endpoint."
            }
            Self::HttpFetch => {
                "Fetch public HTTP pages with bounded decoding and destination checks."
            }
            Self::ExaSearch => "Search through the optional Exa provider.",
            Self::PerplexitySearch => "Search through the optional Perplexity provider.",
        }
    }
}

/// Effective optional Web contributions from the single Host provider registry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct WebPluginStates {
    feedback: bool,
    session_export: bool,
    suggestions: bool,
    deepseek_import: bool,
    shared_texture: bool,
}

impl WebPluginStates {
    fn from_saved(saved: &Map<String, Value>, shared_texture: bool) -> Self {
        Self {
            feedback: desired(saved, Id::Feedback),
            session_export: desired(saved, Id::SessionExport),
            suggestions: desired(saved, Id::Suggestions),
            deepseek_import: desired(saved, Id::DeepSeekChatImport),
            shared_texture,
        }
    }

    fn enabled(self, id: Id) -> Option<bool> {
        match id {
            Id::Feedback => Some(self.feedback),
            Id::SessionExport => Some(self.session_export),
            Id::Suggestions => Some(self.suggestions),
            Id::DeepSeekChatImport => Some(self.deepseek_import),
            _ => None,
        }
    }

    /// Match an optional packaged client to its effective native provider.
    pub fn available(self, client_id: &str) -> bool {
        match client_id {
            "@hydraharness/harness-client-ui-message-feedback" => self.feedback,
            "@hydraharness/harness-session-log-export" => self.session_export,
            "@hydraharness/harness-client-ui-suggested-prompts" => self.suggestions,
            "@hydraharness/harness-client-ui-deepseek-chat-import" => self.deepseek_import,
            "@hydraharness/harness-client-product-analytics" => false,
            "@hydraharness/harness-client-shared-texture" => self.shared_texture,
            _ => true,
        }
    }
}

pub(super) struct Registry {
    running: BTreeMap<Id, bool>,
    pub retry: Arc<super::retry::Executor>,
    pub workspace_dependencies: Option<workspace_dependencies_tool::Runtime>,
    calls: AtomicBool,
    repeat: AtomicBool,
    web_states: watch::Sender<WebPluginStates>,
    texture_bridge: bool,
}

impl Registry {
    #[cfg(test)]
    pub fn open(settings: &Settings) -> io::Result<Self> {
        Self::open_for_host(settings, false)
    }

    #[cfg(test)]
    pub fn open_for_host(settings: &Settings, desktop: bool) -> io::Result<Self> {
        Self::open_for_surface(settings, desktop, false)
    }

    /// A supervised process without a native presentation pipe cannot submit textures.
    pub fn open_for_surface(
        settings: &Settings,
        desktop: bool,
        texture_bridge: bool,
    ) -> io::Result<Self> {
        let texture_bridge = desktop && texture_bridge;
        let (saved, _) = settings.native_plugin_reload()?;
        let runtime = workspace_dependencies_tool::Runtime::from_environment()?;
        Ok(Self {
            retry: super::retry::Executor::new(desired(&saved, Id::Retry)),
            calls: AtomicBool::new(desired(&saved, Id::Calls)),
            repeat: AtomicBool::new(desired(&saved, Id::Repeat)),
            web_states: watch::channel(WebPluginStates::from_saved(
                &saved,
                texture_bridge && desired(&saved, Id::SharedTexture),
            ))
            .0,
            running: Id::ALL
                .map(|id| {
                    (
                        id,
                        desired(&saved, id)
                            && (id != Id::WorkspaceDependencies || runtime.is_some())
                            && (id != Id::Lsp || super::lsp::configured())
                            && (id != Id::SharedTexture || texture_bridge),
                    )
                })
                .into_iter()
                .collect(),
            workspace_dependencies: runtime,
            texture_bridge,
        })
    }

    pub fn enabled(&self, id: Id) -> bool {
        if let Some(enabled) = self.web_states.borrow().enabled(id) {
            return enabled;
        }
        if id == Id::Calls {
            return self.calls.load(Ordering::Acquire);
        }
        if id == Id::Repeat {
            return self.repeat.load(Ordering::Acquire);
        }
        if id == Id::Retry {
            return self.retry.enabled();
        }
        self.running[&id]
    }

    pub fn web_plugin_states(&self) -> WebPluginStates {
        *self.web_states.borrow()
    }

    pub fn watch_web_plugin_states(&self) -> watch::Receiver<WebPluginStates> {
        self.web_states.subscribe()
    }

    /// Apply live native providers from one validated profile read.
    pub fn reload_web_plugins(&self, settings: &Settings) -> io::Result<(bool, u64)> {
        let (saved, interval_ms) = settings.native_plugin_reload()?;
        Ok((self.apply_web_plugin_states(&saved), interval_ms))
    }

    fn apply_web_plugin_states(&self, saved: &Map<String, Value>) -> bool {
        let next = WebPluginStates::from_saved(saved, self.running[&Id::SharedTexture]);
        self.web_states.send_if_modified(|current| {
            let changed = *current != next;
            *current = next;
            changed
        })
    }

    pub fn title_provider(&self) -> Option<super::title_llm::Mode> {
        if self.enabled(Id::TitleFirst) {
            Some(super::title_llm::Mode::FirstPrompt)
        } else if self.enabled(Id::TitleAll) {
            Some(super::title_llm::Mode::AllPrompts)
        } else {
            None
        }
    }

    pub fn snapshot(&self, settings: &Settings) -> io::Result<Value> {
        let saved = settings.native_plugin_states()?;
        Ok(self.snapshot_from_states(&saved))
    }

    fn available(&self, id: Id) -> bool {
        match id {
            Id::WorkspaceDependencies => self.workspace_dependencies.is_some(),
            Id::Lsp => super::lsp::configured(),
            Id::SharedTexture => self.texture_bridge,
            _ => true,
        }
    }

    fn snapshot_from_states(&self, saved: &Map<String, Value>) -> Value {
        let entries: Vec<_> = Id::ALL
            .into_iter()
            .filter(|id| self.texture_bridge || *id != Id::SharedTexture)
            .map(|id| {
                let enabled = self.enabled(id);
                let available = self.available(id);
                let pending = available && desired(&saved, id);
                let mut row = json!({"entryId":id.module(),"moduleName":id.module(),
                    "description":id.description(),"pluginType":"core","required":id == Id::Runtime,
                    "initialEnabled":self.running[&id],"changedSinceStart":self.running[&id] != pending,
                    "enabled":enabled,"restartRequired":enabled != pending,"toggleable":available && id != Id::Runtime,
                    "fiberPhase":if enabled { json!("active") } else { Value::Null }});
                if enabled != pending {
                    row["pendingEnabled"] = json!(pending);
                }
                row
            })
            .collect();
        json!({"entries":entries})
    }

    pub fn set_enabled(&self, settings: &Settings, request: &Value) -> io::Result<(Value, bool)> {
        let id = Id::ALL
            .into_iter()
            .find(|id| request["entryId"] == id.module())
            .filter(|id| *id != Id::Runtime)
            .ok_or_else(|| invalid("this native plugin cannot be toggled"))?;
        if !self.available(id) {
            return Err(invalid(match id {
                Id::WorkspaceDependencies => "no bundled script runtime is configured",
                _ => "this native plugin cannot be toggled",
            }));
        }
        let enabled = request["enabled"]
            .as_bool()
            .ok_or_else(|| invalid("native plugin enablement must be a boolean"))?;
        let (changed, saved) = settings.edit_native_plugin(id.module(), enabled)?;
        if id == Id::Retry {
            self.retry.set(enabled);
        }
        if id == Id::Calls {
            self.calls.store(enabled, Ordering::Release);
        }
        if id == Id::Repeat {
            self.repeat.store(enabled, Ordering::Release);
        }
        self.apply_web_plugin_states(&saved);
        Ok((
            json!({"snapshot":self.snapshot_from_states(&saved),"restartRequired":self.enabled(id) != enabled}),
            changed,
        ))
    }
}

fn desired(saved: &Map<String, Value>, id: Id) -> bool {
    desired_module(saved, id.module())
}

pub(super) fn desired_module(saved: &Map<String, Value>, module: &str) -> bool {
    saved
        .get(module)
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            Id::ALL
                .into_iter()
                .find(|id| id.module() == module)
                .is_none_or(|id| {
                    !matches!(
                        id,
                        Id::TitleAll | Id::ExaSearch | Id::PerplexitySearch | Id::SessionControl
                    )
                })
        })
}

pub(super) fn validate(saved: &Map<String, Value>) -> io::Result<()> {
    if saved.len() > 1024
        || saved.iter().any(|(name, value)| {
            name.is_empty()
                || name.len() > 256
                || !value.is_boolean()
                || (name.starts_with("hydra-native:")
                    && !Id::ALL.into_iter().any(|id| id.module() == name))
        })
        || !desired(saved, Id::Runtime)
    {
        return Err(invalid("invalid native plugin enablement"));
    }
    let first = desired(saved, Id::TitleFirst);
    let all = desired(saved, Id::TitleAll);
    if first && all {
        return Err(invalid(
            "only one native title model provider may be enabled",
        ));
    }
    if (first || all) && !desired(saved, Id::Titles) {
        return Err(invalid(
            "a native title model provider requires session-titles",
        ));
    }
    if (desired(saved, Id::GoalDriver) || desired(saved, Id::GoalTools))
        && !desired(saved, Id::Goal)
    {
        return Err(invalid(
            "native goal driver and tools require the goal service",
        ));
    }
    if [
        Id::ToolWeb,
        Id::DeepSeekSearch,
        Id::HttpSearch,
        Id::HttpFetch,
        Id::ExaSearch,
        Id::PerplexitySearch,
    ]
    .into_iter()
    .any(|id| desired(saved, id))
        && !desired(saved, Id::Web)
    {
        return Err(invalid(
            "native Web tools and providers require the Web service",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod web_reload_tests {
    use super::super::profile::Selection;
    use super::*;

    #[test]
    fn removed_session_log_uploader_has_no_registry_entry_or_enablement_action() {
        let profile = tempfile::tempdir().unwrap();
        let settings = Settings::open(profile.path(), Selection::new("fixture", "model")).unwrap();
        let registry = Registry::open(&settings).unwrap();
        let module = "hydra-native:session-log-deepseek";
        assert_eq!(Id::parse(module), None);
        let snapshot = registry.snapshot(&settings).unwrap();
        assert!(!snapshot["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["entryId"] == module));
        for enabled in [true, false] {
            assert!(registry
                .set_enabled(&settings, &json!({"entryId":module,"enabled":enabled}))
                .is_err());
            assert!(settings.native_plugin_states().unwrap().is_empty());
        }
    }

    #[test]
    fn retired_collectors_cannot_mount_or_toggle_on_any_host_surface() {
        let retired = [
            "hydra-native:plugin-package-inventory-deepseek",
            "hydra-native:otel",
            "hydra-native:session-telemetry-otel",
            "hydra-native:desktop-product-telemetry",
            "hydra-native:product-analytics",
        ];
        for (desktop, pipe, count) in [(false, false, 63), (true, false, 63), (true, true, 64)] {
            let profile = tempfile::tempdir().unwrap();
            let settings =
                Settings::open(profile.path(), Selection::new("fixture", "model")).unwrap();
            let registry = Registry::open_for_surface(&settings, desktop, pipe).unwrap();
            let snapshot = registry.snapshot(&settings).unwrap();
            let rows = snapshot["entries"].as_array().unwrap();
            assert_eq!(rows.len(), count);
            assert!(registry.enabled(Id::Decisions));
            assert!(registry.enabled(Id::DeviceHub));
            assert!(registry.enabled(Id::Pruner));
            assert!(!registry
                .web_plugin_states()
                .available("@hydraharness/harness-client-product-analytics"));
            for module in retired {
                assert_eq!(Id::parse(module), None);
                assert!(!rows.iter().any(|row| row["entryId"] == module));
                for enabled in [true, false] {
                    assert!(registry
                        .set_enabled(&settings, &json!({"entryId":module,"enabled":enabled}))
                        .is_err());
                }
            }
            assert!(settings.native_plugin_states().unwrap().is_empty());
        }
    }

    #[test]
    fn shared_texture_requires_a_supervised_native_pipe_and_one_startup_registration() {
        let profile = tempfile::tempdir().unwrap();
        let settings = Settings::open(profile.path(), Selection::new("fixture", "model")).unwrap();
        let disable = json!({"entryId":Id::SharedTexture.module(), "enabled":false});
        let client = "@hydraharness/harness-client-shared-texture";
        for (desktop, pipe) in [(false, false), (false, true), (true, false)] {
            let host = Registry::open_for_surface(&settings, desktop, pipe).unwrap();
            assert!(!host.enabled(Id::SharedTexture));
            assert!(!host.web_plugin_states().available(client));
            assert!(host.set_enabled(&settings, &disable).is_err());
        }
        let native = Registry::open_for_surface(&settings, true, true).unwrap();
        let snapshot = native.snapshot(&settings).unwrap();
        let entries = snapshot["entries"].as_array().unwrap();
        assert_eq!(entries.len(), Id::ALL.len());
        assert_eq!(
            entries
                .iter()
                .filter(|row| row["moduleName"] == Id::SharedTexture.module())
                .count(),
            1
        );
        assert!(native.enabled(Id::SharedTexture));
        let (result, _) = native.set_enabled(&settings, &disable).unwrap();
        assert_eq!(result["restartRequired"], true);
        assert!(native.enabled(Id::SharedTexture));
        assert!(native.web_plugin_states().available(client));
        let restarted = Registry::open_for_surface(&settings, true, true).unwrap();
        assert!(!restarted.enabled(Id::SharedTexture));
        assert!(!restarted.web_plugin_states().available(client));
    }

    #[test]
    fn web_admission_providers_follow_validated_edits_without_replacing_startup_providers() {
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("settings.yaml");
        std::fs::write(&file, "plugins:\n  reloadIntervalMs: 50\n").unwrap();
        let settings = Settings::open(profile.path(), Selection::new("fixture", "model")).unwrap();
        let registry = Registry::open(&settings).unwrap();
        let mut watched = registry.watch_web_plugin_states();
        let modules = [
            (
                Id::Feedback,
                "@hydraharness/harness-client-ui-message-feedback",
            ),
            (
                Id::SessionExport,
                "@hydraharness/harness-session-log-export",
            ),
            (
                Id::Suggestions,
                "@hydraharness/harness-client-ui-suggested-prompts",
            ),
            (
                Id::DeepSeekChatImport,
                "@hydraharness/harness-client-ui-deepseek-chat-import",
            ),
        ];
        for (id, client) in modules {
            assert!(watched.borrow_and_update().available(client));
            let (result, changed) = registry
                .set_enabled(&settings, &json!({"entryId":id.module(),"enabled":false}))
                .unwrap();
            assert!(changed);
            assert_eq!(result["restartRequired"], false);
            assert!(!registry.enabled(id));
            assert!(watched.has_changed().unwrap());
            assert!(!watched.borrow_and_update().available(client));
        }
        let (result, _) = registry
            .set_enabled(
                &settings,
                &json!({"entryId":Id::Browser.module(),"enabled":false}),
            )
            .unwrap();
        assert_eq!(result["restartRequired"], true);
        assert!(registry.enabled(Id::Browser));
        assert!(!watched.has_changed().unwrap());
        assert!(std::fs::read_to_string(&file)
            .unwrap()
            .contains("reloadIntervalMs: 50"));

        for invalid in [
            "plugins: [unfinished",
            "plugins: {enabled: {'hydra-native:runtime': false}}",
            "plugins: {reloadIntervalMs: 1}",
        ] {
            std::fs::write(&file, invalid).unwrap();
            assert!(registry.reload_web_plugins(&settings).is_err());
            assert!(!watched.has_changed().unwrap());
            assert!(!registry.enabled(Id::Feedback));
        }
        std::fs::write(&file, "plugins: {reloadIntervalMs: 0}").unwrap();
        assert_eq!(registry.reload_web_plugins(&settings).unwrap(), (true, 0));
        for (id, client) in modules {
            assert!(registry.enabled(id));
            assert!(watched.borrow_and_update().available(client));
        }
        assert!(registry.enabled(Id::Browser));
    }
}

#[cfg(test)]
mod image_offload_tests {
    use super::*;

    #[test]
    fn decisions_have_one_default_active_registration_and_global_settings() {
        assert_eq!(
            Id::ALL.into_iter().filter(|id| *id == Id::Decisions).count(),
            1
        );
        assert_eq!(
            Id::parse("hydra-native:browser-decisions"),
            Some(Id::Decisions)
        );
        assert_eq!(Id::Decisions.namespaces(), ["browser-decisions", "jev"]);
        assert!(desired_module(&Map::new(), Id::Decisions.module()));
        let disabled = Map::from_iter([(Id::Decisions.module().into(), Value::Bool(false))]);
        assert!(!desired_module(&disabled, Id::Decisions.module()));
        assert!(validate(&disabled).is_ok());
    }

    #[test]
    fn deepseek_chat_import_owns_one_default_active_host_registration() {
        assert_eq!(
            Id::ALL
                .into_iter()
                .filter(|id| *id == Id::DeepSeekChatImport)
                .count(),
            1
        );
        assert_eq!(
            Id::parse("hydra-native:deepseek-chat-import"),
            Some(Id::DeepSeekChatImport)
        );
        assert_eq!(
            Id::DeepSeekChatImport.namespaces(),
            ["deepseek-chat-import"]
        );
        assert!(desired_module(&Map::new(), Id::DeepSeekChatImport.module()));
        let disabled =
            Map::from_iter([(Id::DeepSeekChatImport.module().into(), Value::Bool(false))]);
        assert!(!desired_module(&disabled, Id::DeepSeekChatImport.module()));
        assert!(validate(&disabled).is_ok());
    }

    #[test]
    fn device_hub_owns_one_default_active_host_registration() {
        assert_eq!(
            Id::ALL
                .into_iter()
                .filter(|id| *id == Id::DeviceHub)
                .count(),
            1
        );
        assert_eq!(Id::parse("hydra-native:device-hub"), Some(Id::DeviceHub));
        assert_eq!(Id::DeviceHub.namespaces(), ["device-hub"]);
        assert!(desired_module(&Map::new(), Id::DeviceHub.module()));
        let disabled = Map::from_iter([(Id::DeviceHub.module().into(), Value::Bool(false))]);
        assert!(!desired_module(&disabled, Id::DeviceHub.module()));
        assert!(validate(&disabled).is_ok());
    }

    #[test]
    fn action_cards_are_one_default_active_namespace_owner() {
        assert_eq!(
            Id::ALL
                .into_iter()
                .filter(|id| *id == Id::ActionCards)
                .count(),
            1
        );
        assert_eq!(
            Id::parse("hydra-native:action-cards"),
            Some(Id::ActionCards)
        );
        assert_eq!(Id::ActionCards.namespaces(), ["action-cards"]);
        assert!(desired_module(&Map::new(), Id::ActionCards.module()));
        let disabled = Map::from_iter([(Id::ActionCards.module().into(), Value::Bool(false))]);
        validate(&disabled).unwrap();
        assert!(!desired_module(&disabled, Id::ActionCards.module()));
    }

    #[test]
    fn session_control_is_one_configuration_free_opt_in_effect() {
        assert_eq!(
            Id::ALL
                .into_iter()
                .filter(|id| *id == Id::SessionControl)
                .count(),
            1
        );
        assert_eq!(
            Id::parse("hydra-native:session-control"),
            Some(Id::SessionControl)
        );
        assert!(Id::SessionControl.namespaces().is_empty());
        assert!(!desired_module(&Map::new(), Id::SessionControl.module()));
        let enabled = Map::from_iter([(Id::SessionControl.module().into(), Value::Bool(true))]);
        assert!(desired_module(&enabled, Id::SessionControl.module()));
        validate(&enabled).unwrap();
    }

    #[test]
    fn mutations_default_to_active_and_respect_an_explicit_opt_out() {
        assert!(desired(&Map::new(), Id::Mutations));
        let disabled = Map::from_iter([(Id::Mutations.module().into(), Value::Bool(false))]);
        validate(&disabled).unwrap();
        assert!(!desired(&disabled, Id::Mutations));
    }

    #[test]
    fn image_offload_is_one_shared_configuration_free_default_effect() {
        assert_eq!(
            Id::ALL
                .into_iter()
                .filter(|id| *id == Id::ImageOffload)
                .count(),
            1
        );
        assert_eq!(
            Id::parse("hydra-native:compaction-image-offload"),
            Some(Id::ImageOffload)
        );
        assert!(Id::ImageOffload.namespaces().is_empty());
        assert!(desired_module(&Map::new(), Id::ImageOffload.module()));
        let disabled = Map::from_iter([(Id::ImageOffload.module().into(), Value::Bool(false))]);
        assert!(!desired_module(&disabled, Id::ImageOffload.module()));
        validate(&disabled).unwrap();
    }
}
