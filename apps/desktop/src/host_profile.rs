//! Reconcile the shared settings document and persist registered namespace edits.

use cap_std::{ambient_authority, fs::Dir};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::Path,
    sync::Mutex,
    time::Duration,
};
use yaml_edit::{Document, Mapping};
use yaml_rust2::{Yaml, YamlLoader};

pub(super) const FILE: &str = "settings.yaml";
pub(super) const PROVIDER_SETTINGS: &str = "llm-pi-ai";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct ActionCardsConfig {
    pub enabled: bool,
}

impl Default for ActionCardsConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl ActionCardsConfig {
    fn parse(value: &Value) -> io::Result<Self> {
        serde_json::from_value(value.clone()).map_err(|_| invalid("invalid action-cards settings"))
    }
}

use super::{
    agent_presets, browser,
    catalog::validate_provider as validate_native_provider,
    code,
    documents::{self, invalid},
    mcp, mcp_config,
    policy::Preset,
    reasoning,
    workspace_config::Layer,
};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) enum Namespace {
    Shell,
    Jobs,
    ToolJobs,
    TitleFirst,
    TitleAll,
    Titles,
    DeepSeek,
    DeepSeekAccount,
    DeepSeekAccountAuth,
    Speed,
    AgentPresets,
    DefaultModel,
    Onboarding,
    Theme,
    Providers,
    Permission,
    WorkspaceTrust,
    Browser,
    Authorization,
    AccountProviders,
    Compaction,
    Mutations,
    Pruner,
    Repeat,
    Goal,
    ToolGoal,
    Web,
    ToolWeb,
    WebSearch,
    SearchDeepSeek,
    SearchSerper,
    SearchFirecrawl,
    SearchTinyFish,
    SearchCustom,
    SearchExa,
    SearchPerplexity,
    WebFetch,
    WebFormatter,
    HostActions,
    DeviceHub,
    DeepSeekChatImport,
    CliAccounts,
    McpConnectors,
    Decisions,
    Jev,
    Personalization,
    Memory,
    AgentInstructions,
    ToolSubagent,
    ToolSubagentFork,
    ToolSubagentReport,
    Suggestions,
    SuggestionsProvider,
    SessionVersions,
    VersionTools,
    Knowledge,
    MediaTools,
    ToolTodo,
    Subagent,
    SubagentSpawn,
    SubagentFork,
    Plan,
    AskUser,
    MessageFeedback,
    ActionCards,
    ApiProxy,
    Workflow,
    WorkflowEngine,
    Ralph,
    Lsp,
    ResearchPolicy,
    Schedule,
    TimeContext,
    LatestReminder,
    RequestImage,
    AgentTeam,
    Deliverables,
    OfficeTools,
    OfficeKit,
}

impl Namespace {
    pub const PUBLIC: [Self; 58] = [
        Self::DefaultModel,
        Self::Onboarding,
        Self::Theme,
        Self::Providers,
        Self::Permission,
        Self::Browser,
        Self::AgentPresets,
        Self::Authorization,
        Self::AccountProviders,
        Self::Compaction,
        Self::Mutations,
        Self::Pruner,
        Self::Speed,
        Self::DeepSeek,
        Self::DeepSeekAccount,
        Self::DeepSeekAccountAuth,
        Self::Titles,
        Self::TitleFirst,
        Self::TitleAll,
        Self::Shell,
        Self::Jobs,
        Self::ToolJobs,
        Self::Repeat,
        Self::Goal,
        Self::ToolGoal,
        Self::WebSearch,
        Self::SearchDeepSeek,
        Self::SearchSerper,
        Self::SearchFirecrawl,
        Self::SearchTinyFish,
        Self::SearchCustom,
        Self::Personalization,
        Self::Memory,
        Self::ToolSubagent,
        Self::ToolSubagentFork,
        Self::ToolSubagentReport,
        Self::Suggestions,
        Self::ToolTodo,
        Self::Subagent,
        Self::SubagentSpawn,
        Self::SubagentFork,
        Self::Plan,
        Self::AskUser,
        Self::MessageFeedback,
        Self::ActionCards,
        Self::ApiProxy,
        Self::Workflow,
        Self::WorkflowEngine,
        Self::Ralph,
        Self::Lsp,
        Self::ResearchPolicy,
        Self::Schedule,
        Self::TimeContext,
        Self::LatestReminder,
        Self::RequestImage,
        Self::Decisions,
        Self::Jev,
        Self::AgentTeam,
    ];
    const ALL: [Self; 79] = [
        Self::Shell,
        Self::Jobs,
        Self::ToolJobs,
        Self::TitleFirst,
        Self::TitleAll,
        Self::Titles,
        Self::DeepSeek,
        Self::DeepSeekAccount,
        Self::DeepSeekAccountAuth,
        Self::Speed,
        Self::Authorization,
        Self::AccountProviders,
        Self::Compaction,
        Self::Mutations,
        Self::Pruner,
        Self::DefaultModel,
        Self::Onboarding,
        Self::Theme,
        Self::Providers,
        Self::Permission,
        Self::WorkspaceTrust,
        Self::Browser,
        Self::AgentPresets,
        Self::Repeat,
        Self::Goal,
        Self::ToolGoal,
        Self::Web,
        Self::ToolWeb,
        Self::WebSearch,
        Self::SearchDeepSeek,
        Self::SearchSerper,
        Self::SearchFirecrawl,
        Self::SearchTinyFish,
        Self::SearchCustom,
        Self::SearchExa,
        Self::SearchPerplexity,
        Self::WebFetch,
        Self::WebFormatter,
        Self::HostActions,
        Self::DeviceHub,
        Self::DeepSeekChatImport,
        Self::CliAccounts,
        Self::McpConnectors,
        Self::Personalization,
        Self::Memory,
        Self::AgentInstructions,
        Self::ToolSubagent,
        Self::ToolSubagentFork,
        Self::ToolSubagentReport,
        Self::Suggestions,
        Self::SuggestionsProvider,
        Self::SessionVersions,
        Self::VersionTools,
        Self::Knowledge,
        Self::MediaTools,
        Self::ToolTodo,
        Self::Subagent,
        Self::SubagentSpawn,
        Self::SubagentFork,
        Self::Plan,
        Self::AskUser,
        Self::MessageFeedback,
        Self::ActionCards,
        Self::ApiProxy,
        Self::Workflow,
        Self::WorkflowEngine,
        Self::Ralph,
        Self::Lsp,
        Self::ResearchPolicy,
        Self::Schedule,
        Self::TimeContext,
        Self::LatestReminder,
        Self::RequestImage,
        Self::Decisions,
        Self::Jev,
        Self::AgentTeam,
        Self::Deliverables,
        Self::OfficeTools,
        Self::OfficeKit,
    ];

    const WEB: [Self; 12] = [
        Self::Web,
        Self::ToolWeb,
        Self::WebSearch,
        Self::SearchDeepSeek,
        Self::SearchSerper,
        Self::SearchFirecrawl,
        Self::SearchTinyFish,
        Self::SearchCustom,
        Self::SearchExa,
        Self::SearchPerplexity,
        Self::WebFetch,
        Self::WebFormatter,
    ];

