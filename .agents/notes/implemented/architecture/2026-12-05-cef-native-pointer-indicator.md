# Agent Note: CEF pointer feedback outside Chromium

Status: implemented

## Problem

CEF routes agent input to an assigned document without moving the Windows cursor, but the user cannot see its location. The embedded CEF HWND covers the renderer's webpage region, and an injected website cursor would change the page's DOM, accessibility tree and captures.

## Decision

The worker uses one disabled layered child of the selected CEF tab surface. It supplies a small premultiplied ARGB bitmap with `UpdateLayeredWindow` and uses `WS_EX_TRANSPARENT`, `WS_EX_NOACTIVATE`, `WS_EX_NOPARENTNOTIFY`, `HTTRANSPARENT` and `MA_NOACTIVATE`. The layer belongs to the worker UI thread and never calls cursor-position, input-injection or focus APIs. It is separate from Chromium's page and browser-protocol capture.

A pointer location is accepted only after a main-session `Input.dispatchMouseEvent` succeeds. A late layout reply must match the assigned and displayed tab, document, lease/view epoch, latest input and native viewport. Ownership loss, tab changes, navigation, resize and DPI transitions destroy the child. Invalid geometry or a native resource error hides and disables feedback for that view without changing the underlying action result. Device-metrics overrides and pinch zoom remain hidden until their native mapping is verified.

The standalone probe first verifies its private desktop with a benign child, then creates a viewport, underlay, indicator and blocking negative control. It checks native style/parent readback, bitmap acceptance, deterministic child queries, direct messages and resource cleanup. This establishes Win32 primitives, not CEF composition or physical input routing. Microsoft documents [layered child support and transparent hit testing](https://learn.microsoft.com/en-us/windows/win32/winmsg/window-features#layered-windows) and the [same-thread restriction of HTTRANSPARENT](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-nchittest). The worker bootstrap's existing manifest contains Windows 8 and Windows 10 compatibility entries, which [layered children require](https://learn.microsoft.com/en-us/windows/win32/winmsg/using-windows#using-layered-windows).

## Alternatives considered

**Renderer toolbar coordinates.** They duplicate assigned-tab status and do not show the pointer above the webpage.

**Website DOM overlay.** It changes the document and can affect accessibility, hit tests and browser evidence.

**Move or replace the Windows cursor.** It interferes with user input and cannot represent background agent activity independently.

**Classic layered WM_PAINT.** The private probe receives no paint callback, even after invalidation. Direct bitmap presentation succeeds and owns its pixels explicitly.

## Verification

The normal locked Windows x64 build uses the existing pinned SDK and sandbox bootstrap. The assembled private Desktop fixture observes four real indicator HWNDs across fourteen ownership stages. It verifies their actual parent, styles, rectangles, hit-test responses and GUI-thread focus/capture state. Personal-tab selection, takeover, navigation and actual tab removal leave no indicator. Returning to the assigned tab or starting a new owner requires fresh input before redisplay. The page records trusted input independently; revoked calls and old references fail before recovery. Desktop and Host exit normally with no remaining or forcibly cleaned processes or private windows, and the disposable home is removed.

Before-before and before-after captures have identical page DOM and CDP PNG hashes. Full AX nodes preserve content, order, attributes, backend identities and topology. Chromium's per-capture negative `nodeId` and `childIds` values differ; the fixture maps node/parent/child AX IDs through each snapshot's node-order index and records the exact raw differences separately. Its tests reject changed content, backend identities, order or parent relationships. The product's Accessibility domain is unchanged.

Evidence is retained outside the checkout in `D:/HydraCEFPointerWindowProof/indicator-3.result.json`, `candidate-artifacts.json` and `build-result.json`. The unchanged private Site Permissions/origin fixture also passes both write and restore phases against this worker, with normal exit and clean process/profile teardown. This is a source-built candidate with extracted unpublished preview.9 Desktop/CLI and identified test Host overlays; it is not unmodified-package or release certification.

## Consequences

The benign probe and real CEF inspector find the underlay with `ChildWindowFromPointEx` skip flags, while `RealChildWindowFromPoint` returns the layered HWND. These results do not certify physical hardware routing. The private CEF run covers the standard 96-DPI viewport; other DPI/zoom combinations and annotation capture retain separate acceptance coverage. Device-metrics overrides and pinch zoom hide the indicator rather than display unverified coordinates. Resize/DPI invalidation has source tests; the full native matrix remains separate. The indicator adds a non-model-visible layout query after accepted mouse input; its runtime cost remains unmeasured. BrowserGym and default-backend cutover are unaffected.
