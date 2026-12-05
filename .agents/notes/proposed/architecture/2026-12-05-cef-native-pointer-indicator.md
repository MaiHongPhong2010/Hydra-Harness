# Agent Note: CEF pointer feedback outside Chromium

Status: proposed

## Problem

CEF routes agent input to an assigned document without moving the Windows cursor, but the user cannot see its location. The embedded CEF HWND covers the renderer's webpage region, and an injected website cursor would change the page's DOM, accessibility tree and captures.

## Proposal

Use one disabled layered child of the selected CEF tab surface. Supply a small premultiplied ARGB bitmap with `UpdateLayeredWindow`; use `WS_EX_TRANSPARENT`, `WS_EX_NOACTIVATE`, `WS_EX_NOPARENTNOTIFY`, `HTTRANSPARENT` and `MA_NOACTIVATE`. The layer belongs to the worker UI thread and never calls cursor-position, input-injection or focus APIs. It is separate from Chromium, so its image is excluded from browser-protocol page capture by construction; actual AX and capture equality require runtime verification.

Accept a pointer location only after a main-session `Input.dispatchMouseEvent` succeeds. A late layout reply must match the assigned and displayed tab, document, lease/view epoch, latest input and native viewport. Ownership loss, tab changes, navigation, resize and DPI transitions destroy the child. Invalid geometry or a native resource error hides and disables feedback for that view without changing the underlying action result. Device-metrics overrides and pinch zoom remain hidden until their native mapping is verified.

The standalone probe first verifies its private desktop with a benign child, then creates a viewport, underlay, indicator and blocking negative control. It checks native style/parent readback, bitmap acceptance, deterministic child queries, direct messages and resource cleanup. This establishes Win32 primitives, not CEF composition or physical input routing. Microsoft documents [layered child support and transparent hit testing](https://learn.microsoft.com/en-us/windows/win32/winmsg/window-features#layered-windows) and the [same-thread restriction of HTTRANSPARENT](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-nchittest). The worker bootstrap's existing manifest contains Windows 8 and Windows 10 compatibility entries, which [layered children require](https://learn.microsoft.com/en-us/windows/win32/winmsg/using-windows#using-layered-windows).

## Alternatives considered

**Renderer toolbar coordinates.** They duplicate assigned-tab status and do not show the pointer above the webpage.

**Website DOM overlay.** It changes the document and can affect accessibility, hit tests and browser evidence.

**Move or replace the Windows cursor.** It interferes with user input and cannot represent background agent activity independently.

**Classic layered WM_PAINT.** The private probe receives no paint callback, even after invalidation. Direct bitmap presentation succeeds and owns its pixels explicitly.

## Acceptance criteria

- A normally built worker shows the native bitmap only above its displayed assigned tab after accepted pointer input.
- Actual CEF parent geometry and hit testing remain valid; the underlying page receives trusted input, and the indicator receives no focus or activation.
- A personal selected tab has no visible indicator while agent input continues on its assigned background tab. Returning to the assigned tab requires fresh input before redisplay.
- Page DOM/AX observations and stable CDP screenshots match with and without the native bitmap. The layer does not appear in browser screenshots or annotation images.
- Takeover, document replacement, close, resize and DPI changes remove it; late callbacks cannot recreate it for a new owner or document. All worker processes and owned native resources close normally.

## Risks

The benign probe's `ChildWindowFromPointEx` with skip flags finds the underlay, while `RealChildWindowFromPoint` returns the layered HWND. Neither result alone certifies physical input routing over Chromium. CEF composition, actual native click pass-through, DPI/zoom mapping, capture invariance and cleanup require the rebuilt private-runtime matrix before this note can become implemented. The indicator adds a non-model-visible layout query after accepted mouse input; its runtime cost remains unmeasured.
