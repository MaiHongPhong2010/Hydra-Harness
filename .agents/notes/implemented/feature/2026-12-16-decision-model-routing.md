# Agent Note: On-demand decision models for agents and subagents

Status: implemented

## Problem

A browser-only consumer coupled its availability to a single unary provider. The native Host had no decision consumer. A separate model chosen globally must not override the main conversation or make one agent depend on a sibling's selection.

## Decision

The [Models selector](../../../../packages/client/ui-settings-models/README.md) saves the [decision preference](../../../../packages/browser/browser-decisions/README.md) independently of provider credentials. The [Jev capability](2026-09-22-jev-decision-plugin-ui-provider.md) remains an optional dedicated provider. A chat provider named `jev` with a nonempty model ID still selects the exact chat route.

The [native plugin](../../../../apps/desktop/README.md#decision-model) and Node consumer offer `process_decide` and `browser_decide` through the same tool pipeline as the agent's other tools. Advice is opt-in and on demand. Session mode reads the initiating step's model. A pinned selection never falls back to a different route. Each chat request uses a separate system instruction, a single input containing the supplied state, question and choices, and no tools. The initiating session records `decision/request` before dispatch. The caller receives a validated label, optional confidence, or an unavailable result through the ordinary tool log.

## Alternatives considered

Calling another model before every action would add cost and latency to steps that need no advice. Passing the entire history would disclose unrelated conversation contents to a separately selected provider. A single global current model would route concurrent child requests through the wrong session. Treating a recommendation as approval would bypass the caller's execution policy.

## Consequences

Off removes schemas for subsequent steps and blocks new requests while admitted operations retain their cancellation signals. A stored route can become unavailable. The UI preserves its identity until the user replaces it. Providers may charge for the extra request. The agent selects which decisions to delegate and must limit the supplied state to information suitable for that provider.

## Testing

The [Web turn](../../../../apps/web/tests/browser-decisions-optional.e2e.ts) exercises the assembled Node consumer. [Native loopback scenarios](../../../../apps/desktop/tests/fixtures/host-decisions.rs) cover session and pinned routing, identity collisions, a child session, Off during a request, replay and invalid responses. The [shared SDK scenario](../../../../apps/desktop/tests/present-sdk-smoke.py) checks the durable order of the auxiliary request and ordinary tool result.
