# Agent Note: Rust Desktop window

Status: implemented

## Problem

Desktop window creation, application chrome and Windows shortcut identity depend on Electron. The agent-controlled browser and the trusted Hydra Web renderer run in the same native shell.

## Decision

On Windows x64, the [Desktop launcher](../../../../apps/cli/src/desktop.ts) runs the [Rust shell](../../../../packages/experimental/browser-lab/cef-shell/native/README.md). WebView2 displays the Hydra renderer from the Node Host's ephemeral loopback port. The shell supervises the Host over authenticated stdio and associates renderer requests and terminal events with their source windows. The Host runs in the selected Native or WSL environment.

The Browser worker owns the Electron Chromium content and publishes its window handle over an owned pipe. The Rust shell verifies the handle's process and clips the browser client area to the renderer panel. Electron shows its own window without activating it after the shell attaches the HWND, so the composited page is visible and receives pointer input. The worker uses the existing Desktop browser profile so the migration preserves its data. Windows routes account sign-in URLs through the registered HTTP(S) handler.

A press within the Browser panel can focus a Chromium field while Windows still directs keystrokes to WebView2. The shell's clipping window handles `WM_PARENTNOTIFY` for pointer presses by giving Windows keyboard focus to its browser child. It preserves focus when a browser descendant already owns it. Showing the panel and agent actions can leave the user's focus in the Hydra renderer.

The Windows shortcut and each Rust window share an AppUserModelID. The Start menu shortcut supplies taskbar relaunch arguments and identifies native toasts. The desktop link is created by the [persistent npm installation flow](../feature/2026-10-09-npm-desktop-launch.md).

## Alternatives considered

**Move the agent runtime and browser engine with the window.** That combines renderer IPC, agent composition, and browser behavior in the same migration. Keeping the web Host and controlled browser lets the shell reuse both the renderer and its existing browser service.

**Focus the Electron window or web contents on a browser click.** Both Electron focus calls left the OS keyboard target in WebView2 after the HWND was reparented.

## Consequences

Windows x64 requires WebView2 Runtime. The release jobs build and test the Windows executable and launch the packed npm installation before publication. The controlled browser still requires Electron. Other desktop platforms use the Electron shell.

The [interactive Browser smoke](../../../../packages/experimental/browser-lab/cef-shell/native/README.md) verifies the value entered with a Windows click, keystrokes and Backspace on the same page used for the agent action.
