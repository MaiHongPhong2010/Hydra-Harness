# Agent Note: Native Anthropic signed replay

Status: implemented

## Problem

Anthropic Messages uses typed content blocks, a separate API-key header and signed thinking. Treating it as Chat Completions loses tool-result errors and thinking signatures. Replaying tool results as separate messages also obscures their adjacency to the assistant's tool batch. A listing that resembles OpenAI's data array still requires Anthropic pagination and authentication.

## Decision

The [native Messages adapter](../../../../apps/desktop-rust/src/rust_host_anthropic.rs) pins API version `2023-06-01` and uses `x-api-key`. Messages requires `max_tokens`, supplied by the [native catalog resolver](2026-12-09-native-installed-model-catalog.md) from configured or installed model capacity and its validated fallback. The shared transport converts durable images, exposes function schemas and combines consecutive user content, including tool results with their error flags. It follows the [streaming protocol](https://platform.claude.com/docs/en/build-with-claude/streaming), requires closed content blocks and a supported terminal message, and validates complete tool JSON before dispatch. Text, thinking and signature buffers append deltas without copying their accumulated contents.

Completed signed thinking and redacted blocks use the existing replay envelope. The [native Responses replay decision](2026-12-09-native-responses-replay.md) owns route and credential scoping: each authentication attempt builds its own history, so a fallback key cannot receive another key's opaque data. Anthropic replay also compares canonical thinking, visible text and tool inputs before admitting the envelope. Foreign or unusable state becomes canonical text and tools. A truncated tool call is absent from both durable assistant content and replay blocks; usable signed thinking remains available for continuation. Unsigned truncated thinking has no replay envelope. Error and cancelled responses retain no opaque state.

The [discovery transport](../../../../apps/desktop-rust/src/rust_host_discovery.rs) admits a saved key only when both listing URL and API match. It follows the documented [Models pagination](https://platform.claude.com/docs/en/api/models/list) using `last_id` as `after_id`, with a page bound, aggregate byte bound and one overall deadline. Repeated cursors, malformed pagination and exhausted bounds fail without returning partial candidates. The [draft interrogation decision](2026-08-04-draft-provider-endpoint-interrogation.md) remains the owner of read-only candidate discovery and credential handling in the Cordis runtime. The native model client follows the existing [provider attribution decision](2026-06-21-mandatory-app-attribution-headers.md) using the native Cargo package's version.

## Alternatives considered

Dropping signatures during tool turns violates Anthropic replay requirements. Reusing opaque blocks after credential rotation can bind a request to the wrong provider context. Guessing a model list from the first data array conceals later pages. A single fixed output cap would conceal model differences. Catalog resolution keeps per-model capacities and explicit overrides available before any request. Enabling hosted tools would require native scheduling and pause semantics beyond the client-tool dispatcher.

## Consequences

Headless, JSON-RPC, ACP and the shared chat driver can call explicitly configured Messages routes without Node. Provider-specific wire data stays in the adapter while the ordinary policy, tool and session paths remain authoritative. The [native reasoning policy](2026-12-09-native-reasoning-defaults.md) selects configured manual budgets, adaptive thinking and Off. Account authentication, hosted tools and paused server-tool turns remain separate ports. The desktop launcher and Agent cookie profiles are unchanged.

## Verification

The [Headless fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-anthropic.rs) exercises real executable tool turns, policy refusals, signed and redacted replay after restart, credential changes, truncation, malformed streams, ACP images and stdio cancellation. Its [turn](../../../../apps/desktop-rust/tests/snapshots/native-anthropic-turn.json) and [failure](../../../../apps/desktop-rust/tests/snapshots/native-anthropic-failures.json) snapshots pin assembled output. Local HTTP checks cover authentication fallback, paginated discovery, protocol changes and invalid candidates. Wire assertions require product attribution on all model fixture protocols. A separate native Headless controller tests fragmented UTF-8, per-attempt replay and a process tree without Node or a browser.
