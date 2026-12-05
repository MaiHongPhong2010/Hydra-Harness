# Agent Note: Windows personal Browser Developer tools

Status: implemented

## Problem

The Windows Browser needs manual page debugging with the same tab ownership checks as its other commands. A detached debugger would outlive tab takeover if opened on a controller that later returns to Agent control.

## Decision

Developer tools in the page context menu and the command mapped from bare F12 open DevTools for the selected personal WebView2 controller. The menu uses the [manual page command queue](../architecture/2026-12-05-windows-browser-manual-page-commands.md). The shortcut uses the captured tab, document and conversation, and checks current window placement on dispatch. The built-in WebView2 shortcuts stay disabled to preserve these checks.

## Alternatives considered

**Default WebView2 shortcuts.** The built-in actions bypass the Browser command's selected-tab and conversation checks.

**Paused Agent access.** Stable WebView2 has no close operation to revoke a detached DevTools window at handoff. The personal Browser controller stays in user ownership.

**Window title matching for a close toggle.** Native window titles are unsuitable for controlling a debugger's lifetime. The documented WebView2 open method leaves an existing DevTools window open.

## Consequences

The user closes DevTools using its window controls and selects elements with its element picker. Agent-owned pages reject this manual command throughout their ownership lifecycle. Agent diagnostics retain [their own permission checks](2026-12-05-windows-browser-cdp-diagnostics.md).

## Verification

The private Win32 desktop fixture drives the command mapped from F12 and the actual WebView2 context-menu selection on two distinct personal controllers. It observes both DevTools windows independently and rejects active and paused Agent attempts with zero windows. The fixture records clean exit of the owned processes, desktop closure and disposable profile removal. Its keyboard evidence covers the mapped command and ownership policy. Physical F12 delivery and manual window closure need interactive checks. [WebView2 OpenDevToolsWindow](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2#opendevtoolswindow)
