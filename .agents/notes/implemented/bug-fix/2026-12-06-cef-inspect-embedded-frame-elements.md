# Agent Note: CEF inspection of embedded frame elements

Status: implemented

## Problem

CEF 158 sends point-based `ShowDevTools` inspection to the primary renderer. A point over an out-of-process iframe selects the frame owner in Elements. [CEF point inspection](https://github.com/chromiumembedded/cef/blob/23f1736e2d5e65155607a588e09ab3efd254dd38/libcef/browser/devtools/devtools_window_runner.cc#L31-L38)

## Decision

The user context menu opens the tab's existing Chromium DevTools frontend and resolves the point through its frame targets. The target owns the backend node ID. The frontend projects the point through each remote frame owner's content quad, then resolves the selected element in the corresponding target. The worker authorizes the reveal while the same DevTools window, tab, document and invoking frame still own the request. Chromium's native point inspection handles the main document.

## Alternatives considered

Exposing the existing CEF point action in every frame leaves out-of-process child nodes out of reach. The point action has no frame argument.

## Consequences

This user gesture uses the built-in DevTools frontend from the pinned CEF runtime. A CEF upgrade must verify that the frontend still resolves and selects the child node. Agent assignment closes the same detached window before granting tab access.

## Verification

At 150% zoom on Windows, the detached Elements tree selects the test button in a cross-origin frame, a same-origin frame, and a nested cross-origin frame with CSS transforms on a scrolled page. The cross-origin fixture also returns a trusted click and its status through the real browser subagent after DevTools closes for the tab handoff.
