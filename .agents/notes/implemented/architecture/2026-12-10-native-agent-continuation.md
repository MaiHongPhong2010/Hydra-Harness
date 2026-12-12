# Agent Note: Native Agent continuation and goal authority

Status: implemented

Date: 2026-12-10

## Problem

The shared Rust Host needs long-running Agent turns without an arbitrary step limit. Repetition advice, human steering, cancellation and autonomous goals all contribute model input, but they have different authority and persistence requirements. A durable active goal must not automatically recover process-local permission to run after restart.

## Decision

Preserve the canonical unbounded Agent loop and its max-tokens handling. Keep repeat-call state on the exact live Agent and add advisory context through the durable next-step inbox after the producing root tool result. Nested Code Mode attempts contribute in submission order, with their contexts retained until the outer result. Human input resets the chain only when claimed; denied and failed dispatched attempts still count.

Port the [goal-owned event decision](../../implemented/architecture/2026-07-31-goal-owned-durable-events.md) into the native Writer and Context. Validate complete `goal/change` snapshots and clear tombstones before append, apply activation only after the append succeeds, and retain the canonical last-change projection separately from admitted-round counters. Restoration starts disarmed. Goal tools derive authority from committed input in the open turn and the exact live driver, never from model arguments or unclaimed inbox messages.

[Agent composition](../../../../apps/desktop-rust/src/rust_host_composition.rs) selects the human command separately from the model tools. The [Web and SDK command paths](../../../../apps/desktop-rust/src/rust_host_chat.rs) consult the same pinned Agent plan for Goal and Plan. A cold read resolves the effective preset from the committed selection and current workspace trust. Sessions without a preset keep the original Host command set. [Preset replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-preset-commands.rs) covers a live source edit, a new selection, a restart and duplicate declarations.

Serialize continuation reservations and goal mutations through the Chat disk coordinator. Recheck the exact goal revision, message and live activation both before enqueue and before claim. Ordinary queued input invalidates an unadmitted reservation without consuming that input. Automatic cancellation pauses the goal; provider, persistence and scheduler failures remove automatic authority. Each ready session is considered even if another session fails its checkpoint.

The native `/goal` producer uses the selected bundled preset and the existing Goal writer. For commands that supply images, goal mutation, ordinary user inbox insertion and command receipt share one committed append. This keeps image admission ahead of automatic continuation and prevents a rejected upload from leaving a goal mutation. The exact live Agent receives activation after the append. The [human goal command decision](../feature/2026-07-19-human-goal-command.md) owns the text grammar and lifecycle actions.

Headless and ACP wait for the owning Agent's pending scheduling decisions as well as its activity. A process-local per-Agent barrier acknowledges each scheduling pass after reservation and admission settle. ACP also drains committed session events through the returned sequence before completing its prompt response. Closing revokes automatic authority before cancellation and retains unclaimed human input for restart.

The existing [same-session driver](../../implemented/feature/2026-07-19-same-session-goal-round-driver.md), [goal tools](../../implemented/feature/2026-07-19-model-facing-goal-tools.md) and [wrap-up context](../../implemented/bug-fix/2026-08-02-goal-round-wrapup-message.md) notes remain active: their domain and model-facing requirements also govern the Cordis implementation. This decision owns native write coordination and lifecycle enforcement.

## Alternatives considered

**A fixed native step cap.** It terminates legitimate work independently of model completion, user cancellation or goal round policy. Repetition reminders provide advice without imposing a different loop lifetime.

**Persist activation with the goal.** It lets restoring a chat or replacing its runtime silently resume autonomous work. The durable phase and process-local authorization must remain separate.

**Emit advice directly into the current step.** It consumes context before the next boundary and can lose pending advice when cancellation prevents another step. Durable inbox insertion preserves its actual admission point.

**Use a separate goal database.** The session log already orders revisions, round admission and tool outcomes. Another store introduces an additional atomicity requirement.

**Admit command images in a later transaction.** A goal round can reserve the Agent before its reference images enter the queue. Combining the records under the disk coordinator keeps the human input ahead of the model request.

## Consequences

The native JSON representation cannot preserve lone UTF-16 surrogates accepted by JavaScript, and preview truncation stays on Unicode scalar boundaries. This remains an explicit parity limitation. Authored presets, session branching and subagent lifecycle migration remain separate unfinished capabilities; ordinary native Goal acceptance does not establish those paths. Production profile, Agent-cookie and shortcut migration require their own final acceptance.

## Verification

The release build passes without warnings; all 77 Host unit tests and all 271 executable integration tests pass. Recorded and replayed transcripts cover twenty-nine model steps with twenty-eight actual tool effects and unchanged restart history, repeat advice, Goal CAS mutations and automatic rounds. Fixtures also cover corrupt replay, round limits, provider errors, max-tokens termination, cancellation before queued-human handoff, disarmed restoration, Headless completion, independent ACP Agents and ACP event delivery before response. The extracted package passes the [shared distribution checks](../../implemented/process/2026-12-10-native-package-build-and-validation.md) with Node absent. Its actual Windows Browser flow preserves Agent cookies across restart and isolates chats; production-profile migration remains separate.
