# Agent Note: Native token usage and context measurement

Status: implemented

## Problem

The Rust Host needs durable provider counts for its SDK/Web consumers and context policy. Provider totals include different cache buckets, samples can repeat within one step, and failed streams can report usage without producing a successful message. A usage sample alone cannot price the next request after tool execution, compaction or a header change.

## Decision

The [native usage module](../../../../apps/desktop-rust/src/rust_host_usage.rs) normalizes Completions, Responses, Codex and Anthropic counts into the existing `TokenUsage` fields. OpenAI-compatible input totals subtract cache reads and writes with the pinned adapter's nonnegative floor; Anthropic counters already separate those buckets and update only supplied delta fields. Reasoning remains a subset of output. Missing usage remains absent. Supplied counters and accumulated totals require nonnegative safe integers. Completions requests enable streaming usage unless `supportsUsageInStreaming` is false.

The model forwarder distinguishes provider progress from content. Usage prevents an identity or transport fallback from hiding an observed provider response but cannot turn an empty completion into a successful answer. The pinned adapter's reported-window overflow cases retain their existing failure code. Native protocols emit usage updates; Chat syncs their chunks before publication and copies the final sample into the assistant message. Auxiliary summaries keep usage in `compaction/summary`, outside conversation-step totals.

The [context meter](../../../../apps/desktop-rust/src/rust_host_token_meter.rs) anchors a finalized assistant message to its exact request header, the immediately preceding surface and reconstructed provider output. Provider totals are used only when at least as large as the corresponding estimated anchor. Matching-header anchors accept signed surface movement. A different header uses the full current request estimate. The [route pricing decision](2026-12-11-native-route-image-token-pricing.md) describes how DeepSeek image costs affect both surfaces. Failed attempts without a finalized assistant message update public usage observations without creating an anchor. Cancellation can finalize visible partial text under the existing transcript rules.

Provider-output reconstruction uses numeric block counters and a digest/count of source sequences. It retains neither streamed text nor an ever-growing chunk list. Ordinary deltas stage only that small state before the Writer syncs, rather than cloning the conversation or tool schemas. Replay can rebuild a nonmatching cited subset from the borrowed source log. Reconstruction preserves the canonical assembler's delta-only input, first-close behavior and max-token tool dropping. An explicit empty source list prices known empty output; absent legacy provenance uses durable output.

`tokenUsage` and `modelTokenUsage` fold the complete log. A later sample for the same turn/step replaces its predecessor, including moving attribution when the serving model changes. Version markers reset duplicate-sample identity. Context pressure and composition follow the selected transcript instead. Their bounded projections consume the immediately adjacent summary/prune shadow price; an unclaimed historical replacement contributes zero delta. Public prompt pressure excludes output and remains a display observation distinct from the conservative policy measurement.

History and inspected listings reuse the parsed Writer context. Web projection updates use the existing `session/projection` frame and a committed sequence after sync. Loaded malformed usage or cited output refuses inspection without authorizing physical-tail recovery. The [native compaction decision](2026-12-10-native-context-compaction.md) retains transaction, retention, cancellation and overflow-budget ownership.

## Alternatives considered

**Use provider totals across all headers.** Model, tools, call settings and system text affect the request; old totals cannot authorize pressure after those facts change.

**Anchor from every usage chunk.** An observed sample does not guarantee finalized assistant output that can reconcile its counts with the durable surface. Samples without finalized output remain observable without becoming a policy anchor.

**Keep raw chunks or concatenate provider text in the meter.** Chat already persists and assembles that output. Numeric lengths and source identity avoid duplicating growing payloads during every delta.

**Sum repeated chunk and message samples.** Finalized metadata repeats the last streamed sample; summing it double-counts one step and assigns a same-step replacement to two models.

## Consequences

The native runtime uses the existing event vocabulary and SDK fields. Per-step projections intentionally replace retry samples and therefore are not an invoice for every transport attempt. Exact tokenization, file-text resolution, additional provider families and compaction-purpose attribution retain separate ports. The [native pruner](2026-12-10-native-tool-result-pruning.md) owns model-free tool-result reductions. The canonical meter, surface and projection notes remain active because they own the shared semantics; this note owns native staging and transport integration.

## Verification

The [executable usage fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-token-usage.rs) exercises disjoint counts, duplicate replacement, history/list projections, pressure, auxiliary metadata, EOF, model changes, versions and corrupt records. [Account SSE](../../../../apps/desktop-rust/tests/fixtures/rust-host-chatgpt.rs) and [socket fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-codex.rs) exercise shared Codex counters. The [keyless application snapshot](../../../../apps/desktop-rust/tests/snapshots/native-token-usage.json) records normalized message and projection output. Current execution evidence and named coverage gaps belong to the [migration task](../../../tasks/rust-desktop-host.md).
