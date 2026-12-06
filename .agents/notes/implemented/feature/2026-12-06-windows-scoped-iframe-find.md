# Agent Note: Windows scoped iframe Find

Status: implemented

## Problem

The usual Find can locate same-origin iframe labels. An Agent working in a form on another origin needs a way to look up specific visible text within that approved iframe without reading the rest of the page.

## Decision

The `frame` option uses the [validated iframe path](2026-12-06-windows-nested-iframe-forms.md) in the assigned tab. A path that crosses origins requires one-use approval naming the final iframe origin. The permit covers the query and the complete document path. Windows validates the path before reading and again before delivering the result. The Host uses a distinct native command so older native clients cannot interpret the request as an unscoped Find.

The isolated world binds matched form controls to refs for the current observation. Native code binds the observation to the tab, connection, control revision and complete frame path. The isolated world rejects detached controls and detects DOM changes before a write. A form action across origins needs a separate permit bound to the fields and their input.

## Alternatives considered

Recursing into every origin during a regular Find would inspect unrelated documents and require users to review approvals for frames outside the intended search. An explicit path keeps the search within the named document.

## Consequences

The scoped operation returns up to 20 snippets and a tab metadata receipt. It omits form values, editor drafts and the following page snapshot. The [Browser runtime](../../../../packages/browser/browser-runtime/README.md) documents supported operations and when to search again.

## Testing

The [Windows fixture](../../../../apps/desktop-rust/tests/browser-native-frame-forms-smoke.mjs) checks read approval and rejection across nested origins and refusal after the enclosing frame navigates during approval. It also uses observed refs to type into same-origin and cross-origin editors. The cross-origin write needs its own prompt. A retry with the same ref is rejected after the trusted input changes the editor. The fixture verifies redaction, personal-tab isolation and durable replay.