    fn is_web(self) -> bool {
        Self::WEB.contains(&self)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Decisions => super::decision_config::NAMESPACE,
            Self::Jev => super::decision_config::JEV_NAMESPACE,
            Self::DeviceHub => "device-hub",
            Self::DeepSeekChatImport => "deepseek-chat-import",
            Self::CliAccounts => "cli-accounts",
            Self::McpConnectors => super::mcp_connectors::NAMESPACE,
            Self::TimeContext => "time-context",
            Self::LatestReminder => "latest-reminder",
            Self::RequestImage => super::request_image::NAMESPACE,
            Self::AgentTeam => super::agent_team::NAMESPACE,
            Self::Schedule => super::schedule_config::NAMESPACE,
            Self::Workflow => "tool-workflow",
            Self::WorkflowEngine => "workflow-ptc",
            Self::Ralph => super::ralph::NAMESPACE,
            Self::Lsp => super::lsp::NAMESPACE,
            Self::ResearchPolicy => super::research::NAMESPACE,
            Self::Plan => super::chat::plan::NAMESPACE,
            Self::AskUser => super::ask_user_config::NAMESPACE,
            Self::MessageFeedback => super::chat::feedback_runtime::NAMESPACE,
            Self::ActionCards => "action-cards",
            Self::ApiProxy => "api-proxy",
            Self::ToolTodo => super::todo::NAMESPACE,
            Self::Deliverables => super::deliverables::NAMESPACE,
            Self::OfficeTools => super::office_tools::NAMESPACE,
            Self::OfficeKit => super::office_config::NAMESPACE,
            Self::Subagent => "subagent",
            Self::SubagentSpawn => "subagent-spawn-in-process",
            Self::SubagentFork => "subagent-fork-in-process",
            Self::SessionVersions => "session-versions",
            Self::VersionTools => super::version_tools::NAMESPACE,
            Self::Knowledge => super::knowledge::NAMESPACE,
            Self::MediaTools => super::media::NAMESPACE,
            Self::ToolSubagent => "tool-subagent",
            Self::ToolSubagentFork => "tool-subagent-fork",
            Self::ToolSubagentReport => "tool-subagent-report",
            Self::Suggestions => super::suggestions::NAMESPACE,
            Self::SuggestionsProvider => super::suggestions::PROVIDER_NAMESPACE,
            Self::Personalization => "personalization",
            Self::Memory => "memory",
            Self::AgentInstructions => "agent-instructions",
            Self::HostActions => "host-actions",
            Self::Web => "web",
            Self::ToolWeb => "tool-web",
            Self::WebSearch => "web-search",
            Self::SearchDeepSeek => "web-search-deepseek",
            Self::SearchSerper => "web-search-serper",
            Self::SearchFirecrawl => "web-search-firecrawl",
            Self::SearchTinyFish => "web-search-tinyfish",
            Self::SearchCustom => "web-search-custom",
            Self::SearchExa => "web-search-exa",
            Self::SearchPerplexity => "web-search-perplexity",
            Self::WebFetch => "web-fetch-http",
            Self::WebFormatter => "web-formatter",
            Self::Shell => super::shell::NAMESPACE,
            Self::Repeat => super::repeat_guard::NAMESPACE,
            Self::Goal => super::goals::NAMESPACE,
            Self::ToolGoal => super::goal_tools::NAMESPACE,
            Self::Jobs => "jobs",
            Self::ToolJobs => "tool-jobs",
            Self::TitleFirst => super::title_llm::Mode::FirstPrompt.namespace(),
            Self::TitleAll => super::title_llm::Mode::AllPrompts.namespace(),
            Self::Titles => super::titles::NAMESPACE,
            Self::DeepSeek => super::deepseek::NAMESPACE,
            Self::DeepSeekAccount => super::deepseek_account_catalog::NAMESPACE,
            Self::DeepSeekAccountAuth => super::authorization::deepseek_account::NAMESPACE,
            Self::Speed => super::service_tier::NAMESPACE,
            Self::Authorization => "authorization",
            Self::AccountProviders => super::chatgpt::NAMESPACE,
            Self::Compaction => super::compaction::NAMESPACE,
            Self::Mutations => super::mutations::NAMESPACE,
            Self::Pruner => super::pruner::NAMESPACE,
            Self::AgentPresets => agent_presets::NAMESPACE,
            Self::DefaultModel => "agent-default-model",
            Self::Onboarding => "ui-onboarding",
            Self::Theme => "ui-theme",
            Self::Providers => PROVIDER_SETTINGS,
            Self::Permission => "permission",
            Self::WorkspaceTrust => "workspace-config",
            Self::Browser => browser::NAMESPACE,
        }
    }

    pub fn recognized(name: &str) -> bool {
        Self::ALL
            .into_iter()
            .any(|namespace| namespace.name() == name)
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::PUBLIC.into_iter().find(|ns| ns.name() == name)
    }

    pub(super) fn schema(self) -> Value {
        let fields = match self {
            Self::DeviceHub => super::device_hub::Config::schema(),
            Self::DeepSeekChatImport => super::deepseek_import::Config::schema(),
            Self::CliAccounts => json!({
                "commandTimeoutMs":{"type":"integer","minimum":1,"maximum":2_147_483_647},
                "accounts":{"type":"array"},
                "wecom":{"type":"object","additionalProperties":false,"properties":{
                    "binDir":{"type":"string"},"skillsDir":{"type":"string"}
                }},
                "feishu":{"type":"object","additionalProperties":false,"properties":{
                    "binDir":{"type":"string"}
                }}
            }),
            Self::McpConnectors => {
                let connector = json!({"type":"object","additionalProperties":false,"properties":{
                    "url":{"type":"string"},"toolLoading":{"type":"string","enum":["eager","on-demand"]}
                }});
                json!({"linear":connector,"notion":connector})
            }
            Self::TimeContext => super::time_context::Config::schema(),
            Self::LatestReminder => super::latest_reminder::Config::schema(),
            Self::RequestImage => super::request_image::Config::schema(),
            Self::AgentTeam => super::agent_team::Config::schema(),
            Self::Schedule => super::schedule_config::Config::schema(),
            Self::Workflow => super::workflow_contract::Config::schema(),
            Self::WorkflowEngine => super::workflow_contract::EngineConfig::schema(),
            Self::Ralph => super::ralph::Config::schema(),
            Self::Lsp => super::lsp::Config::schema(),
            Self::ResearchPolicy => super::research::Config::schema(),
            Self::Plan => super::chat::plan::Config::schema(),
            Self::AskUser => super::ask_user_config::Config::schema(),
            Self::MessageFeedback => super::chat::feedback_runtime::Config::schema(),
            Self::ActionCards => json!({"enabled":{"type":"boolean"}}),
            Self::Decisions => super::decision_config::Config::schema(),
            Self::Jev => super::decision_config::Jev::schema(),
            Self::ApiProxy => {
                let mut fields = super::workspace_files::Config::schema();
                fields.as_object_mut().unwrap().extend(Map::from_iter([
                    (
                        "sessionExportCompressionLevel".into(),
                        json!({"type":"number","min":0,"max":9,"step":1}),
                    ),
                    (
                        "sessionExportMaxConcurrent".into(),
                        json!({"type":"number","min":1,"max":64,"step":1}),
                    ),
                ]));
                fields
            }
            Self::ToolTodo => super::todo::Config::schema(),
            Self::Deliverables => super::deliverables::Config::schema(),
            Self::OfficeTools => super::office_tools::Config::schema(),
            Self::OfficeKit => super::office_config::Config::schema(),
            Self::SessionVersions => super::session_branches::schema(),
            Self::VersionTools => super::version_tools::Config::schema(),
            Self::Knowledge => super::knowledge::Config::schema(),
            Self::MediaTools => super::media::schema(),
            Self::Subagent
            | Self::SubagentSpawn
            | Self::SubagentFork
            | Self::ToolSubagent
            | Self::ToolSubagentFork
            | Self::ToolSubagentReport => super::subagents::schema(self.name()),
            Self::Suggestions | Self::SuggestionsProvider => {
                super::suggestions::schema(self.name())
            }
            Self::Personalization | Self::Memory | Self::AgentInstructions => {
                super::personalization::schema(self.name())
            }
            Self::HostActions => super::host_actions::schema(),
            Self::Web
            | Self::ToolWeb
            | Self::WebSearch
            | Self::SearchDeepSeek
            | Self::SearchSerper
            | Self::SearchFirecrawl
            | Self::SearchTinyFish
            | Self::SearchCustom
            | Self::SearchExa
            | Self::SearchPerplexity
            | Self::WebFetch
            | Self::WebFormatter => super::web::schema(self.name()),
            Self::Shell => super::shell::Config::schema(),
            Self::Repeat => super::repeat_guard::Config::schema(),
            Self::Goal => super::goals::Config::schema(),
            Self::ToolGoal => super::goal_tools::Config::schema(),
            Self::Jobs | Self::ToolJobs => super::jobs::Config::schema(self.name()),
            Self::TitleFirst | Self::TitleAll => super::title_llm::Config::schema(),
            Self::Titles => super::titles::Config::schema(),
            Self::DeepSeek => super::deepseek::Config::schema(),
            Self::DeepSeekAccount => super::deepseek_account_catalog::Config::schema(),
            Self::DeepSeekAccountAuth => super::authorization::deepseek_account::Config::schema(),
            Self::Speed => json!({"tier":super::service_tier::Tier::schema()}),
            Self::Authorization => super::oauth_chatgpt::schema(),
            Self::AccountProviders => super::chatgpt::schema(),
            Self::Compaction => super::compaction::Config::schema(),
            Self::Mutations => super::mutations::Config::schema(),
            Self::Pruner => super::pruner::Config::schema(),
            Self::AgentPresets => json!({"default":{"type":"string"}}),
            Self::DefaultModel => {
                json!({"provider":{"type":"string"},"model":{"type":"string"},"reasoningEffort":{"type":"string"}})
            }
            Self::Onboarding => {
                json!({"welcomeNoticeVersion":{"type":"string"},"deepseekOfficialDeclined":{"type":"boolean"}})
            }
            Self::Theme => json!({"preference":{"type":"union","list":[
                {"type":"const","value":"light"},{"type":"const","value":"dark"},{"type":"const","value":"system"}
            ]}}),
            Self::Providers => provider_fields(),
            Self::Permission => json!({"defaultPreset":Preset::schema()}),
            Self::WorkspaceTrust => {
                json!({"trustedRoots":{"type":"dict","inner":{"type":"boolean"}}})
            }
            Self::Browser => browser::settings_schema(),
        };
        wire_schema(json!({"type":"object","dict":fields}))
    }

    fn base(self, default_model: &Selection) -> Value {
        match self {
            Self::DeviceHub => super::device_hub::Config::defaults(),
            Self::DeepSeekChatImport => super::deepseek_import::Config::defaults(),
            Self::CliAccounts => {
                json!({"commandTimeoutMs":super::cli_account_config::Config::default().command_timeout_ms,"accounts":[]})
            }
            Self::McpConnectors => json!({}),
            Self::TimeContext => super::time_context::Config::defaults(),
            Self::LatestReminder => super::latest_reminder::Config::defaults(),
            Self::RequestImage => super::request_image::Config::defaults(),
            Self::AgentTeam => super::agent_team::Config::defaults(),
            Self::Schedule => super::schedule_config::Config::defaults(),
            Self::Workflow => super::workflow_contract::Config::defaults(),
            Self::WorkflowEngine => super::workflow_contract::EngineConfig::defaults(),
            Self::Ralph => super::ralph::Config::defaults(),
            Self::Lsp => super::lsp::Config::defaults(),
            Self::ResearchPolicy => super::research::Config::defaults(),
            Self::Plan => super::chat::plan::Config::defaults(),
            Self::AskUser => super::ask_user_config::Config::defaults(),
            Self::MessageFeedback => super::chat::feedback_runtime::Config::defaults(),
            Self::ActionCards => json!({"enabled":true}),
            Self::Decisions => super::decision_config::Config::defaults(),
            Self::Jev => super::decision_config::Jev::defaults(),
            Self::ApiProxy => {
                let mut value = super::workspace_files::Config::defaults();
                value.as_object_mut().unwrap().extend(Map::from_iter([
                    (
                        "sessionExportCompressionLevel".into(),
                        json!(super::session_export::DEFAULT_COMPRESSION),
                    ),
                    ("sessionExportMaxConcurrent".into(), json!(4)),
                ]));
                value
            }
            Self::ToolTodo => super::todo::Config::defaults(),
            Self::Deliverables => super::deliverables::Config::defaults(),
            Self::OfficeTools => super::office_tools::Config::defaults(),
            Self::OfficeKit => super::office_config::Config::defaults(),
            Self::SessionVersions => super::session_branches::defaults(),
            Self::VersionTools => super::version_tools::Config::defaults(),
            Self::Knowledge => super::knowledge::Config::defaults(),
            Self::MediaTools => super::media::defaults(),
            Self::Subagent
            | Self::SubagentSpawn
            | Self::SubagentFork
            | Self::ToolSubagent
            | Self::ToolSubagentFork
            | Self::ToolSubagentReport => super::subagents::defaults(self.name()),
            Self::Suggestions | Self::SuggestionsProvider => {
                super::suggestions::defaults(self.name())
            }
            Self::Personalization | Self::Memory | Self::AgentInstructions => {
                super::personalization::defaults(self.name())
            }
            Self::HostActions => super::host_actions::defaults(),
            Self::Web
            | Self::ToolWeb
            | Self::WebSearch
            | Self::SearchDeepSeek
            | Self::SearchSerper
            | Self::SearchFirecrawl
            | Self::SearchTinyFish
            | Self::SearchCustom
            | Self::SearchExa
            | Self::SearchPerplexity
            | Self::WebFetch
            | Self::WebFormatter => super::web::defaults(self.name()),
            Self::Shell => super::shell::Config::defaults(),
            Self::Repeat => super::repeat_guard::Config::defaults(),
            Self::Goal => super::goals::Config::defaults(),
            Self::ToolGoal => super::goal_tools::Config::defaults(),
            Self::Jobs | Self::ToolJobs => super::jobs::Config::defaults(self.name()),
            Self::TitleFirst | Self::TitleAll => super::title_llm::Config::defaults(),
            Self::Titles => super::titles::Config::defaults(),
            Self::DeepSeek => super::deepseek::Config::defaults(),
            Self::DeepSeekAccount => super::deepseek_account_catalog::Config::defaults(),
            Self::DeepSeekAccountAuth => super::authorization::deepseek_account::Config::defaults(),
            Self::Speed => json!({"tier":"standard"}),
            Self::Authorization => json!({"chatgpt":super::oauth_chatgpt::Config::default()}),
            Self::Compaction => super::compaction::Config::defaults(),
            Self::Mutations => super::mutations::Config::defaults(),
            Self::Pruner => super::pruner::Config::defaults(),
            Self::AgentPresets => json!({"default":"standard"}),
            Self::DefaultModel => json!(default_model),
            Self::Onboarding => json!({"deepseekOfficialDeclined":true}),
            Self::Theme => json!({"preference":"system"}),
            Self::Providers => json!({"providers":{}}),
            Self::AccountProviders => {
                json!({"providers":{},"geminiWeb":super::media_gemini_web::settings_defaults(),"usageTimeoutMs":15_000})
            }
            Self::Permission => json!({"defaultPreset":Preset::composition_default()}),
            Self::WorkspaceTrust => json!({"trustedRoots":{}}),
            Self::Browser => browser::defaults(),
        }
    }

    fn resolve(self, raw: &Map<String, Value>, default_model: &Selection) -> io::Result<Value> {
        if matches!(
            self,
            Self::Plan
                | Self::MessageFeedback
                | Self::ActionCards
                | Self::Decisions
                | Self::Jev
                | Self::DeviceHub
                | Self::DeepSeekChatImport
                | Self::CliAccounts
                | Self::McpConnectors
                | Self::ApiProxy
                | Self::Workflow
                | Self::WorkflowEngine
                | Self::Ralph
                | Self::Lsp
                | Self::ResearchPolicy
                | Self::Schedule
                | Self::TimeContext
                | Self::LatestReminder
                | Self::RequestImage
                | Self::AgentTeam
        ) {
            let mut value = self.base(default_model);
            value.as_object_mut().unwrap().extend(raw.clone());
            match self {
                Self::DeviceHub => super::device_hub::Config::parse(&value).map(|_| ())?,
                Self::DeepSeekChatImport => {
                    super::deepseek_import::Config::parse(&value).map(|_| ())?
                }
                Self::CliAccounts => {
                    super::cli_account_config::parse(value.as_object().unwrap()).map(|_| ())?
                }
                Self::McpConnectors => {
                    super::mcp_connectors::parse(value.as_object().unwrap()).map(|_| ())?
                }
                Self::ActionCards => ActionCardsConfig::parse(&value).map(|_| ())?,
                Self::Decisions => super::decision_config::Config::parse(&value).map(|_| ())?,
                Self::Jev => super::decision_config::Jev::parse(&value).map(|_| ())?,
                Self::TimeContext => super::time_context::Config::parse(&value).map(|_| ())?,
                Self::LatestReminder => super::latest_reminder::Config::parse(&value)
                    .map_err(invalid)
                    .map(|_| ())?,
                Self::RequestImage => super::request_image::Config::parse(&value).map(|_| ())?,
                Self::AgentTeam => super::agent_team::Config::parse(&value).map(|_| ())?,
                Self::Schedule => super::schedule_config::Config::parse(&value).map(|_| ())?,
                Self::Workflow => super::workflow_contract::Config::parse(&value).map(|_| ())?,
                Self::Ralph => super::ralph::Config::parse(&value).map(|_| ())?,
                Self::Lsp => super::lsp::Config::parse(&value).map(|_| ())?,
                Self::ResearchPolicy => super::research::Config::parse(&value).map(|_| ())?,
                Self::WorkflowEngine => {
                    super::workflow_contract::EngineConfig::parse(&value).map(|_| ())?
                }
                Self::Plan => super::chat::plan::Config::parse(&value).map(|_| ())?,
                Self::MessageFeedback => {
                    super::chat::feedback_runtime::Config::parse(&value).map(|_| ())?
                }
                Self::ApiProxy => {
                    super::workspace_files::Config::from_api_proxy(&value)?;
                    if value["sessionExportCompressionLevel"]
                        .as_u64()
                        .is_none_or(|level| level > 9)
                    {
                        return Err(invalid(
                            "sessionExportCompressionLevel must be an integer from 0 through 9",
                        ));
                    }
                    if value["sessionExportMaxConcurrent"]
                        .as_u64()
                        .is_none_or(|count| !(1..=64).contains(&count))
                    {
                        return Err(invalid(
                            "sessionExportMaxConcurrent must be an integer from 1 through 64",
                        ));
                    }
                }
                _ => unreachable!("the conversation settings namespaces were selected above"),
            }
            return Ok(value);
        }
        if matches!(
            self,
            Self::VersionTools
                | Self::Knowledge
                | Self::MediaTools
                | Self::Deliverables
                | Self::OfficeTools
                | Self::OfficeKit
        ) {
            let mut value = self.base(default_model);
            value.as_object_mut().unwrap().extend(raw.clone());
            match self {
                Self::VersionTools => super::version_tools::Config::parse(&value).map(|_| ()),
                Self::Knowledge => super::knowledge::Config::parse(&value).map(|_| ()),
                Self::MediaTools => super::media::Config::parse(&value).map(|_| ()),
                Self::Deliverables => super::deliverables::Config::parse(&value).map(|_| ()),
                Self::OfficeTools => super::office_tools::Config::parse(&value).map(|_| ()),
                Self::OfficeKit => super::office_config::Config::parse(&value).map(|_| ()),
                _ => unreachable!("the consumer namespaces were selected above"),
            }?;
            return Ok(value);
        }
        if self == Self::ToolTodo {
            super::todo::Config::parse(&Value::Object(raw.clone()))?;
            let mut value = self.base(default_model);
            value.as_object_mut().unwrap().extend(raw.clone());
            return Ok(value);
        }
        if self == Self::SessionVersions {
            super::session_branches::validate(&Value::Object(raw.clone()))?;
            let mut value = super::session_branches::defaults();
            value.as_object_mut().unwrap().extend(raw.clone());
            return Ok(value);
        }
        if matches!(
            self,
            Self::Subagent
                | Self::SubagentSpawn
                | Self::SubagentFork
                | Self::ToolSubagent
                | Self::ToolSubagentFork
                | Self::ToolSubagentReport
        ) {
            super::subagents::validate(self.name(), &Value::Object(raw.clone()))?;
            let mut value = self.base(default_model);
            value.as_object_mut().unwrap().extend(raw.clone());
            return Ok(value);
        }
        if matches!(self, Self::Suggestions | Self::SuggestionsProvider) {
            super::suggestions::validate(self.name(), &Value::Object(raw.clone()))?;
            let mut value = self.base(default_model);
            value.as_object_mut().unwrap().extend(raw.clone());
            return Ok(value);
        }
        if matches!(
            self,
            Self::Personalization | Self::Memory | Self::AgentInstructions
        ) {
            let mut personalization = super::personalization::defaults("personalization");
            let mut memory = super::personalization::defaults("memory");
            let mut instructions = super::personalization::defaults("agent-instructions");
            match self {
                Self::Personalization => &mut personalization,
                Self::Memory => &mut memory,
                Self::AgentInstructions => &mut instructions,
                _ => unreachable!("personalization settings namespace"),
            }
            .as_object_mut()
            .unwrap()
            .extend(raw.clone());
            super::personalization::Config::parse(&personalization, &memory, &instructions)?;
            return Ok(match self {
                Self::Personalization => personalization,
                Self::Memory => memory,
                Self::AgentInstructions => instructions,
                _ => unreachable!("personalization settings namespace"),
            });
        }
        if self == Self::HostActions {
            super::host_actions::validate(&Value::Object(raw.clone()))?;
            let mut value = super::host_actions::defaults();
            value.as_object_mut().unwrap().extend(raw.clone());
            return Ok(value);
        }
        if self.is_web() {
            super::web::validate(self.name(), &Value::Object(raw.clone()))
                .map_err(io::Error::other)?;
            let mut resolved = self.base(default_model);
            resolved
                .as_object_mut()
                .expect("Web defaults are an object")
                .extend(raw.clone());
            return Ok(resolved);
        }
        if matches!(self, Self::Goal | Self::ToolGoal) {
            let raw = Value::Object(raw.clone());
            if self == Self::Goal {
                super::goals::Config::parse(&raw).map_err(io::Error::other)?;
            } else {
                super::goal_tools::Config::parse(&raw).map_err(io::Error::other)?;
            }
            let mut value = self.base(default_model);
            value
                .as_object_mut()
                .unwrap()
                .extend(raw.as_object().unwrap().clone());
            return Ok(value);
        }
        if self == Self::Repeat {
            super::repeat_guard::Config::parse(&Value::Object(raw.clone()))?;
            let mut value = super::repeat_guard::Config::defaults();
            value.as_object_mut().unwrap().extend(raw.clone());
            return Ok(value);
        }
        if matches!(self, Self::Jobs | Self::ToolJobs) {
            let mut value = super::jobs::Config::defaults(self.name());
            value.as_object_mut().unwrap().extend(raw.clone());
            if self == Self::Jobs {
                super::jobs::Config::parse(&value, &super::jobs::Config::defaults("tool-jobs"))?;
            } else {
                super::jobs::Config::parse(&super::jobs::Config::defaults("jobs"), &value)?;
            }
            return Ok(value);
        }
        if self == Self::Shell {
            super::shell::Config::parse(&Value::Object(raw.clone()))?;
            let mut value = super::shell::Config::defaults();
            value.as_object_mut().unwrap().extend(raw.clone());
            return Ok(value);
        }
        if matches!(self, Self::TitleFirst | Self::TitleAll) {
            super::title_llm::Config::parse(&Value::Object(raw.clone()))?;
            let mut value = super::title_llm::Config::defaults();
            value.as_object_mut().unwrap().extend(raw.clone());
            return Ok(value);
        }
        if self == Self::Titles {
            super::titles::Config::parse(&Value::Object(raw.clone()))?;
            let mut value = super::titles::Config::defaults();
            value.as_object_mut().unwrap().extend(raw.clone());
            return Ok(value);
        }
        if self == Self::AskUser {
            return super::ask_user_config::Config::resolve(&Value::Object(raw.clone()));
        }
        if self == Self::DeepSeekAccount {
            return super::deepseek_account_catalog::Config::resolve(&Value::Object(raw.clone()));
        }
        if self == Self::DeepSeekAccountAuth {
            let mut value = super::authorization::deepseek_account::Config::defaults();
            value.as_object_mut().unwrap().extend(raw.clone());
            super::authorization::deepseek_account::Config::parse(value.clone())?;
            return Ok(value);
        }
        if self == Self::DeepSeek {
            return super::deepseek::Config::resolve(&Value::Object(raw.clone())).map_err(invalid);
        }
        if self == Self::Mutations {
            return super::mutations::Config::resolve(&Value::Object(raw.clone()));
        }
        if self == Self::Pruner {
            super::pruner::Config::parse(&Value::Object(raw.clone()))?;
            let mut resolved = super::pruner::Config::defaults();
            resolved.as_object_mut().unwrap().extend(raw.clone());
            return Ok(resolved);
        }
        if self == Self::Compaction {
            super::compaction::Config::parse(&Value::Object(raw.clone()))?;
            let mut resolved = super::compaction::Config::defaults();
            if raw.contains_key("retainTokens") {
                resolved.as_object_mut().unwrap().remove("retainRatio");
            }
            resolved.as_object_mut().unwrap().extend(raw.clone());
            super::compaction::Config::parse(&resolved)?;
            return Ok(resolved);
        }
        if self == Self::Authorization {
            return super::oauth_chatgpt::resolve(raw);
        }
        if self == Self::Browser {
            let mut resolved = browser::defaults();
            resolved
                .as_object_mut()
                .expect("Browser settings defaults are an object")
                .extend(raw.clone());
            if let Some(policies) = resolved["browserPermissions"].as_object_mut() {
                for field in ["browsing", "downloads", "uploads"] {
                    policies.entry(field).or_insert_with(|| "ask".into());
                }
            }
            browser::permission(&resolved)?;
            for key in ["uploads", "downloads", "history"] {
                browser::policy(&resolved, key)?;
            }
            browser::limits(&resolved)?;
            for flag in [
                "browserLabEnabled",
                "experimentalScriptExecution",
                "fullCdpAccessAllowed",
                "fullCdpAccess",
            ] {
                if !resolved[flag].is_boolean() {
                    return Err(invalid("Browser feature switches must be booleans"));
                }
            }
            return Ok(resolved);
        }
        if matches!(self, Self::Providers | Self::AccountProviders) {
            let providers = raw.get("providers").cloned().unwrap_or_else(|| json!({}));
            if !providers.is_object() {
                return Err(invalid("providers must be a mapping"));
            }
            let mut resolved = json!({"providers":providers});
            if self == Self::Providers {
                if raw
                    .keys()
                    .any(|key| !matches!(key.as_str(), "providers" | "imageModel" | "videoModel"))
                {
                    return Err(invalid("unknown llm-pi-ai settings field"));
                }
                for key in ["imageModel", "videoModel"] {
                    if let Some(value) = raw.get(key) {
                        resolved[key] = value.clone();
                    }
                }
                super::media_routes::validate_preferences(&resolved).map_err(invalid)?;
            } else {
                if raw.keys().any(|key| {
                    !matches!(key.as_str(), "providers" | "geminiWeb" | "usageTimeoutMs")
                }) {
                    return Err(invalid("unknown llm-account-auth settings field"));
                }
                let mut gemini = super::media_gemini_web::settings_defaults();
                if let Some(value) = raw.get("geminiWeb") {
                    super::media_gemini_web::validate_settings(value)?;
                    gemini
                        .as_object_mut()
                        .unwrap()
                        .extend(value.as_object().unwrap().clone());
                }
                if raw
                    .get("usageTimeoutMs")
                    .is_some_and(|value| value.as_u64().is_none_or(|n| n == 0 || n > 2_147_483_647))
                {
                    return Err(invalid("invalid account usage timeout"));
                }
                resolved["geminiWeb"] = gemini;
                resolved["usageTimeoutMs"] = raw
                    .get("usageTimeoutMs")
                    .cloned()
                    .unwrap_or_else(|| json!(15_000));
                if let Some(profile) = resolved["providers"].get("gemini-web") {
                    super::media_gemini_web::validate_provider(profile).map_err(invalid)?;
                }
            }
            return Ok(resolved);
        }
        let valid = raw.iter().all(|(key, value)| match (self, key.as_str()) {
            (Self::Speed, "tier") => {
                serde_json::from_value::<super::service_tier::Tier>(value.clone()).is_ok()
            }
            (Self::AgentPresets, "default") => value.as_str().is_some_and(agent_presets::valid_id),
            (Self::AgentPresets, "pluginEnablement") => value.as_object().is_some_and(|presets| {
                presets.values().all(|entries| {
                    entries
                        .as_object()
                        .is_some_and(|entries| entries.values().all(Value::is_boolean))
                })
            }),
            (Self::DefaultModel, "provider" | "model" | "reasoningEffort") => {
                value.as_str().is_some_and(|text| !text.trim().is_empty())
            }
            (Self::Theme, "preference") => value
                .as_str()
                .is_some_and(|preference| matches!(preference, "light" | "dark" | "system")),
            (Self::Onboarding, "welcomeNoticeVersion") => value.is_string(),
            (Self::Onboarding, "deepseekOfficialDeclined") => value.is_boolean(),
            (Self::Permission, "defaultPreset") => value.as_str().and_then(Preset::parse).is_some(),
            (Self::WorkspaceTrust, "trustedRoots") => value
                .as_object()
                .is_some_and(|roots| roots.values().all(Value::is_boolean)),
            _ => false,
        });
        if !valid {
            return Err(invalid(
                "invalid settings fields for the registered namespace",
            ));
        }
        let mut result = self.base(default_model);
        result.as_object_mut().unwrap().extend(raw.clone());
        Ok(result)
    }
}

