/** Locale bundles for the plugin configuration section and its plugin cards. */

/** Locale keys these surfaces render. */
export type PluginsSettingsLocaleKey =
  | 'mcpOverviewTitle' | 'mcpOverviewDescription' | 'mcpRefresh' | 'userMcpRefresh'
  | 'importedMcpDescription' | 'mcpManageSignIn' | 'mcpAccountsUnavailable'
  | 'mcpLocalTransport' | 'mcpRemoteTransport' | 'mcpPluginDisabled' | 'mcpServerDetails' | 'mcpToolsCount'
  | 'mcpToolsAndPermissions' | 'mcpPermissionsDescription' | 'mcpToolsUnavailable'
  | 'mcpAuthRequired' | 'mcpAuthConnected' | 'mcpAuthConnecting' | 'mcpAuthReconnect' | 'mcpAuthUnsupported'
  | 'mcpAuthHeaders' | 'mcpAuthBearer' | 'mcpAuthNone'
  | 'mcpCommandDescription' | 'mcpCommandUnavailable' | 'mcpCommandFailed' | 'mcpCommandGlobal'
  | 'mcpCommandWorkspace' | 'mcpCommandBuiltin' | 'mcpCommandUnreported' | 'mcpCommandEmpty'
  | 'userMcpNameTaken' | 'userHooksNameTaken' | 'mcpLoadError' | 'mcpRetry'
  | 'nav' | 'title' | 'intro' | 'tabs' | 'search' | 'configurableTab' | 'mcpTab' | 'hooksTab' | 'empty' | 'emptySearch'
  | 'overridden' | 'reset' | 'readOnly' | 'expand' | 'collapse'
  | 'save' | 'saving' | 'discard' | 'unsaved' | 'saveFailed' | 'invalidNumber'
  | 'bashTitle' | 'bashDescription' | 'bashTimeoutMs' | 'bashTimeoutMsHint'
  | 'bashMaxOutputBytes' | 'bashMaxOutputBytesHint'
  | 'agentLoopTitle' | 'agentLoopDescription' | 'agentLoopMaxParallel' | 'agentLoopMaxParallelHint'
  | 'pageMemoryTitle' | 'pageMemoryDescription' | 'pageMemoryRole' | 'pageMemoryRoleHint'
  | 'pageMemoryLocale' | 'pageMemoryLocaleHint' | 'pageMemoryStorageDir' | 'pageMemoryStorageDirHint'
  | 'pageMemoryMaxRecordBytes' | 'pageMemoryMaxRecordBytesHint' | 'pageMemoryMaxWorkflows' | 'pageMemoryMaxWorkflowsHint'
  | 'pageMemoryMaxPages' | 'pageMemoryMaxPagesHint' | 'pageMemoryMaxContextBytes' | 'pageMemoryMaxContextBytesHint'
  | 'pageMemoryMaxObservations' | 'pageMemoryMaxObservationsHint' | 'pageMemoryMaxHistory' | 'pageMemoryMaxHistoryHint'
  | 'pageMemoryVerificationTimeout' | 'pageMemoryVerificationTimeoutHint'
  | 'webSearchTitle' | 'webSearchDescription'
  | 'webSearchApiKey' | 'webSearchApiKeyHint' | 'webSearchApiKeySet' | 'webSearchApiKeyUnset'
  | 'webSearchBaseUrl' | 'webSearchBaseUrlHint' | 'webSearchMaxUses' | 'webSearchMaxUsesHint'
  | 'mcpTitle' | 'mcpDescription' | 'mcpUnavailable'
  | 'mcpLoading' | 'mcpEnabled' | 'mcpToggleFailed' | 'mcpServerNotStarted' | 'mcpServerStarting' | 'mcpServerConnected' | 'mcpServerFailed'
  | 'importedMcpTitle' | 'importedMcpEmpty' | 'importedMcpEmptySearch' | 'mcpToolApproval' | 'mcpApprovalAsk' | 'mcpApprovalAllow' | 'mcpApprovalDeny' | 'enable' | 'disable' | 'disabled'
  | 'mcpApiKey' | 'mcpApiKeyHint' | 'mcpApiKeySet' | 'mcpApiKeyUnset'
  | 'userMcpTitle' | 'userMcpDescription' | 'userMcpAdd' | 'userMcpAddTitle' | 'userMcpEditTitle'
  | 'userMcpFormDescription' | 'userMcpEmpty' | 'userMcpEmptySearch' | 'userMcpLoadError' | 'userMcpRetry'
  | 'userMcpMutationError' | 'userMcpSaveError' | 'userMcpEdit' | 'userMcpRemove' | 'userMcpSave'
  | 'userMcpCancel' | 'userMcpClose' | 'userMcpName' | 'userMcpTransport' | 'userMcpTransportStdio'
  | 'userMcpTransportHttp' | 'userMcpCommand' | 'userMcpArgs' | 'userMcpCwd' | 'userMcpEnv'
  | 'userMcpCwdHint' | 'userMcpWorkspaceCwdHint'
  | 'userMcpEnvHint' | 'userMcpEnvInvalid' | 'userMcpEnvStored' | 'userMcpUrl' | 'userMcpUrlInvalid' | 'userMcpHeaders'
  | 'userMcpHeadersHint' | 'userMcpHeadersInvalid' | 'userMcpHeadersStored' | 'userMcpTools'
  | 'userMcpAuthentication' | 'userMcpAuthenticationHeaders' | 'userMcpAuthenticationOAuth'
  | 'userMcpOAuthKey' | 'userMcpOAuthClient' | 'userMcpOAuthScope' | 'userMcpOAuthAccountsHint'
  | 'userMcpOAuthReplacesHeader' | 'userMcpOAuthInvalid' | 'userMcpOAuthHeadersInvalid'
  | 'userMcpStarted' | 'userMcpStarting' | 'userMcpFailed' | 'userMcpInvalid'
  | 'userHooksDescription' | 'userHooksTrust' | 'userHooksAdd' | 'userHooksAddTitle'
  | 'userHooksEditTitle' | 'userHooksFormDescription' | 'userHooksEmpty' | 'userHooksEmptySearch'
  | 'userHooksLoading' | 'userHooksLoadError' | 'userHooksRetry' | 'userHooksMutationError'
  | 'userHooksSaveError' | 'userHooksEdit' | 'userHooksRemove' | 'userHooksSave' | 'userHooksCancel'
  | 'userHooksClose' | 'userHooksName' | 'userHooksDialect' | 'userHooksDialectClaudeCode'
  | 'userHooksDialectCodex' | 'userHooksSource' | 'userHooksSourceInline' | 'userHooksSourceFile'
  | 'userHooksInlineSource' | 'userHooksPath' | 'userHooksConfig' | 'userHooksConfigHint'
  | 'userHooksConfigInvalid' | 'userHooksPluginRoot' | 'userHooksProjectDir' | 'userHooksEvents'
  | 'userHooksStarted' | 'userHooksFailed' | 'userHooksInvalid' | 'userHooksUnavailable'

