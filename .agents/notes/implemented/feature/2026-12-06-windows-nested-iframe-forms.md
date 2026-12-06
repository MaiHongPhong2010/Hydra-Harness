# Agent Note: Windows nested iframe forms

Status: implemented

## Problem

The Browser tool accepts chained iframe CSS selectors. Windows previously rejected a second iframe selector. A form inside several documents requires a check for each owner and loader.

## Decision

An explicit form action resolves up to four iframe owners in the assigned tab. It records every owner's backend ID, document loader, URL and effective origin. Each document must pass the current site policy. When a path crosses origins, the [one-use approval](2026-12-06-windows-cross-origin-iframe-approval.md) names the form's origin and pins the whole path. Dispatch confirms the path again, and trusted editing checks focus through every owner. One native call owns any child CDP sessions it attaches and detaches them on exit.

## Alternatives considered

Checking only the form document would miss an intermediate owner that is hidden, replaced or blocked during approval. Reusing the parent page's approval would give it authority over a form hosted by another origin.

## Consequences

Same-origin paths use the tab's browsing authority. A cross-origin path uses a separate permit even if the form's origin is the same as the outermost page. The scope is explicit form selectors. Page observations and observed element refs keep their own existing scope.

## Testing

The [Windows WebView2 fixture](../../../../apps/desktop-rust/tests/browser-native-frame-forms-smoke.mjs) checks same-origin nesting, a trusted edit across two origin changes, and refusal after an ancestor navigates during approval. It verifies the approved leaf origin, an unchanged personal tab, and durable tool results. [Scoped Find](2026-12-06-windows-scoped-iframe-find.md) uses the same validated path for its read approval.
