# Agent Note: Native empty-chat suggestions

Status: implemented

Date: 2026-12-10

## Problem

Blank-chat suggestions need permitted data and the selected model without a conversation prompt or concealed unsupported sources.

## Decision

The [preparer](../../../../apps/desktop-rust/src/rust_host_suggestions.rs) bounds source bytes and results. Opt-in [Chat maintenance](../../../../apps/desktop-rust/src/rust_host_suggestion_runtime.rs) reads authorized project prefixes, logs exact input before dispatch, retains ordinary reasoning and records separate results. The live Agent caches success or failure until Refresh; restart regenerates. Diagnostic purpose is `auxiliary`.

The [canonical provider](../../../../packages/interaction/suggested-prompts/README.md) retains consent, source and draft-only authority.

## Alternatives considered

**Title-purpose generation** changes reasoning. **Fixed suggestions** conceal missing model and source behavior.

## Verification

Three unit tests and four [local-HTTP fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-suggestions.rs) pass. The actual golden is recorded and replayed. They verify selected-model input, pre-network logging, live cache, refresh, malformed replies, privacy, stream cancellation and regeneration after restart without creating a conversation turn.

## Consequences

MCP resources remain unsupported. Maintenance reports busy, rejects waking prompts and lacks canonical in-flight coalescing. Full parity remains incomplete.
