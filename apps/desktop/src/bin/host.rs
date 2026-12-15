//! Native Host preview for validating startup and serving the packaged Web UI.

#[path = "../host_account_pool.rs"]
mod account_pool;
#[path = "../host_accounts.rs"]
mod accounts;
#[path = "../host_acp.rs"]
mod acp;
#[path = "../host_agent_presets.rs"]
mod agent_presets;
#[path = "../host_agent_team.rs"]
mod agent_team;
#[path = "../host_agent_team_tools.rs"]
mod agent_team_tools;
#[path = "../host_anthropic.rs"]
mod anthropic;
#[path = "../host_ask_user_config.rs"]
mod ask_user_config;
#[path = "../host_attachments.rs"]
mod attachments;
#[path = "../host_authorization.rs"]
mod authorization;
#[path = "../host_browser.rs"]
mod browser;
#[path = "../host_browser_pipe.rs"]
mod browser_pipe;
#[path = "../host_call_log.rs"]
mod call_log;
#[path = "../host_catalog.rs"]
mod catalog;
#[path = "../host_device_hub.rs"]
mod device_hub;
#[path = "../host_device_hub_http.rs"]
mod device_hub_http;
#[path = "../host_chat.rs"]
mod chat;
#[path = "../host_chatgpt.rs"]
mod chatgpt;
#[path = "../host_cli.rs"]
mod cli;
#[path = "../host_cli_account_config.rs"]
mod cli_account_config;
#[path = "../host_cli_account_executor.rs"]
mod cli_account_executor;
#[path = "../host_cli_accounts.rs"]
mod cli_accounts;
#[path = "../host_creation_bundle_artifact.rs"]
mod creation_bundle_artifact;
#[path = "../host_creation_bundle_entries.rs"]
mod creation_bundle_entries;
#[path = "../host_creation_bundle_manifest.rs"]
mod creation_bundle_manifest;
#[path = "../host_creation_bundle_stage.rs"]
mod creation_bundle_stage;
#[path = "../host_creation_bundle_write.rs"]
mod creation_bundle_write;
#[path = "../host_creation_client.rs"]
mod creation_client;
#[path = "../host_creation_client_entry.rs"]
mod creation_client_entry;
#[path = "../host_creation_card.rs"]
mod creation_card;
#[path = "../host_local_watch_http.rs"]
mod local_watch_http;
#[path = "../host_web_auth.rs"]
mod web_auth;
#[path = "../host_web_auth_api.rs"]
mod web_auth_api;
#[path = "../host_web_auth_http.rs"]
mod web_auth_http;
#[path = "../host_web_tls.rs"]
mod web_tls;
#[path = "../host_remote_invite.rs"]
mod remote_invite;
#[path = "../host_remote_pairing_http.rs"]
mod remote_pairing_http;
#[path = "../host_remote_pairings.rs"]
mod remote_pairings;
#[path = "../host_remote_tickets.rs"]
mod remote_tickets;
#[path = "../host_remote_access.rs"]
mod remote_access;
#[path = "../host_remote_access_http.rs"]
mod remote_access_http;
#[path = "../host_remote_access_shares.rs"]
mod remote_access_shares;
#[path = "../host_remote_access_stream.rs"]
mod remote_access_stream;
#[path = "../host_client_bundle_revisions.rs"]
mod client_bundle_revisions;
#[path = "../host_plugin_graph_http.rs"]
mod plugin_graph_http;
#[path = "../host_feishu_account.rs"]
mod feishu_account;
#[path = "../host_feishu_install.rs"]
mod feishu_install;
#[path = "../host_wecom_account.rs"]
mod wecom_account;
#[path = "../host_wecom_guides.rs"]
mod wecom_guides;
#[path = "../host_code.rs"]
mod code;
#[path = "../host_code_images.rs"]
mod code_images;
#[path = "../host_codex.rs"]
mod codex;
#[path = "../host_compaction.rs"]
mod compaction;
#[path = "../host_compat.rs"]
mod compat;
#[path = "../host_composition.rs"]
mod composition;
#[path = "../host_composition_runtime.rs"]
mod composition_runtime;
#[path = "../host_context.rs"]
mod context;
#[path = "../host_cordis_tools.rs"]
mod cordis_tools;
#[path = "../host_credentials.rs"]
mod credentials;
#[path = "../host_deepseek.rs"]
mod deepseek;
#[path = "../host_deepseek_account_catalog.rs"]
mod deepseek_account_catalog;
#[path = "../host_deepseek_api_extensions.rs"]
mod deepseek_api_extensions;
#[path = "../host_deepseek_files.rs"]
mod deepseek_files;
#[path = "../host_deepseek_import.rs"]
mod deepseek_import;
#[path = "../host_deepseek_import_archive.rs"]
mod deepseek_import_archive;
#[path = "../host_deepseek_import_convert.rs"]
mod deepseek_import_convert;
#[path = "../host_deepseek_import_http.rs"]
mod deepseek_import_http;
#[path = "../host_deepseek_messages.rs"]
mod deepseek_messages;
#[path = "../host_deepseek_messages_stream.rs"]
mod deepseek_messages_stream;
#[path = "../host_deepseek_timeline.rs"]
mod deepseek_timeline;
#[path = "../host_deepseek_tool_updates.rs"]
mod deepseek_tool_updates;
#[path = "../host_deliverables.rs"]
mod deliverables;
#[path = "../host_deliverables_open.rs"]
mod deliverables_open;
#[path = "../host_discovery.rs"]
mod discovery;
#[path = "../host_documents.rs"]
mod documents;
#[path = "../host_downlink.rs"]
mod downlink;
#[path = "../host_external.rs"]
mod external;
#[path = "../host_external_policy.rs"]
mod external_policy;
#[path = "../host_file_store.rs"]
mod file_store;
#[path = "../host_fs.rs"]
mod fs_tools;
#[path = "../host_gemini_web_auth.rs"]
mod gemini_web_auth;
#[path = "../host_git_review.rs"]
mod git_review;
#[path = "../host_goal_tools.rs"]
mod goal_tools;
#[path = "../host_goals.rs"]
mod goals;
#[path = "../host_headless.rs"]
mod headless;
#[path = "../host_host_actions.rs"]
mod host_actions;
#[path = "../host_image_access.rs"]
mod image_access;
#[path = "../host_image_codec.rs"]
mod image_codec;
#[path = "../host_image_normalization.rs"]
mod image_normalization;
#[path = "../host_image_offload.rs"]
mod image_offload;
#[path = "../host_hooks.rs"]
mod hooks;
#[path = "../host_user_hooks.rs"]
mod user_hooks;
#[path = "../host_imported.rs"]
mod imported;
#[path = "../host_imported_content.rs"]
mod imported_content;
#[path = "../host_marketplace.rs"]
mod marketplace;
#[path = "../host_marketplace_git.rs"]
mod marketplace_git;
#[path = "../host_inbox.rs"]
mod inbox;
#[path = "../host_inspection.rs"]
mod inspection;
#[path = "../host_instruction_context.rs"]
mod instruction_context;
#[path = "../host_jobs.rs"]
mod jobs;
#[path = "../host_jsonrpc.rs"]
mod jsonrpc;
#[path = "../host_knowledge.rs"]
mod knowledge;
#[path = "../host_mcp.rs"]
mod mcp;
#[path = "../host_mcp_config.rs"]
mod mcp_config;
#[path = "../host_mcp_connectors.rs"]
mod mcp_connectors;
#[path = "../host_mcp_resources.rs"]
mod mcp_resources;
#[path = "../host_mcp_result.rs"]
mod mcp_result;
#[path = "../host_media.rs"]
mod media;
#[path = "../host_media_gemini_web.rs"]
mod media_gemini_web;
#[path = "../host_media_presentation.rs"]
mod media_presentation;
#[path = "../host_media_routes.rs"]
mod media_routes;
#[path = "../host_migration.rs"]
mod migration;
#[path = "../host_migration_yaml.rs"]
mod migration_yaml;
#[path = "../host_model.rs"]
mod model;
#[path = "../host_model_sse.rs"]
mod model_sse;
#[path = "../host_model_defaults.rs"]
mod model_defaults;
#[path = "../host_model_failure.rs"]
mod model_failure;
#[path = "../host_native_plugins.rs"]
mod native_plugins;
#[path = "../host_office_config.rs"]
mod office_config;
#[path = "../host_office_engine.rs"]
mod office_engine;
#[path = "../host_office_poppler.rs"]
mod office_poppler;
#[path = "../host_office_skill.rs"]
mod office_skill;
#[path = "../host_office_storage.rs"]
mod office_storage;
#[path = "../host_office_tools.rs"]
mod office_tools;
#[path = "../host_native_surfaces.rs"]
mod native_surfaces;
#[path = "../host_oauth_chatgpt.rs"]
mod oauth_chatgpt;
#[path = "../host_persistent_shell.rs"]
mod persistent_shell;
#[path = "../host_persona.rs"]
mod persona;
#[path = "../host_personalization.rs"]
mod personalization;
#[path = "../host_pi_ai_image_policy.rs"]
mod pi_ai_image_policy;
#[path = "../host_pi_ai_images.rs"]
mod pi_ai_images;
#[path = "../host_plugin_bundles.rs"]
mod plugin_bundles;
#[path = "../host_policy.rs"]
mod policy;
#[path = "../host_process.rs"]
mod process;
#[path = "../host_profile.rs"]
mod profile;
#[path = "../host_profile_format.rs"]
mod profile_format;
#[path = "../host_profile_inspect.rs"]
mod profile_inspect;
#[path = "../host_provider_auth.rs"]
mod provider_auth;
#[path = "../host_mutations.rs"]
mod mutations;
#[path = "../host_pruner.rs"]
mod pruner;
#[path = "../host_reasoning.rs"]
mod reasoning;
#[path = "../host_repeat_guard.rs"]
mod repeat_guard;
#[path = "../host_request_image.rs"]
mod request_image;
#[path = "../host_responses.rs"]
mod responses;
#[path = "../host_retry.rs"]
mod retry;
#[path = "../host_review.rs"]
mod review;
#[path = "../host_sandbox.rs"]
mod sandbox;
#[path = "../host_schedule_config.rs"]
mod schedule_config;
#[path = "../host_schedule_store.rs"]
mod schedule_store;
#[path = "../host_schedule_timing.rs"]
mod schedule_timing;
#[path = "../host_schedule_tools.rs"]
mod schedule_tools;
#[path = "../host_service_tier.rs"]
mod service_tier;
#[path = "../host_session_branches.rs"]
mod session_branches;
#[path = "../host_session_control.rs"]
mod session_control;
#[path = "../host_action_card_fence.rs"]
mod action_card_fence;
#[path = "../host_action_card_plugins.rs"]
mod action_card_plugins;
#[path = "../host_action_cards.rs"]
mod action_cards;
#[path = "../host_session_events.rs"]
mod session_events;
#[path = "../host_session_export.rs"]
mod session_export;
#[path = "../host_session_log.rs"]
mod session_log;
#[cfg(windows)]
#[path = "../host_shared_texture.rs"]
mod shared_texture;
#[cfg(windows)]
#[path = "../host_shared_texture_smoke.rs"]
mod shared_texture_smoke;
#[path = "../host_session_queries.rs"]
mod session_queries;
#[path = "../host_sessions.rs"]
mod sessions;
#[path = "../host_settings_document.rs"]
mod settings_document;
#[path = "../host_shell.rs"]
mod shell;
#[path = "../host_shell_presentation.rs"]
mod shell_presentation;
#[path = "../host_shell_sandbox.rs"]
mod shell_sandbox;
#[path = "../host_skills.rs"]
mod skills;
#[path = "../host_stdio.rs"]
mod stdio;
#[path = "../host_subagents.rs"]
mod subagents;
#[path = "../host_decision_config.rs"]
mod decision_config;
#[path = "../host_suggestions.rs"]
mod suggestions;
#[path = "../host_time_context.rs"]
mod time_context;
#[path = "../host_latest_reminder.rs"]
mod latest_reminder;
#[path = "../host_time_zones.rs"]
mod time_zones;
#[path = "../host_title_llm.rs"]
mod title_llm;
#[path = "../host_titles.rs"]
mod titles;
#[path = "../host_todo.rs"]
mod todo;
#[path = "../host_token_meter.rs"]
mod token_meter;
#[path = "../host_tools.rs"]
mod tools;
#[path = "../host_user_question_projection.rs"]
mod user_question_projection;
#[path = "../host_usage.rs"]
mod usage;
#[path = "../host_version_tools.rs"]
mod version_tools;
#[path = "../host_wasm.rs"]
mod wasm;
#[path = "../host_web.rs"]
mod web;
#[path = "../host_workflow_contract.rs"]
mod workflow_contract;
#[path = "../host_lsp.rs"]
mod lsp;
#[path = "../host_lsp_stdio.rs"]
mod lsp_stdio;
#[path = "../host_ralph.rs"]
mod ralph;
#[path = "../host_research.rs"]
mod research;
#[path = "../host_workflow_projection.rs"]
mod workflow_projection;
#[path = "../host_workflow_structured.rs"]
mod workflow_structured;
#[path = "../host_workflow_worker.rs"]
mod workflow_worker;
#[path = "../host_workspace.rs"]
mod workspace;
#[path = "../host_workspace_files.rs"]
mod workspace_files;
#[path = "../host_workspace_file_content.rs"]
mod workspace_file_content;
#[path = "../host_workspace_file_directory.rs"]
mod workspace_file_directory;
#[path = "../host_workspace_file_search.rs"]
mod workspace_file_search;
#[path = "../host_workspace_dependencies.rs"]
mod workspace_dependencies;
#[path = "../host_workspace_dependencies_install.rs"]
mod workspace_dependencies_install;
#[path = "../host_workspace_dependencies_tool.rs"]
mod workspace_dependencies_tool;
#[path = "../host_workspace_config.rs"]
mod workspace_config;
#[path = "../host_working_directory.rs"]
mod working_directory;

