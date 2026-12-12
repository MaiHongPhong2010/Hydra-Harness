# Agent Note: Native context compaction

Status: implemented

## Problem

The native driver needs to reconstruct every model request from durable conversation replacements. Retaining an independently appended message vector resubmits shadowed history after compaction. Overflow recovery also needs proof that the next request differs, while idle human commands need exclusive agent maintenance without losing their result on disconnect or restart.

## Decision

The [native context fold](../../../../apps/desktop-rust/src/rust_host_context.rs) belongs to each session Writer. Candidate appends validate the next projection before encoding; the Writer publishes that projection only after its append is synced. Model requests derive from its committed nodes. Ordinary streamed deltas do not clone the accumulated surface. Version replay selects the visible path before folding. Replacement endpoints identify positions in that path rather than numeric sequence intervals. This preserves the [session-surface decision](2026-06-18-session-surface.md).

The [native compaction provider](../../../../apps/desktop-rust/src/rust_host_compaction.rs) implements the existing basic policy and checkpoint vocabulary. Exact provider/model policies inherit resolved defaults, reject duplicate targets and require each summarization override to omit, clear or set both target fields. Retention never splits a tool-call/result unit or consumes the newest unit. Fixed estimates use UTF-16 text lengths and ECMAScript JSON number spelling so replay agrees with the canonical estimator's fallback.

Pressure reads the latest durable request target and its owning adapter's capacity through the [native context meter](2026-12-10-native-token-usage-and-context-meter.md). DeepSeek [image route pricing](2026-12-11-native-route-image-token-pricing.md) also determines retention and whether the replacement lowers the request estimate. Provider-confirmed overflow bypasses pressure and retention, has a finite budget independent of transient retries, and authorizes another same-step request only when committed replacement generation advances. Normal retry policy retains its eligible-error priority; always mode delegates to specialized recovery first. The [native retry decision](2026-12-09-native-model-request-recovery.md) retains policy identity, delay, key fallback and disposal ownership.

A transaction syncs `compaction/start` before auxiliary I/O. Its direct model call reuses the captured system/tools prefix and selected messages, then appends the canonical instruction, preserving the [summary-prefix decision](../bug-fix/2026-07-21-compaction-summary-prefix-cache-reuse.md). [Image budget recovery](2026-12-11-native-image-offload.md) can refresh the selected messages and their token estimate. Raw logical output remains provenance. Only nonempty text becomes checkpoint content. Summary tool intent remains undispatched. Truncation, unsupported images, nonshrinking output or a changed selected span close the attempt with an error. The successful summary, replacement and close share one append. Automatic attempts require whole-surface stability. Idle human maintenance requires selected-span stability.

`/compact` logs the existing command lifecycle and reserves idle maintenance while summarization runs. Waking admission is rejected until the owner releases maintenance. A managed command survives its HTTP carrier disconnect; cancellation and graceful shutdown stop and drain it before profile ownership is released. A restarted writer closes an unmatched compaction and its initiating command before interrupted-turn repair. Read-only inspection never repairs storage. Owned recovery may discard only an incomplete physical Zstandard tail after writability checks; a complete invalid frame or semantic replacement remains an error without truncation. Provider identity does not establish writer ownership.

## Alternatives considered

**Truncate a request's local message vector.** This cannot reconstruct the model input from saved events, survives neither restart nor SDK replay, and supplies no durable progress proof for overflow recovery.

**Reuse ordinary request retries for summaries.** Summary output is auxiliary provenance with its own cap and cancellation. Retrying it through the conversation executor would mix failure budgets and risk dispatching summary tool intent.

**Use sequence-number intervals for replacement.** A replacement's newer sequence occupies an older surface position. Numeric ordering cannot represent subsequent replacements over that surface.

**Infer writable ownership from a synthetic provider id.** Configured providers and command-only sessions use the same native storage. Ownership belongs to the exclusive profile lease and writable-log checks.

## Consequences

The native provider shares existing event types, checkpoint framing and command results with SDK/Web readers. The canonical compaction seam and summary-prefix notes retain independent responsibilities and remain active. The [native pruner](2026-12-10-native-tool-result-pruning.md) owns optional model-free result reductions; model-hidden compaction-purpose attribution requires an additional port. The native meter's conservative policy measurement can differ from its public prompt observation. The ChatGPT adapter rejects explicit output caps, so it needs an API-key auxiliary model for summarization. Startup enablement does not promise live disposal of this provider.

## Verification

The [executable compaction fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-compaction.rs) covers balanced overflow replacement, preserved provider errors, pressure, manual provenance, cancellation, restart, configuration refusal and complete-record corruption. Its [keyless application snapshot](../../../../apps/desktop-rust/tests/snapshots/native-compaction-turn.json) records the native checkpoint lifecycle. Runtime evidence and outstanding checks belong to the [migration task state](../../../tasks/rust-desktop-host.md); these fixtures do not establish complete token-meter or plugin parity.