/// Resolve one registered public or private namespace without opening profile files.
pub(super) fn resolve_namespace(
    name: &str,
    raw: &Value,
    default_model: &Selection,
) -> io::Result<Value> {
    let namespace = Namespace::ALL
        .into_iter()
        .find(|namespace| namespace.name() == name)
        .ok_or_else(|| invalid("unknown settings namespace"))?;
    let raw = raw
        .as_object()
        .ok_or_else(|| invalid("settings section must be an object"))?;
    namespace.resolve(raw, default_model)
}

/// Validate registered composition sections and their combined configuration without I/O.
pub(super) fn validate_composition_settings(
    sections: &Map<String, Value>,
    base: &Selection,
) -> io::Result<()> {
    composition_snapshot(sections, base).map(|_| ())
}

/// Resolve registered composition sections and their shared references without I/O.
pub(super) fn composition_snapshot(
    sections: &Map<String, Value>,
    base: &Selection,
) -> io::Result<Snapshot> {
    for (name, raw) in sections {
        resolve_namespace(name, raw, base)?;
    }
    let text = serde_json::to_string(sections)
        .map_err(|_| invalid("composition settings could not be encoded"))?;
    parse(&text, base)
}

fn provider_fields() -> Value {
    let text = json!({"type":"string"});
    let strings = json!({"type":"array","inner":text});
    let fields = json!({"name":text,"input":strings,"inputModalities":strings,"endpoints":strings,
        "contextWindow":{"type":"number"},"maxTokens":{"type":"number"},"reasoningEfforts":reasoning::offers_schema(),"compat":super::compat::Compat::schema()});
    let overrides = json!({"type":"dict","sKey":text,"inner":{"type":"object","dict":fields}});
    let mut model_fields = fields;
    model_fields["id"] = text.clone();
    let models = json!({"type":"array","inner":{"type":"object","dict":model_fields}});
    let protocols: Vec<_> = super::model::Protocol::ALL
        .into_iter()
        .map(|protocol| protocol.id())
        .chain(std::iter::once(super::media_routes::GOOGLE))
        .map(|protocol| json!({"type":"const","value":protocol}))
        .collect();
    let selection = json!({"type":"object","dict":{"provider":text,"model":text}});
    let mut schema = json!({"imageModel":selection,"videoModel":selection,"providers":{"type":"dict","sKey":text,"inner":{"type":"object","dict":{
        "api":{"type":"union","list":protocols},
        "baseURL":text,"displayName":text,"apiKeyEnv":text,"apiKeyFallbackEnvs":strings,"defaultInput":strings,"defaultContextWindow":{"type":"number"},"defaultMaxTokens":{"type":"number"},"models":models,"modelOverrides":overrides,
        "retryPolicy":super::retry::Policy::schema(),"reasoning":reasoning::Level::schema(),"thinkingBudgets":reasoning::Budgets::schema(),"compat":super::compat::Compat::schema()
    }}}});
    schema["providers"]["inner"]["dict"]
        .as_object_mut()
        .unwrap()
        .extend(
            super::pi_ai_image_policy::Policy::schema()
                .as_object()
                .unwrap()
                .clone(),
        );
    schema
}

fn wire_schema(root: Value) -> Value {
    fn visit(mut node: Value, refs: &mut Map<String, Value>) -> usize {
        if let Some(fields) = node.get_mut("dict").and_then(Value::as_object_mut) {
            for child in fields.values_mut() {
                *child = json!(visit(child.take(), refs));
            }
        }
        for name in ["inner", "sKey"] {
            if let Some(child) = node.get_mut(name) {
                *child = json!(visit(child.take(), refs));
            }
        }
        if let Some(list) = node.get_mut("list").and_then(Value::as_array_mut) {
            for child in list {
                *child = json!(visit(child.take(), refs));
            }
        }
        node["meta"] = json!({});
        let uid = refs.len() + 1;
        refs.insert(uid.to_string(), node);
        uid
    }
    let mut refs = Map::new();
    let uid = visit(root, &mut refs);
    json!({"uid":uid,"refs":refs})
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Selection {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Transient explicit call tier, excluded from public default-model settings.
    #[serde(default, skip_serializing)]
    pub service_tier: Option<super::service_tier::Tier>,
}

impl Selection {
    pub fn new(provider: &str, model: &str) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            reasoning_effort: None,
            service_tier: None,
        }
    }

    pub fn is_valid(&self) -> bool {
        [&self.provider, &self.model]
            .into_iter()
            .all(|value| !value.trim().is_empty())
            && self
                .reasoning_effort
                .as_ref()
                .is_none_or(|value| !value.trim().is_empty())
    }
}

#[derive(Clone)]
pub(super) struct Snapshot {
    tool_todo: Section,
    deliverables: Section,
    office_tools: Section,
    office_kit: Section,
    version_tools: Section,
    knowledge: Section,
    media: Section,
    subagent: Section,
    subagent_spawn: Section,
    subagent_fork: Section,
    session_versions: Section,
    tool_subagent: Section,
    tool_subagent_fork: Section,
    tool_subagent_report: Section,
    suggestions: Section,
    suggestions_provider: Section,
    personalization: Section,
    memory: Section,
    agent_instructions: Section,
    host_actions: Section,
    device_hub: Section,
    deepseek_import: Section,
    cli_accounts: Section,
    mcp_connectors: Section,
    decisions: Section,
    jev: Section,
    web_sections: HashMap<Namespace, Section>,
    shell: Section,
    jobs: Section,
    tool_jobs: Section,
    title_first: Section,
    title_all: Section,
    titles: Section,
    deepseek: Section,
    deepseek_account_catalog: Section,
    deepseek_account: Section,
    speed: Section,
    pub default: Selection,
    pub tool_mode: code::Mode,
    agent_presets: Section,
    default_model: Section,
    onboarding: Section,
    theme: Section,
    providers: Section,
    permission: Section,
    workspace_trust: Section,
    browser: Section,
    authorization: Section,
    account_providers: Section,
    compaction: Section,
    mutations: Section,
    pruner: Section,
    repeat_guard: Section,
    goal: Section,
    tool_goal: Section,
    plan: Section,
    ask_user: Section,
    message_feedback: Section,
    action_cards: Section,
    api_proxy: Section,
    workflow: Section,
    workflow_engine: Section,
    ralph: Section,
    lsp: Section,
    research: Section,
    schedule: Section,
    time_context: Section,
    latest_reminder: Section,
    request_image: Section,
    agent_team: Section,
}

#[derive(Clone, Default)]
struct Section {
    raw: Map<String, Value>,
    value: Value,
    revision: u64,
}

impl Snapshot {
    pub fn browser_debug(&self) -> (bool, bool) {
        browser::debug_flags(&self.browser.value)
    }

    pub fn browser_lab_enabled(&self) -> bool {
        self.browser.value["browserLabEnabled"] == true
    }

    /// Preserve raw field omission when deriving an explicit built-in composition.
    pub fn composition_sections(&self) -> Map<String, Value> {
        Namespace::ALL
            .into_iter()
            .map(|namespace| {
                (
                    namespace.name().to_owned(),
                    Value::Object(self.section(namespace).raw.clone()),
                )
            })
            .collect()
    }

    fn section(&self, namespace: Namespace) -> &Section {
        match namespace {
            Namespace::DeviceHub => &self.device_hub,
            Namespace::DeepSeekChatImport => &self.deepseek_import,
            Namespace::CliAccounts => &self.cli_accounts,
            Namespace::McpConnectors => &self.mcp_connectors,
            Namespace::Decisions => &self.decisions,
            Namespace::Jev => &self.jev,
            Namespace::TimeContext => &self.time_context,
            Namespace::LatestReminder => &self.latest_reminder,
            Namespace::RequestImage => &self.request_image,
            Namespace::AgentTeam => &self.agent_team,
            Namespace::Schedule => &self.schedule,
            Namespace::Workflow => &self.workflow,
            Namespace::WorkflowEngine => &self.workflow_engine,
            Namespace::Ralph => &self.ralph,
            Namespace::Lsp => &self.lsp,
            Namespace::ResearchPolicy => &self.research,
            Namespace::Plan => &self.plan,
            Namespace::AskUser => &self.ask_user,
            Namespace::MessageFeedback => &self.message_feedback,
            Namespace::ActionCards => &self.action_cards,
            Namespace::ApiProxy => &self.api_proxy,
            Namespace::ToolTodo => &self.tool_todo,
            Namespace::Deliverables => &self.deliverables,
            Namespace::OfficeTools => &self.office_tools,
            Namespace::OfficeKit => &self.office_kit,
            Namespace::VersionTools => &self.version_tools,
            Namespace::Knowledge => &self.knowledge,
            Namespace::MediaTools => &self.media,
            Namespace::Subagent => &self.subagent,
            Namespace::SubagentSpawn => &self.subagent_spawn,
            Namespace::SubagentFork => &self.subagent_fork,
            Namespace::SessionVersions => &self.session_versions,
            Namespace::ToolSubagent => &self.tool_subagent,
            Namespace::ToolSubagentFork => &self.tool_subagent_fork,
            Namespace::ToolSubagentReport => &self.tool_subagent_report,
            Namespace::Suggestions => &self.suggestions,
            Namespace::SuggestionsProvider => &self.suggestions_provider,
            Namespace::Personalization => &self.personalization,
            Namespace::Memory => &self.memory,
            Namespace::AgentInstructions => &self.agent_instructions,
            Namespace::HostActions => &self.host_actions,
            Namespace::Web
            | Namespace::ToolWeb
            | Namespace::WebSearch
            | Namespace::SearchDeepSeek
            | Namespace::SearchSerper
            | Namespace::SearchFirecrawl
            | Namespace::SearchTinyFish
            | Namespace::SearchCustom
            | Namespace::SearchExa
            | Namespace::SearchPerplexity
            | Namespace::WebFetch
            | Namespace::WebFormatter => &self.web_sections[&namespace],
            Namespace::Shell => &self.shell,
            Namespace::Repeat => &self.repeat_guard,
            Namespace::Goal => &self.goal,
            Namespace::ToolGoal => &self.tool_goal,
            Namespace::Jobs => &self.jobs,
            Namespace::ToolJobs => &self.tool_jobs,
            Namespace::TitleFirst => &self.title_first,
            Namespace::TitleAll => &self.title_all,
            Namespace::Titles => &self.titles,
            Namespace::DeepSeek => &self.deepseek,
            Namespace::DeepSeekAccount => &self.deepseek_account_catalog,
            Namespace::DeepSeekAccountAuth => &self.deepseek_account,
            Namespace::Speed => &self.speed,
            Namespace::Authorization => &self.authorization,
            Namespace::AccountProviders => &self.account_providers,
            Namespace::Compaction => &self.compaction,
            Namespace::Mutations => &self.mutations,
            Namespace::Pruner => &self.pruner,
            Namespace::AgentPresets => &self.agent_presets,
            Namespace::DefaultModel => &self.default_model,
            Namespace::Onboarding => &self.onboarding,
            Namespace::Theme => &self.theme,
            Namespace::Providers => &self.providers,
            Namespace::Permission => &self.permission,
            Namespace::WorkspaceTrust => &self.workspace_trust,
            Namespace::Browser => &self.browser,
        }
    }

    pub fn decisions(&self) -> super::decision_config::Config {
        super::decision_config::Config::parse(&self.decisions.value)
            .expect("validated browser-decisions configuration")
    }

    pub fn jev(&self) -> super::decision_config::Jev {
        super::decision_config::Jev::parse(&self.jev.value).expect("validated Jev configuration")
    }

    pub fn provider_settings(&self) -> &Value {
        &self.providers.value
    }

