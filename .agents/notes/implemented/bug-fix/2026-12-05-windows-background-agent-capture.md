# Agent Note: Background Agent screenshot rendering

Status: implemented

## Problem

WebView2 controllers with `IsVisible=false` do not render. An Agent tab can remain assigned while a personal tab is presented, so CDP surface capture can wait indefinitely for the hidden Agent controller. Selected-tab viewport, clip and full-page captures succeed in the same hidden Desktop fixture.

## Decision

During screenshot capture only, move the hidden Agent's Wry child HWND synchronously to `x=-width-1, y=0` relative to its trusted owner, retain its physical size, and show that child without activation. Enable controller rendering there. Always hide the controller and child before synchronously restoring the child's original bounds and own visibility style. Keep the existing CDP clip and full-document parameters and inflight document/control checks.

## Alternatives considered

Selecting the Agent tab or activating its window would disturb the user's foreground work. Wry's bounds setter uses asynchronous Win32 positioning, which cannot establish placement before rendering or ordered restoration. Changing `fromSurface` has no documented equivalent for the existing clip and full-page behavior.

## Consequences

The child stays outside its owner's client area when the window grows during capture. The page temporarily receives rendering visibility and may resume visibility-dependent scripts. A failed restoration rejects the capture and keeps the child outside the client area. When Chromium expands the CSS viewport by removing the vertical scrollbar during a full-page capture, the screenshot retains its capture-time mapping and asks the model for a fresh viewport image before it clicks.

## Verification

The hidden Windows fixture kept a personal tab selected and saved three Agent PNGs. The viewport image was 488 × 554 pixels, the clipped canvas was 32 × 20 pixels with RGB 33, 101, 207 at its center, and the full-page image was 202 × 1000 pixels. The geometry test rejects empty dimensions and integer overflow. The captured page and ongoing Agent lease are checked around the native operation.

## References

- [WebView2 controller visibility](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2controller)
- [CDP screenshot parameters](https://chromedevtools.github.io/devtools-protocol/tot/Page/#method-captureScreenshot)
