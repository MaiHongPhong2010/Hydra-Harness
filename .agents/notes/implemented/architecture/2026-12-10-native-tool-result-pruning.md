# Agent Note: Native model-free tool-result pruning

Status: implemented

## Problem

Large tool output can exceed a routed model's capacity even when its call/result pair is indivisible. Summarization adds a model request and cannot split that pair safely. Native reductions must preserve durable source data, rich output and the pure token projections' adjacent shadow-price rule.

## Decision

The [native pruner](../../../../apps/desktop-rust/src/rust_host_pruner.rs) is a single provider shared across Agent compositions. [Standard, Code and Cordis](../../../../apps/desktop-rust/src/rust_host_composition_runtime.rs) select it by default. Minimal and Chat omit it. The compiler rejects duplicate native and package declarations for the same Agent. The global `compaction-tool-result-pruner` namespace validates the canonical character budgets before startup or settings writes. Provider selection takes effect after restart. Each pass uses the current Host budgets unless the Agent has its own validated configuration. The [preset fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-pruner.rs) exercises both paths.

The [native compaction driver](2026-12-10-native-context-compaction.md) invokes the optional pass only after routed pressure or canonical overflow qualifies. It snapshots the committed surface and preserves each over-budget result's complete data except its inner content. Unicode code-point slicing retains the configured head and tail around the canonical omission marker. Non-text blocks retain their relative positions. A tab's latest recognizable Browser result is exempt unless it failed, following the canonical pruner's metadata and error rules.

Each shadow-price record and cited replacement share a synced Writer append under disk ownership. Original records remain immutable. The pass holds a stable source snapshot; cancellation stops between pairs without interrupting a pair's durability. Public projection updates follow the commit. A replacement invalidates model input through the existing surface generation, without inventing usage or another tool execution.

Pressure remeasures through the existing meter and skips auxiliary I/O when safe. Overflow retains its independent budget and can retry after committed pruning even if a later summary fails or no older balanced range remains. Cancellation prevents that retry. Idle `/compact` retains its own summary transaction. The [canonical pressure/recovery decision](2026-07-10-after-call-compaction-pressure-and-overflow-recovery.md), [surface decision](2026-06-18-session-surface.md), [projection shadow-price decision](../bug-fix/2026-08-06-token-surface-unpriced-replace-compatibility.md) and [native meter decision](2026-12-10-native-token-usage-and-context-meter.md) retain independent responsibilities.

With [native tool observations](2026-12-13-native-agent-mutations.md) enabled, the pruner protects referenced baselines and can leave earlier results intact when newer replacements cover the measured deficit.

## Alternatives considered

**Prune every result immediately.** Below-pressure calls lose useful output and invalidate warm prefixes without a demonstrated capacity need.

**Replace text in an ephemeral provider request.** Readers and later requests cannot reconstruct that input from the session log, and overflow has no durable progress proof.

**Record pruning as another tool invocation.** This changes tool identity, pairing and transcript meaning. A cited replacement changes the existing model-visible result while preserving its execution record.

**Enable pruning as an inseparable compaction behavior.** The canonical service is optional; provider selection preserves that independent composition.

## Consequences

The port uses existing events and SDK projections without a storage-format change. A repeated pass does not rewrite already bounded results. Character limits are syntactic and can split grapheme clusters; the token meter still decides whether request pressure is safe. Native startup selection does not establish general authored-profile composition or live disposal. Fault injection during filesystem sync, pruning-only overflow with no older range, and the full supported-platform matrix retain separate verification.

## Verification

The [executable fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-pruner.rs) covers qualified pressure, below-pressure output, summary input and failure after pruning, rich image order, Browser-result selection, complete metadata, restart idempotence and configuration refusal/persistence. Its [keyless application snapshot](../../../../apps/desktop-rust/tests/snapshots/native-tool-result-pruning.json) records the retained model input. Independent Headless/JSON-RPC replay compares native records, shadow pricing and all four projection views with the built canonical Session, TokenMeter and ToolResultPruner plugins. Current execution results and remaining scope belong to the [migration task](../../../tasks/rust-desktop-host.md).
