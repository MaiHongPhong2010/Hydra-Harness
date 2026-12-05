# Windows personal Browser Developer tools

Status: proposed
Date: 2026-12-05

## Problem

The Windows personal Browser lacks the manual Developer tools entry supplied by Electron. Agent tabs have separate ownership and takeover rules, so enabling default WebView2 DevTools shortcuts for every controller would permit access outside the selected personal page.

## Proposal

Keep built-in DevTools menus and shortcuts disabled. Add a personal-only website menu command and bare F12 through the existing deferred Browser shortcut route. Recheck the selected tab, document, conversation and visible placement before opening the page's DevTools window. Refuse every Agent-owned controller, including paused ones. Keep Agent tools and full-CDP settings unchanged.

## Alternatives considered

**Default WebView2 shortcuts:** enabling them bypasses the existing selected-tab and conversation checks.

**Paused Agent access:** the stable API has no close operation to revoke an existing window when control returns to the Agent. Personal tabs do not transition into Agent ownership.

**Electron-style toggle and Inspect Element:** the bound stable API exposes only `OpenDevToolsWindow`, which does nothing when its window is already open. Private frontend scripts or identifying detached windows by title would add unsupported lifecycle assumptions. The command promises open-only behavior; the user closes DevTools manually.

## Acceptance criteria

Bare F12 and the website menu open the selected personal controller's Developer tools. Modified F12, repeated keydown, stale document, hidden page, changed tab or conversation, and active or paused Agent ownership do not open it. The privileged Hydra shell remains excluded. Native acceptance checks the actual target page and repeated opening, manual closure and tab teardown without granting Agent CDP access.

## Risks

Source-level checks establish dispatch and ownership rules, not native window behavior. Paired Windows execution, F12 delivery and DevTools lifetime remain unverified until the matching native build runs. Element-at-point selection and a true close toggle remain separate parity gaps. [Official OpenDevToolsWindow API](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2#opendevtoolswindow)
