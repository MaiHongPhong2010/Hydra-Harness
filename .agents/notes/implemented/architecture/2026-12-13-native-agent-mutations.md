# Agent Note: Native tool observations within an Agent turn

Status: implemented

## Problem

Each repeated file read can add thousands of tokens to every subsequent prompt. Skipping the read loses concurrent edits and bypasses the Host's existing access checks. Rewriting old messages at each step also changes the prompt prefix used by model caches.

## Decision

The [mutation provider](../../../../apps/desktop-rust/src/rust_host_mutations.rs) is active by default unless the profile explicitly disables it. It operates on the successful text result of a completed direct call. [The dispatcher](../../../../apps/desktop-rust/src/rust_host_chat.rs) retains permission checks, hooks and dispatch order. Native writes already [compare the saved bytes](../../../../apps/desktop-rust/src/files.rs) before returning. The provider reports that verification explicitly. Independent reads can share one model step. Code Mode retains the program's original nested results for computation.

A candidate must have matching tool and argument identity in the current turn's selected history. File reads and successful complete foreground shell output can refer to a previous complete result and include the new middle lines. Other supported text tools require exact equality. The stored original and digest allow the [context projection](../../../../apps/desktop-rust/src/rust_host_context.rs) to recover the latest text when a replacement removes its baseline. The log retains the original call IDs and the text the model saw.

[Pressure pruning](2026-12-10-native-tool-result-pruning.md) protects active baselines. The Host selects the shortest suffix of eligible replacements that covers the estimated deficit. It remeasures context before summarization. Overflow recovery retains the entire eligible set because a rejected request may lack a reliable deficit.

## Alternatives considered

**Trust an unchanged filename or a quiet watcher.** A concurrent writer can replace a file without an event reaching the Agent in time. Fresh tool execution retains the existing version check for subsequent writes.

**Delete older results after every step.** Frequent changes to earlier prompts can force repeated processing of later history. Compressing a new result preserves the existing prefix.

**Return abbreviated strings to nested programs.** A program may parse those strings or compare their contents. Only the program's chosen output enters the next model step.

## Consequences

The Host still performs the underlying I/O. Each abbreviated result also consumes log space for its original text. A request for full output, a missing baseline or an unsuccessful result retains the corresponding full response. Batching depends on the selected model's ability to submit multiple calls or use Code Mode. The [executable case](../../../../apps/desktop-rust/tests/fixtures/rust-host-long-loop.rs) checks external modification, rejection of a stale edit, forced full reads and restart against a [recorded transcript](../../../../apps/desktop-rust/tests/snapshots/native-mutations.json).
