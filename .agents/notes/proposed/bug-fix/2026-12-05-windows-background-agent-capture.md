# Background Agent screenshot rendering

Status: proposed
Date: 2026-12-05

## Context

WebView2 controllers with `IsVisible=false` do not render. An Agent tab can remain assigned while a personal tab is presented, so CDP surface capture can wait indefinitely for the hidden Agent controller. Selected-tab viewport, clip and full-page captures succeed in the same hidden Desktop fixture.

## Decision

During screenshot capture only, move the hidden Agent's Wry child HWND synchronously to `x=-width-1, y=0` relative to its trusted owner, retain its physical size, and show that child without activation. Enable controller rendering there. Always hide the controller and child before synchronously restoring the child's original bounds and own visibility style. Keep the existing CDP clip and full-document parameters and inflight document/control checks.

## Alternatives

Selecting the Agent tab or activating its window would disturb the user's foreground work. Wry's bounds setter uses asynchronous Win32 positioning, which cannot establish placement before rendering or ordered restoration. Changing `fromSurface` has no documented equivalent for the existing clip and full-page behavior.

## Consequences

The child stays outside its owner's client even when that window grows during capture. The page temporarily receives rendering visibility and may resume visibility-dependent scripts. Cleanup errors fail the capture; failed hiding leaves the surface off-client rather than restoring a visible surface over the personal tab.

## Verification

The helper validates physical placement, unchanged dimensions and restored bounds/style. Its geometry test rejects empty dimensions and integer overflow. Native acceptance must capture viewport, clip and full page from a background Agent with real pixel evidence while the personal tab and foreground window remain unchanged; error and takeover paths must restore visibility before deferred UI work resumes.

## References

- [WebView2 controller visibility](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2controller)
- [CDP screenshot parameters](https://chromedevtools.github.io/devtools-protocol/tot/Page/#method-captureScreenshot)
