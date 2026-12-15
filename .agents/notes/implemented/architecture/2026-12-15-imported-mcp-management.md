# Agent Note: Claude and Codex MCP servers in plugin settings

Status: implemented

## Problem

Some marketplace packages declare an MCP resource URI or OAuth client. Rejecting every such package hides its other capabilities. Ignoring the declaration could start a server with different authorization or tool permissions.

## Decision

The [native importer](../../../../apps/desktop/src/host_imported_mcp.rs) and [Node importer](../../../../packages/host/plugin-runtime/src/index.ts) normalize stdio and HTTP declarations before activation. They report the transport, authentication method, endpoint origin and connection state separately. The [MCP tab](../../../../packages/client/ui-settings-plugins/src/client/McpSettingsTab.tsx) distinguishes user records and plugin servers. The user can inspect the owning plugin, enable a server, refresh its status and change individual tool approvals.

The [native runtime](../../../../apps/desktop/src/host_mcp.rs) adds enabled plugin servers to the existing [MCP OAuth manager](2026-12-12-native-mcp-oauth.md). The Host derives a reserved credential key from the installed plugin identity and the original server name. A manifest cannot supply this key. The settings page opens the existing account controls for sign-in. Static header values, arguments, full URLs and OAuth grants stay out of the imported server list.

## Alternatives considered

Using only the original server name would let unrelated plugins share an account. Accepting an arbitrary resource URI would require the account manager to track that audience separately from the endpoint. The native importer rejects other origins and leaves distinct paths unavailable until that distinction is supported.

## Consequences

Installation, plugin activation, server activation, account consent and tool approval remain separate choices. A Host that cannot honor the requested credentials or restrictions reports the server as unavailable. Node keeps imported OAuth servers disconnected. The [native integration test](../../../../apps/desktop/tests/fixtures/host-imported-mcp.rs) exercises two plugins with the same server name across restart, tool use and sign-out. The [browser replay](../../../../apps/web/tests/plugin-mcp.e2e.ts) covers the settings controls.
