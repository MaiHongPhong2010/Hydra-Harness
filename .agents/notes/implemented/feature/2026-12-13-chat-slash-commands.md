# Agent Note: Chat commands use the current session and provider

Status: implemented

## Problem

The composer offered model selection and Host commands. Renaming a chat required the sidebar. Forking a Git-backed conversation always created a checkout. Users also needed to see the selected model's processing options and account limits without changing the active provider.

## Decision

The [command registry](../../../../packages/client/ui-commands/src/client/service.ts) dispatches browser actions and selection popups against their originating session. The [input trigger package](../../../../packages/client/ui-input-trigger/src/client/command.ts) owns the types that allow the conversation to register commands without importing its overlay. A direct action can accept a title. Its completion cannot clear a different draft or a replacement scope.

[Workspace commands](../../../../packages/client/ui-workspace/src/client/commands.ts) call the existing session and workspace services. The [native fork operation](../../../../apps/desktop-rust/src/host_session_versions.rs) distinguishes the source workspace, a required Git worktree and the automatic default used by existing callers. A required checkout failure prevents child publication. The Node Host refuses explicit worktrees.

The [model controls](../../../../packages/client/ui-model-selection/src/client/commands.ts) resolve choices against the selected provider and model. Processing priority uses the existing shared preference and requires confirmation. [Session status](../../../../packages/client/ui-conversation/src/client/status-command.ts) distinguishes measured context from model capacity. The [native model](../../../../apps/desktop-rust/src/host_model.rs) supplies the authentication mode and an account reference only when it can resolve them. API keys and ambiguous account pools cannot borrow a different account's usage.

[Initialization](../../../../packages/client/ui-conversation/src/client/init-command.ts) queues an ordinary agent prompt. [Sharing](../../../../packages/client/ui-conversation/src/client/share-command.ts) [loads earlier pages](../../../../packages/client/runtime/src/client/sessions/session.ts) of the same history version and stops if continuity cannot be verified. It requires an explicit choice and excludes private reasoning, tool data, drafts and attachments. The [MCP list](../../../../packages/client/ui-settings-plugins/src/client/mcp-command.ts) uses the Host's workspace inventory or the global inventory for projectless chats. A workspace can replace the full server list, including with an empty list. The popup omits server arguments and credentials.

## Alternatives considered

**Execute every command as a prompt.** Chat management would require model calls and tool permissions for actions the browser can perform directly.

**Reuse the first available account.** Providers may rotate accounts and different routes can share a model ID. This could show a different account's usage.

## Consequences

Commands that open a browser control require the assembled client. The [keyless Web scenario](../../../../apps/web/tests/slash-controls.e2e.ts) checks visible behavior and a local Markdown download. The [native HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-session-versions.rs) verifies workspace placement and failure before publication.