mod vocabulary {
    include!(concat!(env!("OUT_DIR"), "/host_vocabulary.rs"));
}

use cap_std::{ambient_authority, fs::Dir};
use chat::agent_team_runtime::Rpc as AgentTeamRpc;
use chat::feedback_runtime::MessageOperation;
use chat::schedule_runtime::Rpc as ScheduleRpc;
use http_body_util::{combinators::UnsyncBoxBody, BodyExt, Full, LengthLimitError, Limited};
use hyper::{
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
    http::uri::Authority,
    server::conn::http1,
    service::service_fn,
    Method, Request, Response, StatusCode,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    env,
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};
use tokio::{
    net::TcpListener,
    sync::{oneshot, Semaphore},
    task::JoinSet,
};

type HostBody = UnsyncBoxBody<Bytes, io::Error>;

struct Host {
    authorities: Vec<Authority>,
    instance: Option<HeaderValue>,
    dist: Dir,
    index: Arc<native_surfaces::Document>,
    description: Value,
    profile: Option<PathBuf>,
    chat: Option<Arc<chat::Chat>>,
    prompt_buffer: Arc<Semaphore>,
    workspace_files: Arc<workspace_files::Runtime>,
    actions: host_actions::HostActions,
    inspection: Arc<inspection::Inspection>,
    device_hub: Option<device_hub::Hub>,
    authentication: Option<Arc<web_auth::Auth>>,
    remote_access: remote_access::Registry,
    session_shares: Option<remote_access_shares::Shares>,
    invitations: Option<remote_invite::Invitations>,
    pairings: Option<remote_pairing_http::PairingRoutes>,
    secure: bool,
}

#[derive(Clone, Copy)]
enum RpcMethod {
    DynamicInventory,
    SyncInspectManifest,
    Inspection(&'static str),
    DescribeHost,
    DeepSeekChatImportLimits,
    ConnectorAccounts(cli_accounts::Method),
    PickDirectory,
    ListDirectory,
    CreateDirectory,
    OpenPath,
    ListWorkspaces,
    CreateWorkspace,
    RenameWorkspace,
    DeleteWorkspace,
    MoveWorkspace,
    MoveWorkspaceSession,
    ArchiveSession,
    UnarchiveSession,
    ListSessions,
    SearchSessions,
    DeleteSession,
    SessionSuggestions,
    ForkSession,
    ReviseSession,
    SelectVersion,
    Subagent(subagents::Rpc),
    SessionHistory,
    SessionWorkingDirectory,
    SetSessionWorkingDirectory,
    AnswerContinuedQuestion,
    SessionAttachment,
    CreateSession,
    PromptSession,
    UpdateQueue,
    CancelSession,
    SessionModels,
    SelectModel,
    RenameSession,
    LlmModels,
    LlmProviders,
    DiscoverModels,
    DescribeSettings,
    OpenSettingsDocument,
    ReadInstructions,
    WriteInstructions,
    ListMemories,
    RemoveMemory,
    UpdateSettings,
    ReplaceSettings,
    MutateSettings,
    DescribeCredentials,
    SetCredential,
    UnsetCredential,
    WorkspaceStatus,
    SetWorkspaceTrust,
    ReviewList,
    ReviewKeep,
    ReviewUndo,
    ReviewWorkspace,
    ListCommands,
    ExecuteCommand,
    ListSkills,
    ListAgentPresets,
    ReadAgentPreset,
    SelectAgentPreset,
    CopyAgentPreset,
    OpenAgentPreset,
    RemoveAgentPreset,
    McpConfig(mcp_config::Operation),
    UserHooks(user_hooks::Operation),
    Imported(imported::Operation),
    Marketplace(marketplace::Operation),
    NativePlugins(native_plugins::Operation),
    Authorization(authorization::Operation),
    Goal(goals::Operation),
    AgentTeam(AgentTeamRpc),
    Schedule(ScheduleRpc),
    MessageFeedback(MessageOperation),
    SessionFeedback,
    ActionCardAct,
    PluginRecommendationInfo,
    WebSearchProviders,
    WebSearchTestConnection,
}

impl RpcMethod {
    const ALL: [Self; 131] = [
        Self::AgentTeam(AgentTeamRpc::Get),
        Self::AgentTeam(AgentTeamRpc::SetEnabled),
        Self::Schedule(ScheduleRpc::Catalog),
        Self::Schedule(ScheduleRpc::Create),
        Self::Schedule(ScheduleRpc::DeleteInactive),
        Self::Schedule(ScheduleRpc::Edit),
        Self::Schedule(ScheduleRpc::History),
        Self::Schedule(ScheduleRpc::Limits),
        Self::Schedule(ScheduleRpc::List),
        Self::Schedule(ScheduleRpc::Run),
        Self::Schedule(ScheduleRpc::View),
        Self::MessageFeedback(MessageOperation::List),
        Self::MessageFeedback(MessageOperation::Put),
        Self::MessageFeedback(MessageOperation::Delete),
        Self::SessionFeedback,
        Self::ActionCardAct,
        Self::PluginRecommendationInfo,
        Self::DynamicInventory,
        Self::AnswerContinuedQuestion,
        Self::SyncInspectManifest,
        Self::Authorization(authorization::Operation::List),
        Self::Authorization(authorization::Operation::Begin),
        Self::Authorization(authorization::Operation::State),
        Self::Authorization(authorization::Operation::Answer),
        Self::Authorization(authorization::Operation::Cancel),
        Self::Authorization(authorization::Operation::Logout),
        Self::Authorization(authorization::Operation::Usage),
        Self::Authorization(authorization::Operation::DeepSeek(authorization::DeepSeekMethod::Profile)),
        Self::Authorization(authorization::Operation::DeepSeek(authorization::DeepSeekMethod::Balance)),
        Self::Authorization(authorization::Operation::DeepSeek(authorization::DeepSeekMethod::Notifications)),
        Self::Authorization(authorization::Operation::DeepSeek(authorization::DeepSeekMethod::NotificationContent)),
        Self::Authorization(authorization::Operation::DeepSeek(authorization::DeepSeekMethod::NotificationEvent)),
        Self::DescribeHost,
        Self::DeepSeekChatImportLimits,
        Self::ConnectorAccounts(cli_accounts::Method::List),
        Self::ConnectorAccounts(cli_accounts::Method::Start),
        Self::ConnectorAccounts(cli_accounts::Method::Cancel),
        Self::PickDirectory,
        Self::ListDirectory,
        Self::CreateDirectory,
        Self::OpenPath,
        Self::ListWorkspaces,
        Self::CreateWorkspace,
        Self::RenameWorkspace,
        Self::DeleteWorkspace,
        Self::MoveWorkspace,
        Self::MoveWorkspaceSession,
        Self::ArchiveSession,
        Self::UnarchiveSession,
        Self::ListSessions,
        Self::SearchSessions,
        Self::DeleteSession,
        Self::SessionSuggestions,
        Self::ForkSession,
        Self::ReviseSession,
        Self::SelectVersion,
        Self::Subagent(subagents::Rpc::List),
        Self::Subagent(subagents::Rpc::History),
        Self::Subagent(subagents::Rpc::Prompt),
        Self::Subagent(subagents::Rpc::Interrupt),
        Self::SessionHistory,
        Self::SessionWorkingDirectory,
        Self::SetSessionWorkingDirectory,
        Self::SessionAttachment,
        Self::CreateSession,
        Self::PromptSession,
        Self::UpdateQueue,
        Self::CancelSession,
        Self::SessionModels,
        Self::SelectModel,
        Self::RenameSession,
        Self::LlmModels,
        Self::LlmProviders,
        Self::DiscoverModels,
        Self::DescribeSettings,
        Self::OpenSettingsDocument,
        Self::ReadInstructions,
        Self::WriteInstructions,
        Self::ListMemories,
        Self::RemoveMemory,
        Self::UpdateSettings,
        Self::ReplaceSettings,
        Self::MutateSettings,
        Self::DescribeCredentials,
        Self::SetCredential,
        Self::UnsetCredential,
        Self::WorkspaceStatus,
        Self::SetWorkspaceTrust,
        Self::ReviewList,
        Self::ReviewKeep,
        Self::ReviewUndo,
        Self::ReviewWorkspace,
        Self::ListSkills,
        Self::ListAgentPresets,
        Self::ReadAgentPreset,
        Self::SelectAgentPreset,
        Self::CopyAgentPreset,
        Self::OpenAgentPreset,
        Self::RemoveAgentPreset,
        Self::McpConfig(mcp_config::Operation::List),
        Self::McpConfig(mcp_config::Operation::Define),
        Self::McpConfig(mcp_config::Operation::Enable),
        Self::McpConfig(mcp_config::Operation::Remove),
        Self::UserHooks(user_hooks::Operation::List),
        Self::UserHooks(user_hooks::Operation::Define),
        Self::UserHooks(user_hooks::Operation::SetEnabled),
        Self::UserHooks(user_hooks::Operation::Remove),
        Self::Imported(imported::Operation::List),
        Self::Imported(imported::Operation::Info),
        Self::Imported(imported::Operation::Enable),
        Self::Imported(imported::Operation::Disable),
        Self::Imported(imported::Operation::Trust),
        Self::Imported(imported::Operation::Untrust),
        Self::Imported(imported::Operation::Server),
        Self::Imported(imported::Operation::Approval),
        Self::Marketplace(marketplace::Operation::List),
        Self::Marketplace(marketplace::Operation::Add),
        Self::Marketplace(marketplace::Operation::SetEnabled),
        Self::Marketplace(marketplace::Operation::Remove),
        Self::Marketplace(marketplace::Operation::ImportPlugin),
        Self::Marketplace(marketplace::Operation::RemovePlugin),
        Self::NativePlugins(native_plugins::Operation::List),
        Self::NativePlugins(native_plugins::Operation::Enable),
        Self::Goal(goals::Operation::Create),
        Self::Goal(goals::Operation::Edit),
        Self::Goal(goals::Operation::Pause),
        Self::Goal(goals::Operation::Resume),
        Self::Goal(goals::Operation::Complete),
        Self::Goal(goals::Operation::Clear),
        Self::WebSearchProviders,
        Self::WebSearchTestConnection,
    ];

    fn resolve(name: &str) -> Option<Self> {
        match name {
            "commands/list" => Some(Self::ListCommands),
            "commands/execute" => Some(Self::ExecuteCommand),
            _ => Self::ALL
                .into_iter()
                .find(|method| method.name() == name)
                .or_else(|| {
                    inspection::ENDPOINTS
                        .iter()
                        .copied()
                        .find(|endpoint| *endpoint == name)
                        .map(Self::Inspection)
                }),
        }
    }

