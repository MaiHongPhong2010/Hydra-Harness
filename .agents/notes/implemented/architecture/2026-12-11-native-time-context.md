# Agent Note: Native time context from the active transcript

Status: implemented

## Problem

The Standard and PTC agents need prompt-local time context to interpret relative dates for Schedule. Browser zones can differ between prompts in the same turn. Request replay and compaction need the same clock message the original model received.

## Decision

The [native clock](../../../../apps/desktop-rust/src/rust_host_time_context.rs) folds time context from the selected transcript. It captures the elapsed baseline at `step/start`, before the step's claimed user messages. Browser-zone facts follow durable user messages in the current turn and survive compaction. The Host checks the compiled Agent composition and appends any due reading before the step's first model request. One sampled instant supplies both its rendered clock and journal timestamp.

The reading is a `user/message` with a `time-context` snapshot source. Its body stays in the model history, and the Web conversation attributes it as context. Provider retries reuse the entered step and its committed reading or refresh decision. Forks and version switches reconstruct their state from the selected journal path.

Rust uses the same IANA parser and alias data for Schedule and prompt-zone admission. The Web Host binds a canonical zone to each prompt before it enters the inbox. The native SDK accepts the caller's `timeZone` and samples the process zone for an omitted argument. Mixed or missing turn facts select the display fallback and instruct the model to ask about an unqualified date or time.

## Alternatives considered

**Put a clock field in the request header.** Replacing it would change the request prefix and hide the earlier clock from later reasoning and replay.

**Treat a Session's latest browser zone as its default.** Concurrent callers can report different zones. The current turn retains each zone from the messages the Agent actually claimed.

## Consequences

Standard and PTC enable the effect by default with a ten-minute minimum interval. Authored presets control whether the effect is mounted. Older Node `plugin/time-context` snapshot sources contribute to refresh state. A positive interval can reuse a reading from an earlier turn. The legacy Node opt-in composition is documented in its [separate decision](../feature/2026-07-16-durable-per-step-time-context.md).

## Verification

The [native HTTP fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-time-context.rs) exercise the model wire, elapsed baselines, preset scope, zone mixing and replay across restart. The [native SDK fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-jsonrpc.rs) exercise prompt-local and process-zone provenance through stdio. The [parity task](../../../tasks/rust-core-plugin-parity.md) records the executed checks.
