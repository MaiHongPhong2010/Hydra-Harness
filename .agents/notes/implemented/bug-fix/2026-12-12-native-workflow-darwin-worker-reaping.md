# Agent Note: Reap completed Darwin Workflow workers before classifying signal refusal

Status: implemented

## Problem

A Workflow worker can exit between its completion check and process-group kill. Darwin can return `EPERM` for an exited, unreaped group. Treating that signal result as a live-process permission failure discards a completed Workflow result. Research descendants and Ralph rounds share this worker lifecycle, so the same cleanup failure can replace their successful child output.

## Decision

The [Workflow worker](../../../../apps/desktop-rust/src/rust_host_workflow_worker.rs) permits one macOS-specific reconciliation after a refused kill. It captures the original positive process-group ID, allows at most one second for the owned child to be reaped, and independently probes that group without sending a signal. Only `EPERM` followed by successful reaping and `ESRCH` from the group probe counts as completed cleanup. Missing identity, an existing group, another probe failure or an unsuccessful wait retains the failure. Other platforms retain their existing cleanup rules.

## Alternatives considered

**Ignoring `EPERM`.** The same errno can identify a live process outside the caller's signal authority. An independent absence check is required before preserving the result.

**Removing process-group cleanup.** This weakens cancellation and process-tree ownership to avoid an exit race.

**Changing child budgets or fixture expectations.** The affected children finish their work before their shared worker cleanup fails afterward. Admission checks and completed-result assertions remain unchanged.

## Consequences

The exception preserves completed results without authorizing new processes or accepting surviving groups. Unix unit cases reject unknown identity, live groups, permission-denied probes, unreaped children and unrelated errors. A real HTTP regression repeats short worker completions, checks committed results and lifecycle events, and reopens the transcript after Host restart. Native Darwin behavior remains covered by the macOS CI lane.

## Verification

Eight focused Workflow, Research and Ralph HTTP cases passed on Windows and in a disposable Linux build with the macOS cleanup branch compiled for Unix. The group-probe unit cases passed on Linux. The simulated build verifies the API and result handling. Only the macOS jobs exercise Darwin signal behavior.
