# Agent Note: Native processing-tier resolution

Status: implemented

## Problem

The Rust Host needs to distinguish a user's processing preference, an adapter's supported choices and the provider's actual processing tier. Persisting an effective default as an explicit request changes later routing. Inferring actual processing from the requested tier hides provider fallback.

## Decision

The [native resolver](../../../../apps/desktop-rust/src/rust_host_service_tier.rs) owns `llm-speed` with Standard as its default. The [model catalog](../../../../apps/desktop-rust/src/rust_host_catalog.rs) captures the preference with a prepared model. Responses and Codex advertise Standard and Priority, mapping them to `default` and `priority` on the wire. Unsupported protocols retain a global Priority preference as requested metadata while using ordinary processing. An explicit unsupported choice fails before network work.

The prepared model writes effective and requested values into its committed request header. `adapterDefaults.serviceTier` identifies preference-derived fields and merges with other default markers. Later prepared requests resolve marked defaults again. Explicit call settings remain separate from serialized default-model settings. A new Agent starts with the declared route and current preference, following the [canonical loop's request assembly](../../../../packages/core/agent-loop/src/agent.ts); a historical tier does not become that Agent's default. Auxiliary summaries resolve their own preference rather than inheriting a conversation's explicit call settings.

The shared Responses parser preserves an optional provider-reported tier in the committed finish chunk for API-key Responses, Codex SSE and WebSocket. Missing or null reports stay absent; non-string reports fail protocol validation. The report does not replace requested configuration. Cached Codex continuation compares the complete request controls, so changing tier retains the socket but sends full canonical input.

Durable header validation checks tier values and their origin markers across the complete raw log. Complete semantic failures refuse reads without authorizing tail repair. Live configuration edits preserve unrelated sections and require the current namespace revision. Speed, compaction and pruning sections participate in the same revision advancement as the other registered sections. Preparation errors retain their typed failure code rather than being relabeled as unknown.

## Alternatives considered

**Send Priority to every OpenAI-compatible provider.** Protocol compatibility does not establish the adapter's processing-tier capability. Unsupported routes use ordinary processing while preserving the requested preference for inspection.

**Restore a historical tier as the next Agent's explicit configuration.** The canonical loop seeds a new instance from its route and owned reasoning choice, then resolves the current preference. Treating previous tier metadata as a new explicit request changes that lifecycle.

**Use the requested tier as the provider report.** The provider can use a different tier. Retaining its optional finish metadata keeps that observation independent of configuration.

## Consequences

The native Host uses existing request-header and SDK finish fields. Tier changes can alter provider cost or latency without changing model identity, but a selected tier does not establish entitlement, pricing or measured speed. Full authored request configuration and purpose-specific reasoning remain separate migration work. The [General Settings ownership decision](2026-10-11-general-settings-feature-ownership.md) retains shared feature ownership and request-default semantics; the [native observer](2026-12-10-native-model-call-diagnostics.md) retains diagnostic lifecycle and privacy. Neither note is superseded.

## Verification

The [executable fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-service-tier.rs) and [application snapshot](../../../../apps/desktop-rust/tests/snapshots/native-processing-tier.json) cover live edits, supported and unsupported choices, new Agent initialization, independent summaries, malformed reports, stale writes and corrupt complete logs. [Codex SSE](../../../../apps/desktop-rust/tests/fixtures/rust-host-chatgpt.rs) and [cached socket cases](../../../../apps/desktop-rust/tests/fixtures/rust-host-codex.rs) cover shared transport controls and actual finish metadata. Actual TypeScript/Python SDK clients and the canonical built runtime compare committed headers, events and token projections. Named execution evidence, real OpenAI Standard results and outstanding acceptance remain in the [migration task](../../../tasks/rust-desktop-host.md).