    fn needs_chat(self) -> bool {
        !matches!(
            self,
            Self::DynamicInventory
                | Self::SyncInspectManifest
                | Self::Inspection(_)
                | Self::DescribeHost
                | Self::PickDirectory
                | Self::ListDirectory
                | Self::CreateDirectory
                | Self::OpenPath
                | Self::ListWorkspaces
                | Self::ListSessions
                | Self::SessionHistory
                | Self::SessionAttachment
                | Self::ReviewList
                | Self::ReviewWorkspace
        )
    }

    fn requires_local_origin(self) -> bool {
        matches!(
            self,
            Self::McpConfig(_)
                | Self::UserHooks(_)
                | Self::DeepSeekChatImportLimits
                | Self::ConnectorAccounts(_)
                | Self::AnswerContinuedQuestion
                | Self::Imported(_)
                | Self::Marketplace(_)
                | Self::Schedule(_)
                | Self::NativePlugins(_)
                | Self::PluginRecommendationInfo
                | Self::PickDirectory
                | Self::OpenPath
                | Self::SessionWorkingDirectory
                | Self::SetSessionWorkingDirectory
                | Self::ReadAgentPreset
                | Self::CopyAgentPreset
                | Self::OpenAgentPreset
                | Self::RemoveAgentPreset
                | Self::DiscoverModels
                | Self::DescribeSettings
                | Self::OpenSettingsDocument
                | Self::ReadInstructions
                | Self::WriteInstructions
                | Self::ListMemories
                | Self::RemoveMemory
                | Self::UpdateSettings
                | Self::ReplaceSettings
                | Self::MutateSettings
                | Self::DescribeCredentials
                | Self::SetCredential
                | Self::UnsetCredential
                | Self::WorkspaceStatus
                | Self::SetWorkspaceTrust
                | Self::Authorization(
                    authorization::Operation::List
                        | authorization::Operation::Begin
                        | authorization::Operation::State
                        | authorization::Operation::Answer
                        | authorization::Operation::Cancel
                        | authorization::Operation::Logout
                        | authorization::Operation::DeepSeek(_)
                )
        )
    }

    fn addresses_ordinary_session(self) -> bool {
        matches!(
            self,
            Self::CreateSession
                | Self::PromptSession
                | Self::UpdateQueue
                | Self::CancelSession
                | Self::SessionModels
                | Self::SelectModel
                | Self::RenameSession
                | Self::SelectAgentPreset
                | Self::SessionWorkingDirectory
                | Self::SetSessionWorkingDirectory
                | Self::Goal(_)
                | Self::ExecuteCommand
        )
    }

    fn name(self) -> &'static str {
        match self {
            Self::AgentTeam(method) => method.name(),
            Self::Schedule(method) => method.name(),
            Self::DynamicInventory => "dynamicCordisRunner/inventory",
            Self::SyncInspectManifest => "dynamicCordisRunner/syncInspectManifest",
            Self::Inspection(endpoint) => endpoint,
            Self::WebSearchProviders => "webSearch.providers",
            Self::WebSearchTestConnection => "webSearch.testConnection",
            Self::DescribeHost => "host.describe",
            Self::DeepSeekChatImportLimits => "deepseekChatImport/limits",
            Self::ConnectorAccounts(method) => method.name(),
            Self::AnswerContinuedQuestion => "userQuestions.answer",
            Self::PickDirectory => "host.pickDirectory",
            Self::ListDirectory => "host.listDirectory",
            Self::CreateDirectory => "host.createDirectory",
            Self::OpenPath => "host.openPath",
            Self::ListWorkspaces => "workspace.list",
            Self::CreateWorkspace => "workspace.create",
            Self::RenameWorkspace => "workspace.rename",
            Self::DeleteWorkspace => "workspace.delete",
            Self::MoveWorkspace => "workspace.insertBefore",
            Self::MoveWorkspaceSession => "workspace.insertSessionBefore",
            Self::ArchiveSession => "workspace.archiveSession",
            Self::UnarchiveSession => "workspace.unarchiveSession",
            Self::ListSessions => "session.list",
            Self::SearchSessions => "session.search",
            Self::DeleteSession => "session.delete",
            Self::SessionSuggestions => "session.suggestions",
            Self::ForkSession => "session.fork",
            Self::ReviseSession => "session.revise",
            Self::SelectVersion => "session.selectVersion",
            Self::Subagent(operation) => match operation {
                subagents::Rpc::List => "subagent.list",
                subagents::Rpc::History => "subagent.history",
                subagents::Rpc::Prompt => "subagent.prompt",
                subagents::Rpc::Interrupt => "subagent.interrupt",
            },
            Self::SessionHistory => "session.history",
            Self::SessionWorkingDirectory => "session.workingDirectory",
            Self::SetSessionWorkingDirectory => "session.setWorkingDirectory",
            Self::SessionAttachment => "session.attachment",
            Self::CreateSession => "session.create",
            Self::PromptSession => "session.prompt",
            Self::UpdateQueue => "session.updateQueue",
            Self::CancelSession => "session.cancel",
            Self::SessionModels => "session.models",
            Self::SelectModel => "session.selectModel",
            Self::RenameSession => "session.rename",
            Self::LlmModels => "llm.models",
            Self::LlmProviders => "llm.providers",
            Self::DiscoverModels => "llm.discoverModels",
            Self::DescribeSettings => "settings.describe",
            Self::OpenSettingsDocument => "settings.openDocument",
            Self::ReadInstructions => "settings.readInstructions",
            Self::WriteInstructions => "settings.writeInstructions",
            Self::ListMemories => "settings.listMemories",
            Self::RemoveMemory => "settings.removeMemory",
            Self::UpdateSettings => "settings.update",
            Self::ReplaceSettings => "settings.replace",
            Self::MutateSettings => "settings.mutate",
            Self::DescribeCredentials => "credentials.describe",
            Self::SetCredential => "credentials.set",
            Self::UnsetCredential => "credentials.unset",
            Self::Authorization(operation) => match operation {
                authorization::Operation::List => "authorization.list",
                authorization::Operation::Begin => "authorization.begin",
                authorization::Operation::State => "authorization.state",
                authorization::Operation::Answer => "authorization.answer",
                authorization::Operation::Cancel => "authorization.cancel",
                authorization::Operation::Logout => "authorization.logout",
                authorization::Operation::Usage => "authorization.usage",
                authorization::Operation::DeepSeek(method) => method.name(),
            },
            Self::WorkspaceStatus => "settings.workspaceStatus",
            Self::SetWorkspaceTrust => "settings.setWorkspaceTrust",
            Self::ReviewList => "review.list",
            Self::ReviewKeep => "review.keep",
            Self::ReviewUndo => "review.undo",
            Self::ReviewWorkspace => "review.workspace",
            Self::ListCommands => "commands/list",
            Self::ExecuteCommand => "commands/execute",
            Self::ListSkills => "skill.list",
            Self::ListAgentPresets => "agentPreset.list",
            Self::ReadAgentPreset => "agentPreset.read",
            Self::SelectAgentPreset => "agentPreset.select",
            Self::CopyAgentPreset => "agentPreset.copy",
            Self::OpenAgentPreset => "agentPreset.openDocument",
            Self::RemoveAgentPreset => "agentPreset.remove",
            Self::Goal(operation) => match operation {
                goals::Operation::Create => "goal.create",
                goals::Operation::Edit => "goal.edit",
                goals::Operation::Pause => "goal.pause",
                goals::Operation::Resume => "goal.resume",
                goals::Operation::Complete => "goal.complete",
                goals::Operation::Clear => "goal.clear",
                goals::Operation::Block => unreachable!("goal blocking is not an operator RPC"),
            },
            Self::MessageFeedback(operation) => match operation {
                MessageOperation::List => "messageFeedback/list",
                MessageOperation::Put => "messageFeedback/put",
                MessageOperation::Delete => "messageFeedback/delete",
            },
            Self::SessionFeedback => "sessionFeedback/record",
            Self::ActionCardAct => "actionCards/act",
            Self::PluginRecommendationInfo => "pluginRecommendations/describe",
            Self::McpConfig(operation) => match operation {
                mcp_config::Operation::List => "pluginInventory/listMcpServers",
                mcp_config::Operation::Define => "pluginInventory/defineMcpServer",
                mcp_config::Operation::Enable => "pluginInventory/setMcpServerEnabled",
                mcp_config::Operation::Remove => "pluginInventory/removeMcpServer",
            },
            Self::UserHooks(operation) => match operation {
                user_hooks::Operation::List => "pluginInventory/listHookRecords",
                user_hooks::Operation::Define => "pluginInventory/defineHookRecord",
                user_hooks::Operation::SetEnabled => "pluginInventory/setHookRecordEnabled",
                user_hooks::Operation::Remove => "pluginInventory/removeHookRecord",
            },
            Self::Marketplace(operation) => match operation {
                marketplace::Operation::List => "pluginInventory/listMarketplaces",
                marketplace::Operation::Add => "pluginInventory/addMarketplace",
                marketplace::Operation::SetEnabled => "pluginInventory/setMarketplaceEnabled",
                marketplace::Operation::Remove => "pluginInventory/removeMarketplace",
                marketplace::Operation::ImportPlugin => "pluginInventory/importPlugin",
                marketplace::Operation::RemovePlugin => "pluginInventory/removePlugin",
            },
            Self::Imported(operation) => match operation {
                imported::Operation::List => "pluginInventory/listImportedPlugins",
                imported::Operation::Info => "pluginInventory/infoPlugin",
                imported::Operation::Enable => "pluginInventory/enablePlugin",
                imported::Operation::Disable => "pluginInventory/disablePlugin",
                imported::Operation::Trust => "pluginInventory/trustPlugin",
                imported::Operation::Untrust => "pluginInventory/untrustPlugin",
                imported::Operation::Server => "pluginInventory/setPluginMcpServerEnabled",
                imported::Operation::Approval => "pluginInventory/setPluginMcpToolApproval",
            },
            Self::NativePlugins(operation) => match operation {
                native_plugins::Operation::List => "pluginInventory/list",
                native_plugins::Operation::Enable => "pluginInventory/setEnabled",
            },
        }
    }
}