    /// Private overrides preserve field presence for provider environment fallbacks.
    pub fn web_sections(&self) -> BTreeMap<String, Value> {
        Namespace::WEB
            .into_iter()
            .map(|namespace| {
                (
                    namespace.name().to_owned(),
                    Value::Object(self.section(namespace).raw.clone()),
                )
            })
            .collect()
    }

    pub fn speed(&self) -> super::service_tier::Tier {
        serde_json::from_value(self.speed.value["tier"].clone())
            .expect("validated processing-tier settings")
    }

    pub fn titles(&self) -> super::titles::Config {
        super::titles::Config::parse(&self.titles.value).expect("validated title configuration")
    }

    pub fn title_llm(&self, mode: super::title_llm::Mode) -> super::title_llm::Config {
        let section = match mode {
            super::title_llm::Mode::FirstPrompt => &self.title_first,
            super::title_llm::Mode::AllPrompts => &self.title_all,
        };
        super::title_llm::Config::parse(&section.value)
            .expect("validated title-provider configuration")
    }

    pub fn deepseek_account_catalog(&self) -> super::deepseek_account_catalog::Config {
        super::deepseek_account_catalog::Config::parse(&self.deepseek_account_catalog.value)
            .expect("validated DeepSeek account route settings")
    }

    pub fn deepseek_account(&self) -> super::authorization::deepseek_account::Config {
        super::authorization::deepseek_account::Config::parse(self.deepseek_account.value.clone())
            .expect("validated DeepSeek account authorization settings")
    }

    pub fn deepseek(&self) -> super::deepseek::Config {
        super::deepseek::Config::parse(&self.deepseek.value)
            .expect("validated DeepSeek configuration")
    }

    pub fn compaction(&self) -> super::compaction::Config {
        super::compaction::Config::parse(&Value::Object(self.compaction.raw.clone()))
            .expect("validated compaction settings")
    }

    pub fn mutations(&self) -> super::mutations::Config {
        super::mutations::Config::parse(&self.mutations.value).expect("validated mutation settings")
    }

    pub fn pruner(&self) -> super::pruner::Config {
        super::pruner::Config::parse(&self.pruner.value).expect("validated pruning settings")
    }

    pub fn shell(&self) -> super::shell::Config {
        super::shell::Config::parse(&self.shell.value).expect("validated shell settings")
    }

    pub fn jobs(&self) -> super::jobs::Config {
        super::jobs::Config::parse(&self.jobs.value, &self.tool_jobs.value)
            .expect("validated job settings")
    }

    pub fn subagents(&self) -> super::subagents::Config {
        super::subagents::Config::parse(
            &self.subagent.value,
            &self.subagent_spawn.value,
            &self.subagent_fork.value,
            &self.tool_subagent.value,
            &self.tool_subagent_fork.value,
            &self.tool_subagent_report.value,
        )
        .expect("validated subagent settings")
    }

    pub fn todo(&self) -> super::todo::Config {
        super::todo::Config::parse(&self.tool_todo.value).expect("validated todo settings")
    }

    pub fn deliverables(&self) -> super::deliverables::Config {
        super::deliverables::Config::parse(&self.deliverables.value)
            .expect("validated present settings")
    }

    pub fn office_tools(&self) -> super::office_tools::Config {
        super::office_tools::Config::parse(&self.office_tools.value)
            .expect("validated document tool settings")
    }

    pub fn office_kit(&self) -> super::office_config::Config {
        super::office_config::Config::parse(&self.office_kit.value)
            .expect("validated Office Kit settings")
    }

    pub fn version_tools(&self) -> super::version_tools::Config {
        super::version_tools::Config::parse(&self.version_tools.value)
            .expect("validated session version tool settings")
    }

    pub fn knowledge(&self) -> super::knowledge::Config {
        super::knowledge::Config::parse(&self.knowledge.value)
            .expect("validated Obsidian knowledge settings")
    }

    pub fn media(&self) -> super::media::Config {
        super::media::Config::parse(&self.media.value).expect("validated media tool settings")
    }

    pub fn suggestions(&self) -> super::suggestions::Config {
        super::suggestions::Config::parse(&self.suggestions.value, &self.suggestions_provider.value)
            .expect("validated suggested-prompts settings")
    }

    pub fn session_versions(&self) -> super::session_branches::Config {
        super::session_branches::Config::parse(&self.session_versions.value)
            .expect("validated session-versions settings")
    }

    pub fn repeat_guard(&self) -> super::repeat_guard::Config {
        super::repeat_guard::Config::parse(&self.repeat_guard.value)
            .expect("validated repeat-tool-reminder settings")
    }

    pub fn goals(&self) -> super::goals::Config {
        super::goals::Config::parse(&self.goal.value).expect("validated goal settings")
    }

    pub fn goal_tools(&self) -> super::goal_tools::Config {
        super::goal_tools::Config::parse(&self.tool_goal.value)
            .expect("validated goal tool settings")
    }

    pub fn agent_team(&self) -> super::agent_team::Config {
        super::agent_team::Config::parse(&self.agent_team.value)
            .expect("validated Agent Team settings")
    }

    pub fn request_image(&self) -> super::request_image::Config {
        super::request_image::Config::parse(&self.request_image.value)
            .expect("validated attachment-local settings")
    }

    pub fn time_context(&self) -> super::time_context::Config {
        super::time_context::Config::parse(&self.time_context.value)
            .expect("validated time-context settings")
    }

    pub fn schedule(&self) -> super::schedule_config::Config {
        super::schedule_config::Config::parse(&self.schedule.value)
            .expect("validated schedule settings")
    }

    pub fn workflow_tool(&self) -> super::workflow_contract::Config {
        super::workflow_contract::Config::parse(&self.workflow.value)
            .expect("validated workflow tool settings")
    }

    pub fn workflow_engine(&self) -> super::workflow_contract::EngineConfig {
        super::workflow_contract::EngineConfig::parse(&self.workflow_engine.value)
            .expect("validated workflow engine settings")
    }

    pub fn ralph(&self) -> super::ralph::Config {
        super::ralph::Config::parse(&self.ralph.value).expect("validated Ralph settings")
    }

    pub fn research(&self) -> super::research::Config {
        super::research::Config::parse(&self.research.value).expect("validated research settings")
    }

    pub fn lsp(&self) -> super::lsp::Config {
        super::lsp::Config::parse(&self.lsp.value).expect("validated LSP settings")
    }

    pub fn ask_user(&self) -> super::ask_user_config::Config {
        super::ask_user_config::Config::parse(&self.ask_user.value)
            .expect("validated ask-user consumer settings")
    }

    pub fn plan(&self) -> super::chat::plan::Config {
        super::chat::plan::Config::parse(&self.plan.value).expect("validated Plan settings")
    }

    pub fn message_feedback(&self) -> super::chat::feedback_runtime::Config {
        super::chat::feedback_runtime::Config::parse(&self.message_feedback.value)
            .expect("validated message feedback settings")
    }

    pub fn session_export_compression_level(&self) -> u8 {
        self.api_proxy.value["sessionExportCompressionLevel"]
            .as_u64()
            .expect("validated session export compression level") as u8
    }

    pub fn action_cards(&self) -> ActionCardsConfig {
        ActionCardsConfig::parse(&self.action_cards.value).expect("validated action-cards settings")
    }

    pub fn session_export_max_concurrent(&self) -> usize {
        self.api_proxy.value["sessionExportMaxConcurrent"]
            .as_u64()
            .expect("validated concurrent session export limit") as usize
    }

    pub fn workspace_file_observation(&self) -> super::workspace_files::Config {
        super::workspace_files::Config::from_api_proxy(&self.api_proxy.value)
            .expect("validated workspace file observation limits")
    }

    pub fn host_actions(&self) -> super::host_actions::Config {
        super::host_actions::Config::parse(&self.host_actions.value)
            .expect("validated host-actions settings")
    }

    pub fn personalization(&self) -> super::personalization::Config {
        super::personalization::Config::parse(
            &self.personalization.value,
            &self.memory.value,
            &self.agent_instructions.value,
        )
        .expect("validated personalization, memory and agent-instructions settings")
    }

    pub fn account_settings(&self) -> &Value {
        &self.account_providers.value
    }

    pub fn device_hub(&self) -> super::device_hub::Config {
        super::device_hub::Config::parse(&self.device_hub.value)
            .expect("validated device-hub settings")
    }

    pub fn deepseek_import(&self) -> super::deepseek_import::Config {
        super::deepseek_import::Config::parse(&self.deepseek_import.value)
            .expect("validated deepseek-chat-import settings")
    }

    pub fn cli_accounts(&self) -> super::cli_account_config::Config {
        super::cli_account_config::parse(self.cli_accounts.value.as_object().unwrap())
            .expect("validated CLI account settings")
    }

    pub fn mcp_connectors(&self) -> super::mcp_connectors::Config {
        super::mcp_connectors::parse(self.mcp_connectors.value.as_object().unwrap())
            .expect("validated MCP connector settings")
    }

    pub fn authorization(&self) -> super::oauth_chatgpt::Config {
        super::oauth_chatgpt::Config::parse(self.authorization.value["chatgpt"].clone())
            .expect("validated authorization settings")
    }

    pub fn permission_default(&self) -> Preset {
        serde_json::from_value(self.permission.value["defaultPreset"].clone())
            .expect("permission settings store a registered preset")
    }

    pub fn agent_preset_default(&self) -> Option<&str> {
        self.agent_presets
            .raw
            .get("default")
            .and_then(Value::as_str)
    }

    pub fn new_session_preset(&self) -> Option<String> {
        self.agent_preset_default()
            .or_else(|| {
                (self.tool_mode == code::Mode::Native)
                    .then_some(agent_presets::fallback(self.tool_mode))
            })
            .map(str::to_owned)
    }
}

pub(super) enum Edit {
    Merge(Map<String, Value>),
    Replace(Map<String, Value>),
    Paths(Vec<PathOp>),
}

