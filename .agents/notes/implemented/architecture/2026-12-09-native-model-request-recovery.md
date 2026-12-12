# Agent Note: Native model request recovery

Status: implemented

## Problem

Provider transports and account selection can fail after partial output. Hidden retries conceal which input, credential and policy produced the next attempt. The Rust Host needs the existing durable retry events across entry points, with cancellation and plugin disposal that finish before releasing profile ownership.

## Decision

The [native retry provider](../../../../apps/desktop-rust/src/rust_host_retry.rs) implements the [provider-owned policy](../feature/2026-07-24-provider-retry-policies.md) in the shared chat driver. Each configured API-key or ChatGPT route captures its resolved policy before dispatch. Recovery uses that policy even if settings replace the route while the request runs; the next request resolves the replacement. Complete policy keys use ECMAScript number formatting and UTF-16 code ordering so both runtimes identify the same chain. Existing installed Dragonbox and HTTP-date dependencies supply canonical number rendering and Retry-After date parsing.

One open step owns independent counters and stable retry ids per provider and complete policy key. Normal mode applies its eligible codes and finite budget; always mode omits a maximum and continues until success, cancellation or disposal. Accepted provider delays bypass jitter; an over-cap hint declines normal recovery and uses local backoff in always mode. The synthetic environment-only test route has no registered provider policy.

API-key references use a separate zero-delay `api-key-fallback:<count>` chain before consuming provider recovery. The final key remains selected during that step's policy retries; the next step starts with the first key. Direct model discovery retains its own authentication fallback. [ChatGPT account selection and transport recovery](2026-12-09-rust-chatgpt-model-requests.md) remain distinct from this logged request policy.

Failed attempts commit their chunks and failure without an assistant message or a step end. Recovery commits `llm/retry`, releases the disk lock while waiting, and commits `llm/retry-started` only if the turn and plugin generation remain active. A new request receives canonical committed messages without failed partial output. Successful tool intent dispatches once. Local persistence errors propagate out of the driver and cannot enter provider recovery, including under always mode. The model classifier boxes the inner provider future before forwarding updates; embedding that future in the additional stream layer exceeds the Windows main-thread stack.

The [failure translator](../../../../apps/desktop-rust/src/rust_host_model_failure.rs) classifies HTTP status, structured provider codes, transport timeouts, malformed protocol and empty completions. Raw response bodies and rendered provider error messages are excluded. Message-only quota or context heuristics and unported provider families remain outside this translator. The session reader rejects malformed retry ids, counters, mode budgets, failure fields, provider/header disagreement and unpaired or repeated starts. Structurally complete bad records cannot trigger truncation recovery.

The optional `hydra-native:llm-retry` provider owns cancellable waits. Its Settings toggle commits desired state, changes the live generation and drains admitted waits before acknowledging disablement. A waiter rechecks that generation under the disk lock before publishing its start. Drain never holds the disk lock. Re-enabling admits a fresh generation without reviving retired waits. Other [built-in providers](2026-12-08-rust-host-startup-preview.md) retain their startup composition.

## Alternatives considered

**Retry inside each HTTP adapter.** Hidden attempts cannot retract failed chunks through the shared transcript, expose credential fallback or share cancellation and disposal across entry points.

**Treat every driver error as a model failure.** Always mode would retry local persistence defects and obscure the failure to save chat activity.

**Re-resolve policy after failure.** A settings replacement could retroactively change the budget or delay promised by the route that served the failed request.

**Apply disablement only after restart.** A waiting always policy would continue spending requests after the user disables its provider. The retry provider owns a releasable wait lifecycle.

## Consequences

The native runtime shares retry records and policy identity with the existing SDK and Web projections without adding a durable event type. Always mode can repeat permanent model failures indefinitely and requires a cancellable caller. The [native compaction provider](2026-12-10-native-context-compaction.md) owns context-overflow recovery; general authored recovery plugins require additional native extensions. The Node provider-policy decision, empty-response classification and terminal-error presentation retain independent responsibilities; this note does not replace them.

## Verification

The [Headless retry fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-retry.rs) and [application snapshot](../../../../apps/desktop-rust/tests/snapshots/native-retry-turn.json) run the real executable without Node in PATH. Sixteen fixtures cover bounded and always recovery, policy replacement, exact provider hints, jitter, API-key budgets, tool dispatch, cancellation, live disposal, SDK EOF, protocol and persistence failures, configuration rejection and corrupt durable records. A [ChatGPT fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-chatgpt.rs) verifies partial Codex output is discarded and retry stays inside the same step. An independent Headless and JSON-RPC restart preserves credential bytes and tool history; the Node retry invariant accepts the native log and rejects seven mutations. Local providers establish runtime behavior without paid generation or production credentials.