impl Host {
    async fn request(&self, request: Request<Incoming>, peer: SocketAddr) -> Response<HostBody> {
        let headers = request.headers();
        let authority = headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| cli::parse_authority(value).ok());
        let Some(authority) = authority else {
            return response(StatusCode::FORBIDDEN);
        };
        if headers.get_all(header::HOST).iter().count() != 1
            || !self
                .authorities
                .iter()
                .any(|known| same_authority(known, &authority, self.secure))
            || request
                .uri()
                .authority()
                .is_some_and(|target| !same_authority(target, &authority, self.secure))
            || request.uri().scheme_str().is_some_and(|scheme| scheme != web_scheme(self.secure))
        {
            return response(StatusCode::FORBIDDEN);
        }
        if let Some(auth) = &self.authentication {
            if !self.secure && !loopback(&authority, peer) {
                return response(StatusCode::FORBIDDEN);
            }
            if self.secure && request.uri().path() == web_auth_http::MANUAL_TOKEN {
                return web_auth_http::exchange_manual(auth, request, &authority).await;
            }
            if let Some(shares) = &self.session_shares {
                if let Some(route) = remote_access_http::GuestRoute::resolve(request.uri().path()) {
                    return remote_access_http::guest(self, shares, route, request, &authority).await;
                }
            }
            if let Some(pairings) = &self.pairings {
                if let Some(operation) = remote_pairing_http::ApplicantRoute::resolve(request.uri().path()) {
                    return pairings.anonymous(operation, auth, request, &authority, peer.ip()).await;
                }
            }
            if let Some(invitations) = &self.invitations {
                if remote_invite::login_requested(request.uri()) {
                    return invitations.login(auth, request, &authority).await;
                }
            }
            match web_auth_http::admit(auth, &request, &authority, self.secure) {
                web_auth_http::Admission::Reply(reply) => {
                    if self.pairings.is_some() && remote_pairing_http::show_login(&request, reply.status()) {
                        return remote_pairing_http::login_page(request.method());
                    }
                    return reply;
                }
                web_auth_http::Admission::Owner(owner) => {
                    let reply = self.request_admitted(request, peer, authority, Some(owner.clone())).await;
                    return web_auth_http::restrict_body(reply, owner);
                }
                web_auth_http::Admission::Public => {}
            }
        }
        self.request_admitted(request, peer, authority, None).await
    }

    async fn request_admitted(
        &self,
        request: Request<Incoming>,
        peer: SocketAddr,
        authority: Authority,
        owner: Option<web_auth::Peer>,
    ) -> Response<HostBody> {
        let headers = request.headers();
        let path = request.uri().path();
        if let Some(shares) = &self.session_shares {
            if let Some(route) = remote_access_http::OwnerRoute::resolve(path) {
                return remote_access_http::owner(self, shares, route, request, &authority, owner.as_ref()).await;
            }
        }
        if let Some(pairings) = &self.pairings {
            if let Some(route) = remote_pairing_http::OwnerRoute::resolve(path) {
                return pairings.manage(route, request, &authority, owner.as_ref()).await;
            }
        }
        if let (Some(invitations), Some(auth)) = (&self.invitations, &self.authentication) {
            if let Some(route) = remote_invite::OwnerRoute::resolve(path) {
                return invitations.manage(route, auth, request, &authority, owner.as_ref(), self.session_shares.is_some()).await;
            }
        }
        let allow_graph = loopback(&authority, peer) || (self.secure && owner.is_some());
        let same_graph_origin = || {
            headers.get_all(header::ORIGIN).iter().count() <= 1
                && headers.get(header::ORIGIN).is_none_or(|origin| same_origin(origin, &authority, self.secure))
                && headers.get("sec-fetch-site").is_none_or(|site| site == "same-origin" || site == "none")
        };
        if path == plugin_graph_http::PATH {
            if !allow_graph || !same_graph_origin() {
                return response(StatusCode::FORBIDDEN);
            }
            if request.uri().query().is_some() {
                return response(StatusCode::BAD_REQUEST);
            }
            if !matches!(*request.method(), Method::GET | Method::HEAD) {
                return response(StatusCode::METHOD_NOT_ALLOWED);
            }
            let Some(chat) = self.chat.as_ref().filter(|_| self.index.supports_watch()) else {
                return response(StatusCode::NOT_FOUND);
            };
            if headers.contains_key(header::UPGRADE) {
                if !headers.contains_key(header::ORIGIN) {
                    return response(StatusCode::FORBIDDEN);
                }
                if request.method() != Method::GET {
                    return response(StatusCode::METHOD_NOT_ALLOWED);
                }
                return plugin_graph_http::upgrade(
                    request, Arc::clone(&self.index), chat.watch_web_plugin_states(), owner,
                );
            }
            return plugin_graph_http::follow(
                Arc::clone(&self.index),
                chat.watch_web_plugin_states(),
                request.method() == Method::HEAD,
            );
        }
        if path.starts_with(creation_client::PREFIX) {
            if !allow_graph || !same_graph_origin()
                || (self.authentication.is_some() && owner.is_none())
            {
                return response(StatusCode::FORBIDDEN);
            }
            if !matches!(*request.method(), Method::GET | Method::HEAD) {
                return response(StatusCode::METHOD_NOT_ALLOWED);
            }
            let Some(chat) = &self.chat else {
                return response(StatusCode::NOT_FOUND);
            };
            let bytes = match self.index.creator_asset(path, request.uri().query(), chat.web_plugin_states()) {
                Ok(bytes) => bytes,
                Err(status) => return response(status),
            };
            let mut reply = response(StatusCode::OK);
            reply.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            reply.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/javascript; charset=utf-8"));
            reply.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from(bytes.len()));
            if request.method() == Method::GET {
                *reply.body_mut() = box_body(Full::new(bytes));
            }
            return reply;
        }
        if let Some(key) = path.strip_prefix(mcp::oauth::CALLBACK_PREFIX) {
            if request.method() != Method::GET {
                return response(StatusCode::METHOD_NOT_ALLOWED);
            }
            if !loopback(&authority, peer) || key.len() != 64
                || !key.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return response(StatusCode::FORBIDDEN);
            }
            let Some(chat) = &self.chat else {
                return response(StatusCode::NOT_FOUND);
            };
            let Some(query) = request.uri().query().filter(|query| query.len() <= 8192) else {
                return response(StatusCode::BAD_REQUEST);
            };
            let scheme = web_scheme(self.secure);
            let accepted = chat.mcp_oauth_callback(&format!("{scheme}://{authority}{path}?{query}")).await;
            return mcp_oauth_reply(accepted);
        }
        if path == "/_hydra/desktop-instance" {
            let Some(instance) = &self.instance else {
                return response(StatusCode::NOT_FOUND);
            };
            if request.method() != Method::GET {
                return response(StatusCode::METHOD_NOT_ALLOWED);
            }
            let mut result = response(StatusCode::NO_CONTENT);
            result
                .headers_mut()
                .insert("x-hydra-desktop-instance", instance.clone());
            result
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return result;
        }
        if path == "/api" || path.starts_with("/api/") {
            let origin = headers.get(header::ORIGIN);
            if headers.get_all(header::ORIGIN).iter().count() > 1
                || origin.is_some_and(|origin| !same_origin(origin, &authority, self.secure))
                || headers
                    .get("sec-fetch-site")
                    .is_some_and(|site| site == "cross-site")
            {
                return response(StatusCode::FORBIDDEN);
            }
            let local_origin = origin.is_some() && loopback(&authority, peer);
            if let Some(route) = deepseek_import_http::Route::resolve(path) {
                if !local_origin
                    || headers
                        .get("sec-fetch-site")
                        .is_some_and(|site| site != "same-origin" && site != "none")
                {
                    return response(StatusCode::FORBIDDEN);
                }
                let Some(chat) = &self.chat else {
                    return response(StatusCode::NOT_IMPLEMENTED);
                };
                return Box::pin(route.serve(chat, request)).await;
            }
            if let Some(operation) = device_hub_http::Operation::resolve(path) {
                if origin.is_none() || !remote_invite::local_fetch(&request) {
                    return response(StatusCode::FORBIDDEN);
                }
                let admission = if self.secure {
                    let (Some(auth), Some(owner)) = (&self.authentication, owner.as_ref().filter(|owner| owner.kind() == web_auth::Kind::Browser)) else {
                        return response(StatusCode::FORBIDDEN);
                    };
                    device_hub_http::Admission::Web { auth, peer: owner, authority: &authority, pairings: self.pairings.as_ref() }
                } else if local_origin {
                    device_hub_http::Admission::Local
                } else {
                    return response(StatusCode::FORBIDDEN);
                };
                let Some(hub) = &self.device_hub else {
                    return response(StatusCode::NOT_IMPLEMENTED);
                };
                return Box::pin(operation.serve(hub, admission, request)).await;
            }
            if let Some(route) = workspace_files::Route::resolve(path) {
                if !loopback(&authority, peer)
                    || request.headers().get("sec-fetch-site").is_some_and(|site| site != "same-origin" && site != "none")
                {
                    return response(StatusCode::FORBIDDEN);
                }
                return self.workspace_file_resource(request, route).await;
            }
            return match path {
                local_watch_http::ACCOUNTS => {
                    if !local_origin
                        || headers
                            .get("sec-fetch-site")
                            .is_some_and(|site| site != "same-origin" && site != "none")
                    {
                        return response(StatusCode::FORBIDDEN);
                    }
                    let Some(chat) = &self.chat else {
                        return response(StatusCode::NOT_IMPLEMENTED);
                    };
                    local_watch_http::watch(chat, request).await
                }
                web_auth_http::API_MUX if self.authentication.is_some() => {
                    let (Some(auth), Some(owner), Some(chat)) = (&self.authentication, owner, &self.chat) else {
                        return response(StatusCode::FORBIDDEN);
                    };
                    if request.method() != Method::GET || request.uri().query().is_some() {
                        return response(StatusCode::BAD_REQUEST);
                    }
                    if owner.kind() != web_auth::Kind::Api {
                        return response(StatusCode::FORBIDDEN);
                    }
                    if !downlink::valid_upgrade(&request) {
                        return response(StatusCode::BAD_REQUEST);
                    }
                    let lease = match auth.claim_api(&owner) {
                        Ok(lease) => lease,
                        Err(status) => return response(status),
                    };
                    web_auth_api::upgrade(request, owner, lease, Arc::clone(chat), self.remote_access.clone())
                        .map(|reply| reply.map(box_body))
                        .unwrap_or_else(response)
                }
                "/api/events.mux" | "/api/events.host" if self.chat.is_some() => {
                    if origin.is_none() || request.uri().query().is_some() {
                        return response(StatusCode::FORBIDDEN);
                    }
                    if owner.as_ref().is_some_and(|owner| owner.kind() == web_auth::Kind::Api) {
                        return response(StatusCode::FORBIDDEN);
                    }
                    let host = path.ends_with(".host");
                    downlink::upgrade_socket(request, host, Arc::clone(self.chat.as_ref().unwrap()), owner)
                        .map(|response| response.map(box_body))
                        .unwrap_or_else(response)
                }
                "/api/respond" if self.chat.is_some() => {
                    if owner.as_ref().is_some_and(|owner| owner.kind() == web_auth::Kind::Api) {
                        return response(StatusCode::FORBIDDEN);
                    }
                    self.rpc(request, None, local_origin).await
                }
                "/api/userQuestions.attachWait" => {
                    if local_origin {
                        Box::pin(self.attach_question_wait(request)).await
                    } else {
                        response(StatusCode::FORBIDDEN)
                    }
                }
                "/api/session.export" => self.session_export(&request).await,
                "/api/session/uploadFileBinary" => {
                    if !local_origin {
                        response(StatusCode::FORBIDDEN)
                    } else {
                        self.upload_file_binary(request).await
                    }
                }
                deliverables_open::HOST_PATH if request.method() == Method::GET => {
                    if self.chat.is_some() && loopback(&authority, peer) {
                        present_reply(deliverables_open::host(&self.actions))
                    } else {
                        json_body(json!({"name":"Host","available":false,"fileManager":null}))
                    }
                }
                deliverables_open::OPEN_PATH => {
                    if !loopback(&authority, peer)
                        || (request.method() == Method::POST && !local_origin)
                    {
                        response(StatusCode::FORBIDDEN)
                    } else {
                        self.present_open(&request).await
                    }
                }
                _ => match path.strip_prefix("/api/").and_then(RpcMethod::resolve) {
                    Some(method) if method.requires_local_origin() && !local_origin => {
                        response(StatusCode::FORBIDDEN)
                    }
                    Some(RpcMethod::MessageFeedback(_) | RpcMethod::SessionFeedback)
                        if !self
                            .chat
                            .as_ref()
                            .is_some_and(|chat| chat.feedback_enabled()) =>
                    {
                        response(StatusCode::NOT_IMPLEMENTED)
                    }
                    Some(method) if !method.needs_chat() || self.chat.is_some() => {
                        self.rpc(request, Some(method), local_origin).await
                    }
                    _ => response(StatusCode::NOT_IMPLEMENTED),
                },
            };
        }
        if request.method() != Method::GET && request.method() != Method::HEAD {
            return response(StatusCode::METHOD_NOT_ALLOWED);
        }
        let mut result = response(StatusCode::OK);
        let (data, content_type) = match path {
            "/" | "/index.html" => {
                let states = self.chat.as_ref().map(|chat| chat.web_plugin_states());
                let watching = self.index.supports_watch() && states.is_some() && allow_graph;
                result.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                let dark = self
                    .chat
                    .as_ref()
                    .filter(|_| loopback(&authority, peer))
                    .and_then(|chat| chat.preferred_dark_theme());
                (
                    Bytes::from(self.index.render(states, watching, dark)),
                    "text/html; charset=utf-8",
                )
            }
            _ => {
                let Some(asset) = static_asset(path) else {
                    return response(StatusCode::NOT_FOUND);
                };
                let content_type = content_type(asset);
                if let Some(accepted) = self.index.bundles.asset(path, request.uri().query()) {
                    result.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                    match accepted {
                        Ok(bytes) => (bytes, content_type),
                        Err(status) => return response(status),
                    }
                } else {
                    let dir = match self.dist.try_clone() {
                        Ok(dir) => dir,
                        Err(_) => return response(StatusCode::INTERNAL_SERVER_ERROR),
                    };
                    let asset = asset.to_owned();
                    match tokio::task::spawn_blocking(move || dir.read(asset)).await {
                        Ok(Ok(data)) => (Bytes::from(data), content_type),
                        Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
                            return response(StatusCode::NOT_FOUND)
                        }
                        Ok(Err(error)) if error.kind() == io::ErrorKind::PermissionDenied => {
                            return response(StatusCode::FORBIDDEN)
                        }
                        _ => return response(StatusCode::INTERNAL_SERVER_ERROR),
                    }
                }
            }
        };
        result
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        result
            .headers_mut()
            .insert(header::CONTENT_LENGTH, HeaderValue::from(data.len()));
        if request.method() == Method::GET {
            *result.body_mut() = box_body(Full::new(data));
        }
        result
    }

    async fn attach_question_wait(&self, request: Request<Incoming>) -> Response<HostBody> {
        use futures_util::{stream, StreamExt};
        use http_body_util::StreamBody;
        use hyper::body::Frame;

        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct WaitRequest {
            session_id: String,
            call_id: String,
        }

        if request.method() != Method::POST {
            return response(StatusCode::METHOD_NOT_ALLOWED);
        }
        if !request.headers().get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
        {
            return response(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        let body = match Limited::new(request.into_body(), 16 * 1024).collect().await {
            Ok(body) => body.to_bytes(),
            Err(error) if error.is::<LengthLimitError>() => return response(StatusCode::PAYLOAD_TOO_LARGE),
            Err(_) => return response(StatusCode::BAD_REQUEST),
        };
        let Ok(request) = serde_json::from_slice::<WaitRequest>(&body) else {
            return response(StatusCode::BAD_REQUEST);
        };
        let Some(mut claim) = self.chat.as_ref().and_then(|chat|
            chat.attach_timed_question_wait(&request.session_id, &request.call_id)) else {
            return response(StatusCode::NOT_FOUND);
        };
        let first = Bytes::from(format!("{}\n", json!({"remainingMs":claim.remaining_ms})));
        let keep_claim = stream::once(async move { claim.closed().await })
            .filter_map(|()| async { None::<Result<Frame<Bytes>, io::Error>> });
        let frames = stream::iter([Ok(Frame::data(first))]).chain(keep_claim);
        let mut response = Response::new(StreamBody::new(frames).boxed_unsync());
        response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/x-ndjson"));
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }

    async fn upload_file_binary(&self, request: Request<Incoming>) -> Response<HostBody> {
        let Some(chat) = &self.chat else {
            return response(StatusCode::NOT_IMPLEMENTED);
        };
        if self.profile.is_none() {
            return response(StatusCode::NOT_IMPLEMENTED);
        }
        if request.method() != Method::POST {
            let mut reply = response(StatusCode::METHOD_NOT_ALLOWED);
            reply
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("POST"));
            return reply;
        }
        let content_type = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next());
        if request
            .headers()
            .get_all(header::CONTENT_TYPE)
            .iter()
            .count()
            != 1
            || !content_type.is_some_and(|value| {
                value
                    .trim()
                    .eq_ignore_ascii_case("application/octet-stream")
            })
        {
            return response(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        let Some(query) = request.uri().query() else {
            return response(StatusCode::BAD_REQUEST);
        };
        let Ok(url) = reqwest::Url::parse(&format!("http://localhost/?{query}")) else {
            return response(StatusCode::BAD_REQUEST);
        };
        let (mut session, mut name, mut media_type) = (None, None, None);
        for (key, value) in url.query_pairs() {
            match key.as_ref() {
                "sessionId" if session.is_none() => session = Some(value.into_owned()),
                "name" if name.is_none() => name = Some(value.into_owned()),
                "mediaType" if media_type.is_none() => media_type = Some(value.into_owned()),
                _ => {}
            }
        }
        let Some(session) = session.filter(|session| !session.is_empty()) else {
            return response(StatusCode::BAD_REQUEST);
        };
        if request
            .headers()
            .get_all(header::CONTENT_LENGTH)
            .iter()
            .count()
            > 1
        {
            return response(StatusCode::BAD_REQUEST);
        }
        let length = match request.headers().get(header::CONTENT_LENGTH) {
            Some(value) => match value
                .to_str()
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
            {
                Some(length) => Some(length),
                None => return response(StatusCode::BAD_REQUEST),
            },
            None => None,
        };
        let permit = match chat.begin_file_upload(&session).await {
            Ok(permit) => Arc::new(permit),
            Err(error) => return file_upload_reply(error),
        };
        let preparation = chat.attachment_config();
        let media_type = if let Some(declared) = media_type {
            let Some(mime) = attachments::Mime::parse(&declared) else {
                return file_upload_reply(chat::media_error(attachments::Error(
                    "UNSUPPORTED_IMAGE_TYPE",
                    "Declared image type is not accepted.",
                )));
            };
            Some(mime)
        } else {
            None
        };
        let is_image = media_type.is_some();
        let limit = if is_image {
            preparation.max_image_bytes.min(preparation.max_message_image_bytes) as u64
        } else {
            permit.max_bytes
        };
        if !is_image && length.is_some_and(|length| length > limit) {
            return response(StatusCode::PAYLOAD_TOO_LARGE);
        }
        let mut cancel = permit.cancel.clone();
        if *cancel.borrow() || cancel.has_changed().is_err() {
            return cancelled_file_upload();
        }
        let mut staged = match media_type {
            Some(media_type) => BinaryUpload::Image { bytes: Vec::new(), media_type, name },
            None => {
                let scope = Arc::clone(&permit);
                match tokio::task::spawn_blocking(move || {
                    file_store::StagedFile::new(&scope.profile, name.as_deref())
                }).await {
                    Ok(Ok(staged)) => BinaryUpload::File(staged),
                    Ok(Err(error)) => return file_upload_reply(chat::media_error(error)),
                    Err(_) => return file_upload_reply(rpc_failure("File upload storage is unavailable.")),
                }
            }
        };
        let mut body = request.into_body();
        let mut received = 0u64;
        loop {
            let frame = tokio::select! {biased;
                _=cancel.wait_for(|cancelled|*cancelled)=>return cancelled_file_upload(),
                frame=body.frame()=>frame,
            };
            let Some(frame) = frame else {
                break;
            };
            let frame = match frame {
                Ok(frame) => frame,
                Err(_) => return response(StatusCode::BAD_REQUEST),
            };
            let Ok(chunk) = frame.into_data() else {
                continue;
            };
            received = match received
                .checked_add(chunk.len() as u64)
                .filter(|total| *total <= limit)
            {
                Some(total) => total,
                None => return binary_upload_too_large(is_image),
            };
            staged = match staged {
                BinaryUpload::Image { mut bytes, media_type, name } => {
                    bytes.extend_from_slice(&chunk);
                    BinaryUpload::Image { bytes, media_type, name }
                }
                BinaryUpload::File(mut file) => {
                    let scope = Arc::clone(&permit);
                    match tokio::task::spawn_blocking(move || {
                        let _scope = scope;
                        file.append(&chunk)?;
                        Ok::<_, attachments::Error>(file)
                    }).await {
                        Ok(Ok(file)) => BinaryUpload::File(file),
                        Ok(Err(error)) => return file_upload_reply(chat::media_error(error)),
                        Err(_) => return file_upload_reply(rpc_failure("File upload storage is unavailable.")),
                    }
                }
            };
        }
        if length.is_some_and(|length| length != received) {
            return response(StatusCode::BAD_REQUEST);
        }
        if *cancel.borrow() || cancel.has_changed().is_err() {
            return cancelled_file_upload();
        }
        let scope = Arc::clone(&permit);
        let attachment = match tokio::task::spawn_blocking(move || {
            staged.finish(&scope.profile, preparation)
        })
        .await
        {
            Ok(Ok(attachment)) => attachment,
            Ok(Err(error)) => return file_upload_reply(chat::media_error(error)),
            Err(_) => return file_upload_reply(rpc_failure("File upload storage is unavailable.")),
        };
        if *cancel.borrow() || cancel.has_changed().is_err() {
            return cancelled_file_upload();
        }
        file_upload_reply(chat.finish_file_upload(&permit, attachment).await)
    }

    async fn session_export(&self, request: &Request<Incoming>) -> Response<HostBody> {
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return response(StatusCode::NOT_FOUND);
        }
        let Some(query) = session_export::Query::parse(request.uri().query()) else {
            return response(StatusCode::BAD_REQUEST);
        };
        let Some(chat) = &self.chat else {
            return response(StatusCode::NOT_IMPLEMENTED);
        };
        match chat
            .session_zip(query, request.method() == Method::HEAD)
            .await
        {
            Ok(Some(archive)) => archive,
            Ok(None) => response(StatusCode::NOT_FOUND),
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                response(StatusCode::NOT_IMPLEMENTED)
            }
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {
                response(StatusCode::SERVICE_UNAVAILABLE)
            }
            Err(_) => response(StatusCode::INTERNAL_SERVER_ERROR),
        }
    }

    async fn present_open(&self, request: &Request<Incoming>) -> Response<HostBody> {
        if !matches!(*request.method(), Method::GET | Method::POST) {
            return response(StatusCode::METHOD_NOT_ALLOWED);
        }
        let query = match deliverables_open::Request::parse(request.uri().query()) {
            Ok(query) => query,
            Err(error) => return present_reply(error),
        };
        let Some(chat) = &self.chat else {
            return response(StatusCode::CONFLICT);
        };
        let (root, event) = match chat.presented_source(&query.session_id, query.seq).await {
            Ok(Some(source)) => source,
            Ok(None) => return response(StatusCode::NOT_FOUND),
            Err(_) => return response(StatusCode::INTERNAL_SERVER_ERROR),
        };
        let method = request.method().as_str();
        let (query, verified) = match tokio::task::spawn_blocking(move || {
            deliverables_open::verify(&query, &event, root).map(|verified| (query, verified))
        })
        .await
        {
            Ok(Ok(target)) => target,
            Ok(Err(error)) => return present_reply(error),
            Err(_) => return response(StatusCode::INTERNAL_SERVER_ERROR),
        };
        present_reply(deliverables_open::respond(&self.actions, method, &query, verified).await)
    }

    async fn rpc(
        &self,
        request: Request<Incoming>,
        method: Option<RpcMethod>,
        local_origin: bool,
    ) -> Response<HostBody> {
        if request.method() != Method::POST {
            return response(StatusCode::NOT_FOUND);
        }
        let media_type = request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next());
        if !media_type.is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json")) {
            return response(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        let connector_origin = if matches!(method, Some(RpcMethod::ConnectorAccounts(_))) && local_origin {
            let request_origin = || request.headers().get(header::ORIGIN)
                .and_then(|value| value.to_str().ok()).map(str::to_owned);
            if self.secure {
                request_origin()
            } else {
                self.authorities.first()
                    .filter(|authority| authority.host().trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()))
                    .map(|authority| format!("http://{authority}"))
                    .or_else(request_origin)
            }
        } else {
            None
        };
        let permit = if matches!(
            method,
            Some(RpcMethod::PromptSession | RpcMethod::ExecuteCommand | RpcMethod::Subagent(subagents::Rpc::Prompt))
        ) {
            // Bound concurrently buffered uploads, including admissions whose HTTP client disconnected.
            Some(
                Arc::clone(&self.prompt_buffer)
                    .acquire_owned()
                    .await
                    .expect("Host prompt buffer is open"),
            )
        } else {
            None
        };
        let limit = match method {
            Some(RpcMethod::PromptSession | RpcMethod::ExecuteCommand | RpcMethod::Subagent(subagents::Rpc::Prompt)) => {
                attachments::prompt_body_limit(self.chat.as_ref().map_or_else(
                    request_image::Config::default,
                    |chat| chat.attachment_config(),
                ))
            }
            Some(
                RpcMethod::UpdateQueue
                | RpcMethod::WriteInstructions
                | RpcMethod::ReviseSession,
            ) => attachments::MAX_TEXT_BODY,
            _ => 16 * 1024,
        };
        let bytes = match Limited::new(request.into_body(), limit).collect().await {
            Ok(body) => body.to_bytes(),
            Err(error) if error.is::<LengthLimitError>() => {
                return response(StatusCode::PAYLOAD_TOO_LARGE)
            }
            Err(_) => return response(StatusCode::BAD_REQUEST),
        };
        let Ok(mut body) = serde_json::from_slice::<Value>(&bytes) else {
            return response(StatusCode::BAD_REQUEST);
        };
        drop(bytes);
        let Some(method) = method else {
            return json_body(self.chat.as_ref().unwrap().respond(&body));
        };
        let rpc_id = body["rpcId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256)
            .map(str::to_owned);
        let result = if let Some(rpc_id) = rpc_id.as_deref().filter(|_| {
            body["type"] == "client-request"
                && body["method"] == method.name()
                && body["payload"].is_object()
        }) {
            if method.addresses_ordinary_session() {
                let addressed = if matches!(method, RpcMethod::ExecuteCommand) {
                    body["payload"]["args"]["agentId"].as_str()
                } else {
                    body["payload"]["sessionId"].as_str()
                };
                if let Some(id) = addressed {
                    if let Some(refusal) = self
                        .chat
                        .as_ref()
                        .unwrap()
                        .ordinary_session_refusal(id)
                        .await
                    {
                        return json_body(
                            json!({"type":"server-response","rpcId":rpc_id,"result":refusal}),
                        );
                    }
                }
            }
            match method {
                RpcMethod::AgentTeam(method) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .agent_team_rpc(method, &body["payload"])
                        .await
                }
                RpcMethod::Schedule(method) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .schedule_rpc(method, body["payload"].take())
                        .await
                }
                RpcMethod::SearchSessions => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .search_sessions(&body["payload"])
                        .await
                }
                RpcMethod::DeleteSession => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .delete_session(&body["payload"])
                        .await
                }
                RpcMethod::SessionSuggestions => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .suggestions(&body["payload"])
                        .await
                }
                RpcMethod::ForkSession => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .fork_session(&body["payload"])
                        .await
                }
                RpcMethod::ReviseSession => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .revise_session(&body["payload"])
                        .await
                }
                RpcMethod::SelectVersion => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .select_version(&body["payload"])
                        .await
                }
                RpcMethod::Subagent(operation) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .subagent_rpc(operation, &body["payload"], rpc_id)
                        .await
                }
                RpcMethod::CopyAgentPreset => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .agent_preset_copy(&body["payload"])
                        .await
                }
                RpcMethod::RemoveAgentPreset => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .agent_preset_remove(&body["payload"])
                        .await
                }
                RpcMethod::OpenAgentPreset => {
                    let resolved = self
                        .chat
                        .as_ref()
                        .unwrap()
                        .agent_preset_document(&body["payload"])
                        .await;
                    if resolved["ok"] != true {
                        resolved
                    } else if let Some(path) = resolved["value"]["path"].as_str() {
                        if self.actions.can_open_path() {
                            self.actions
                                .rpc("host.openPath", &json!({"path":path}))
                                .await
                        } else {
                            json!({"ok":true,"value":{"opened":false,"path":path}})
                        }
                    } else {
                        json!({"ok":false,"error":{"code":"internal","message":"Preset directory is unavailable","details":{}}})
                    }
                }
                RpcMethod::DynamicInventory
                | RpcMethod::SyncInspectManifest
                | RpcMethod::Inspection(_) => self.inspection.rpc(method.name(), &body["payload"]),
                RpcMethod::DescribeHost => json!({"ok": true, "value": self.description}),
                RpcMethod::DeepSeekChatImportLimits => {
                    let chat = self.chat.as_ref().unwrap();
                    if let Some(config) = chat.deepseek_import_config() {
                        json!({"ok":true,"value":config.client_limits(chat.deepseek_import_account())})
                    } else {
                        rpc_failure("DeepSeek chat import is disabled.")
                    }
                }
                RpcMethod::ConnectorAccounts(method) => self.chat.as_ref().unwrap()
                    .connector_accounts_rpc(method, &body["payload"], connector_origin.as_deref().unwrap_or_default()).await,
                RpcMethod::PickDirectory
                | RpcMethod::ListDirectory
                | RpcMethod::CreateDirectory
                | RpcMethod::OpenPath => self.actions.rpc(method.name(), &body["payload"]).await,
                RpcMethod::ListWorkspaces => match &self.chat {
                    Some(chat) => chat.list_workspaces().await,
                    None => self.read_listing(method, workspace::list).await,
                },
                RpcMethod::CreateWorkspace
                | RpcMethod::RenameWorkspace
                | RpcMethod::DeleteWorkspace
                | RpcMethod::MoveWorkspace
                | RpcMethod::MoveWorkspaceSession
                | RpcMethod::ArchiveSession
                | RpcMethod::UnarchiveSession
                | RpcMethod::CreateSession => self.mutate_workspace_registry(method, body).await,
                RpcMethod::ListSessions => {
                    if let Some(chat) = &self.chat {
                        let _disk = chat.disk.lock().await;
                        let mut result = self.read_listing(method, sessions::list_owned).await;
                        if result["ok"] == true {
                            chat.annotate_listing(&mut result["value"])
                        }
                        result
                    } else {
                        self.read_listing(method, sessions::list).await
                    }
                }
                RpcMethod::SessionHistory => {
                    let _disk = match &self.chat {
                        Some(chat) => Some(chat.disk.lock().await),
                        None => None,
                    };
                    self.session_history(&body["payload"]).await
                }
                RpcMethod::SessionAttachment => self.session_attachment(&body["payload"]).await,
                RpcMethod::SessionWorkingDirectory | RpcMethod::SetSessionWorkingDirectory => self
                    .chat
                    .as_ref()
                    .unwrap()
                    .working_directory_rpc(
                        &body["payload"],
                        matches!(method, RpcMethod::SetSessionWorkingDirectory),
                    )
                    .await,
                RpcMethod::PromptSession => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .prompt(
                            body["payload"].take(),
                            rpc_id,
                            permit.expect("prompt upload owns the buffer"),
                        )
                        .await
                }
                RpcMethod::AnswerContinuedQuestion => {
                    self.chat.as_ref().unwrap().answer_continued_question(body["payload"].take()).await
                }
                RpcMethod::UpdateQueue => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .update_queue(&body["payload"])
                        .await
                }
                RpcMethod::CancelSession => self.chat.as_ref().unwrap().cancel(&body["payload"]),
                RpcMethod::ListAgentPresets | RpcMethod::ReadAgentPreset => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .agent_preset_roster(
                            &body["payload"],
                            matches!(method, RpcMethod::ReadAgentPreset),
                        )
                        .await
                }
                RpcMethod::SelectAgentPreset => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .select_agent_preset(&body["payload"])
                        .await
                }
                RpcMethod::Goal(operation) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .mutate_goal(operation, &body["payload"])
                        .await
                }
                RpcMethod::WebSearchProviders | RpcMethod::WebSearchTestConnection => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .web_search_rpc(
                            &body["payload"],
                            matches!(method, RpcMethod::WebSearchTestConnection),
                        )
                        .await
                }
                RpcMethod::McpConfig(operation) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .configure_mcp(operation, &body["payload"]["args"])
                        .await
                }
                RpcMethod::UserHooks(operation) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .configure_user_hooks(operation, &body["payload"]["args"])
                        .await
                }
                RpcMethod::Marketplace(operation) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .configure_marketplace(operation, &body["payload"]["args"])
                        .await
                }
                RpcMethod::Imported(operation) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .configure_imported(operation, &body["payload"]["args"])
                        .await
                }
                RpcMethod::NativePlugins(operation) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .configure_native_plugins(operation, &body["payload"]["args"])
                        .await
                }
                RpcMethod::SessionModels => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .session_models(&body["payload"])
                        .await
                }
                RpcMethod::SelectModel => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .select_model(&body["payload"])
                        .await
                }
                RpcMethod::RenameSession => {
                    self.chat.as_ref().unwrap().rename(&body["payload"]).await
                }
                RpcMethod::LlmModels => self.chat.as_ref().unwrap().models(false).await,
                RpcMethod::LlmProviders => self.chat.as_ref().unwrap().models(true).await,
                RpcMethod::DiscoverModels => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .discover_models(body["payload"].take())
                        .await
                }
                RpcMethod::DescribeSettings => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .describe_settings(&body["payload"])
                        .await
                }
                RpcMethod::OpenSettingsDocument => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .open_settings_document(&body["payload"])
                        .await
                }
                RpcMethod::ReadInstructions
                | RpcMethod::WriteInstructions
                | RpcMethod::ListMemories
                | RpcMethod::RemoveMemory => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .personalization_rpc(method.name(), &body["payload"])
                        .await
                }
                RpcMethod::UpdateSettings
                | RpcMethod::ReplaceSettings
                | RpcMethod::MutateSettings => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .write_settings(&body["payload"], method.name())
                        .await
                }
                RpcMethod::DescribeCredentials => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .describe_credentials(body["payload"].take())
                        .await
                }
                RpcMethod::Authorization(operation) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .authorization(operation, body["payload"].take())
                        .await
                }
                RpcMethod::SetCredential | RpcMethod::UnsetCredential => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .write_credential(
                            body["payload"].take(),
                            matches!(method, RpcMethod::SetCredential),
                        )
                        .await
                }
                RpcMethod::ListCommands => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .list_commands(&body["payload"]["args"])
                        .await
                }
                RpcMethod::ListSkills => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .list_skills(&body["payload"])
                        .await
                }
                RpcMethod::ReviewList => self.review_list(&body["payload"]).await,
                RpcMethod::ReviewWorkspace => self.review_workspace(&body["payload"]).await,
                RpcMethod::ReviewKeep | RpcMethod::ReviewUndo => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .review_action(&body["payload"], matches!(method, RpcMethod::ReviewUndo))
                        .await
                }
                RpcMethod::WorkspaceStatus | RpcMethod::SetWorkspaceTrust => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .workspace_status(
                            &body["payload"],
                            matches!(method, RpcMethod::SetWorkspaceTrust),
                        )
                        .await
                }
                RpcMethod::MessageFeedback(operation) => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .message_feedback_rpc(operation, &body["payload"]["args"]["request"])
                        .await
                }
                RpcMethod::SessionFeedback => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .session_feedback_record(&body["payload"]["args"]["request"])
                        .await
                }
                RpcMethod::ActionCardAct => {
                    Box::pin(self.chat.as_ref().unwrap().action_card_act(
                        &body["payload"]["args"], local_origin,
                    )).await
                }
                RpcMethod::PluginRecommendationInfo => {
                    Box::pin(self.chat.as_ref().unwrap().action_card_plugin_info(
                        &body["payload"]["args"],
                    )).await
                }
                RpcMethod::ExecuteCommand => {
                    self.chat
                        .as_ref()
                        .unwrap()
                        .execute_command(
                            body["payload"]["args"].take(),
                            permit.expect("command upload owns the buffer"),
                        )
                        .await
                }
            }
        } else {
            bad_request(method)
        };
        let message = json!({"type": "server-response", "rpcId": rpc_id.as_deref().unwrap_or("invalid-request"), "result": result});
        json_body(message)
    }

    async fn mutate_workspace_registry(&self, method: RpcMethod, body: Value) -> Value {
        let chat = Arc::clone(
            self.chat
                .as_ref()
                .expect("registry writes require a writable Host"),
        );
        // The RPC connection can close while the disk worker still owns a registry write.
        tokio::spawn(async move {
            match method {
                RpcMethod::CreateWorkspace => chat.create_workspace(&body["payload"]).await,
                RpcMethod::CreateSession => chat.create(&body["payload"]).await,
                RpcMethod::ArchiveSession | RpcMethod::UnarchiveSession => {
                    chat.archive_session(
                        &body["payload"],
                        matches!(method, RpcMethod::ArchiveSession),
                    )
                    .await
                }
                RpcMethod::RenameWorkspace
                | RpcMethod::DeleteWorkspace
                | RpcMethod::MoveWorkspace
                | RpcMethod::MoveWorkspaceSession => match workspace::Mutation::parse(&body) {
                    Some(mutation) => chat.modify_workspace(mutation).await,
                    None => bad_request(method),
                },
                _ => unreachable!("only registry mutations use this task"),
            }
        })
        .await
        .unwrap_or_else(|_| rpc_failure("workspace operation did not complete"))
    }

    async fn read_listing(&self, method: RpcMethod, read: fn(&Path) -> io::Result<Value>) -> Value {
        let Some(profile) = self.profile.clone() else {
            return rpc_failure(&format!(
                "{} requires an explicit HYDRA_HOME",
                method.name()
            ));
        };
        match tokio::task::spawn_blocking(move || read(&profile)).await {
            Ok(Ok(listing)) => json!({"ok": true, "value": listing}),
            Ok(Err(error)) => rpc_failure(&format!("{} unavailable: {error}", method.name())),
            Err(_) => rpc_failure("listing read did not complete"),
        }
    }

    async fn session_history(&self, payload: &Value) -> Value {
        let Some(request) = sessions::HistoryRequest::parse(payload) else {
            return bad_request(RpcMethod::SessionHistory);
        };
        let Some(profile) = self.profile.clone() else {
            return rpc_failure("session.history requires an explicit HYDRA_HOME");
        };
        let id = request.session_id.clone();
        let owned = self.chat.is_some();
        let action_cards = self.chat.as_ref().is_some_and(|chat| chat.action_cards_available());
        let preparation = self.chat.as_ref().map_or_else(request_image::Config::default, |chat| chat.attachment_config());
        let tail = request.before_seq.is_none();
        match tokio::task::spawn_blocking(move || sessions::history(&profile, &request, owned, preparation, action_cards))
            .await
        {
            Ok(Ok(Some(history))) => json!({"ok":true,"value":history}),
            Ok(Ok(None)) => {
                if let Some((chat, policy)) = self
                    .chat
                    .as_ref()
                    .and_then(|chat| chat.blank_policy(&id).map(|policy| (chat, policy)))
                {
                    let mut history =
                        session_events::page(&[], None, 1).expect("empty history is valid");
                    if tail {
                        sessions::add_image_limits(&mut history, -1, preparation);
                        if chat.blank_file_uploads(&id) {
                            history["projections"]["values"]["fileUploads"] = json!(true);
                            history["projections"]["values"]["imageUploads"] = json!(true);
                        }
                        history["projections"]["values"]["permissions"] = policy.projection();
                        if action_cards {
                            history["projections"]["values"]["actionCards"] = action_cards::State::default().projection();
                        }
                    }
                    return json!({"ok":true,"value":history});
                }
                json!({"ok":false,"error":{"code":"session-not-found","message":"session not found","details":{"sessionId":id}}})
            }
            Ok(Err(error)) => rpc_failure(&format!("session history unavailable: {error}")),
            Err(_) => rpc_failure("session history read did not complete"),
        }
    }

    async fn review_list(&self, payload: &Value) -> Value {
        let Some(session) = payload["sessionId"]
            .as_str()
            .filter(|session| !session.is_empty())
        else {
            return bad_request(RpcMethod::ReviewList);
        };
        let children = match payload.get("includeChildren") {
            Some(Value::Bool(children)) => *children,
            None => false,
            _ => return bad_request(RpcMethod::ReviewList),
        };
        let Some(profile) = self.profile.clone() else {
            return rpc_failure("review requires an explicit HYDRA_HOME");
        };
        let session = session.to_owned();
        match tokio::task::spawn_blocking(move || review::list(&profile, &session, children)).await
        {
            Ok(Ok(history)) => json!({"ok":true,"value":history}),
            _ => rpc_failure("could not read session review evidence"),
        }
    }

    async fn review_workspace(&self, payload: &Value) -> Value {
        let Some(request) = git_review::Request::parse(payload) else {
            return bad_request(RpcMethod::ReviewWorkspace);
        };
        let Some(profile) = &self.profile else {
            return rpc_failure("review requires an explicit HYDRA_HOME");
        };
        let live = self
            .chat
            .as_ref()
            .and_then(|chat| chat.session_cwd(&request.session_id));
        let cwd = if let Some(cwd) = live {
            cwd
        } else {
            let home = profile.clone();
            let session = request.session_id.clone();
            let loaded = tokio::task::spawn_blocking(move || {
                let mut artifacts = session_log::Store::open(&home)?.artifacts(Some(&session))?;
                Ok::<_, io::Error>(artifacts.pop().and_then(|artifact| artifact.header.cwd))
            })
            .await;
            match loaded {
                Ok(Ok(Some(cwd))) => cwd,
                Ok(Ok(None)) => {
                    return rpc_failure("Could not find the session's project workspace")
                }
                Ok(Err(error)) => return rpc_failure(&format!("Workspace review failed: {error}")),
                Err(_) => return rpc_failure("Workspace review read did not complete"),
            }
        };
        match git_review::read(profile, &cwd, request).await {
            Ok(review) => json!({"ok":true,"value":review}),
            Err(error) => rpc_failure(&format!("Workspace review failed: {error}")),
        }
    }

    async fn session_attachment(&self, payload: &Value) -> Value {
        let (Some(id), Some(attachment_id)) = (
            payload["sessionId"].as_str(),
            payload["attachmentId"].as_str(),
        ) else {
            return bad_request(RpcMethod::SessionAttachment);
        };
        if id.is_empty() || attachment_id.is_empty() {
            return bad_request(RpcMethod::SessionAttachment);
        }
        let Some(profile) = self.profile.clone() else {
            return rpc_failure("session.attachment requires an explicit HYDRA_HOME");
        };
        let session = id.to_owned();
        let attachment_id = attachment_id.to_owned();
        let owned = self.chat.is_some();
        use sessions::AttachmentRead;
        let (read, blank) = {
            let _disk = match &self.chat {
                Some(chat) => Some(chat.disk.lock().await),
                None => None,
            };
            let home = profile.clone();
            let read = tokio::task::spawn_blocking(move || {
                sessions::attachment(&home, &session, &attachment_id, owned)
            })
            .await;
            (
                read,
                self.chat
                    .as_ref()
                    .is_some_and(|chat| chat.blank_policy(id).is_some()),
            )
        };
        match read {
            Ok(Ok(AttachmentRead::Found(Ok(reference)))) => {
                match tokio::task::spawn_blocking(move || {
                    reference.base64(&profile).map(|data| (reference, data))
                })
                .await
                {
                    Ok(Ok((reference, data))) => {
                        json!({"ok":true,"value":{"attachment":reference,"data":data}})
                    }
                    Ok(Err(error)) => chat::media_error(error),
                    Err(_) => rpc_failure("attachment read did not complete"),
                }
            }
            Ok(Ok(AttachmentRead::Found(Err(error)))) => chat::media_error(error),
            Ok(Ok(AttachmentRead::Unreferenced)) => attachment_not_referenced(),
            Ok(Ok(AttachmentRead::MissingSession)) if blank => attachment_not_referenced(),
            Ok(Ok(AttachmentRead::MissingSession)) => {
                json!({"ok":false,"error":{"code":"session-not-found","message":"session not found","details":{"sessionId":id}}})
            }
            _ => rpc_failure("attachment authorization unavailable"),
        }
    }
}

