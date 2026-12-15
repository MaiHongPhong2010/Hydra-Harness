# Agent Note: Independent Headless coding checks

Status: implemented

## Problem

A completed model turn can end with an honest description of a failed test or an incorrect claim of success. A successful command earlier in the turn can also precede a later edit. Automation needs a way to check the final workspace before accepting it.

## Decision

The [native mutation provider](../../../../apps/desktop/src/host_mutations.rs) supplies coding guidance through the [logged model instructions](../../../../apps/desktop/src/host_chat.rs) for Agents with editing and foreground Shell tools. The guidance asks for checks of the requested change and retained behavior. It respects Plan mode and presets that omit runtime context.

The [Headless caller](../../../../apps/desktop/src/host_headless.rs) can supply one final command. The Host resolves it before model execution with the session's original directory, permission preset and [Shell configuration](../../../../apps/desktop/src/host_shell.rs). After a completed turn and Agent shutdown, the Host runs the check under the same platform sandbox and waits for process cleanup. The command is independent of model tool selection. The recorded turn outcome and assistant text remain intact. [CLI behavior](../../../../apps/desktop/README.md#other-native-entry-points)

## Alternatives considered

**Infer success from the assistant reply or the last command.** A turn can include a successful file listing after a failed test. The text of the reply and the last process status cannot identify the caller's acceptance criteria.

**Automatically rerun a project script or an Agent-selected command.** Project scripts can have side effects and the Agent may have edited them. Explicit caller selection keeps the decision to execute a final command with the operator.

## Consequences

Verification costs one extra command. The result applies to the files the command actually inspected. Other writers, changing dependencies and inadequate assertions can invalidate conclusions about the delivered code. A caller that needs isolation can run against a separate immutable copy with checks maintained outside the Agent's workspace.

The [coding evaluation](../../../../apps/desktop/tests/native-coding-eval.mjs) uses a loopback provider, a real Host and independent checks for a known bug and preserved behavior. Its [snapshot](../../../../apps/desktop/tests/snapshots/native-coding-eval.json) separates assistant text, visible test results, process exit and acceptance. It includes a patch that passes the visible examples but gives the wrong sign for negative sums. Scripted tool choices do not measure live model accuracy.