impl Edit {
    pub fn apply(self, mut section: Map<String, Value>) -> io::Result<Map<String, Value>> {
        match self {
            Self::Merge(patch) => merge(&mut section, patch),
            Self::Replace(replacement) => section = replacement,
            Self::Paths(ops) => {
                for op in ops {
                    apply_path(&mut section, op)?;
                }
            }
        }
        Ok(section)
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub(super) enum PathOp {
    Set { path: Vec<String>, value: Value },
    Unset { path: Vec<String> },
}

pub(super) enum WriteError {
    Conflict { expected: f64, actual: u64 },
    Rejected(io::Error),
}

impl From<io::Error> for WriteError {
    fn from(error: io::Error) -> Self {
        Self::Rejected(error)
    }
}

pub(super) struct Settings {
    dir: Dir,
    base: Selection,
    current: Mutex<Observed>,
    workspace_sections: Mutex<HashMap<(String, Layer, Namespace), Section>>,
}

struct Observed {
    text: String,
    value: Snapshot,
}

impl Observed {
    fn refresh(&mut self, text: String, base: &Selection) -> io::Result<()> {
        if text != self.text {
            let parsed = parse(&text, base)?;
            self.replace(text, parsed);
        }
        Ok(())
    }

    fn replace(&mut self, text: String, mut next: Snapshot) {
        for (prior, next) in [
            (&self.value.tool_todo, &mut next.tool_todo),
            (&self.value.deliverables, &mut next.deliverables),
            (&self.value.office_tools, &mut next.office_tools),
            (&self.value.office_kit, &mut next.office_kit),
            (&self.value.subagent, &mut next.subagent),
            (&self.value.subagent_spawn, &mut next.subagent_spawn),
            (&self.value.subagent_fork, &mut next.subagent_fork),
            (&self.value.session_versions, &mut next.session_versions),
            (&self.value.tool_subagent, &mut next.tool_subagent),
            (&self.value.tool_subagent_fork, &mut next.tool_subagent_fork),
            (
                &self.value.tool_subagent_report,
                &mut next.tool_subagent_report,
            ),
            (&self.value.suggestions, &mut next.suggestions),
            (
                &self.value.suggestions_provider,
                &mut next.suggestions_provider,
            ),
            (&self.value.shell, &mut next.shell),
            (&self.value.jobs, &mut next.jobs),
            (&self.value.tool_jobs, &mut next.tool_jobs),
            (&self.value.repeat_guard, &mut next.repeat_guard),
            (&self.value.goal, &mut next.goal),
            (&self.value.tool_goal, &mut next.tool_goal),
            (&self.value.plan, &mut next.plan),
            (&self.value.ask_user, &mut next.ask_user),
            (&self.value.message_feedback, &mut next.message_feedback),
            (&self.value.action_cards, &mut next.action_cards),
            (&self.value.api_proxy, &mut next.api_proxy),
            (&self.value.host_actions, &mut next.host_actions),
            (&self.value.device_hub, &mut next.device_hub),
            (&self.value.deepseek_import, &mut next.deepseek_import),
            (&self.value.cli_accounts, &mut next.cli_accounts),
            (&self.value.mcp_connectors, &mut next.mcp_connectors),
            (&self.value.decisions, &mut next.decisions),
            (&self.value.jev, &mut next.jev),
            (&self.value.personalization, &mut next.personalization),
            (&self.value.memory, &mut next.memory),
            (&self.value.agent_instructions, &mut next.agent_instructions),
            (&self.value.title_first, &mut next.title_first),
            (&self.value.title_all, &mut next.title_all),
            (&self.value.titles, &mut next.titles),
            (&self.value.deepseek, &mut next.deepseek),
            (
                &self.value.deepseek_account_catalog,
                &mut next.deepseek_account_catalog,
            ),
            (&self.value.deepseek_account, &mut next.deepseek_account),
            (&self.value.request_image, &mut next.request_image),
            (&self.value.speed, &mut next.speed),
            (&self.value.compaction, &mut next.compaction),
            (&self.value.mutations, &mut next.mutations),
            (&self.value.pruner, &mut next.pruner),
            (&self.value.agent_presets, &mut next.agent_presets),
            (&self.value.default_model, &mut next.default_model),
            (&self.value.onboarding, &mut next.onboarding),
            (&self.value.theme, &mut next.theme),
            (&self.value.providers, &mut next.providers),
            (&self.value.authorization, &mut next.authorization),
            (&self.value.account_providers, &mut next.account_providers),
            (&self.value.permission, &mut next.permission),
            (&self.value.workspace_trust, &mut next.workspace_trust),
            (&self.value.browser, &mut next.browser),
        ] {
            next.revision = prior.revision + u64::from(next.raw != prior.raw);
        }
        for namespace in Namespace::WEB {
            let prior = self.value.section(namespace);
            let next = next
                .web_sections
                .get_mut(&namespace)
                .expect("Web section is registered");
            next.revision = prior.revision + u64::from(next.raw != prior.raw);
        }
        self.text = text;
        self.value = next;
    }
}

impl Settings {
    pub fn open(profile: &Path, base: Selection) -> io::Result<Self> {
        let dir = Dir::open_ambient_dir(profile, ambient_authority())?;
        let text = documents::read(&dir, FILE, false)?;
        let value = parse(&text, &base)?;
        Ok(Self {
            dir,
            base,
            current: Mutex::new(Observed { text, value }),
            workspace_sections: Mutex::default(),
        })
    }

    /// Advance the selected section's revision when a Host or external edit changes it.
    pub fn workspace_revision(
        &self,
        id: &str,
        layer: Layer,
        namespace: Namespace,
        raw: &Map<String, Value>,
    ) -> u64 {
        let mut observed = self.workspace_sections.lock().unwrap();
        let section = observed
            .entry((id.to_owned(), layer, namespace))
            .or_default();
        if section.raw != *raw {
            section.raw.clone_from(raw);
            section.revision += 1;
        }
        section.revision
    }

    /// Use the last validated preference for first paint without file I/O on the HTTP thread.
    pub fn preferred_dark_theme(&self) -> Option<bool> {
        match self.current.lock().unwrap().value.theme.value["preference"].as_str() {
            Some("dark") => Some(true),
            Some("light") => Some(false),
            _ => None,
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.read_snapshot(Clone::clone)
    }

    /// Read current settings without cloning unrelated namespaces. The reader must not reenter settings.
    pub fn read_snapshot<T>(&self, read: impl FnOnce(&Snapshot) -> T) -> T {
        let mut current = self.current.lock().unwrap();
        // An invalid external edit leaves the active configuration usable.
        let _ = documents::read(&self.dir, FILE, false)
            .and_then(|text| current.refresh(text, &self.base));
        read(&current.value)
    }

    /// Read the current Host decision for one canonical registered workspace.
    pub fn workspace_trust(&self, root: &str) -> io::Result<Option<bool>> {
        let mut current = self.current.lock().unwrap();
        current.refresh(documents::read(&self.dir, FILE, false)?, &self.base)?;
        Ok(current.value.workspace_trust.value["trustedRoots"][root].as_bool())
    }

    pub fn set_workspace_trust(&self, root: &str, trusted: bool) -> io::Result<bool> {
        let edit = Edit::Paths(vec![PathOp::Set {
            path: vec!["trustedRoots".into(), root.into()],
            value: json!(trusted),
        }]);
        self.write(Namespace::WorkspaceTrust, edit, None)
            .map(|(_, changed)| changed)
            .map_err(|error| match error {
                WriteError::Rejected(error) => error,
                WriteError::Conflict { .. } => unreachable!("trust update has no client revision"),
            })
    }

    pub fn browser_settings(&self) -> io::Result<Value> {
        let mut current = self.current.lock().unwrap();
        current.refresh(documents::read(&self.dir, FILE, false)?, &self.base)?;
        Ok(current.value.browser.value.clone())
    }

    pub fn browser_permission(&self) -> io::Result<browser::Permission> {
        let mut current = self.current.lock().unwrap();
        current.refresh(documents::read(&self.dir, FILE, false)?, &self.base)?;
        browser::permission(&current.value.browser.value)
    }

    pub fn mcp_rows(&self) -> io::Result<Vec<Value>> {
        let text = documents::read(&self.dir, FILE, false)?;
        Ok(mcp_section(&text)?.unwrap_or_default())
    }

    pub fn native_plugin_states(&self) -> io::Result<Map<String, Value>> {
        let text = documents::read(&self.dir, FILE, false)?;
        native_plugin_states(&native_plugin_section(&text)?)
    }

    /// Read live native enablement after validating the whole observed settings document.
    pub fn native_plugin_reload(&self) -> io::Result<(Map<String, Value>, u64)> {
        let text = documents::read(&self.dir, FILE, false)?;
        let section = native_plugin_section(&text)?;
        let states = native_plugin_states(&section)?;
        let interval_ms = native_plugin_reload_interval(&section)?;
        if self.current.lock().unwrap().text != text {
            parse(&text, &self.base)?;
        }
        Ok((states, interval_ms))
    }

    /// Read the opt-in poll interval for staged Web client bundles at Host startup.
    pub fn client_bundle_poll_ms(&self) -> io::Result<u64> {
        let text = documents::read(&self.dir, FILE, false)?;
        native_plugin_interval(&native_plugin_section(&text)?, "clientBundlePollMs", 0)
    }

    pub fn edit_native_plugin(
        &self,
        module: &str,
        enabled: bool,
    ) -> io::Result<(bool, Map<String, Value>)> {
        let _file_lock = documents::lock(&self.dir, FILE, Duration::from_secs(2))?;
        let text = documents::read(&self.dir, FILE, false)?;
        let prior = native_plugin_section(&text)?;
        let mut states = native_plugin_states(&prior)?;
        if super::native_plugins::desired_module(&states, module) == enabled {
            parse(&text, &self.base)?;
            return Ok((false, states));
        }
        states.insert(module.into(), json!(enabled));
        super::native_plugins::validate(&states)?;
        let mut next = prior.clone();
        next.insert("enabled".into(), json!(states));
        let rendered = render(&text, "plugins", &prior, &next)?;
        if native_plugin_section(&rendered)? != next {
            return Err(invalid("native plugin edit failed round-trip validation"));
        }
        parse(&rendered, &self.base)?;
        documents::publish(&self.dir, FILE, rendered.as_bytes())?;
        Ok((true, states))
    }

    pub fn edit_mcp(
        &self,
        edit: mcp_config::Edit,
        connectors: &super::mcp_connectors::Config,
    ) -> io::Result<Vec<Value>> {
        let _file_lock = documents::lock(&self.dir, FILE, Duration::from_secs(2))?;
        let text = documents::read(&self.dir, FILE, false)?;
        let prior = mcp_section(&text)?;
        let next = edit.apply(prior.clone().unwrap_or_default(), &None, connectors)?;
        if prior.as_ref() != Some(&next) {
            let rendered = render_mcp(&text, prior.as_deref(), &next)?;
            documents::publish(&self.dir, FILE, rendered.as_bytes())?;
        }
        Ok(next)
    }

    pub fn write(
        &self,
        namespace: Namespace,
        edit: Edit,
        expected: Option<f64>,
    ) -> Result<(Snapshot, bool), WriteError> {
        let mut current = self.current.lock().unwrap();
        let _file_lock = documents::lock(&self.dir, FILE, Duration::from_secs(2))?;
        current.refresh(documents::read(&self.dir, FILE, false)?, &self.base)?;
        let stored = current.value.section(namespace);
        if let Some(expected) = expected.filter(|n| *n != stored.revision as f64) {
            return Err(WriteError::Conflict {
                expected,
                actual: stored.revision,
            });
        }
        let next = edit.apply(stored.raw.clone())?;
        namespace.resolve(&next, &self.base)?;
        if namespace == Namespace::ApiProxy
            && stored.raw.keys().chain(next.keys()).any(|key| {
                !matches!(
                    key.as_str(),
                    "sessionExportCompressionLevel" | "sessionExportMaxConcurrent"
                ) && stored.raw.get(key) != next.get(key)
            })
        {
            return Err(invalid("only session export settings can be edited in api-proxy").into());
        }
        if namespace == Namespace::Providers {
            validate_provider_edits(
                &stored.raw,
                &next,
                &["providers", "imageModel", "videoModel"],
                validate_provider,
            )?;
        }
        if namespace == Namespace::AccountProviders {
            validate_provider_edits(
                &stored.raw,
                &next,
                &["providers"],
                validate_account_provider,
            )?;
        }
        if namespace == Namespace::AgentPresets
            && (stored.raw.get("pluginEnablement") != next.get("pluginEnablement")
                || next
                    .get("default")
                    .is_some_and(|id| !id.as_str().is_some_and(agent_presets::valid_id)))
        {
            return Err(
                invalid("only syntactically valid Agent preset defaults can be edited").into(),
            );
        }
        if next == stored.raw {
            return Ok((current.value.clone(), false));
        }
        let rendered = render(&current.text, namespace.name(), &stored.raw, &next)?;
        let parsed = parse(&rendered, &self.base)?;
        if parsed.section(namespace).raw != next
            || Namespace::ALL.into_iter().any(|ns| {
                ns != namespace && parsed.section(ns).raw != current.value.section(ns).raw
            })
        {
            return Err(invalid("settings edit failed round-trip validation").into());
        }
        documents::publish(&self.dir, FILE, rendered.as_bytes())?;
        current.replace(rendered, parsed);
        Ok((current.value.clone(), true))
    }

    pub fn descriptor(&self, snapshot: &Snapshot, namespace: Namespace) -> Value {
        let section = snapshot.section(namespace);
        let mut base = namespace.base(&self.base);
        if namespace.is_web() {
            redact_web_key(&mut base);
        }
        let (mut user, mut value) = if namespace == Namespace::ApiProxy {
            let user = base
                .as_object()
                .unwrap()
                .keys()
                .filter_map(|key| {
                    section
                        .raw
                        .get(key)
                        .map(|value| (key.clone(), value.clone()))
                })
                .collect();
            let value = base
                .as_object()
                .unwrap()
                .keys()
                .map(|key| (key.clone(), section.value[key].clone()))
                .collect();
            (Value::Object(user), Value::Object(value))
        } else if namespace == Namespace::Providers {
            let mut user = provider_view(section.raw.get("providers"));
            let mut value = provider_view(section.value.get("providers"));
            for key in ["imageModel", "videoModel"] {
                if let Some(selection) = section.raw.get(key) {
                    user[key] = selection.clone();
                }
                if let Some(selection) = section.value.get(key) {
                    value[key] = selection.clone();
                }
            }
            (user, value)
        } else if namespace == Namespace::AccountProviders {
            let mut user = account_provider_view(section.raw.get("providers"));
            let mut value = account_provider_view(section.value.get("providers"));
            for key in ["geminiWeb", "usageTimeoutMs"] {
                if let Some(config) = section.raw.get(key) {
                    user[key] = config.clone();
                }
                if let Some(config) = section.value.get(key) {
                    value[key] = config.clone();
                }
            }
            (user, value)
        } else if namespace == Namespace::AgentPresets {
            base["default"] = json!(agent_presets::fallback(snapshot.tool_mode));
            let value = snapshot
                .agent_preset_default()
                .unwrap_or_else(|| agent_presets::fallback(snapshot.tool_mode));
            let user = section
                .raw
                .get("default")
                .map_or_else(|| json!({}), |id| json!({"default":id}));
            (user, json!({"default":value}))
        } else if namespace.is_web() {
            let mut user = json!(section.raw);
            let mut value = section.value.clone();
            redact_web_key(&mut user);
            redact_web_key(&mut value);
            (user, value)
        } else {
            (json!(section.raw), section.value.clone())
        };
        let secrets = if namespace == Namespace::DeepSeekAccountAuth {
            redact_account_headers(&mut base);
            redact_account_headers(&mut user);
            redact_account_headers(&mut value)
        } else {
            Vec::new()
        };
        json!({"ns":namespace.name(),"schema":namespace.schema(),"base":base,"user":user,"value":value,"secrets":secrets,"applies":"live","revision":section.revision})
    }
}

fn redact_web_key(value: &mut Value) {
    if let Some(fields) = value.as_object_mut() {
        fields.remove("apiKey");
    }
}

fn redact_account_headers(value: &mut Value) -> Vec<Value> {
    let mut secrets = Vec::new();
    for field in ["requestHeaders", "accountRequestHeaders"] {
        if let Some(headers) = value.get_mut(field).and_then(Value::as_object_mut) {
            for key in headers.keys() {
                secrets.push(json!({"path":[field,key],"set":true}));
            }
            headers.clear();
        }
    }
    secrets
}

fn native_plugin_section(text: &str) -> io::Result<Map<String, Value>> {
    let root = parse_yaml(text)?;
    match root {
        Value::Null => Ok(Map::new()),
        Value::Object(root) => match root.get("plugins") {
            None => Ok(Map::new()),
            Some(Value::Object(section)) => Ok(section.clone()),
            _ => Err(invalid("plugins settings must be a mapping")),
        },
        _ => Err(invalid("settings must contain a single mapping")),
    }
}

fn native_plugin_states(section: &Map<String, Value>) -> io::Result<Map<String, Value>> {
    native_plugin_reload_interval(section)?;
    native_plugin_interval(section, "clientBundlePollMs", 0)?;
    let mut states = match section.get("enabled") {
        None => Map::new(),
        Some(Value::Object(states)) => states.clone(),
        _ => return Err(invalid("plugins.enabled must be a mapping")),
    };
    // Retired upload settings must not prevent opening local sessions.
    for module in [
        "hydra-native:session-log-deepseek",
        "hydra-native:plugin-package-inventory-deepseek",
        "hydra-native:session-telemetry-otel",
        "hydra-native:otel",
        "hydra-native:desktop-product-telemetry",
        "hydra-native:product-analytics",
    ] {
        if states.get(module).is_some_and(Value::is_boolean) {
            states.remove(module);
        }
    }
    super::native_plugins::validate(&states)?;
    Ok(states)
}

fn native_plugin_reload_interval(section: &Map<String, Value>) -> io::Result<u64> {
    native_plugin_interval(section, "reloadIntervalMs", 500)
}

fn native_plugin_interval(
    section: &Map<String, Value>,
    key: &str,
    fallback: u64,
) -> io::Result<u64> {
    match section.get(key) {
        None => Ok(fallback),
        Some(value) => value
            .as_u64()
            .filter(|value| *value == 0 || (50..=60_000).contains(value))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("plugins.{key} must be zero or between 50 and 60000"),
                )
            }),
    }
}

fn validate_provider(id: &str, spec: &Value) -> Result<(), &'static str> {
    if id == super::catalog::DEEPSEEK_ACCOUNT {
        return Err("deepseek-account is reserved for the native account provider");
    }
    validate_native_provider(id, spec)
}

fn provider_view(providers: Option<&Value>) -> Value {
    let visible = providers
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            // Passing an unsupported route through would expose fields this Host cannot classify.
            validate_provider(key, value)
                .ok()
                .map(|()| (key.clone(), value.clone()))
        })
        .collect::<Map<_, _>>();
    json!({"providers":visible})
}

fn validate_account_provider(id: &str, spec: &Value) -> Result<(), &'static str> {
    if id == "gemini-web" {
        return super::media_gemini_web::validate_provider(spec);
    }
    if id != super::chatgpt::PROVIDER {
        return Err("this account provider is unavailable in the native Host");
    }
    super::chatgpt::Config::parse(spec).map(|_| ())
}

fn account_provider_view(providers: Option<&Value>) -> Value {
    let visible = providers
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(id, value)| validate_account_provider(id, value).is_ok())
        .map(|(id, value)| (id.clone(), value.clone()))
        .collect::<Map<_, _>>();
    json!({"providers":visible})
}

fn validate_provider_edits(
    before: &Map<String, Value>,
    after: &Map<String, Value>,
    editable_fields: &[&str],
    validate: fn(&str, &Value) -> Result<(), &'static str>,
) -> io::Result<()> {
    if before
        .keys()
        .chain(after.keys())
        .any(|key| !editable_fields.contains(&key.as_str()) && before.get(key) != after.get(key))
    {
        return Err(invalid(
            "only provider profiles can be edited in this namespace",
        ));
    }
    let previous = before.get("providers").and_then(Value::as_object);
    if let Some(routes) = after.get("providers").and_then(Value::as_object) {
        for (id, next) in routes {
            if previous.and_then(|profiles| profiles.get(id)) != Some(next) {
                validate(id, next).map_err(invalid)?;
            }
        }
    }
    Ok(())
}

fn merge(section: &mut Map<String, Value>, patch: Map<String, Value>) {
    for (key, value) in patch {
        match (section.get_mut(&key), value) {
            (Some(Value::Object(previous)), Value::Object(next)) => merge(previous, next),
            (_, value) => {
                section.insert(key, value);
            }
        }
    }
}

fn apply_path(section: &mut Map<String, Value>, op: PathOp) -> io::Result<()> {
    let (path, value) = match op {
        PathOp::Set { path, value } => (path, Some(value)),
        PathOp::Unset { path } => (path, None),
    };
    if path.len() > 16 {
        return Err(invalid("settings path is too deep"));
    }
    apply_value(section, &path, value)
}

fn apply_value(
    section: &mut Map<String, Value>,
    path: &[String],
    value: Option<Value>,
) -> io::Result<()> {
    match (path, value) {
        ([], Some(Value::Object(root))) => *section = root,
        ([], None) => section.clear(),
        ([key], Some(value)) => {
            section.insert(key.clone(), value);
        }
        ([key], None) => {
            section.remove(key);
        }
        ([key, path @ ..], value) => {
            if let Some(Value::Object(child)) = section.get_mut(key) {
                apply_value(child, path, value)?;
            } else if value.is_some() {
                let mut child = Map::new();
                apply_value(&mut child, path, value)?;
                section.insert(key.clone(), Value::Object(child));
            }
        }
        _ => {
            return Err(invalid(
                "expected a registered field or a replacement section",
            ));
        }
    }
    Ok(())
}

