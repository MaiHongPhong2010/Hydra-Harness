# Agent Note: Project cancellation causes before durable recording

Status: implemented

## Problem

Node's fetch transport can add a non-enumerable `stack` property to the same object supplied as an AbortSignal reason. The loop's cancellation cause is valid typed process-local data. Persisting the mutated object makes Session's strict JSON snapshot reject `turn/end`, leaving observers such as Browser's detached-download cancellation listener waiting for the terminal event.

## Decision

At the aborted turn-ending assignment, AgentLoop projects the documented `AgentCancelCause` fields into a new plain object. It retains `kind` for every variant and the exact `reason` string for `hook`. The shared signal reason remains available to the transport. Cancellation classification, strict Session validation and the event format retain their existing rules.

The [explicit cancellation decision](../architecture/2026-07-16-explicit-turn-cancellation.md) covers the broader lifecycle. This note owns only detaching the current reason-bearing terminal payload from transport mutation and preserves its existing fields.

## Verification

The existing cancellation suite includes an adapter abort observer that adds a non-enumerable stack to the shared hook cause. The regression requires one durable aborted ending with the exact multiline hook reason. Its failing run confirms that persisting the mutated object triggers strict Session rejection. Existing cancellation tests cover the other cause variants and turn convergence. Native Downloads acceptance remains a separate assembled application check.

## Alternatives considered

**Relax JSON validation or serialize through JSON.stringify.** Both silently discard unsupported event properties throughout Session and hide mistakes by other producers.

**Freeze or delete properties from the shared reason.** That changes an object still used by the transport and can interfere with its error handling. The durable record needs independent data.

## Consequences

The terminal cancellation event commits using detached field values. Hook reason content and the existing durable fields retain their values. A future cancellation variant carrying additional required data must extend the projection.
