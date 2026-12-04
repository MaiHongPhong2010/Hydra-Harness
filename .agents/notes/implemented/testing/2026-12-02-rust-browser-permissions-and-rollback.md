# Agent Note: Rust Browser permissions and signed-in profile rollback

Status: implemented

## Problem

A profile fingerprint proves that Rust left Electron's files intact. It cannot show whether the legacy browser can still use a saved session after rollback. Media permission tests also need to distinguish a deliberate denial from the absence of a camera or microphone on the test machine.

## Decision

The [profile rollback smoke](../../../../apps/desktop-rust/tests/profile-rollback.py) signs in through the pinned Electron browser before upgrade and opens the account page through Electron again after rollback. A loopback fixture gives the browser a persistent HttpOnly cookie and a separate localStorage marker. The account page reaches its expected state only when the server receives the cookie and the page reads the marker. The Rust phase checks the selected native executable and looks for an Electron process in the same process group. The fixture uses a disposable profile and works with a copied profile or an in-place upgrade.

The [Browser smoke](../../../../apps/desktop-rust/tests/browser-smoke.py) reuses the same account fixture when an Electron baseline is supplied. Rust opens the site using its own profile and sees the signed-out page. After Rust runs Clear all, Electron still opens the signed-in page from its original profile.

The Rust Browser's restart smoke enables WebKitGTK mock capture devices before loading the website. A native pointer event starts the camera and microphone probe in the main document. The fixture then requests both devices in a cross-origin frame. The page checks both outcomes and the native smoke records the calls that reach the Rust permission handler.

## Alternatives considered

**Read the browser storage files directly.** The account page tests whether the browser actually uses the saved cookie and localStorage. This keeps the test independent of the browser's database format.

**Use the current page address to apply a saved media grant.** The WebKitGTK request exposes device types but omits the origin of the requesting frame. The main document's address cannot identify a cross-origin request. [WebKitGTK permission request API](https://github.com/WebKit/WebKit/blob/webkitgtk-2.52.6/Source/WebKit/UIProcess/API/glib/WebKitUserMediaPermissionRequest.h.in)

## Verification

The native Browser fixture passed on Kali X11 and nested KDE Wayland with the pinned Electron reference. Both capture requests reached the Rust handler. The signed-in Electron account worked after Rust cleared its browser data. The full rollback rehearsal passed on X11 for both a copy and an in-place upgrade, and the process check found the selected Rust executable with no Electron process in its group.

## Consequences

The account rehearsal covers local website data retained for rollback. Authenticated site migration into WebKit and real third-party login are separate acceptance items. WebKit media grants per site remain open until its permission decision can identify the requesting origin. Windows WebView2 uses [origin-bound personal-tab consent](../feature/2026-12-05-windows-website-consent.md). The Web and headless compositions still register the legacy Browser provider. The [desktop migration acceptance checks](../../../../apps/desktop-rust/PARITY.md) track the remaining paths and platforms.
