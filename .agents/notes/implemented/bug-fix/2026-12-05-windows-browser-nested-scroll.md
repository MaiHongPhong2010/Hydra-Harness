# Agent Note: Windows Agent scrolling confirms the selected container's movement

Status: implemented

## Problem

An observed control inside a scroll pane is usually not scrollable itself. Calling its `scrollBy` can leave the page unchanged while reporting success. A document with fixed overflow also needs a pane fallback for unscoped scrolling, while ordinary pages must retain viewport scrolling.

## Decision

Indexed scrolling walks composed ancestors to the nearest visible container that scrolls on the requested axis, then falls back to the document viewport. Unscoped scrolling prefers a scrollable viewport, then a focused control's scrollable ancestor, then a visible pane spanning at least half the viewport on that axis. Ancestor and visible-pane searches are bounded. Open shadow trees and independently scrolling body elements participate; document overflow propagation and quirks-mode viewport dimensions remain distinct from pane dimensions.

The selected destination remains fixed at its edge. Scrolling uses an instant CSS-pixel operation and compares actual offsets before and after it. A successful response names the page or container, axis and signed movement. Zero movement reports the selected destination's edge rather than claiming success or scrolling a different pane. Existing document indexes, tab ownership, takeover and origin authorization still apply. The operation changes neither focus nor the user's system pointer.

## Alternatives considered

**Scroll the indexed node directly.** Most indexed controls cannot scroll, so acknowledgement does not establish movement.

**Always scroll the largest pane.** This diverts ordinary document scrolling and ignores the control or pane the agent selected.

**Try another container after reaching an edge.** This can move an unrelated pane while the selected region stays unchanged.

**Measure the root element for every document.** Quirks-mode documents can expose a null `scrollingElement` and root dimensions that differ from the viewport. Viewport movement is measured through `scrollX` and `scrollY`.

## Consequences

Sites with several large panes can require an element index or focus to select a particular pane. Closed shadow trees and embedded documents retain their existing observation limits. An instant operation avoids delayed smooth-scrolling acknowledgements; a site that prevents movement receives a failure result.

## Testing

Real headless Chromium tests exercise indexed ancestors, document priority by axis, focused and visible panes, nested edges, RTL, shadow targets, independently scrolling body elements, quirks mode, stale indexes and unchanged focus. The hidden WebView2 fixture runs the packaged Host and Browser tools against the assigned Agent tab while a personal tab stays selected. Independent page receipts are compared with committed offset and focus goldens after each phase, including stale indexes and takeover. A negative control against the History executable returns `Scrolled` while both the target pane and viewport remain at zero.
