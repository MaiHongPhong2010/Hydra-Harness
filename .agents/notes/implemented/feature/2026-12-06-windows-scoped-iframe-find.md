# Agent Note: Windows scoped iframe Find

Status: implemented

## Problem

The usual Find can locate same-origin iframe labels. An Agent working in a form on another origin needs a way to look up specific visible text within that approved iframe without reading the rest of the page.

## Decision

The `frame` option uses the [validated iframe path](2026-12-06-windows-nested-iframe-forms.md) in the assigned tab. A path that crosses origins requires one-use approval naming the final iframe origin. The permit covers the query and the complete document path. Windows validates the path before reading and again before delivering the result. The Host uses a distinct native command so older native clients cannot interpret the request as an unscoped Find.

## Alternatives considered

Recursing into every origin during a regular Find would inspect unrelated documents and require users to review approvals for frames outside the intended search. An explicit path keeps the search within the named document.

## Consequences

The scoped operation returns up to 20 read-only snippets and a tab metadata receipt. It omits form values, editor drafts and the following page snapshot. Existing control refs come from unscoped Find.

## Testing

The [Windows fixture](../../../../apps/desktop-rust/tests/browser-native-frame-forms-smoke.mjs) checks same-origin search, read approval and rejection across nested origins, and refusal after the enclosing frame navigates during approval. It verifies the final origin on the card, no draft in the result, an independent personal tab and durable replay of the delivered tool results.
