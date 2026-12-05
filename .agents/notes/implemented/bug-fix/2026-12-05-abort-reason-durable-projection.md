# Agent Note: Project cancellation causes before durable recording

Status: implemented

## Problem

Node's fetch transport can add a non-enumerable `stack` property to the same object supplied as an AbortSignal reason. The loop's cancellation cause is valid typed process-local data, but persisting that mutated object makes Session's strict JSON snapshot reject `turn/end`. Observers then receive no terminal event, including Browser's detached-download cancellation listener.

## Decision

At the aborted turn-ending assignment, AgentLoop projects the documented `AgentCancelCause` fields into a new plain object. It retains `kind` for every variant and the exact `reason` string for `hook`. It does not mutate or freeze the transport's signal reason, change cancellation classification, weaken Session validation or change the event format.

The [explicit cancellation decision](../architecture/2026-07-16-explicit-turn-cancellation.md) covers the broader lifecycle. This note owns only detaching the current reason-bearing terminal payload from transport mutation and preserves its existing fields.

## Verification

The existing cancellation suite includes an adapter abort observer that adds a non-enumerable stack to the shared hook cause. The regression requires one durable aborted ending with the exact multiline hook reason. Without projection, the strict Session snapshot rejects the ending and the test observes no terminal record. Existing cancellation tests cover the other cause variants and turn convergence. Native Downloads acceptance remains a separate assembled application check.

## Alternatives considered

**Relax JSON validation or serialize through JSON.stringify.** Both silently discard unsupported event properties throughout Session and hide mistakes by other producers. Projection is limited to fields owned by the cancellation producer.

**Freeze or delete properties from the shared reason.** That changes an object still used by the transport and can interfere with its error handling. The durable record needs independent data.

## Consequences

Transport metadata cannot prevent the terminal cancellation event from committing. Hook reason content and the existing durable fields remain unchanged. A future cancellation variant carrying additional required data must extend the projection.
