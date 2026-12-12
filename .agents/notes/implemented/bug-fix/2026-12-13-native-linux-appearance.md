# Agent Note: Keep the GTK application palette separate from website preferences

Status: implemented

## Problem

Changing the GTK setting for dark mode also changed the color scheme reported by WebKitGTK to open sites. The [Browser fixture](../../../../apps/desktop-rust/tests/browser-smoke.py) observed dark, light and dark on the same page even though the desktop session stayed dark.

## Decision

The [native preference handler](../../../../apps/desktop-rust/src/native_preferences.rs) installs a GTK style provider for explicit Light or Dark on the GTK thread. It removes the previous provider before installing a replacement. System releases the override. The appearance check reads foreground and background colors from the native style context for an explicit palette and the session preference in System mode.

The [General settings fixture](../../../../apps/desktop-rust/tests/general-settings.mjs) creates matching GTK and GLib dark preferences before launching a private D-Bus session for each phase. Tao reads the desktop portal when it creates a window. A portal with no color preference can override GTK's dark default. The keyfile backend keeps both settings in the temporary profile.

## Alternatives considered

**Change the GTK setting for the whole application.** WebKitGTK follows that setting and reveals changes to websites.

**Override the media query in page scripts.** CSS can still see the original media query. Changing page APIs would also alter third-party code.

## Consequences

Explicit modes use GTK's built-in Adwaita palettes across Hydra windows. System retains the user's GTK theme. The compositor controls its own window decorations. The fixture still requires the page to retain its original document and report only the system color scheme.

## Verification

Ubuntu 22.04 under Xvfb passed the main window and pop-out appearance changes, the restart check, General settings and the Browser page checks. The Browser fixture also exercised cookie persistence and camera and microphone denials in the page and a cross-origin frame.

An Ubuntu 22.04 session with the GTK portal reproduced the previous dark-default failure. The updated fixture passed with and without that backend, including the pop-out and restart. Both launches activated the GTK backend in the portal-enabled session.