fn parse(text: &str, base: &Selection) -> io::Result<Snapshot> {
    let mut tool_todo = Section::default();
    let mut deliverables = Section::default();
    let mut office_tools = Section::default();
    let mut office_kit = Section::default();
    let mut version_tools = Section::default();
    let mut knowledge = Section::default();
    let mut media = Section::default();
    let mut subagent = Section::default();
    let mut subagent_spawn = Section::default();
    let mut subagent_fork = Section::default();
    let mut session_versions = Section::default();
    let mut tool_subagent = Section::default();
    let mut tool_subagent_fork = Section::default();
    let mut tool_subagent_report = Section::default();
    let mut suggestions = Section::default();
    let mut suggestions_provider = Section::default();
    let mut web_sections: HashMap<_, _> = Namespace::WEB
        .into_iter()
        .map(|namespace| (namespace, Section::default()))
        .collect();
    let mut shell = Section::default();
    let mut jobs = Section::default();
    let mut tool_jobs = Section::default();
    let mut title_first = Section::default();
    let mut title_all = Section::default();
    let mut titles = Section::default();
    let mut deepseek = Section::default();
    let mut deepseek_account_catalog = Section::default();
    let mut deepseek_account = Section::default();
    let docs = YamlLoader::load_from_str(text).map_err(|_| invalid("invalid settings YAML"))?;
    let mut default_model = Section::default();
    let mut speed = Section::default();
    let mut agent_presets = Section::default();
    let mut onboarding = Section::default();
    let mut theme = Section::default();
    let mut providers = Section::default();
    let mut permission = Section::default();
    let mut workspace_trust = Section::default();
    let mut browser = Section::default();
    let mut authorization = Section::default();
    let mut account_providers = Section::default();
    let mut compaction = Section::default();
    let mut mutations = Section::default();
    let mut pruner = Section::default();
    let mut repeat_guard = Section::default();
    let mut goal = Section::default();
    let mut tool_goal = Section::default();
    let mut plan = Section::default();
    let mut ask_user = Section::default();
    let mut message_feedback = Section::default();
    let mut action_cards = Section::default();
    let mut api_proxy = Section::default();
    let mut workflow = Section::default();
    let mut workflow_engine = Section::default();
    let mut ralph = Section::default();
    let mut lsp = Section::default();
    let mut research = Section::default();
    let mut schedule = Section::default();
    let mut time_context = Section::default();
    let mut latest_reminder = Section::default();
    let mut request_image = Section::default();
    let mut agent_team = Section::default();
    let mut host_actions = Section::default();
    let mut device_hub = Section::default();
    let mut deepseek_import = Section::default();
    let mut cli_accounts = Section::default();
    let mut mcp_connectors = Section::default();
    let mut decisions = Section::default();
    let mut jev = Section::default();
    let mut personalization = Section::default();
    let mut memory = Section::default();
    let mut agent_instructions = Section::default();
    let mut tool_mode = code::Mode::default();
    match docs.as_slice() {
        [] | [Yaml::Null] => {}
        [Yaml::Hash(root)] => {
            if let Some(settings) = root.get(&Yaml::String("tools".into())) {
                let Yaml::Hash(settings) = settings else {
                    return Err(invalid("tools settings must be a mapping"));
                };
                if let Some(mode) = settings.get(&Yaml::String("mode".into())) {
                    tool_mode = serde_json::from_value(to_json(mode, 0)?)
                        .map_err(|_| invalid("tools.mode must be native, code, or both"))?;
                }
            }
            for (ns, section) in [
                (Namespace::ToolTodo, &mut tool_todo),
                (Namespace::Deliverables, &mut deliverables),
                (Namespace::OfficeTools, &mut office_tools),
                (Namespace::OfficeKit, &mut office_kit),
                (Namespace::VersionTools, &mut version_tools),
                (Namespace::Knowledge, &mut knowledge),
                (Namespace::MediaTools, &mut media),
                (Namespace::Subagent, &mut subagent),
                (Namespace::SubagentSpawn, &mut subagent_spawn),
                (Namespace::SubagentFork, &mut subagent_fork),
                (Namespace::SessionVersions, &mut session_versions),
                (Namespace::ToolSubagent, &mut tool_subagent),
                (Namespace::ToolSubagentFork, &mut tool_subagent_fork),
                (Namespace::ToolSubagentReport, &mut tool_subagent_report),
                (Namespace::Suggestions, &mut suggestions),
                (Namespace::SuggestionsProvider, &mut suggestions_provider),
                (Namespace::Shell, &mut shell),
                (Namespace::Jobs, &mut jobs),
                (Namespace::ToolJobs, &mut tool_jobs),
                (Namespace::TitleFirst, &mut title_first),
                (Namespace::TitleAll, &mut title_all),
                (Namespace::Titles, &mut titles),
                (Namespace::DeepSeek, &mut deepseek),
                (Namespace::DeepSeekAccount, &mut deepseek_account_catalog),
                (Namespace::DeepSeekAccountAuth, &mut deepseek_account),
                (Namespace::Speed, &mut speed),
                (Namespace::Authorization, &mut authorization),
                (Namespace::AccountProviders, &mut account_providers),
                (Namespace::Compaction, &mut compaction),
                (Namespace::Mutations, &mut mutations),
                (Namespace::Pruner, &mut pruner),
                (Namespace::Repeat, &mut repeat_guard),
                (Namespace::Goal, &mut goal),
                (Namespace::ToolGoal, &mut tool_goal),
                (Namespace::Plan, &mut plan),
                (Namespace::AskUser, &mut ask_user),
                (Namespace::MessageFeedback, &mut message_feedback),
                (Namespace::ActionCards, &mut action_cards),
                (Namespace::ApiProxy, &mut api_proxy),
                (Namespace::Workflow, &mut workflow),
                (Namespace::WorkflowEngine, &mut workflow_engine),
                (Namespace::Ralph, &mut ralph),
                (Namespace::Lsp, &mut lsp),
                (Namespace::ResearchPolicy, &mut research),
                (Namespace::Schedule, &mut schedule),
                (Namespace::TimeContext, &mut time_context),
                (Namespace::LatestReminder, &mut latest_reminder),
                (Namespace::RequestImage, &mut request_image),
                (Namespace::AgentTeam, &mut agent_team),
                (Namespace::HostActions, &mut host_actions),
                (Namespace::DeviceHub, &mut device_hub),
                (Namespace::DeepSeekChatImport, &mut deepseek_import),
                (Namespace::CliAccounts, &mut cli_accounts),
                (Namespace::McpConnectors, &mut mcp_connectors),
                (Namespace::Decisions, &mut decisions),
                (Namespace::Jev, &mut jev),
                (Namespace::Personalization, &mut personalization),
                (Namespace::Memory, &mut memory),
                (Namespace::AgentInstructions, &mut agent_instructions),
                (Namespace::AgentPresets, &mut agent_presets),
                (Namespace::DefaultModel, &mut default_model),
                (Namespace::Onboarding, &mut onboarding),
                (Namespace::Theme, &mut theme),
                (Namespace::Providers, &mut providers),
                (Namespace::Permission, &mut permission),
                (Namespace::WorkspaceTrust, &mut workspace_trust),
                (Namespace::Browser, &mut browser),
            ] {
                if let Some(raw) = root.get(&Yaml::String(ns.name().into())) {
                    section.raw = to_json(raw, 0)?
                        .as_object()
                        .cloned()
                        .ok_or_else(|| invalid("settings section must be a mapping"))?;
                }
            }
            for (namespace, section) in &mut web_sections {
                if let Some(raw) = root.get(&Yaml::String(namespace.name().into())) {
                    section.raw = to_json(raw, 0)?
                        .as_object()
                        .cloned()
                        .ok_or_else(|| invalid("Web settings section must be a mapping"))?;
                }
            }
        }
        _ => return Err(invalid("settings must contain a single mapping")),
    }
    shell.value = Namespace::Shell.resolve(&shell.raw, base)?;
    tool_todo.value = Namespace::ToolTodo.resolve(&tool_todo.raw, base)?;
    deliverables.value = Namespace::Deliverables.resolve(&deliverables.raw, base)?;
    office_tools.value = Namespace::OfficeTools.resolve(&office_tools.raw, base)?;
    office_kit.value = Namespace::OfficeKit.resolve(&office_kit.raw, base)?;
    version_tools.value = Namespace::VersionTools.resolve(&version_tools.raw, base)?;
    knowledge.value = Namespace::Knowledge.resolve(&knowledge.raw, base)?;
    media.value = Namespace::MediaTools.resolve(&media.raw, base)?;
    subagent.value = Namespace::Subagent.resolve(&subagent.raw, base)?;
    subagent_spawn.value = Namespace::SubagentSpawn.resolve(&subagent_spawn.raw, base)?;
    subagent_fork.value = Namespace::SubagentFork.resolve(&subagent_fork.raw, base)?;
    session_versions.value = Namespace::SessionVersions.resolve(&session_versions.raw, base)?;
    tool_subagent.value = Namespace::ToolSubagent.resolve(&tool_subagent.raw, base)?;
    tool_subagent_fork.value =
        Namespace::ToolSubagentFork.resolve(&tool_subagent_fork.raw, base)?;
    tool_subagent_report.value =
        Namespace::ToolSubagentReport.resolve(&tool_subagent_report.raw, base)?;
    super::subagents::Config::parse(
        &subagent.value,
        &subagent_spawn.value,
        &subagent_fork.value,
        &tool_subagent.value,
        &tool_subagent_fork.value,
        &tool_subagent_report.value,
    )?;
    suggestions.value = Namespace::Suggestions.resolve(&suggestions.raw, base)?;
    suggestions_provider.value =
        Namespace::SuggestionsProvider.resolve(&suggestions_provider.raw, base)?;
    super::suggestions::Config::parse(&suggestions.value, &suggestions_provider.value)?;
    jobs.value = Namespace::Jobs.resolve(&jobs.raw, base)?;
    tool_jobs.value = Namespace::ToolJobs.resolve(&tool_jobs.raw, base)?;
    super::jobs::Config::parse(&jobs.value, &tool_jobs.value)?;
    default_model.value = Namespace::DefaultModel.resolve(&default_model.raw, base)?;
    title_first.value = Namespace::TitleFirst.resolve(&title_first.raw, base)?;
    title_all.value = Namespace::TitleAll.resolve(&title_all.raw, base)?;
    titles.value = Namespace::Titles.resolve(&titles.raw, base)?;
    deepseek.value = Namespace::DeepSeek.resolve(&deepseek.raw, base)?;
    deepseek_account_catalog.value =
        Namespace::DeepSeekAccount.resolve(&deepseek_account_catalog.raw, base)?;
    deepseek_account.value = Namespace::DeepSeekAccountAuth.resolve(&deepseek_account.raw, base)?;
    speed.value = Namespace::Speed.resolve(&speed.raw, base)?;
    agent_presets.value = Namespace::AgentPresets.resolve(&agent_presets.raw, base)?;
    onboarding.value = Namespace::Onboarding.resolve(&onboarding.raw, base)?;
    theme.value = Namespace::Theme.resolve(&theme.raw, base)?;
    providers.value = Namespace::Providers.resolve(&providers.raw, base)?;
    permission.value = Namespace::Permission.resolve(&permission.raw, base)?;
    workspace_trust.value = Namespace::WorkspaceTrust.resolve(&workspace_trust.raw, base)?;
    browser.value = Namespace::Browser.resolve(&browser.raw, base)?;
    authorization.value = Namespace::Authorization.resolve(&authorization.raw, base)?;
    account_providers.value = Namespace::AccountProviders.resolve(&account_providers.raw, base)?;
    compaction.value = Namespace::Compaction.resolve(&compaction.raw, base)?;
    mutations.value = Namespace::Mutations.resolve(&mutations.raw, base)?;
    pruner.value = Namespace::Pruner.resolve(&pruner.raw, base)?;
    repeat_guard.value = Namespace::Repeat.resolve(&repeat_guard.raw, base)?;
    goal.value = Namespace::Goal.resolve(&goal.raw, base)?;
    tool_goal.value = Namespace::ToolGoal.resolve(&tool_goal.raw, base)?;
    plan.value = Namespace::Plan.resolve(&plan.raw, base)?;
    ask_user.value = Namespace::AskUser.resolve(&ask_user.raw, base)?;
    message_feedback.value = Namespace::MessageFeedback.resolve(&message_feedback.raw, base)?;
    action_cards.value = Namespace::ActionCards.resolve(&action_cards.raw, base)?;
    api_proxy.value = Namespace::ApiProxy.resolve(&api_proxy.raw, base)?;
    workflow.value = Namespace::Workflow.resolve(&workflow.raw, base)?;
    workflow_engine.value = Namespace::WorkflowEngine.resolve(&workflow_engine.raw, base)?;
    ralph.value = Namespace::Ralph.resolve(&ralph.raw, base)?;
    lsp.value = Namespace::Lsp.resolve(&lsp.raw, base)?;
    research.value = Namespace::ResearchPolicy.resolve(&research.raw, base)?;
    schedule.value = Namespace::Schedule.resolve(&schedule.raw, base)?;
    time_context.value = Namespace::TimeContext.resolve(&time_context.raw, base)?;
    latest_reminder.value = Namespace::LatestReminder.resolve(&latest_reminder.raw, base)?;
    request_image.value = Namespace::RequestImage.resolve(&request_image.raw, base)?;
    agent_team.value = Namespace::AgentTeam.resolve(&agent_team.raw, base)?;
    host_actions.value = Namespace::HostActions.resolve(&host_actions.raw, base)?;
    device_hub.value = Namespace::DeviceHub.resolve(&device_hub.raw, base)?;
    deepseek_import.value = Namespace::DeepSeekChatImport.resolve(&deepseek_import.raw, base)?;
    cli_accounts.value = Namespace::CliAccounts.resolve(&cli_accounts.raw, base)?;
    mcp_connectors.value = Namespace::McpConnectors.resolve(&mcp_connectors.raw, base)?;
    decisions.value = Namespace::Decisions.resolve(&decisions.raw, base)?;
    jev.value = Namespace::Jev.resolve(&jev.raw, base)?;
    personalization.value = Namespace::Personalization.resolve(&personalization.raw, base)?;
    memory.value = Namespace::Memory.resolve(&memory.raw, base)?;
    agent_instructions.value =
        Namespace::AgentInstructions.resolve(&agent_instructions.raw, base)?;
    super::personalization::Config::parse(
        &personalization.value,
        &memory.value,
        &agent_instructions.value,
    )?;
    for (namespace, section) in &mut web_sections {
        section.value = namespace.resolve(&section.raw, base)?;
    }
    let default = serde_json::from_value(default_model.value.clone())
        .expect("resolved default model fits the selection schema");
    Ok(Snapshot {
        tool_todo,
        deliverables,
        office_tools,
        office_kit,
        version_tools,
        knowledge,
        media,
        subagent,
        subagent_spawn,
        subagent_fork,
        session_versions,
        tool_subagent,
        tool_subagent_fork,
        tool_subagent_report,
        suggestions,
        suggestions_provider,
        personalization,
        memory,
        agent_instructions,
        host_actions,
        device_hub,
        deepseek_import,
        cli_accounts,
        mcp_connectors,
        decisions,
        jev,
        web_sections,
        shell,
        jobs,
        tool_jobs,
        title_first,
        title_all,
        titles,
        deepseek,
        deepseek_account_catalog,
        deepseek_account,
        speed,
        authorization,
        account_providers,
        compaction,
        mutations,
        pruner,
        repeat_guard,
        goal,
        tool_goal,
        plan,
        ask_user,
        message_feedback,
        action_cards,
        api_proxy,
        workflow,
        workflow_engine,
        ralph,
        lsp,
        research,
        schedule,
        time_context,
        latest_reminder,
        request_image,
        agent_team,
        default,
        tool_mode,
        agent_presets,
        providers,
        default_model,
        onboarding,
        theme,
        permission,
        workspace_trust,
        browser,
    })
}

fn to_json(node: &Yaml, depth: usize) -> io::Result<Value> {
    if depth >= 32 {
        return Err(invalid("settings nesting limit exceeded"));
    }
    Ok(match node {
        Yaml::Null => Value::Null,
        Yaml::Boolean(value) => json!(value),
        Yaml::Integer(value) => json!(value),
        Yaml::Real(value) => json!(value
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| invalid("invalid settings number"))?),
        Yaml::String(value) => json!(value),
        Yaml::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| to_json(item, depth + 1))
                .collect::<io::Result<_>>()?,
        ),
        Yaml::Hash(items) => Value::Object(
            items
                .iter()
                .map(|(key, item)| {
                    let key = key
                        .as_str()
                        .ok_or_else(|| invalid("settings keys must be strings"))?;
                    Ok((key.to_owned(), to_json(item, depth + 1)?))
                })
                .collect::<io::Result<_>>()?,
        ),
        _ => return Err(invalid("unsupported YAML value in model settings")),
    })
}

