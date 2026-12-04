# Agent Note: Windows Agent input feedback

Status: implemented

## Problem

Windows Agent input targets a session-owned WebView2 document without moving the system mouse. Users need to see which page operation completed while their own pointer remains usable. A page-sized input mask can intercept hover or obscure content.

## Decision

Successful page input updates a small virtual pointer and action label in the Agent isolated world. The zero-sized fixed host has `pointer-events: none`, an inaccessible closed shadow root, and no website layout or cursor overrides. Hover uses the coordinates delivered through Chromium input. Other element actions use the acted-on element. Key feedback changes the action label without moving the pointer. Only fixed operation labels enter the indicator, never entered text or selected page contents.

The native page owns the isolated context used for cleanup. Takeover revokes Agent input before removing the indicator. Navigation discards the document and resets the saved context. A 1.2 second expiry removes idle decoration, and feedback failures do not change a completed action's result. The overlay stays in the targeted WebView even when the user selects another tab.

## Alternatives considered

**Reuse the Electron page-sized mask.** Its input and animation ownership differs from this WebView2 implementation. A bounded decoration avoids intercepting page hover or hiding website content. The [Electron cursor decision](2026-09-13-browser-virtual-cursor-enhancements.md) continues to govern that backend.

**Move the Windows system cursor.** System input would interrupt the user's pointer and foreground window, and cannot reliably target an Agent tab in the background.

## Consequences

The script does not add focusable elements or model-visible snapshot entries. It runs inside the existing fixed page operation path and exposes no general script or CDP tool. Headless DOM tests cover lifecycle and failed actions. A Chromium isolated-world check covers real hover and click hit testing while another tab is selected. Native WebView2 integration and visual appearance require separate acceptance.
