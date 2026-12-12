# Agent Note: Native Plan mode and review

Status: implemented

## Problem

The native Host shares the Web command composer and Plan review UI with the Cordis application. Plan selections must affect the model request at an accepted step, remain visible after restart and version selection, and require a correlated human review before the exit tool selects implementation mode.

## Decision

The [native Plan module](../../../../apps/desktop-rust/src/rust_host_plan.rs) folds command selections and `plan/mode` events into the Writer's selected conversation context. A command between turns commits immediately and places its switch notice in the durable inbox. A selection during an open turn stays pending until the next accepted step. The step's mode record, switch notice and entered messages share one append. A failed append preserves the pending selection for another attempt.

The model request reads committed Plan state. A pending command cannot alter the policy or tool schemas of a retry within the current step. The exit tool becomes available after the first committed Plan entry and stays available for that selected conversation history. The deployment's validated `plan-mode.section` supplies guidance, while a status sentence names the current mode. Sandbox permissions retain their independent enforcement.

The exit tool sends the completed markdown plan through the shared user-question transport with the [Plan review presentation intent](../feature/2026-07-30-plan-review-presentation-intent.md). Approval selects a silent exit for the next accepted step. Feedback becomes a failed tool result containing the user's text. Dismissal ends the current turn with a completed outcome and retains active Plan mode. The review captures the Plan revision and refuses a late verdict after a later human mode selection. Session version changes and deletion discard pending process-local selections and conclusion flags.

The [Plan-specific collaboration decision](../simplification/2026-07-22-plan-specific-collaboration-state.md) continues to own the public Plan semantics. Its service composition and the review presentation decision remain active because they cover the Cordis application and the shared Web renderer. This note owns native Writer coordination and retry behavior.

## Alternatives considered

**Change mode when a command arrives during a request.** The request has already captured its policy and tools. Applying the selection at the next accepted step keeps the logged mode aligned with the model input.

**Remove the exit tool immediately after approval.** It changes the schema at every exit and conflicts with progressive disclosure. Retaining the admitted schema preserves a stable tool list after the session first enters Plan mode.

**Represent review approval as sandbox permission.** A plan review approves a proposed implementation. The tools performing that work still apply their own execution policy.

## Consequences

The native question transport and the shipped client wire determine the review fields that can be rendered. The native Plan producer initially supports the bundled Standard and PTC presets. Additional authored Plan declarations, upstream attachment types, timed user questions and other-platform acceptance require their own verification.

## Verification

The [executable fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-plan.rs) exercises command state, a cancelled pending entry, restart, retained exit disclosure, accepted review, revision feedback, a later user selection and dismissed review. Its [command snapshot](../../../../apps/desktop-rust/tests/snapshots/native-plan-command.json) pins the user-visible command results. The [migration task](../../../tasks/rust-core-plugin-parity.md) records executed checks and deployment status.
