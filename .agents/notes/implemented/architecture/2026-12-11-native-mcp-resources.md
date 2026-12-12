# Agent Note: MCP resources in the native Agent

Status: implemented

## Problem

DeepSeek's native tool registry exposes resource lists, URI templates and reads for servers visible to the Agent. Rust already owns MCP configuration, connection retirement and tool presentation. The resource commands need those same session scopes and connection lifetimes.

## Decision

The [native resource tools](../../../../apps/desktop-rust/src/rust_host_mcp_resources.rs) appear when their Agent composition has an available server name. They select the exact server instance captured for the model step. Dispatch checks the current instance before using the shared [MCP connection runtime](../../../../apps/desktop-rust/src/rust_host_mcp_resource_runtime.rs). Ambiguous names are omitted. Confined external bundle manifests grant listed tool calls, so those server instances do not supply resource operations.

A list without a cursor collects pages within the existing MCP budgets. An explicit cursor returns one response and its continuation. Both lists are empty when the server advertises no resource capability. Reads issue one request over the selected MCP connection. Cancellation, settings retirement and the configured call timeout apply to the complete operation.

Direct calls persist attributed JSON text. The text replaces string-valued binary blobs with their lengths. Code Mode receives the canonical JSON from its own dispatch and controls what its final result contains.

## Alternatives considered

**Discover resources through the dynamic tool search.** Server tools and server resources have separate discovery methods. A server with no tools can still serve URI templates or resources.

**Bind a tool call to the latest server with the same name.** A settings edit could change the transport, credentials or workspace scope after the model received its schema. Checking instance identity rejects that stale selection.

## Consequences

The Host advertises scoped server names before connecting and keeps them visible across a transport failure. The next call can reconnect through the existing MCP runtime. Resource methods belong to Agent tool dispatch, with no separate Remote endpoint.

## Verification

The [loopback fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-mcp-resources.rs) covers the server selection, paging, presentation and programmatic value. The [resource snapshot](../../../../apps/desktop-rust/tests/snapshots/native-mcp-resources.json) pins the canonical page summaries and the displayed binary placeholder. The [migration task](../../../tasks/rust-core-plugin-parity.md) records executed checks.
