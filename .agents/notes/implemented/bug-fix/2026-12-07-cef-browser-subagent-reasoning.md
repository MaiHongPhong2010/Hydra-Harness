# Agent Note: Pin the browser subagent's reasoning effort

Status: implemented

## Problem

The browser child used its selected provider and model with the adapter's default effort. Preview 47 sent `max` from the delegating conversation and `high` from every browser child request to the same model.

## Decision

Read the initiating request header before browser approval. When the child uses that model, apply its explicit reasoning effort through the scoped model selection hook. A model override uses the selected model's adapter defaults.

## Alternatives considered

A generic agent creation option would change the composition of other subagents. Browser delegation already has the initiating request and a private child creation scope.

## Consequences

The child keeps its reasoning selection across its tool calls, and its own request headers record the effective effort. The provider continues to resolve adapter defaults for an unset effort.

## Verification

An assembled Windows Browser task sent `max` on the parent and all child requests with the same model. With an override, the parent sent `max` and the child used the override model's `high` default. In both cases the assigned page received trusted input while the selected user tab stayed unchanged. The scoped search regression exercises explicit effort inheritance on the actual provider request.
