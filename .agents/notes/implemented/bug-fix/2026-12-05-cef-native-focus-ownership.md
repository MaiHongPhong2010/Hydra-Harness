# Agent Note: Keep CEF native focus on the displayed user tab

Status: implemented

## Problem

Creating an unpresented Alloy browser can activate its hidden Windows parent through two routes. In pinned CEF commit `23f1736`, [`CreateHostWindow`](https://github.com/chromiumembedded/cef/blob/23f1736/libcef/browser/native/browser_platform_delegate_native_win.cc#L206-L222) shows its inner native widget, and [`LoadMainFrameURL`](https://github.com/chromiumembedded/cef/blob/23f1736/libcef/browser/browser_host_base.cc#L1351) requests navigation focus. Hiding the root and using `SW_SHOWNA` elsewhere do not cancel either route. Cancelling only the navigation callback still leaves the worker's hidden root active with a focused child.

## Decision

Both CEF child-window descriptors pass `WS_EX_NOACTIVATE`. CEF applies that flag to its inner widget while showing it, then restores the widget's original styles so later mouse clicks can activate it. The worker root does not receive that permanent style.

The worker and private profile-data clients also share a CEF focus handler. Navigation never requests native focus. System focus requests are allowed only for a registered, displayed user-controlled tab while the panel is visible and the worker is running. Unknown, hidden, background, agent-owned and auxiliary browsers are denied. A reentrant request while mutable state is borrowed is denied. Explicit user tab-selection focus remains available through `BrowserHost::set_focus`.

The [isolated shutdown fixture](../testing/2026-12-05-hidden-cef-worker-shutdown.md) observes native focus from a benign process on the same unswitched private Windows desktop. It rejects a non-null active or focused HWND on the worker UI thread before presentation, including during a pending location prompt.

## Alternatives considered

**Only hide the worker root or show children without activation.** CEF's navigation focus path bypasses those presentation choices.

**Give the root `WS_EX_NOACTIVATE` permanently.** The same root becomes the embedded Browser panel; permanent suppression also affects user keyboard interaction after presentation.

## Consequences

Browser navigation and background agent work cannot request native focus through this callback. The callback preserves explicit focus for a displayed user tab. Private-desktop checks isolate native activation and teardown; Desktop keyboard handoff and foreground behavior on the user's desktop still require separate acceptance. They do not certify notification display or granted device access.
