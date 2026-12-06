# Agent Note: Scope CEF page metrics to the assigned document

Status: implemented

## Problem

A Browser child checking whether a page can scroll or has finished loading needs a small status response. An accessibility observation carries page text and does not report navigation milestones.

## Decision

The [CEF Browser lab](../../../../packages/experimental/browser-lab/README.md) exposes the viewport, document dimensions, and two navigation milestones through the child tool. The CEF worker runs one fixed read in the main document's isolated world and checks the assignment and document before resolving the result. The ordinary child tool result records the numbers in the child session.

## Alternatives considered

A general DevTools tool would require a wider permission and expose commands that can read or modify browser state. A full observation spends input on page content even when the child needs only dimensions or timings.

## Consequences

The child receives a small numeric response and can use the action while a different website tab is visible. The local CEF session fixture checks that the result reports the height changed by the child in its assigned document.
