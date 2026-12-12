# Agent Note: Bind hosted MCP authorization to native server ownership

Status: implemented

## Problem

Hosted MCP servers can require a rotated OAuth grant. Native MCP uses the configured server identity to discover and call tools, and the native Plugins settings own account actions. A reusable grant must follow the server across sessions without exposing tokens to presets, tools, or the Web page. [DeepSeek MCP manager](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/mcp/mcp-manager/src/index.ts)

## Decision

The existing MCP runtime owns enabled profile bindings and their grant generations. Each binding combines its server name, resource URI and OAuth options. Every preset uses the same binding when it selects that server. A workspace can select the identical profile binding. The credential record stores its own binding so an edited endpoint or reused key cannot consume the old grant.

The account roster projects the MCP owner's operations alongside the vendor CLI account views. A local browser starts or cancels a named attempt. The Host accepts an exact loopback callback with matching state, issuer and attempt ownership, then commits the successful exchange to the private credential file. RMCP handles OAuth discovery, registration, PKCE and exchange. Dynamic registration records are reusable for the same binding and callback independently of grant sign-out.

Refresh compares the previous stored record and retains its grant generation. Explicit sign-in or sign-out compares the generation so a concurrent refresh of that grant cannot block the user action. Grant replacement or removal retires old MCP tool bindings. The transport limits the bearer to the original resource URI and can refresh once after an authentication rejection.

A Bearer scope challenge, a terminal bearer rejection, expiry without a usable refresh, or an incompatible binding makes the affected grant unavailable for MCP connections. The owner verifies the binding, grant ID and access token before recording a resource refusal. The existing generation and account signals retire old connections and update Settings across windows. The grant stays in private storage. [Account stream](2026-12-12-native-connector-account-watch.md)

An explicit scope upgrade sends validated configured, retained and server-requested scopes through the existing OAuth flow. The issuer and resource are discovered through the configured endpoint. Dynamic registration remains tied to the configured client and can be reused by the attempted consent request. The owner replaces the grant only when the returned scopes cover the request. Verified replacement clears the account's reconnect reason. [Scope challenge specification](https://modelcontextprotocol.io/specification/2025-11-25/basic/authorization#scope-challenge-handling)

Named Linear and Notion registrations belong to the existing MCP Host. A registration reserves its stable name and credential key against profile and workspace server definitions. The workspace's MCP layer still chooses its own user-managed servers while the named registrations keep one Host-wide connection per grant generation. The compiler maps the DeepSeek aliases to the same private profile configuration.

Eager registration primes the shared connection on startup or grant availability. On-demand registration publishes a named loader and a tool catalog only in compositions with MCP access. Both modes route calls through the existing MCP tool approval path. The loader revalidates its offered server generation and uses the turn's existing tool selection log.

## Alternatives considered

**Give each preset a connector or grant.** That would make an account follow a session composition and create independent refresh owners for the same stored credential.

**Use provider authorization for MCP.** Model-provider credentials and MCP grants have different resource audiences, callback rules and connection lifecycles. They share the credential document and file locking.

## Consequences

The Host accepts managed authorization for profile Streamable HTTP definitions. Imported bundle OAuth and workspace-owned grants require separate registration support. The runtime uses the MCP metadata and PKCE requirements. Upstream also tests a legacy metadata-free fallback. [MCP authorization specification](https://modelcontextprotocol.io/specification/2025-11-25/basic/authorization) [Legacy fixture](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/mcp/mcp-client/tests/oauth.spec.ts)

Removing a named registration and restarting withdraws its runtime account and tools. The profile retains the credential so enabling the same binding can reuse it. Loaded connector selections expire with the current turn. [Hosted connector settings](../../../../apps/desktop-rust/README.md#managed-mcp-connections)

## Verification

The [HTTP replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-mcp-oauth.rs) exercises loopback discovery, registration, callback admission, cancellation, durable and rotated grants, ordinary MCP tool calls, preset switches and sign-out. It uses a local issuer without external login. [Native MCP settings](../../../../apps/desktop-rust/README.md)

The [named connector replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-mcp-connectors.rs) checks account aliases, collision refusal, workspace layering, authored presets, eager and named loader tool calls, and reuse after withdrawing a connector.
