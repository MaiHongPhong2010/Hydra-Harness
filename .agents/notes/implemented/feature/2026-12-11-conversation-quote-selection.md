# Agent Note: Message quotes use the existing composer draft

Status: implemented

## Problem

The [DeepSeek Web client](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/session/message-quotes/README.md) lets the user quote selected transcript text in a new message. Hydra's textarea composer already owns draft text, file attachments, target session, and send actions.

## Decision

Offer the quote action for a selection within one visible message in the current writable transcript. Normalize line endings and prefix each selected line with Markdown's blockquote marker. Insert at the retained composer selection end and return focus to that composer. The existing draft carries the quote through editing, sending, and reload across Agent presets.

User message rendering shows explicit blockquote lines as a one-line preview and a scrollable full-text hover card. The card sizes itself within the visible viewport. The quote text can contain markup and reference syntax without creating links or chips. The rendered message retains the original Markdown for copying or editing.

## Alternatives considered

**Store a separate quote reference.** This would require a new message format, source lookup, and corresponding request projection even though the user can edit the selected text before sending.

## Consequences

The textarea is reused across chats. The action checks the selected transcript and active composer session before inserting or returning focus. Quote actions are unavailable while the composer is read-only or in a structured input phase.

## Verification

The [selection and draft tests](../../../../packages/client/ui-conversation/tests/quote-insertion.client.spec.ts) exercise insertion and composer eligibility. The [rendering tests](../../../../packages/client/ui-conversation/tests/message-quotes.client.spec.tsx) check the stored Markdown and literal display. A Chromium run against the Windows Host selects a transcript passage, preserves typed draft text and the staged file, submits through the ordinary composer, compares the model request and durable history, and reloads the rendered excerpt.
