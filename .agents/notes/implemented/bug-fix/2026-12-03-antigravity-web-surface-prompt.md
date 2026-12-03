# Agent Note: Antigravity accepts the concise Web surface prompt

Status: implemented

## Problem

Antigravity accepted Google OAuth and model discovery for `gemini-3.5-flash-lite`. Standard chat generation returned HTTP 429 `RESOURCE_EXHAUSTED`. A live comparison reproduced the rejection with the full Web surface prompt and accepted a shorter version under the same account, model, token cap, and tool roster.

## Decision

The Web surface section gives the model brief guidance about the current Hydra window, task intake, Browser observations, and verifying Web changes. The section remains in the logged system prompt. The managed shell continues to receive the live Host URL.

## Alternatives considered

Reducing the output cap or removing the tool list leaves the observed rejection in place. Removing the entire system prompt discards application instructions. A shorter Web surface section preserves those instructions and the user's configured tool roster.

## Consequences

The Web surface snapshots pin the default prompt sent on each route. Genuine Google quota and capacity failures still use the provider's explicit error and retry instructions.

## Testing

A Standard turn through the built Hydra Host returned `OK` from `gemini-3.5-flash-lite` on the same connected account. The replay fixture verifies the revised system prompt in the logged request header.