fn same_authority(left: &Authority, right: &Authority, secure: bool) -> bool {
    let default_port = if secure { 443 } else { 80 };
    left.host().eq_ignore_ascii_case(right.host())
        && left.port_u16().unwrap_or(default_port) == right.port_u16().unwrap_or(default_port)
}

fn loopback(authority: &Authority, peer: SocketAddr) -> bool {
    let host = authority.host().trim_matches(['[', ']']);
    peer.ip().to_canonical().is_loopback()
        && (host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.to_canonical().is_loopback()))
}

fn same_origin(origin: &HeaderValue, authority: &Authority, secure: bool) -> bool {
    let prefix = if secure { "https://" } else { "http://" };
    origin
        .to_str()
        .ok()
        .and_then(|url| url.strip_prefix(prefix))
        .and_then(|origin| cli::parse_authority(origin).ok())
        .is_some_and(|origin| same_authority(&origin, authority, secure))
}

fn web_scheme(secure: bool) -> &'static str {
    if secure { "https" } else { "http" }
}

fn attachment_not_referenced() -> Value {
    chat::media_error(attachments::Error(
        "ATTACHMENT_NOT_REFERENCED",
        "Media is not referenced by this session.",
    ))
}

fn bad_request(method: RpcMethod) -> Value {
    json!({"ok":false,"error":{"code":"bad-request","message":format!("invalid {} request",method.name()),"details":{"issues":[]}}})
}

