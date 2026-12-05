# Agent Note: Windows Browser page controls

Status: implemented

## Problem

The Windows Browser navigation bridge cannot advertise all Linux profile managers. A single management flag also hides page operations that WebView2 supports independently.

## Decision

An optional `pageControls` capability enables the shared Find, zoom and mute controls. Windows executes Find through `ICoreWebView2Find`, zoom through the page controller, and audio through `ICoreWebView2_8`. The native tab inventory supplies the acknowledged values. Accelerator callbacks defer COM work until after returning and verify the originating tab is still visible and under manual control.

The Windows `keyboardShortcuts` capability assigns Ctrl+T/W/L, Ctrl+Tab, Ctrl+Shift+Tab, Ctrl+1 through Ctrl+9 and Ctrl+D to the website and its focused Browser controls. Native callbacks capture the originating tab, document and bound conversation before leaving the key event. Deferred execution rechecks that observation, visibility and manual control before using the native tab registry. Cycling and numbered selection exclude other conversations' hidden Agent tabs. Closing a tab chooses a remaining visible tab. Closing the final visible tab notifies the shell to close the panel. Only zoom shortcuts repeat while held.

The shared Browser pane marks its active Windows controls and handles their tab keys through the acknowledged inventory. The desktop window-close bridge yields Ctrl+W only inside that marker, and AppFrame yields Ctrl+T there. Other controls retain the existing window close and panel toggle behavior. Website callbacks return before focus changes or other COM operations. Page-to-shell address focus uses the native shell controller.

Windows Ctrl+T delivers the new tab snapshot with its address focus request. Controls that create a tab use the command's acknowledged snapshot. The renderer focuses the address after committing that tab as active. A window-local revision prevents an earlier poll or action reply from restoring the old tab. An address submission carries the displayed tab ID, and native execution requires that ID to remain active.

Windows leaves the Reload menu shortcut with WebView2 so the focused Browser controls can consume Ctrl+R and F5 before the shell reloads. Both keys use the existing tab reload command, which checks manual control and the destination. Focus in the website or elsewhere in the shell uses the focused WebView2 controller's default reload behavior.

Ctrl+Shift+R, Ctrl+F5 and Shift+F5 from Browser controls set `bypassCache` on the same command. WebView2 dispatches the fixed `Page.reload` method with `ignoreCache` and the observed top-level loader ID. The browser's existing resource request handler records bounded, in-memory address hashes for document requests that can have side effects. Both reload modes ask before reloading a matching address because WebView2's programmatic reload can repeat a form submission without the native browser dialog. The confirmation is valid only while the window, tab document, site rule and manual control still match. [Chromium reload parameters](https://chromedevtools.github.io/devtools-protocol/tot/Page/#method-reload) · [Chromium form repost behavior](https://github.com/chromium/chromium/commit/0df9dbc6bf4b265f6df3f0070d8696d409825c6f)

Find generations discard completion from earlier queries or documents. Website favicons use the WebView2 PNG renderer and a 64 KiB bound. The shell receives a data URL, never an external favicon URL. Document and favicon generations reject late image callbacks.

## Alternatives considered

**Enable the complete management bridge.** Windows would expose controls for profile operations it does not implement. Independent capabilities preserve the existing Linux implementation.

**Read text with injected page scripts and fetch favicon URLs in the shell.** Native Find handles Chromium text search and highlighting. Native favicon rendering avoids trusting website-selected image URLs in the Host renderer.

**Handle website keys in the shell DOM.** A separate website WebView does not bubble keyboard events into the shell. Native controller callbacks preserve window ownership and do not give website scripts access to privileged tab controls.

## Consequences

Find uses the installed WebView2 Find interface and reports a native error if the runtime lacks it. Zoom applies to the requested controller independently of shell zoom. Agent tabs require takeover before Find and zoom can change the page. The native `--page-controls-only` scenario exercises Find counts and navigation, zoom reset, mute isolation and PNG favicons. Playback hardware and actual audible output require a separate runtime check.

Pure Rust checks cover key modifiers, queued-action invalidation and visible-tab cycling. Bridge and component tests cover the Windows capability, address focus, toolbar tab actions, and preservation of desktop close/toggle behavior outside Browser controls. These tests do not establish physical WebView2 keyboard delivery.
