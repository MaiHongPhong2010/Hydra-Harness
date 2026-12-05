# Agent Note: Windows uploads require current tab control after approval

Status: implemented

## Problem

An Agent can wait for file approval after the native Browser has validated the target. Taking over and returning that tab can preserve both its origin and document. Approval captured before takeover must expire even when those two fields still match.

## Decision

The Windows upload target reports the tab's control revision with its origin and document. The Host pins all four values before requesting approval. The native Browser checks them before opening the local file and before passing it to WebView2. A new selection after control returns resolves a fresh target.

## Alternatives considered

**Check whether control is paused when the approval arrives.** After control returns, that flag cannot distinguish the old approval from a fresh request.

## Consequences

Uploads that cross a takeover require a new request. Ask, Allow, Block, and exact-origin checks continue to apply.

## Testing

The hidden Windows fixture takes over and returns the same document while an upload approval is pending, accepts the old card, and checks that the file stays unselected. A fresh approval in the same tab delivers the expected bytes to the loopback page.
