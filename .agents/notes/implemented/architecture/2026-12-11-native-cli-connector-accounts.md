# Agent Note: Run vendor CLI account operations in the Rust Host

Status: implemented

## Problem

The DeepSeek CLI account service owns local vendor command execution, presentation and required model context. Hydra's provider authorization service owns model credentials. A vendor CLI already persists its account and needs a bounded operation runner without transferring those credentials into Hydra. [DeepSeek CLI accounts](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/connector/cli-account/README.md)

## Decision

One native Host plugin admits declarative registrations from the private profile. The settings document owns executable paths, argument lists and trusted authorization domains. A local same-origin page can look up account views and start registered operation IDs. Each account owns one operation and its cancellation handle. Opaque operation IDs prevent a delayed cancel from terminating a later process. Closing the registry withdraws its entries and waits for its processes to stop.

The existing managed process supervisor owns executable invocation, environment scrubbing and process-tree cleanup. The CLI account executor reads raw bytes so line observers retain UTF-8 across pipe chunk boundaries and count stdout independently from stderr. Public failures contain an operation ID and bounded error information. CLI output contributes only declared state or a validated HTTPS authorization URL.

The Host records available local CLI paths using the existing sourced user-message format. The latest retained snapshot determines whether another record is required. A removed installation clears previously recorded availability on the next request. Chat presets use the same registry and state, while individual tools still follow their configured permissions.

## Alternatives considered

**Attach vendor accounts to model credential authorization.** That service records model credentials and validates grant completion in Hydra's credential store. Vendor-managed authentication has separate ownership and can already be active before the Host starts.

**Accept command arguments from the Web page.** That would let an account request change what the vendor executable does. The private profile defines the executable and argv, and the page selects only a registered operation.

## Consequences

The default profile has an empty registry. Configured accounts appear in the local Plugins page after boot. Account status and operation outcomes are Host state, while the CLI keeps its durable credentials. WeCom and Feishu use the same registry with typed connector preparation and authorization flows. The account roster also shows managed MCP bindings whose grants belong to the MCP runtime. Live CLI extension registration remains open. [Profile reference](../../../../apps/desktop-rust/README.md#cli-connector-accounts) [WeCom adapter](../feature/2026-12-11-native-wecom-connector.md) [Feishu adapter](../feature/2026-12-11-native-feishu-connector.md) [MCP authorization](2026-12-12-native-mcp-oauth.md)

## Verification

The [HTTP scenarios](../../../../apps/desktop-rust/tests/fixtures/rust-host-cli-accounts.rs) exercise local authorization, operation exclusion, cancellation, failure and recovery, and a keyless continuation with the recorded CLI context. The [executor tests](../../../../apps/desktop-rust/src/rust_host_cli_account_executor.rs) exercise byte limits, deadlines, managed process cleanup and split output. Client tests exercise the initiating tab's authorization action and the shared operation state.
