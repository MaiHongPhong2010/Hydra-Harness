# Agent Note: Jev decision capability and Models provider contribution

Status: implemented

## Problem

TypeSafe Jev answers unary choice, score, and yes/no questions. It does not implement Hydra's streaming `LlmAdapter`, so exposing it as a chat provider would make the model picker advertise a route that cannot produce conversation output. Browser decisions also need to remain advisory so an unavailable optional service cannot disable ordinary browser execution.

## Decision

`@hydraharness/harness-jev` provides `ctx.jev.systemOne()` as an optional Host capability. It calls Hydra's configured Jev `POST /api/v1/decisions` endpoint with a credential reference, `typesafe-ai/jev` default model, timeout, cancellation, response-envelope validation, and safe typed errors. Settings and credentials are optional: the plugin boots without either service, and a missing key fails only the decision request.

The [decision consumer](2026-12-16-decision-model-routing.md) accepts Jev as a dedicated provider alongside conversation models. The [Jev UI contribution](../../../../packages/client/ui-jev/README.md) registers the credential editor through `settings.models.decision`. It uses the configured credential reference and clears the draft after an acknowledged save. The Models page owns the selector and credential refresh.

## Alternatives considered

Registering Jev as an LLM adapter would advertise a conversation route that cannot handle streaming messages. Putting action execution into the provider would transfer responsibility for browser policy to an advisory service.

## Consequences

The Jev provider remains usable independently of agent decisions. Its deployment settings and credentials do not affect other model routes. The direct HTTP client must track the response envelope and validate answers against the supplied criteria.

## Testing

The [assembled Web scenario](../../../../apps/web/tests/jev-provider.e2e.ts) covers credential writes, reload and the bounded consumer with a fixture transport. It does not establish live service availability.
