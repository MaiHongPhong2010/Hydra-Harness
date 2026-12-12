# Agent Note: Share model transport behavior across Hydra providers

Status: implemented

## Problem

The native HTTP adapters accepted different line endings and chunk splits. A malformed endpoint in one model row could hide valid siblings. An unrelated DeepSeek account could delay a user opening the model picker for a different provider.

## Decision

Use one [SSE decoder](../../../../apps/desktop-rust/src/rust_host_model_sse.rs) for Completions, Responses, Anthropic Messages, DeepSeek Messages and Codex HTTP. It bounds the accumulated data and partial line to one MiB and dispatches data at blank lines. The protocol adapter owns authentication, terminal events, tool calls, usage and replay. Codex WebSocket keeps its own framing.

Use the server listing for membership in a [Fetch draft](../../../../apps/desktop-rust/src/rust_host_discovery.rs). For pi-ai and dedicated DeepSeek API-key listings, accept the first usable occurrence of each ID. Preserve page and transport failures. A nonempty response with no usable entries fails. For pi-ai, fill only missing names and context lengths after matching provider, API, listing URL and model ID against the installed catalog. A provider needs at least one usable native entry to appear active. A media-only provider can still offer media.

Use the installed protocol's [request controls](../../../../apps/desktop-rust/src/rust_host_compat.rs). Hydra supplies its own client identity. Optional affinity, cache and deferred-tool hints stay inactive. Explicit unknown controls still fail. Keep [reasoning choices](../../../../apps/desktop-rust/src/rust_host_reasoning.rs) within the model's available output budget. Only an installed Kimi Coding Messages model with an explicit empty-signature flag can complete an unsigned thinking block. Credential and route checks still apply to replay.

The [global picker](../../../../apps/desktop-rust/src/rust_host_chat.rs) follows the configured default. A session follows its current selection, then its saved selection, then the default. Only a selected DeepSeek account or explicit account operations need its remote listing. The session releases the disk lock during refresh and reads the selection again afterward. Periodic refresh can continue after account use.

Scale the implicit [compaction reserve](../../../../apps/desktop-rust/src/rust_host_compaction.rs) using the destination's remaining message capacity after its output reservation. A fixed 65,536-token reserve prevented even short conversations from switching to a 32K model. Keep authored reservations exact, including inherited per-model settings. Preserve omission when reading the profile so defaults remain distinguishable from explicit values.

## Alternatives considered

**Refresh every account on each picker request.** Latency and availability would depend on unrelated accounts.

**Match installed models by ID alone.** Compatible servers can use the same ID with different capabilities. Inheriting an output cap would also change request parameters.

## Consequences

An unselected account may initially show cached or bundled entries. Selecting that account can refresh its listing. Fetch preserves provider-reported limits and requires Apply to update settings. Adding a new wire protocol still requires an adapter.

## Verification

The [stream fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-stream-framing.rs) checks [normal and interrupted turns](../../../../apps/desktop-rust/tests/snapshots/native-stream-framing.json) through the native Host. The [account fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek-account-catalog.rs) stalls discovery and explicit selection while other providers read their catalogs. The [small-window switch](../../../../apps/desktop-rust/tests/fixtures/rust-host-model-switch-compaction.rs) verifies separate credentials and retained prompts across providers sharing one model ID. Generic and dedicated discovery share a [draft snapshot](../../../../apps/desktop-rust/tests/snapshots/native-provider-discovery.json). The [task record](../../../tasks/rust-core-plugin-parity.md#provider-neutral-model-execution) tracks executed checks.