/** English copy. */
export const en: Record<PluginsSettingsLocaleKey, string> = {
  mcpOverviewTitle: 'MCP connections',
  mcpOverviewDescription: 'Manage your servers and the connections provided by installed plugins.',
  mcpRefresh: 'Refresh MCP servers',
  userMcpRefresh: 'Refresh your MCP servers',
  importedMcpDescription: 'Claude and Codex plugins keep their own server settings. Enable the plugin and the server to use its tools.',
  mcpManageSignIn: 'Manage sign-in',
  mcpAccountsUnavailable: 'Connector accounts is unavailable. Enable the server and try again.',
  mcpLocalTransport: 'Local command',
  mcpRemoteTransport: 'Remote HTTP',
  mcpPluginDisabled: 'Plugin is disabled. Enable it in the Plugins tab to connect.',
  mcpServerDetails: 'Server details',
  mcpToolsCount: 'tools',
  mcpToolsAndPermissions: 'Tools and permissions',
  mcpPermissionsDescription: 'Choose whether each tool asks for approval, is allowed, or is blocked.',
  mcpToolsUnavailable: 'Tools appear after the server connects.',
  mcpAuthRequired: 'Sign-in required',
  mcpAuthConnected: 'Signed in',
  mcpAuthConnecting: 'Signing in…',
  mcpAuthReconnect: 'Sign in again',
  mcpAuthUnsupported: 'Sign-in unavailable on this Host',
  mcpAuthHeaders: 'Header authentication',
  mcpAuthBearer: 'Bearer token',
  mcpAuthNone: 'No configured authentication',
  mcpCommandDescription: 'List configured MCP servers and their reported state',
  mcpCommandUnavailable: 'Inventory is unavailable on this connection.',
  mcpCommandFailed: 'Inventory could not be loaded. Open MCP settings to retry.',
  mcpCommandGlobal: 'Global configuration',
  mcpCommandWorkspace: 'Current workspace',
  mcpCommandBuiltin: 'Built-in plugin control',
  mcpCommandUnreported: 'Runtime state not reported',
  mcpCommandEmpty: 'No configured MCP servers were reported.',
  userMcpCwdHint: 'Leave empty to use the Host working directory.',
  userMcpWorkspaceCwdHint: 'Leave empty to use this workspace root.',
  userMcpNameTaken: 'A server with this name already exists. Edit it or choose another name.',
  userHooksNameTaken: 'A hook record with this name already exists. Edit it or choose another name.',
  mcpLoadError: 'MCP servers could not be loaded.',
  mcpRetry: 'Retry',
  nav: 'Plugins',
  title: 'Plugins',
  intro: 'Configure and inspect the plugins installed in this deployment.',
  tabs: 'Plugin views',
  search: 'Search plugins, skills, hooks, marketplaces, and MCP servers',
  configurableTab: 'Configuration',
  mcpTab: 'MCP',
  hooksTab: 'Hooks',
  empty: 'This deployment exposes no plugin settings.',
  emptySearch: 'No plugin settings match this search.',
  overridden: 'Overridden',
  reset: 'Reset to default',
  readOnly: 'This deployment stores settings read-only.',
  expand: 'Show settings',
  collapse: 'Hide settings',
  save: 'Save',
  saving: 'Saving…',
  discard: 'Discard',
  unsaved: 'Unsaved',
  saveFailed: 'The deployment did not accept these values; they were left for you to correct.',
  invalidNumber: 'Enter a number, or leave blank to use the default.',
  bashTitle: 'Shell',
  bashDescription: 'Limits every command the agent runs.',
  bashTimeoutMs: 'Command timeout (ms)',
  bashTimeoutMsHint: 'How long one command may run before it is terminated.',
  bashMaxOutputBytes: 'Output cap per stream (bytes)',
  bashMaxOutputBytesHint: 'Output beyond this spills to a temporary file rather than being lost.',
  agentLoopTitle: 'Agent loop',
  agentLoopDescription: 'How the agent dispatches tool calls.',
  agentLoopMaxParallel: 'Parallel tool calls',
  agentLoopMaxParallelHint: 'Upper bound on parallel-safe calls running at once within one step.',
  pageMemoryTitle: 'Page Memory',
  pageMemoryDescription: 'Verified task guidance for the current Browser page.',
  pageMemoryRole: 'Application role',
  pageMemoryRoleHint: 'Separates stored guidance by the role using this workspace.',
  pageMemoryLocale: 'Locale',
  pageMemoryLocaleHint: 'Separates stored guidance by language and regional formatting.',
  pageMemoryStorageDir: 'Storage directory',
  pageMemoryStorageDirHint: 'Absolute parent directory for private page-memory databases.',
  pageMemoryMaxRecordBytes: 'Maximum record size (bytes)',
  pageMemoryMaxRecordBytesHint: 'Largest workflow record that can be stored.',
  pageMemoryMaxWorkflows: 'Maximum workflows',
  pageMemoryMaxWorkflowsHint: 'Maximum workflows retained in one page-memory database.',
  pageMemoryMaxPages: 'Maximum pages',
  pageMemoryMaxPagesHint: 'Maximum page keys retained in one page-memory database.',
  pageMemoryMaxContextBytes: 'Context limit (bytes)',
  pageMemoryMaxContextBytesHint: 'Maximum recalled context sent to the agent.',
  pageMemoryMaxObservations: 'Maximum observations',
  pageMemoryMaxObservationsHint: 'Maximum targeted Browser observations retained in one turn.',
  pageMemoryMaxHistory: 'Maximum history',
  pageMemoryMaxHistoryHint: 'Maximum durable verification traces retained for offline replay.',
  pageMemoryVerificationTimeout: 'Verification timeout (ms)',
  pageMemoryVerificationTimeoutHint: 'Maximum time spent checking live page anchors.',
  webSearchTitle: 'Web Search',
  webSearchDescription: 'Search provider, credentials, and result limits.',
  webSearchApiKey: 'API key',
  webSearchApiKeyHint: 'Stored outside the settings file. Leave blank to keep the current key.',
  webSearchApiKeySet: 'A key is configured.',
  webSearchApiKeyUnset: 'No key is configured; search is unavailable until one is.',
  webSearchBaseUrl: 'Endpoint',
  webSearchBaseUrlHint: 'Leave blank to use the provider default.',
  webSearchMaxUses: 'Max searches per request',
  webSearchMaxUsesHint: 'How many times one request may search before it must answer.',
  mcpTitle: 'Obsidian MCP',
  mcpDescription: 'Knowledge access through the local Obsidian MCP server at 127.0.0.1:27123.',
  mcpUnavailable: 'The Obsidian MCP plugin is disabled or unavailable.',
  mcpLoading: 'Reading MCP servers…',
  mcpEnabled: 'Enabled',
  mcpToggleFailed: 'The MCP plugin state could not be changed.',
  importedMcpTitle: 'Plugin MCP servers',
  importedMcpEmpty: 'No imported plugins provide MCP servers.',
  importedMcpEmptySearch: 'No imported MCP servers match this search.',
  mcpToolApproval: 'Approval for tool',
  mcpApprovalAsk: 'Ask each time',
  mcpApprovalAllow: 'Always allow',
  mcpApprovalDeny: 'Always deny',
  enable: 'Enable',
  disable: 'Disable',
  disabled: 'Disabled',
  mcpServerNotStarted: 'Not started',
  mcpServerStarting: 'Connecting…',
  mcpServerConnected: 'Connected',
  mcpServerFailed: 'Connection failed',
  mcpApiKey: 'API key',
  mcpApiKeyHint: 'Stored outside the settings file. Leave blank to keep the current key.',
  mcpApiKeySet: 'A key is configured.',
  mcpApiKeyUnset: 'No key is configured; Obsidian MCP is unavailable until one is.',
  userMcpTitle: 'Your MCP servers',
  userMcpDescription: 'Saved in your settings file, so they come back the next time you start.',
  userMcpAdd: 'Add server',
  userMcpAddTitle: 'Add MCP server',
  userMcpEditTitle: 'Edit MCP server',
  userMcpFormDescription: 'A new server is saved switched off. Turn it on when you are ready to run it.',
  userMcpEmpty: 'You have not added any MCP servers.',
  userMcpEmptySearch: 'No matching MCP servers.',
  userMcpLoadError: 'Your MCP servers are temporarily unavailable.',
  userMcpRetry: 'Retry',
  userMcpMutationError: 'The server could not be changed.',
  userMcpSaveError: 'The server was not saved. Check the fields and try again.',
  userMcpEdit: 'Edit',
  userMcpRemove: 'Remove',
  userMcpSave: 'Save server',
  userMcpCancel: 'Cancel',
  userMcpClose: 'Close',
  userMcpName: 'Name',
  userMcpTransport: 'Connection',
  userMcpTransportStdio: 'Local command (stdio)',
  userMcpTransportHttp: 'Remote endpoint (HTTP)',
  userMcpCommand: 'Command',
  userMcpArgs: 'Arguments, one per line',
  userMcpCwd: 'Working directory',
  userMcpEnv: 'Environment, one NAME=value per line',
  userMcpEnvHint: 'Values are never shown again. Leave blank to keep what is saved.',
  userMcpEnvInvalid: 'Each line needs a NAME=value pair.',
  userMcpEnvStored: 'Environment',
  userMcpUrl: 'Endpoint URL',
  userMcpUrlInvalid: 'Do not put a username or password in the URL. Store authentication in headers or a secret reference.',
  userMcpHeaders: 'Headers, one Name=value per line',
  userMcpHeadersHint: 'Values are never shown again. Leave blank to keep what is saved.',
  userMcpHeadersInvalid: 'Each line needs a Name=value pair.',
  userMcpHeadersStored: 'Headers',
  userMcpAuthentication: 'Authentication',
  userMcpAuthenticationHeaders: 'None or configured headers',
  userMcpAuthenticationOAuth: 'OAuth sign-in',
  userMcpOAuthKey: 'Credential key',
  userMcpOAuthClient: 'Client ID (optional)',
  userMcpOAuthScope: 'Scopes (optional, separated by spaces)',
  userMcpOAuthAccountsHint: 'Enable this server, then open Connector accounts to sign in.',
  userMcpOAuthReplacesHeader: 'Saving OAuth removes the saved Authorization header.',
  userMcpOAuthInvalid: 'Use a credential key beginning with mcp-client/ followed by a lowercase letter, lowercase letters, digits or hyphens.',
  userMcpOAuthHeadersInvalid: 'Remove the Authorization header to use OAuth sign-in.',
  userMcpTools: 'Tools',
  userMcpStarted: 'Connected',
  userMcpStarting: 'Connecting…',
  userMcpFailed: 'Could not connect',
  userMcpInvalid: 'Saved settings are incomplete',
  userHooksDescription: 'Saved in your settings file, so they come back the next time you start.',
  userHooksTrust: 'A hook runs commands on your machine. Only enable hooks you wrote or trust.',
  userHooksAdd: 'Add hooks',
  userHooksAddTitle: 'Add hooks',
  userHooksEditTitle: 'Edit hooks',
  userHooksFormDescription: 'A new hook record is saved switched off. Turn it on when you are ready to run it.',
  userHooksEmpty: 'You have not added any hooks.',
  userHooksEmptySearch: 'No matching hooks.',
  userHooksLoading: 'Reading hooks…',
  userHooksLoadError: 'Your hooks are temporarily unavailable.',
  userHooksRetry: 'Retry',
  userHooksMutationError: 'The hooks could not be changed.',
  userHooksSaveError: 'The hooks were not saved. Check the fields and try again.',
  userHooksEdit: 'Edit',
  userHooksRemove: 'Remove',
  userHooksSave: 'Save hooks',
  userHooksCancel: 'Cancel',
  userHooksClose: 'Close',
  userHooksName: 'Name',
  userHooksDialect: 'Format',
  userHooksDialectClaudeCode: 'Claude Code',
  userHooksDialectCodex: 'Codex',
  userHooksSource: 'Definitions',
  userHooksSourceInline: 'Written here',
  userHooksSourceFile: 'Read from a file',
  userHooksInlineSource: 'Written in your settings file',
  userHooksPath: 'File path',
  userHooksConfig: 'Hook definitions (JSON)',
  userHooksConfigHint: 'Paste an existing hooks.json, with or without its "hooks" wrapper.',
  userHooksConfigInvalid: 'Enter a JSON object of hook events.',
  userHooksPluginRoot: 'Plugin root (optional)',
  userHooksProjectDir: 'Project directory (optional)',
  userHooksEvents: 'Events',
  userHooksStarted: 'Active',
  userHooksFailed: 'Could not start',
  userHooksInvalid: 'Definitions could not be read',
  userHooksUnavailable: 'Hook management is available from the local desktop app only.',
}
