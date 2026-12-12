# Agent Note: Watch connector accounts in local Web clients

Status: implemented

## Problem

Connector accounts are owned by the Rust Host. Polling in the visible Settings tab delays updates to other local windows and prevents an idle window from discovering the first account. DeepSeek publishes a current account roster per subscriber and coalesces updates from registered sources. [DeepSeek connector account registry](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/client/ui-connector-account/src/index.ts#L79-L127)

## Decision

The CLI registry and MCP OAuth manager share one Host-owned change signal. CLI account preparation, operation progress and completion signal changes at the owners. MCP signals binding changes, authorization progress and outcomes. Changes to authorization progress use the account signal while the existing grant signal continues to drive connection generation changes.

The local same-origin `POST /api/connectorAccounts/watch` subscribes before reading the current roster. The response is newline-delimited JSON with a complete `{accounts}` object on connection and after each visible change. Blank lines keep the connection open between changes. Each response body owns its subscription and compares with its last snapshot. Account operations continue independently while browsers consume or close their subscriptions.

The Web account plugin starts one stream for its lifetime, including when its Settings tab is closed. It reconnects with bounded delay after transient failures. A Host that supports account listing and reports the stream endpoint unavailable retains the visibility polling path. Browser operation acknowledgments retain ownership of authorization links, and late individual responses yield to newer account updates.

## Alternatives considered

**Broadcast individual account patches.** A full snapshot gives a newly opened or reconnected window the current roster and keeps add, remove and operation changes on one projection.

**Keep polling while Settings is hidden.** Polling every idle window adds profile reads as the number of windows grows and delays account changes until the next read.

## Consequences

Presets share the same registrations and account states. A local window can close during an operation and another window can continue to see its status. Account availability and authorization state still come from the existing CLI and MCP owners. The stream uses the same public fields as the list response.

## Verification

The [assembled Host replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-connector-watch.rs) exercises local route admission, two simultaneous subscribers, account removal, cancellation, grant changes and a preset switch. Client tests cover frame validation, reconnection, late responses and operation ownership.
