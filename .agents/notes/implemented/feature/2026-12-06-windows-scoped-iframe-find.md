# Agent Note: Windows scoped iframe Find

Status: implemented

## Problem

The usual Find can locate same-origin iframe labels. An Agent working in a form on another origin needs a way to look up specific visible text within that approved iframe without reading the rest of the page.

## Decision

The `frame` option uses the [validated iframe path](2026-12-06-windows-nested-iframe-forms.md) in the assigned tab. A path that crosses origins requires one-use approval naming the final iframe origin. The permit covers the query and the complete document path. Windows validates the path before reading and again before delivering the result. The Host uses a distinct native command so older native clients cannot interpret the request as an unscoped Find.

The isolated world binds matched controls to refs for the current observation. Native code binds the observation to the tab, connection, control revision and complete frame path. The isolated world rejects detached controls and detects DOM changes before input. A form action across origins needs a separate permit bound to the fields and their input. A click or hover across origins needs its own permit for the target ref and action.

Chromium reports quads in each renderer's viewport and performs DOM hit tests in that renderer's document coordinates. Windows projects the target point through the frame owners' content quads and adds each renderer's scroll offset for its hit test. Before top-level pointer dispatch, each parent renderer must hit its expected frame owner and the leaf renderer must hit the observed control. Click repeats those checks after pointer movement and press, which can change the page. Reusing the top-level hit test alone would confirm a remote iframe owner without confirming the element inside it.

## Alternatives considered

Recursing into every origin during a regular Find would inspect unrelated documents and require users to review approvals for frames outside the intended search. An explicit path keeps the search within the named document.

## Consequences

The scoped operation returns up to 20 snippets and a tab metadata receipt. It omits form values, editor drafts and the following page snapshot. The [Browser runtime](../../../../packages/browser/browser-runtime/README.md) documents supported operations and when to search again.

## Testing

The [Windows fixture](../../../../apps/desktop-rust/tests/browser-native-frame-forms-smoke.mjs) checks read approval across nested origins and refusal after a navigation during approval. It verifies typing from observed refs, stale-ref rejection after an edit, trusted hover and click across two origins through a scrolled and transformed frame, and a blocked click on a covered control. It also checks redaction, personal-tab isolation and durable replay.
