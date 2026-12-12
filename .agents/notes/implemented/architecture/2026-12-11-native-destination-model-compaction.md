# Agent Note: Check destination context before entering a switched model step

Status: implemented

## Problem

A new model can have a smaller context window or a different image price. Measuring the old route after admitting queued input can send history the destination cannot fit and leave the input unavailable for another choice.

## Decision

Follow [DeepSeek's pre-step guard](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/compaction/compaction-basic/src/index.ts#L191-L214). The running Rust driver captures the selected provider and model at the step boundary. It checks the committed surface using the destination adapter and a proposed header based on the previous system and tools. A switch starts its turn before checking pressure and admits queued messages only after the check succeeds. The route validated by the guard supplies the first attempt. Explicit selection during a same-step native retry goes through the same budget check before a new request header.

The [pressure policy](../../../../apps/desktop-rust/src/rust_host_compaction.rs) accounts for the request output cap and `headroomTokens`. The threshold is bounded by the configured window fraction and the available pressure budget. Compaction prunes first and then uses the destination policy's retention and finite retry count. Summaries use the last answering route and its configured summary override. They run under the existing turn owner and retain normal cancellation and durability rules.

A failed pre-step closes the turn with `MODEL_SWITCH_COMPACTION_FAILED`. The inbox entries and latest request header remain available. Completed prune and summary transactions stay committed. The pending choice follows the Host's existing selection behavior. Restart reads the latest durable request route. Automatic compaction disabled by configuration bypasses the guard.

## Alternatives considered

**Run summaries inside the selection RPC.** A choice made during a running call should apply at the next step boundary. The driver already owns the writer and cancellation.

**Switch first and rely on provider overflow.** Overflow recovery happens after committing the new header and admitting input. It cannot establish that the destination fits before the request.

## Consequences

Small windows can require an explicit `headroomTokens` policy. The proposed measure uses the previously committed system and tool prefix. Tool and instruction assembly for the new step can add context after this check. The current turn admits queue and steering changes present when the guard settles.

## Verification

The [HTTP replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-model-switch-compaction.rs) and [snapshot](../../../../apps/desktop-rust/tests/snapshots/native-model-switch-compaction.json) exercise destination pressure, old-route summarization, rejected summaries, restart and prompt recovery. Unit tests cover proposed-header measurement, the answering route and pressure budgets.
