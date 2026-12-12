# Agent Note: Web Action Cards reuse the transcript and native plugin registry

Status: implemented

## Problem

The [DeepSeek Action Cards service](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/interaction/action-cards/README.md) offers an optional action below a completed answer and reports the outcome to the model later. Hydra already owns durable model messages, session version projection and operator plugin settings.

## Decision

One Web Host registration folds the first valid proposal per turn from finalized assistant text. The assistant message ID identifies the card. The selected session version restores proposals and decisions, with the fork seed and subagent sessions excluded. The Web projection omits card data from the session list. The shared Markdown renderer hides the reserved fences in streamed and stored transcript fragments. Cards occupy a sibling slot beside existing turn-tail content and select their body by action kind.

The user acts on a logged proposal by session and card ID. Dismissal works without a recognized action kind. A local operator can enable a native plugin through the existing registry. The Host re-reads the proposal and serializes the settings and decision writes through its existing disk coordinator. If the setting applied before the outcome could be recorded, another click rechecks saved state. A decision produces a logged notice when a later model step runs. Recording the decision leaves the current turn and queue alone.

The native `official-plugins` skill loads through scoped skill tools. The live recommendations preference gates discovery and loading. Existing cards and their recorded status remain usable when the user turns that preference off.

## Alternatives considered

**Add a model tool to apply a recommendation.** The model can propose an action. Profile changes depend on an explicit local user action.

**Parse the card and reconstruct its status only in the Web client.** The client has a paged event window and cannot supply an authoritative proposal or durable decision after restart or a version switch.

## Verification

The [keyless Host fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-action-cards.rs) verify streamed and finalized proposals, session isolation, one durable decision per card, settings activation after a restart and one new notice per decision in later model requests. Chromium verified the hidden fence, the expandable card, dismissal, local enable, the saved restart status and disabled recommendation discovery.

## Consequences

Model output names the proposed action. The operator request names the logged card only. The Host validates the proposal against the current native plugin inventory before changing the profile, and a repeated action returns the durable decision already in effect.

The action handler supports existing native plugins. Connector installation, external action registration and personalized page creation require additional capability owners.
