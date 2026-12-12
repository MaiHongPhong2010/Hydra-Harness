# Agent Note: Native model call observations

Status: implemented

## Problem

The Rust Host consumes conversation and auxiliary model streams through different collectors. Timing tools alone cannot identify first model output, failed attempts or summary requests. Diagnostics must preserve the [canonical observer's privacy and lifecycle rules](../feature/2026-09-16-model-call-diagnostics.md) without gaining authority over retries, tool execution or token billing.

## Decision

The [native observer](../../../../apps/desktop-rust/src/rust_host_call_log.rs) records the existing three diagnostic event types. A start sequence correlates each observation with its selected provider and model. Conversation purpose carries the owning turn and step; compaction purpose has no conversation coordinates. Records retain input counts, tool names, configured call options, monotonic elapsed time and supplied usage. They exclude prompts, output bodies, tool arguments and credentials. Complete requested tool ids correlate with execution records without claiming that dispatch occurred.

The [shared Chat collectors](../../../../apps/desktop-rust/src/rust_host_chat.rs) capture an observer when a stream starts. Observer state advances with its committed first-output record and assistant rows. Notifications are published only after sync. Auxiliary collectors drain queued updates even if the model fails, preserving reported usage and completed intent before closing the observation. They never dispatch the auxiliary stream's requested tools. Diagnostic sequences are excluded from assistant chunk provenance and token accounting.

The enabled-by-default [native plugin](../../../../apps/desktop-rust/src/rust_host_native_plugins.rs) applies selection changes live. Disposal prevents later observations; a captured observer still finishes. The observer reports normal termination, provider error codes, cancellation and consumer exceptions independently of later transcript finalization. A crash or failed durable write can leave an orphan start. Each active call retains only route identity, timing and the native bounded tool list.

Provider adapters identify complete tool intent at their protocol closure. Consumer terminal repair remains separate, so a failed partial tool cannot become a completed requested call merely because Chat closes its local blocks. Replayed diagnostic history tracks only open starts across the complete raw log, validates reference ownership, route and timing, and removes completed observations. Semantic errors in complete records never authorize tail repair.

## Alternatives considered

**Record diagnostics only in the conversation loop or retry handler.** Auxiliary calls bypass those paths. The observer remains shared by the collectors while retry policy and transcript assembly retain their own responsibilities.

**Infer completed requested tools from the final assistant message.** Transcript repair can close partial blocks after a provider failure, while max-token handling can drop them. Provider closure identifies completed intent without borrowing execution or repair authority.

**Publish observations before persistence.** A failed write would expose events that replay cannot reconstruct. Staging bounded observer state with committed rows preserves durable publication without copying the conversation.

## Consequences

Native diagnostics use existing SDK event types and canonical invariant checks. They describe each transport attempt; step-level usage projections retain their independent replacement semantics. Model-only time excludes later approval, scheduling and tool execution. The [canonical observer](../feature/2026-09-16-model-call-diagnostics.md), [native recovery](2026-12-09-native-model-request-recovery.md), [context compaction](2026-12-10-native-context-compaction.md) and [usage meter](2026-12-10-native-token-usage-and-context-meter.md) notes retain separate ownership. [Processing-tier resolution](2026-12-10-native-processing-tier.md) is independent of observation. Auxiliary HTTP attribution and additional native model callers require their owning adapter support.

## Verification

The [executable fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-call-log.rs) covers normal and auxiliary streams, protocol closure, retries, cancellation, live disposal, usage-only errors, consumer failures and corrupt restored records. Its [application snapshot](../../../../apps/desktop-rust/tests/snapshots/native-model-call-log.json) records normalized observations. Actual TypeScript and Python SDKs consume committed native events; canonical built session/invariant and projection plugins validate their durable log. Execution evidence and remaining migration scope belong to the [migration task](../../../tasks/rust-desktop-host.md).