fn rpc_failure(message: &str) -> Value {
    json!({"ok": false, "error": {"code": "internal", "message": message, "details": {}}})
}

fn box_body(body: Full<Bytes>) -> HostBody {
    body.map_err(|never| match never {}).boxed_unsync()
}

fn response(status: StatusCode) -> Response<HostBody> {
    let mut response = Response::new(box_body(Full::default()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response
}

fn json_body(value: Value) -> Response<HostBody> {
    let mut response = response(StatusCode::OK);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    *response.body_mut() = box_body(Full::new(Bytes::from(value.to_string())));
    response
}

fn mcp_oauth_reply(accepted: bool) -> Response<HostBody> {
    let mut reply = response(if accepted { StatusCode::OK } else { StatusCode::BAD_REQUEST });
    for (name, value) in [
        ("content-type", "text/html; charset=utf-8"),
        ("cache-control", "no-store"),
        ("content-security-policy", "default-src 'none'; frame-ancestors 'none'"),
        ("referrer-policy", "no-referrer"),
    ] {
        reply.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    let text = if accepted {
        "The authorization response was received. Return to Hydra to check the result."
    } else {
        "This authorization response could not be used. Start a new connection in Hydra."
    };
    *reply.body_mut() = box_body(Full::new(Bytes::from_static(text.as_bytes())));
    reply
}

fn file_upload_reply(value: Value) -> Response<HostBody> {
    let mut reply = json_body(value);
    reply
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    reply
}

enum BinaryUpload {
    File(file_store::StagedFile),
    Image {
        bytes: Vec<u8>,
        media_type: attachments::Mime,
        name: Option<String>,
    },
}

impl BinaryUpload {
    fn finish(self, profile: &Path, preparation: request_image::Config) -> Result<attachments::StagedAttachment, attachments::Error> {
        match self {
            Self::File(file) => file.finish().map(attachments::StagedAttachment::File),
            Self::Image { bytes, media_type, name } => {
                let encoded_bytes = bytes.len();
                let attachment = attachments::publish_image_bytes(profile, bytes, media_type, name.as_deref(), preparation)?;
                Ok(attachments::StagedAttachment::Image { attachment, encoded_bytes })
            }
        }
    }
}

fn binary_upload_too_large(is_image: bool) -> Response<HostBody> {
    if is_image {
        return file_upload_reply(chat::media_error(attachments::Error(
            "IMAGE_TOO_LARGE",
            "Image exceeds the configured byte limit.",
        )));
    }
    response(StatusCode::PAYLOAD_TOO_LARGE)
}

fn cancelled_file_upload() -> Response<HostBody> {
    file_upload_reply(chat::media_error(attachments::Error(
        "ABORTED",
        "Attachment upload cancelled.",
    )))
}

fn present_reply(reply: deliverables_open::Reply) -> Response<HostBody> {
    let status = StatusCode::from_u16(reply.status).expect("valid presented file response status");
    let mut result = if let Some(body) = reply.body {
        json_body(body)
    } else {
        let mut result = response(status);
        if let Some(text) = reply.text {
            result.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            *result.body_mut() = box_body(Full::new(Bytes::from_static(text.as_bytes())));
        }
        result
    };
    *result.status_mut() = status;
    result
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    result
}

fn static_asset(path: &str) -> Option<&str> {
    match path {
        "/hydra.png" | "/manifest.webmanifest" => path.strip_prefix('/'),
        _ => {
            let mut parts = path.strip_prefix('/')?.split('/');
            match parts.next()? {
                "assets" => {
                    let name = match parts.next()? {
                        "fonts" | "langs" => parts.next()?,
                        name => name,
                    };
                    let (stem, ext) = name.rsplit_once('.')?;
                    if !asset_segment(stem) || !asset_segment(ext) {
                        return None;
                    }
                }
                "plugins" => {
                    let scope = parts.next()?.strip_prefix('@')?;
                    let name = parts.next()?;
                    if !asset_segment(scope)
                        || !asset_segment(name)
                        || !matches!(parts.next()?, "client.js" | "client.js.map")
                    {
                        return None;
                    }
                }
                _ => return None,
            }
            parts.next().is_none().then(|| &path[1..])
        }
    }
}

fn asset_segment(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('.')
        && !value.ends_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("json" | "map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

struct WebLaunch {
    frontend: PathBuf,
    bind: SocketAddr,
    trusted: Vec<Authority>,
    instance: Option<HeaderValue>,
    open_browser: bool,
    authenticate: bool,
    tls: Option<web_tls::Credentials>,
    public_host: Option<Authority>,
    invite_lifetime_ms: u64,
    pairing: remote_pairings::Config,
    session_sharing: Option<remote_access_http::Config>,
}

async fn serve(launch: WebLaunch) -> io::Result<()> {
    let supervised = launch.instance.is_some();
    let tls = launch.tls.as_ref().map(web_tls::acceptor).transpose()?;
    let secure = tls.is_some();
    let pairings = secure.then(|| remote_pairing_http::PairingRoutes::new(launch.pairing)).transpose()?;
    let dist = Dir::open_ambient_dir(&launch.frontend, ambient_authority())?;
    let index = dist.read("index.html")?;
    let listener = TcpListener::bind(launch.bind).await?;
    let address = listener.local_addr()?;
    let mut authorities = vec![address
        .to_string()
        .parse::<Authority>()
        .expect("socket address")];
    let public_authority = match launch.public_host {
        Some(host) => cli::parse_authority(&format!("{}:{}", host.host(), address.port()))?,
        None => authorities[0].clone(),
    };
    if !same_authority(&public_authority, &authorities[0], secure) {
        authorities.push(public_authority.clone());
    }
    for alias in launch.trusted {
        let authority = if alias.port().is_some() {
            alias
        } else {
            cli::parse_authority(&format!("{}:{}", alias.host(), address.port()))?
        };
        authorities.push(authority);
    }
    let profile = cli::profile()?;
    let home = env::home_dir()
        .ok_or_else(|| io::Error::other("Host account home directory unavailable"))?;
    let browser = if supervised {
        browser_pipe::Desktop::from_env()?
    } else {
        None
    };
    let from_settings =
        !supervised || env::var("HYDRA_RUST_CHAT_FROM_SETTINGS").as_deref() == Ok("1");
    let fallback = model::Model::configured()?;
    let chat = if from_settings || fallback.is_some() {
        let path = profile
            .as_ref()
            .ok_or_else(|| io::Error::other("Rust chat writes require an absolute HYDRA_HOME"))?;
        Some(chat::Chat::open_for_host(
            path.clone(),
            fallback,
            from_settings,
            browser.clone(),
            chat::Surface::Web,
            supervised,
        )?)
    } else {
        None
    };
    let config = chat
        .as_ref()
        .map_or_else(host_actions::Config::default, |chat| {
            chat.host_actions_config()
        });
    let actions =
        host_actions::HostActions::new(&launch.bind.ip().to_string(), home.clone(), config)?;
    let bundle_poll_ms = chat.as_ref().map(|chat| chat.client_bundle_poll_ms()).transpose()?.unwrap_or(0);
    let (mut index, bundle_monitor) = native_surfaces::select(
        &launch.frontend,
        &index,
        actions.kind(),
        bundle_poll_ms,
    )?;
    let description = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "cwd": env::current_dir()?.to_string_lossy(),
        "home": home.to_string_lossy(),
        "attachedSessions": 0,
        "canOpenPath": actions.can_open_path(),
        "capabilities": {"schedule": chat.is_some(), "agentTeams": chat.is_some()},
    });
    let inspection = chat
        .as_ref()
        .map_or_else(Default::default, |chat| Arc::clone(&chat.inspection));
    let device_hub = chat
        .as_ref()
        .and_then(|chat| chat.device_hub_config())
        .map(device_hub::Hub::new)
        .transpose()
        .map_err(|error| io::Error::other(error.message))?;
    let authentication = if launch.authenticate {
        let profile = profile.as_deref().ok_or_else(|| io::Error::other("Web authentication requires HYDRA_HOME"))?;
        Some(web_auth::Auth::open_for_authorities(profile, secure, &authorities)?)
    } else {
        None
    };
    let origin = format!("{}://{public_authority}", web_scheme(secure));
    let invitations = secure.then(|| {
        remote_invite::Invitations::new(public_authority, origin.clone(), launch.invite_lifetime_ms)
    });
    let remote_access = remote_access::Registry::default();
    let session_shares = launch.session_sharing.map(|config| {
        if !secure || authentication.is_none() || chat.is_none() {
            return Err(io::Error::other("Session sharing requires an authenticated HTTPS chat Host"));
        }
        remote_access_shares::Shares::new(&remote_access, config.lifetime, config.capacity)
    }).transpose()?;
    let creator_monitor = if let Some(profile) = profile.as_deref().filter(|_| chat.is_some() && index.supports_watch()) {
        let (creators, monitor) = creation_client::start(profile).await?;
        index.creators = Some(creators);
        Some(monitor)
    } else {
        None
    };
    let index = Arc::new(index);
    let host = Arc::new(Host {
        authorities,
        instance: launch.instance,
        dist,
        index,
        description,
        profile,
        chat,
        prompt_buffer: Arc::new(Semaphore::new(1)),
        workspace_files: Arc::new(workspace_files::Runtime::default()),
        actions,
        inspection,
        device_hub,
        authentication,
        remote_access,
        session_shares,
        invitations,
        pairings,
        secure,
    });
    let stopped = async move {
        if supervised {
            parent_pipe_closed(browser).await
        } else {
            stop_signal().await
        }
    };
    tokio::pin!(stopped);
    let url = match &host.authentication {
        Some(auth) => auth.launch_url(&origin),
        None => origin,
    };
    println!("hydra web: {url}");
    io::stdout().flush()?;
    if launch.open_browser {
        std::thread::spawn(move || {
            if let Err(error) = hydra_desktop::system_open::open_url(&url) {
                eprintln!("hydra: could not open the default browser ({error})");
            }
        });
    }
    let mut connections = JoinSet::new();
    let handshakes = Arc::new(Semaphore::new(64));
    let outcome = loop {
        tokio::select! {
            biased;
            stopped = &mut stopped => break stopped,
            Some(_) = connections.join_next(), if !connections.is_empty() => {},
            incoming = listener.accept() => {
                let (stream, peer) = match incoming {
                    Ok(connection) => connection,
                    Err(error) => break Err(error),
                };
                let host = Arc::clone(&host);
                if let Some(acceptor) = tls.clone() {
                    let Ok(permit) = Arc::clone(&handshakes).try_acquire_owned() else { continue };
                    connections.spawn(async move {
                        let handshake = tokio::time::timeout(std::time::Duration::from_secs(5), acceptor.accept(stream)).await;
                        drop(permit);
                        if let Ok(Ok(stream)) = handshake {
                            serve_web_connection(host, stream, peer).await;
                        }
                    });
                } else {
                    connections.spawn(serve_web_connection(host, stream, peer));
                }
            }
        }
    };
    if let Some(auth) = &host.authentication {
        auth.stop();
    }
    host.workspace_files.shutdown().await;
    connections.shutdown().await;
    if let Some(monitor) = bundle_monitor {
        monitor.shutdown().await;
    }
    if let Some(monitor) = creator_monitor {
        monitor.shutdown().await;
    }
    host.actions.shutdown().await;
    host.inspection.shutdown();
    if let Some(chat) = &host.chat {
        chat.gracefully_shutdown().await;
    }
    outcome
}

async fn serve_web_connection<IO>(host: Arc<Host>, stream: IO, peer: SocketAddr)
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let service = service_fn(move |request| {
        let host = Arc::clone(&host);
        async move { Ok::<_, Infallible>(host.request(request, peer).await) }
    });
    let _ = http1::Builder::new().half_close(true).timer(TokioTimer::new())
        .serve_connection(TokioIo::new(stream), service).with_upgrades().await;
}

async fn parent_pipe_closed(browser: Option<Arc<browser_pipe::Desktop>>) -> io::Result<()> {
    let (stop, stopped) = oneshot::channel();
    std::thread::Builder::new()
        .name("hydra-desktop-pipe".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            if let Some(browser) = browser {
                browser.read_parent(input);
            } else {
                let _ = io::copy(&mut input, &mut io::sink());
            }
            let _ = stop.send(());
        })?;
    let _ = stopped.await;
    Ok(())
}

async fn stop_signal() -> io::Result<()> {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            interrupt = tokio::signal::ctrl_c() => interrupt,
            _ = term.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

fn desktop_launch(frontend: PathBuf) -> io::Result<WebLaunch> {
    let instance = env::var("HYDRA_RUST_DESKTOP_INSTANCE")
        .map_err(|_| io::Error::other("missing HYDRA_RUST_DESKTOP_INSTANCE"))?;
    if instance.len() != 32
        || !instance
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a 32-character lowercase hexadecimal Host instance ID",
        ));
    }
    Ok(WebLaunch {
        frontend,
        bind: (Ipv4Addr::LOCALHOST, 0).into(),
        trusted: Vec::new(),
        instance: Some(HeaderValue::from_str(&instance).expect("validated instance header")),
        open_browser: false,
        authenticate: false,
        tls: None,
        public_host: None,
        invite_lifetime_ms: remote_invite::DEFAULT_LIFETIME_MS,
        pairing: remote_pairings::Config::default(),
        session_sharing: None,
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("hydra: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if matches!(args.as_slice(), [flag] if flag == "--internal-directory-picker") {
        host_actions::picker_child()?;
        return Ok(ExitCode::SUCCESS);
    }
    if matches!(args.as_slice(), [flag] if flag == shell_sandbox::WORKER) {
        return Ok(match shell_sandbox::worker_main() {
            Ok(code) => std::process::exit(code as i32),
            Err(error) => {
                eprintln!("hydra-shell-sandbox: {error}");
                ExitCode::from(127)
            }
        });
    }
    if matches!(args.as_slice(), [flag] if flag == sandbox::WORKER) {
        return Ok(ExitCode::from(sandbox::worker_main()?));
    }
    if matches!(args.as_slice(), [flag] if flag == code::WORKER) {
        code::worker_main()?;
        return Ok(ExitCode::SUCCESS);
    }
    if matches!(args.as_slice(), [flag] if flag == workflow_worker::WORKER) {
        workflow_worker::worker_main()?;
        return Ok(ExitCode::SUCCESS);
    }
    let launch = match cli::parse(args)? {
        cli::Invocation::DesktopChild(frontend) => desktop_launch(frontend)?,
        cli::Invocation::Web(web) => WebLaunch {
            frontend: web.frontend,
            bind: web.bind,
            trusted: web.trusted,
            open_browser: web.open_browser,
            authenticate: web.authenticate,
            instance: None,
            tls: web.tls,
            public_host: web.public_host,
            invite_lifetime_ms: web.invite_lifetime_ms,
            pairing: web.pairing,
            session_sharing: web.session_sharing,
        },
        cli::Invocation::Desktop(frontend) => return Ok(cli::desktop(frontend)?),
        cli::Invocation::Headless(args) => return Ok(headless::run(args)),
        cli::Invocation::Plugins(args) => return Ok(plugin_bundles::run(args)?),
        cli::Invocation::Exit(exit) => return Ok(exit),
        cli::Invocation::Migrate(args) => {
            migration::run(args)?;
            return Ok(ExitCode::SUCCESS);
        }
        cli::Invocation::Acp => {
            acp::run()?;
            return Ok(ExitCode::SUCCESS);
        }
        cli::Invocation::JsonRpc => {
            jsonrpc::run()?;
            return Ok(ExitCode::SUCCESS);
        }
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(Box::pin(serve(launch)))?;
    Ok(ExitCode::SUCCESS)
}