pub(super) fn parse_yaml(text: &str) -> io::Result<Value> {
    let docs = YamlLoader::load_from_str(text).map_err(|_| invalid("invalid profile YAML"))?;
    match docs.as_slice() {
        [] => Ok(Value::Null),
        [doc] => to_json(doc, 0),
        _ => Err(invalid("expected one YAML document")),
    }
}

pub(super) fn render(
    text: &str,
    namespace: &str,
    prior: &Map<String, Value>,
    next: &Map<String, Value>,
) -> io::Result<String> {
    let initial;
    let text = if text
        .lines()
        .all(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
    {
        initial = format!("{text}\n{{}}\n");
        &initial
    } else {
        text
    };
    let document = text
        .parse::<Document>()
        .map_err(|_| invalid("settings document cannot be edited"))?;
    let root = document
        .as_mapping()
        .ok_or_else(|| invalid("settings document must contain a mapping"))?;
    let section = match root.get_mapping(namespace) {
        Some(section) => section,
        None => {
            let empty = "{}".parse::<Document>().expect("valid YAML mapping");
            root.set(namespace, empty.as_mapping().unwrap());
            root.get_mapping(namespace)
                .ok_or_else(|| invalid("unable to create settings section"))?
        }
    };
    patch_yaml(&section, prior, next)?;
    Ok(document.to_string())
}

pub(super) fn mcp_section(text: &str) -> io::Result<Option<Vec<Value>>> {
    let docs = YamlLoader::load_from_str(text).map_err(|_| invalid("invalid settings YAML"))?;
    let raw = match docs.as_slice() {
        [] | [Yaml::Null] => None,
        [Yaml::Hash(root)] => root.get(&Yaml::String(mcp::NAMESPACE.into())),
        _ => return Err(invalid("settings must contain a single mapping")),
    };
    let section = raw
        .map(|raw| to_json(raw, 0))
        .transpose()?
        .unwrap_or(Value::Null);
    Ok(mcp::rows(&section)?.map(<[Value]>::to_vec))
}

pub(super) fn render_mcp(
    text: &str,
    prior: Option<&[Value]>,
    next: &[Value],
) -> io::Result<String> {
    let prior = prior.map_or_else(Map::new, |rows| {
        Map::from_iter([("servers".into(), json!(rows))])
    });
    let next_map = Map::from_iter([("servers".into(), json!(next))]);
    let rendered = render(text, mcp::NAMESPACE, &prior, &next_map)?;
    if mcp_section(&rendered)?.as_deref() != Some(next) {
        return Err(invalid("MCP settings edit failed round-trip validation"));
    }
    Ok(rendered)
}

fn patch_yaml(
    section: &Mapping,
    prior: &Map<String, Value>,
    next: &Map<String, Value>,
) -> io::Result<()> {
    for key in prior.keys().filter(|key| !next.contains_key(*key)) {
        section.remove(key.as_str());
    }
    for (key, value) in next
        .iter()
        .filter(|(key, value)| prior.get(*key) != Some(*value))
    {
        if let (Some(previous), Some(next), Some(mapping)) = (
            prior.get(key).and_then(Value::as_object),
            value.as_object(),
            section.get_mapping(key.as_str()),
        ) {
            patch_yaml(&mapping, previous, next)?;
            continue;
        }
        match value {
            Value::String(value) => section.set(key.as_str(), value.as_str()),
            Value::Bool(value) => section.set(key.as_str(), *value),
            value => {
                let rendered = format!("value: {value}\n");
                let document = rendered
                    .parse::<Document>()
                    .map_err(|_| invalid("settings value cannot be rendered"))?;
                let node = document
                    .get("value")
                    .ok_or_else(|| invalid("settings value did not render"))?;
                section.set(key.as_str(), node);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn borrowed_settings_reads_observe_valid_edits_and_preserve_the_last_valid_document() {
        use super::*;
        let profile = tempfile::tempdir().unwrap();
        let settings = Settings::open(profile.path(), Selection::new("fixture", "model")).unwrap();
        assert!(settings.read_snapshot(|snapshot| snapshot.action_cards().enabled));
        std::fs::write(
            profile.path().join(FILE),
            "action-cards:\n  enabled: false\n",
        )
        .unwrap();
        assert!(!settings.read_snapshot(|snapshot| snapshot.action_cards().enabled));
        std::fs::write(profile.path().join(FILE), "[invalid").unwrap();
        assert!(!settings.read_snapshot(|snapshot| snapshot.action_cards().enabled));
        std::fs::write(
            profile.path().join(FILE),
            "action-cards:\n  enabled: true\n",
        )
        .unwrap();
        assert!(settings.read_snapshot(|snapshot| snapshot.action_cards().enabled));
    }

    use super::*;

    #[test]
    fn native_plugin_settings_discard_only_retired_upload_preferences() {
        let parse_states = |value: &str| {
            let section = native_plugin_section(&format!(
                "plugins: {{enabled: {{'hydra-native:feedback': false, {value}}}}}"
            ))?;
            native_plugin_states(&section)
        };
        for module in [
            "session-log-deepseek",
            "plugin-package-inventory-deepseek",
            "session-telemetry-otel",
            "otel",
            "desktop-product-telemetry",
            "product-analytics",
        ] {
            for choice in ["true", "false"] {
                let saved = parse_states(&format!("'hydra-native:{module}': {choice}")).unwrap();
                assert_eq!(json!(saved), json!({"hydra-native:feedback": false}));
            }
            assert!(parse_states(&format!("'hydra-native:{module}': 1")).is_err());
        }
        assert!(parse_states("'hydra-native:unknown': true").is_err());
    }

    #[test]
    fn native_plugin_observation_validates_without_publishing_other_profile_sections() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("settings.yaml");
        std::fs::write(&file, "action-cards: {enabled: true}\n").unwrap();
        let settings =
            Settings::open(directory.path(), Selection::new("fixture", "model")).unwrap();
        let prior_text = settings.current.lock().unwrap().text.clone();
        std::fs::write(&file, "action-cards: {enabled: false}\nplugins: {reloadIntervalMs: 50, enabled: {'hydra-native:feedback': false}}\n").unwrap();
        let (states, interval) = settings.native_plugin_reload().unwrap();
        assert_eq!(states["hydra-native:feedback"], false);
        assert_eq!(interval, 50);
        let current = settings.current.lock().unwrap();
        assert_eq!(current.text, prior_text);
        assert!(current.value.action_cards().enabled);
        drop(current);
        std::fs::write(
            &file,
            "action-cards: {enabled: 123}\nplugins: {enabled: {'hydra-native:feedback': false}}\n",
        )
        .unwrap();
        assert!(settings.native_plugin_reload().is_err());
        assert!(
            settings
                .current
                .lock()
                .unwrap()
                .value
                .action_cards()
                .enabled
        );
    }

    #[test]
    fn action_card_preference_defaults_enabled_and_rejects_malformed_configuration() {
        let base = Selection::new("fixture", "model");
        assert!(parse("{}", &base).unwrap().action_cards().enabled);
        assert!(
            !parse("action-cards:\n  enabled: false\n", &base)
                .unwrap()
                .action_cards()
                .enabled
        );
        assert_eq!(
            resolve_namespace("action-cards", &json!({}), &base).unwrap(),
            json!({"enabled":true})
        );
        for raw in [
            json!({"enabled":null}),
            json!({"enabled":"false"}),
            json!({"enabled":0}),
            json!({"unknown":true}),
        ] {
            assert!(resolve_namespace("action-cards", &raw, &base).is_err());
        }
        assert!(matches!(
            Namespace::parse("action-cards"),
            Some(Namespace::ActionCards)
        ));
    }

    #[test]
    fn theme_preferences_validate_the_registered_settings_and_default_to_system() {
        let base = Selection::new("fixture", "model");
        assert!(matches!(
            Namespace::parse("ui-theme"),
            Some(Namespace::Theme)
        ));
        assert_eq!(
            resolve_namespace("ui-theme", &json!({}), &base).unwrap(),
            json!({"preference":"system"})
        );
        for preference in ["light", "dark", "system"] {
            let raw = json!({"preference":preference});
            assert_eq!(resolve_namespace("ui-theme", &raw, &base).unwrap(), raw);
        }
        for raw in [
            json!({"preference":"sepia"}),
            json!({"preference":"Dark"}),
            json!({"preference":false}),
            json!({"preference":null}),
            json!({"unregistered":"dark"}),
        ] {
            assert!(resolve_namespace("ui-theme", &raw, &base).is_err());
        }
    }

    #[test]
    fn account_namespaces_are_distinct_and_auth_headers_are_redacted_in_descriptors() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join(FILE), serde_json::to_string(&json!({
            "deepseek-account":{"requestHeaders":{"x-test-secret":"fixture-secret"},"accountRequestHeaders":{"x-other":"other-secret"}},
            "llm-deepseek-account":{"modelsTimeoutMs":1234,"modelOverrides":{"deepseek-v4-flash":{"name":"Account Flash"}}}
        })).unwrap()).unwrap();
        let settings =
            Settings::open(directory.path(), Selection::new("fixture", "model")).unwrap();
        let snapshot = settings.snapshot();
        assert_eq!(snapshot.deepseek_account_catalog().timeout_ms, 1234.0);
        assert_eq!(
            snapshot.deepseek_account().inference_origin,
            "https://api.deepseek.com"
        );
        let descriptor = settings.descriptor(&snapshot, Namespace::DeepSeekAccountAuth);
        assert!(!descriptor.to_string().contains("fixture-secret"));
        assert!(!descriptor.to_string().contains("other-secret"));
        assert_eq!(
            descriptor["secrets"],
            json!([
                {"path":["requestHeaders","x-test-secret"],"set":true},
                {"path":["accountRequestHeaders","x-other"],"set":true}
            ])
        );
        let route = settings.descriptor(&snapshot, Namespace::DeepSeekAccount);
        let root = &route["schema"]["refs"][route["schema"]["uid"].to_string()];
        assert_eq!(root["type"], "object");
        assert!(root["dict"].get("models").is_none());
        assert!(root["dict"].get("modelOverrides").is_some());
    }

    #[test]
    fn public_settings_descriptors_wrap_only_schema_field_maps() {
        for namespace in Namespace::PUBLIC {
            let schema = namespace.schema();
            let root = &schema["refs"][schema["uid"].to_string()];
            assert_eq!(root["type"], "object", "{}", namespace.name());
            for node in schema["refs"].as_object().unwrap().values() {
                assert!(node.is_object(), "{}", namespace.name());
                assert!(node["type"].is_string(), "{}", namespace.name());
            }
        }
    }

    #[test]
    fn account_provider_reservation_preserves_untouched_legacy_settings() {
        let spec = json!({"api":"openai-completions","baseURL":"http://127.0.0.1:1/v1","models":[{"id":"custom"}]});
        let previous = json!({"providers":{"deepseek-account":spec}})
            .as_object()
            .unwrap()
            .clone();
        assert!(
            validate_provider_edits(&previous, &previous, &["providers"], validate_provider)
                .is_ok()
        );
        assert!(
            validate_provider_edits(&Map::new(), &previous, &["providers"], validate_provider)
                .is_err()
        );
        assert!(provider_view(previous.get("providers"))["providers"]
            .as_object()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn attachment_policy_and_provider_image_limits_resolve_into_request_snapshots() {
        let base = Selection::new("fixture", "model");
        let raw = json!({"attachment-local":{"requestImageMinShrinkFactor":1.25,"requestImageByteHeadroom":0.9,"imageCompressionConcurrency":4},
            "llm-pi-ai":{"providers":{"vision":{"api":"openai-completions","baseURL":"http://127.0.0.1:1/v1","maxRequestImages":3,"requestImagePixelBudget":262144,"models":[{"id":"vision","input":["text","image"]}]}}}});
        let snapshot = composition_snapshot(raw.as_object().unwrap(), &base).unwrap();
        let policy = snapshot.request_image();
        assert_eq!(policy.request_image_min_shrink_factor, 1.25);
        assert_eq!(policy.request_image_byte_headroom, 0.9);
        assert_eq!(policy.image_compression_concurrency, 4);
        assert_eq!(
            snapshot.provider_settings()["providers"]["vision"]["maxRequestImages"],
            3
        );
        assert!(Namespace::PUBLIC.contains(&Namespace::RequestImage));
        for raw in [
            json!({"requestImageMinShrinkFactor":1}),
            json!({"requestImageByteHeadroom":0}),
            json!({"imageCompressionConcurrency":9}),
        ] {
            assert!(resolve_namespace("attachment-local", &raw, &base).is_err());
        }
        let invalid = json!({"providers":{"vision":{"api":"openai-completions","baseURL":"http://127.0.0.1:1/v1","requestImageBudgetCount":0,"models":[{"id":"vision"}]}}});
        let deferred = resolve_namespace("llm-pi-ai", &invalid, &base).unwrap();
        assert_eq!(deferred, invalid);
        assert!(validate_provider("vision", &deferred["providers"]["vision"]).is_err());
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join(FILE), "{}\n").unwrap();
        let settings = Settings::open(directory.path(), base).unwrap();
        assert!(settings
            .write(
                Namespace::Providers,
                Edit::Replace(invalid.as_object().unwrap().clone()),
                None
            )
            .is_err());
        assert_eq!(
            std::fs::read_to_string(directory.path().join(FILE)).unwrap(),
            "{}\n"
        );
        assert!(settings.snapshot().provider_settings()["providers"]
            .as_object()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn attachment_policy_changes_advance_the_live_settings_revision() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join(FILE), "{}\n").unwrap();
        let settings =
            Settings::open(directory.path(), Selection::new("fixture", "model")).unwrap();
        let (snapshot, changed) = settings
            .write(
                Namespace::RequestImage,
                Edit::Merge(Map::from_iter([(
                    "requestImageByteHeadroom".into(),
                    json!(0.9),
                )])),
                Some(0.0),
            )
            .unwrap_or_else(|_| panic!("valid attachment policy edit"));
        assert!(changed);
        assert_eq!(snapshot.request_image().request_image_byte_headroom, 0.9);
        assert_eq!(snapshot.request_image.revision, 1);
        let stale = settings.write(
            Namespace::RequestImage,
            Edit::Merge(Map::from_iter([(
                "requestImageByteHeadroom".into(),
                json!(0.8),
            )])),
            Some(0.0),
        );
        assert!(matches!(stale, Err(WriteError::Conflict { actual: 1, .. })));
        assert_eq!(
            settings
                .snapshot()
                .request_image()
                .request_image_byte_headroom,
            0.9
        );
    }

    #[test]
    fn dedicated_deepseek_settings_normalize_the_prior_inline_budget_before_defaults() {
        let base = Selection::new("fixture", "model");
        let raw = json!({"llm-deepseek":{"maxRequestImageBytes":100}});
        let snapshot = composition_snapshot(raw.as_object().unwrap(), &base).unwrap();
        assert_eq!(
            snapshot.deepseek().inline_image_budget().max_bytes,
            Some(100)
        );
        assert_eq!(
            snapshot.deepseek().image_budgets().files.max_bytes,
            Some(134217728)
        );
        assert_eq!(snapshot.deepseek().files_policy.upload_concurrency, 3);
    }

    #[test]
    fn team_settings_are_host_owned_and_validate_before_snapshot_publication() {
        let base = Selection::new("fixture", "model");
        let defaults = parse("{}", &base).unwrap().agent_team();
        assert_eq!(defaults.max_tasks, 256);
        assert!(!defaults.default_enabled);
        let snapshot = parse(
            r#"{"agent-team":{"maxTasks":7,"defaultEnabled":true}}"#,
            &base,
        )
        .unwrap();
        assert_eq!(snapshot.agent_team().max_tasks, 7);
        assert!(snapshot.agent_team().default_enabled);
        assert!(Namespace::PUBLIC.contains(&Namespace::AgentTeam));
        for raw in [
            json!({"maxTasks":0}),
            json!({"defaultEnabled":"yes"}),
            json!({"interrupt":false}),
        ] {
            assert!(resolve_namespace("agent-team", &raw, &base).is_err());
        }
    }

    #[test]
    fn decision_settings_are_public_and_keep_exact_routes_after_profile_reload() {
        let base = Selection::new("fixture", "model");
        assert!(Namespace::PUBLIC.contains(&Namespace::Decisions));
        assert!(Namespace::PUBLIC.contains(&Namespace::Jev));
        let initial = parse("", &base).unwrap();
        assert!(!initial.decisions().enabled);
        assert_eq!(initial.decisions().timeout_ms, 30_000);
        assert_eq!(initial.jev().api_key_env, "JEV_API_KEY");
        let saved = parse("browser-decisions: {enabled: true, provider: other, model: model}\njev: {apiKeyEnv: OWN_JEV_KEY}", &base).unwrap();
        assert!(saved.decisions().enabled);
        assert_eq!(saved.decisions().provider, "other");
        assert_eq!(saved.decisions().model, "model");
        assert_eq!(saved.jev().api_key_env, "OWN_JEV_KEY");
        let projected = composition_snapshot(&saved.composition_sections(), &base).unwrap();
        assert_eq!(projected.decisions(), saved.decisions());
        assert_eq!(projected.jev(), saved.jev());
        for raw in [
            json!({"provider":"other"}),
            json!({"timeoutMs":0}),
            json!({"unknown":true}),
        ] {
            assert!(resolve_namespace("browser-decisions", &raw, &base).is_err());
        }
        assert!(
            resolve_namespace("jev", &json!({"baseURL":"https://other.example"}), &base).is_err()
        );
    }

    #[test]
    fn optional_consumer_namespaces_validate_privately_and_capture_agent_bounds() {
        let base = Selection::new("fixture", "model");
        let public_names = Namespace::PUBLIC.map(|namespace| namespace.name());
        assert_eq!(public_names.len(), 58);
        assert_eq!(
            public_names
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            public_names.len()
        );
        for namespace in [
            Namespace::VersionTools,
            Namespace::Knowledge,
            Namespace::MediaTools,
            Namespace::OfficeTools,
            Namespace::OfficeKit,
        ] {
            assert!(!Namespace::PUBLIC.contains(&namespace));
            assert!(Namespace::parse(namespace.name()).is_none());
            assert_eq!(
                resolve_namespace(namespace.name(), &json!({}), &base).unwrap(),
                namespace.base(&base)
            );
            assert!(
                resolve_namespace(namespace.name(), &json!({"unknownField":true}), &base).is_err()
            );
        }
        let sections = Map::from_iter([(
            super::super::version_tools::NAMESPACE.into(),
            json!({"maxReferenceBytes":256,"catalogPageSize":1}),
        )]);
        let snapshot = composition_snapshot(&sections, &base).unwrap();
        assert_eq!(snapshot.version_tools().max_reference_bytes, 256);
        assert_eq!(snapshot.version_tools().catalog_page_size, 1);
        let _ = snapshot.knowledge();
        let _ = snapshot.media();
        assert_eq!(
            snapshot.composition_sections()[super::super::version_tools::NAMESPACE],
            sections[super::super::version_tools::NAMESPACE]
        );
    }

    #[test]
    fn device_hub_settings_are_private_and_validated_before_startup() {
        let base = Selection::new("fixture", "model");
        assert!(Namespace::recognized("device-hub"));
        assert!(Namespace::parse("device-hub").is_none());
        let text = json!({"device-hub":{"maxDevices":8,"browserProfileRecognition":false}});
        let snapshot = parse(&text.to_string(), &base).unwrap();
        assert_eq!(snapshot.device_hub().max_devices, 8);
        assert!(!snapshot.device_hub().browser_profile_recognition);
        assert_eq!(
            snapshot.composition_sections()["device-hub"],
            text["device-hub"]
        );
        for invalid in [
            json!({"maxDevices":0}),
            json!({"pollIntervalMs":0}),
            json!({"sessionIdleTimeoutMs":0}),
            json!({"maxSessions":0}),
            json!({"browserProfileRecognition":"false"}),
            json!({"unknownField":true}),
        ] {
            assert!(resolve_namespace("device-hub", &invalid, &base).is_err());
        }
    }

    #[test]
    fn cli_account_config_is_private_and_validated_before_startup() {
        let base = Selection::new("fixture", "model");
        assert!(Namespace::recognized("cli-accounts"));
        assert!(Namespace::parse("cli-accounts").is_none());
        let text = json!({"cli-accounts":{"commandTimeoutMs":123}});
        let snapshot = parse(&text.to_string(), &base).unwrap();
        assert_eq!(snapshot.cli_accounts().command_timeout_ms, 123);
        assert_eq!(
            snapshot.composition_sections()["cli-accounts"],
            text["cli-accounts"]
        );
        assert!(parse("cli-accounts: {commandTimeoutMs: 0}", &base).is_err());
    }

    #[test]
    fn mcp_connector_config_is_private_and_validated_before_startup() {
        let base = Selection::new("fixture", "model");
        assert!(Namespace::recognized("mcp-connectors"));
        assert!(Namespace::parse("mcp-connectors").is_none());
        let empty = parse("{}", &base).unwrap();
        let _ = empty.mcp_connectors();
        assert_eq!(empty.composition_sections()["mcp-connectors"], json!({}));
        let text = json!({"mcp-connectors":{"linear":{},"notion":{"toolLoading":"eager"}}});
        let snapshot = parse(&text.to_string(), &base).unwrap();
        let _ = snapshot.mcp_connectors();
        assert_eq!(
            snapshot.composition_sections()["mcp-connectors"],
            text["mcp-connectors"]
        );
        for invalid in [
            json!({"linear":{"toolLoading":"invalid"}}),
            json!({"notion":{"url":7}}),
            json!({"other":{}}),
            json!({"linear":null}),
        ] {
            assert!(parse(&json!({"mcp-connectors":invalid}).to_string(), &base).is_err());
        }
    }

    #[test]
    fn deepseek_chat_import_settings_are_private_and_validated_before_startup() {
        let base = Selection::new("fixture", "model");
        assert!(Namespace::recognized("deepseek-chat-import"));
        assert!(Namespace::parse("deepseek-chat-import").is_none());
        let text = json!({"deepseek-chat-import":{"maxSessions":8}});
        let snapshot = parse(&text.to_string(), &base).unwrap();
        let _ = snapshot.deepseek_import();
        assert_eq!(
            snapshot.composition_sections()["deepseek-chat-import"],
            text["deepseek-chat-import"]
        );
        let mut observed = Observed {
            text: text.to_string(),
            value: snapshot,
        };
        observed
            .refresh(
                json!({"deepseek-chat-import":{"maxSessions":9}}).to_string(),
                &base,
            )
            .unwrap();
        assert_eq!(observed.value.deepseek_import.revision, 1);
        for invalid in [
            json!({"maxSessions":0}),
            json!({"maxUploadBytes":0}),
            json!({"maxEntryBytes":0}),
            json!({"maxTitleBytes":0}),
            json!({"unknownField":true}),
        ] {
            assert!(resolve_namespace("deepseek-chat-import", &invalid, &base).is_err());
        }
    }

    #[test]
    fn document_tool_settings_preserve_explicit_fields_and_track_section_revisions() {
        let base = Selection::new("fixture", "model");
        let mut observed = Observed {
            text: String::new(),
            value: parse("", &base).unwrap(),
        };
        let namespace = Namespace::OfficeTools;
        assert_eq!(namespace.name(), "tool-document");
        assert!(observed.value.composition_sections()[namespace.name()]
            .as_object()
            .unwrap()
            .is_empty());
        let first =
            json!({"tool-document":{"activationSkills":["office","workbook"],"maxImages":3}});
        observed.refresh(first.to_string(), &base).unwrap();
        assert_eq!(observed.value.office_tools().max_images, 3);
        assert_eq!(
            observed.value.office_tools().activation_skills,
            ["office", "workbook"]
        );
        assert_eq!(
            observed.value.composition_sections()[namespace.name()],
            first[namespace.name()]
        );
        let revision = observed.value.section(namespace).revision;
        observed.refresh(first.to_string(), &base).unwrap();
        assert_eq!(observed.value.section(namespace).revision, revision);
        observed
            .refresh(json!({"tool-document":{"maxImages":4}}).to_string(), &base)
            .unwrap();
        assert_eq!(observed.value.office_tools().max_images, 4);
        assert!(observed.value.section(namespace).revision > revision);
        for invalid in [
            json!({"maxImages":0}),
            json!({"activationSkills":[]}),
            json!({"source":"private-deployment-path"}),
        ] {
            assert!(resolve_namespace(namespace.name(), &invalid, &base).is_err());
        }
    }

    #[test]
    fn composition_resolution_uses_private_namespace_validators() {
        let base = Selection::new("fixture", "model");
        assert!(resolve_namespace("web-formatter", &json!({}), &base).is_ok());
        for (name, raw) in [
            ("unknown", json!({"credential":"private-value"})),
            ("tool-todo", json!("private-value")),
            (
                "tool-todo",
                json!({"allowParallelInProgress":"private-value"}),
            ),
        ] {
            let error = resolve_namespace(name, &raw, &base).unwrap_err();
            assert!(!error.to_string().contains("private-value"));
        }
    }

    #[test]
    fn composition_validates_configured_subagent_aliases_together() {
        let base = Selection::new("fixture", "model");
        let mut sections = json!({
            "subagent-spawn-in-process":{"providerName":"worker"},
            "subagent-fork-in-process":{"providerName":"checkout"},
            "tool-subagent":{"provider":"worker"},
            "tool-subagent-fork":{"provider":"checkout"},
            "tool-todo":{"allowParallelInProgress":true}
        })
        .as_object()
        .unwrap()
        .clone();
        validate_composition_settings(&sections, &base).unwrap();
        let snapshot = parse(&serde_json::to_string(&sections).unwrap(), &base).unwrap();
        assert!(snapshot.todo().allow_parallel_in_progress);
        assert!(!snapshot.subagents().limits.capped());
        assert_eq!(snapshot.subagents().providers.spawn, "worker");
        sections.insert("tool-subagent".into(), json!({"provider":"missing"}));
        assert!(validate_composition_settings(&sections, &base).is_err());
        sections.insert("tool-subagent".into(), json!({"provider":"worker"}));
        sections.insert(
            "subagent-fork-in-process".into(),
            json!({"providerName":"worker"}),
        );
        assert!(validate_composition_settings(&sections, &base).is_err());
    }

    #[test]
    fn new_namespace_revisions_follow_raw_section_changes() {
        let base = Selection::new("fixture", "model");
        let mut observed = Observed {
            text: String::new(),
            value: parse("", &base).unwrap(),
        };
        let text = json!({
            "tool-todo":{"allowParallelInProgress":true},
            "subagent":{"maxActivePerTree":4,"maxChildrenPerTree":8},
            "subagent-spawn-in-process":{"providerName":"worker"},
            "tool-subagent":{"provider":"worker"}
        })
        .to_string();
        observed.refresh(text.clone(), &base).unwrap();
        assert_eq!(observed.value.tool_todo.revision, 1);
        assert_eq!(observed.value.subagent.revision, 1);
        assert_eq!(observed.value.subagent_spawn.revision, 1);
        assert_eq!(observed.value.subagent_fork.revision, 0);
        observed.refresh(text, &base).unwrap();
        assert_eq!(observed.value.tool_todo.revision, 1);
    }

    #[test]
    fn conversation_settings_validate_owned_fields_and_resolve_defaults() {
        let base = Selection::new("fixture", "model");
        let snapshot = parse("", &base).unwrap();
        assert!(!snapshot.plan().section.is_empty());
        assert_eq!(snapshot.message_feedback().max_note_bytes, 8192);
        assert_eq!(snapshot.session_export_compression_level(), 6);
        assert_eq!(snapshot.session_export_max_concurrent(), 4);
        for (name, value) in [
            ("plan-mode", json!({"section":" "})),
            (
                "plan-mode",
                json!({"section":"Plan carefully.","unknown":true}),
            ),
            ("message-feedback", json!({"maxNoteBytes":0})),
            ("message-feedback", json!({"maxNoteBytes":1.5})),
            (
                "message-feedback",
                json!({"maxNoteBytes":64,"unknown":true}),
            ),
            ("api-proxy", json!({"sessionExportCompressionLevel":-1})),
            ("api-proxy", json!({"sessionExportCompressionLevel":10})),
            ("api-proxy", json!({"sessionExportCompressionLevel":1.5})),
            ("api-proxy", json!({"sessionExportCompressionLevel":"6"})),
            ("api-proxy", json!({"sessionExportMaxConcurrent":0})),
            ("api-proxy", json!({"sessionExportMaxConcurrent":65})),
            ("api-proxy", json!({"sessionExportMaxConcurrent":1.5})),
        ] {
            assert!(
                resolve_namespace(name, &value, &base).is_err(),
                "{name}: {value}"
            );
        }
        for level in [0, 9] {
            let snapshot = parse(
                &json!({"api-proxy":{"sessionExportCompressionLevel":level}}).to_string(),
                &base,
            )
            .unwrap();
            assert_eq!(snapshot.session_export_compression_level(), level);
        }
    }

    #[test]
    fn conversation_settings_preserve_unowned_proxy_data_and_track_revisions() {
        let profile = tempfile::tempdir().unwrap();
        let text = "# retained proxy settings\napi-proxy:\n  sessionExportCompressionLevel: 0\n  workspaceFilePollIntervalMs: 750\n  workspaceFileMaxBytes: 4096\n  customOption: retained\nplan-mode:\n  section: Explore first.\nmessage-feedback:\n  maxNoteBytes: 64\n";
        std::fs::write(profile.path().join(FILE), text).unwrap();
        let settings = Settings::open(profile.path(), Selection::new("fixture", "model")).unwrap();
        let snapshot = settings.snapshot();
        let descriptor = settings.descriptor(&snapshot, Namespace::ApiProxy);
        assert_eq!(
            descriptor["user"],
            json!({"sessionExportCompressionLevel":0,"workspaceFilePollIntervalMs":750,"workspaceFileMaxBytes":4096})
        );
        let mut expected = super::super::workspace_files::Config::defaults();
        expected.as_object_mut().unwrap().extend(Map::from_iter([
            ("sessionExportCompressionLevel".into(), json!(0)),
            ("sessionExportMaxConcurrent".into(), json!(4)),
            ("workspaceFilePollIntervalMs".into(), json!(750)),
            ("workspaceFileMaxBytes".into(), json!(4096)),
        ]));
        assert_eq!(descriptor["value"], expected);
        assert_eq!(snapshot.plan().section, "Explore first.");
        assert_eq!(snapshot.message_feedback().max_note_bytes, 64);
        let (updated, changed) = settings
            .write(
                Namespace::ApiProxy,
                Edit::Merge(Map::from_iter([(
                    "sessionExportCompressionLevel".into(),
                    json!(9),
                )])),
                None,
            )
            .unwrap_or_else(|_| panic!("valid compression edit failed"));
        assert!(changed);
        assert_eq!(updated.api_proxy.revision, 1);
        assert_eq!(updated.session_export_compression_level(), 9);
        assert_eq!(updated.workspace_file_observation().poll_interval_ms, 750);
        assert_eq!(updated.api_proxy.value["workspaceFileMaxBytes"], 4096);
        assert_eq!(updated.api_proxy.raw["customOption"], "retained");
        assert_eq!(updated.plan.revision, 0);
        assert!(std::fs::read_to_string(profile.path().join(FILE))
            .unwrap()
            .contains("# retained proxy settings"));
        let denied = settings.write(
            Namespace::ApiProxy,
            Edit::Merge(Map::from_iter([("customOption".into(), json!("changed"))])),
            None,
        );
        assert!(denied.is_err());
        assert_eq!(
            settings.snapshot().api_proxy.raw["customOption"],
            "retained"
        );
        let denied = settings.write(
            Namespace::ApiProxy,
            Edit::Merge(Map::from_iter([("workspaceFileMaxBytes".into(), json!(0))])),
            None,
        );
        assert!(denied.is_err());
        assert_eq!(
            settings.snapshot().api_proxy.value["workspaceFileMaxBytes"],
            4096
        );
        let (plan, changed) = settings
            .write(
                Namespace::Plan,
                Edit::Merge(Map::from_iter([(
                    "section".into(),
                    json!("Explore and verify."),
                )])),
                None,
            )
            .unwrap_or_else(|_| panic!("valid Plan edit failed"));
        assert!(changed);
        assert_eq!(plan.plan.revision, 1);
        assert_eq!(plan.message_feedback.revision, 0);
        assert_eq!(plan.api_proxy.revision, 1);
    }
}
