# Agent Note: Active controlled browser tabs

Status: implemented

## Problem

One selected-page target cannot preserve independent page state, element indices, and autonomous PageAgent work across the tabs needed by multi-application testcase flows.

## Decision

Each controlled tab owns a `WebContentsView` with the PageAgent preload and shares the Electron profile with the other tabs in its agent-owned window, so SSO cookies remain available. The native chrome and model can add, select, and close tabs. A user closing the final tab closes the standalone browser window; in the desktop shell it hides the native views and removes the Browser panel tab while retaining the shell and its other panels. Page-initiated closure uses the same tab cleanup. The model's close action keeps its final-tab guard so that its command and trailing observation can finish.

An empty embedded browser retains its controller connection and profile. Opening Browser from the panel options or making a page action without a tab id creates a fresh controlled tab; an explicit stale id still fails rather than targeting another document. Closing the Browser panel itself resets its reveal state so the next agent action can restore it. A new tab commits its blank document before a PageController request because an unloaded view has no preload listener.

`BrowserState.tabId` identifies the page that supplied a snapshot and owns its element indices. `BrowserState.activeTabId` identifies the tab selected in the visible chrome. Every page-local model tool accepts optional `tab_id`; omission captures the selected tab, while an explicit id keeps the action and trailing state read bound to that tab.

Calls without an explicit target and tab-lifecycle actions are window-wide barriers. Explicit calls are ordered within one tab and may overlap across different tabs. Selecting another tab changes visibility but does not cancel an explicitly targeted DOM action or PageAgent model request; navigation, renderer loss, or closure rejects only the affected tab's work.

Windows WebView2 Agent actions resolve fixed operations inside that tab's isolated world. Hover resolves a current visible, uncovered element before dispatching a Chromium pointer event; keyboard input accepts a fixed set of page keys and modifiers. Neither operation moves the system pointer. Dropdown selection requires a unique enabled option label. Text selection excludes password and file controls. Wait operations capture the Agent tab once and perform cancellable Host-side reads so Desktop can process takeover while the page is pending. Each read rechecks ownership, site access and current Host policy; condition timeouts report failure. Standalone Playwright keeps its own operation set.

Windows keeps the Agent's logical target separate from a selected personal tab after the conversation acquires its first Agent tab. Explicit Agent open and switch operations change the logical target used by unpinned actions without replacing that personal selection. The first Agent tab is revealed, and an already selected Agent surface follows subsequent Agent targets. Closing a different Agent tab retains a valid logical selection. A new background Agent page receives the current Browser bounds, or an existing Agent page's retained bounds when the panel is hidden, without being shown. Renderer tab-state notifications run after the native inventory is restored; real visible-selection changes also cancel stale annotation work. This keeps background tab management from taking the user's personal surface while preserving Agent targeting and the existing initial reveal.

WebView2 Agent dialogs hold one native ScriptDialogOpening deferral per page, tied to its chat, tab, document and exact origin. An internal completion signal releases a page-action protocol wait when a dialog opens, leaving the native deferral pending for `browser_handle_dialog`. Observations report the bounded message without executing page script. Takeover, navigation, chat switching and page disposal complete outstanding deferrals without acceptance. Cross-origin frame dialogs and unsupported kinds are suppressed. Personal tabs retain default native dialogs. Agent tabs keep their custom callback during takeover and provide ticketed Browser-panel controls for subsequent user dialogs because [WebView2 settings](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2settings?view=webview2-1.0.3856.49) apply dialog-mode changes on the next top-level navigation.

While Windows temporarily removes a window's tab inventory for a native call, an in-flight record retains only that call's window, chat, connection, request, tab, document and signal reference. Trusted takeover, conversation changes, exact-tab closure, connection teardown and matching Host cancellation revoke the current authority without needing the inventory. The trusted shell submits takeover directly to Rust so a pending observation cannot hold the command that would release its wait. Revocation wakes a suspended protocol wait and prevents its next input step. A captured guard remains revoked after the call ends, including when another call reuses the same tab signals. UI requests acknowledge their resulting state after the original call restores the inventory. The window lease removes the record before running queued requests. Late cancellation for a different connection or request cannot revoke its replacement, and cancellation after takeover preserves a user's new dialog. Fixed pointer release and feedback removal use their explicit cleanup paths.

Windows Host Browser frames enter WebView2 from a separate Win32 message callback on the same UI thread. Tao buffers app events when its event handler is already running. Starting a protocol wait inside that handler would delay takeover and other windows' commands until the webpage returned. The message-only dispatcher runs queued work after Tao releases its handler and is destroyed at app exit.

Session-owned Agent tabs and their selected-tab and profile mappings remain while another live connection owns the same chat in the same window. A disconnected transport revokes only its own in-flight authority and closes its own permission state. Its deferred tab cleanup queries the current connection registry after the tab inventory is restored, so a surviving sibling or a replacement connected before that callback prevents teardown. Connections for another window or another chat do not retain this session's tabs. The registry borrow ends before page disposal, which can complete native dialog deferrals and reenter message handling.

Consumers that derive page-to-page context key their previous observation by `tabId`; interleaved results cannot create a false transition from one tab into another.

Native tab titles use `textContent`. A denied `window.open()` is adopted into a new controlled tab so the model and user retain one tab inventory and one profile.

## Alternatives considered

**Add cosmetic plus and close controls.** Rejected because controls without isolated page lifecycles would lose existing pages on selection and misrepresent browser behavior.

**Require `browser_switch_tab` before every action.** Rejected because active-tab routing cannot safely express independent concurrent work: one switch can retarget or cancel another call between observation and action.

**Run one Chromium window or process per tab.** Rejected because tabs already provide isolated renderers and histories while preserving one SSO profile; separate windows are reserved for separate agent owners and independent profiles.

**Allow same-tab actions to overlap.** Rejected because each action's trailing PageController snapshot replaces that tab's valid element indices, so mutations based on one observation must remain ordered.

## Consequences

An agent can operate two or more controlled tabs in one model step when every call names a different `tab_id`. Each tab adds a live renderer, while only the selected tab is visible; background actions remain observable through their tab-labeled results rather than simultaneous on-screen views.

One agent still owns one Chromium profile and window. Work requiring independent cookies, profiles, or windows uses separate agents rather than another browser-session abstraction.

## Testing

The service test holds two explicit-tab actions until both reach the same child, proving cross-tab overlap, single-window launch, and per-tab routing. Focused tool tests pin scheduler classification, `tab_id` forwarding, and the trailing same-tab state read. The knowledge-recorder test interleaves two tab histories and proves that only same-tab observations form a transition. The real-Electron suite reads a background tab while another remains selected and addresses both tab preloads concurrently; its native chrome test covers add, select, close, Back, Forward, zero-tab dismissal, and reopening through page observation, new-tab navigation, and user URLs. The desktop smoke checks the renderer's panel dismissal and agent-driven restoration.

Windows page-operation tests cover disabled and ambiguous dropdown options, stale and replaced scroll targets, invalid distances, covered hover targets, text selection and field focus. Wait tests cover captured-tab reads, both text predicates, loading and text timeouts, cancellation, takeover and policy revocation. The loopback-model Browser smoke has a Windows page-actions mode; native execution remains a separate acceptance check.

Pure dialog-state tests exercise wrong chat, tab, document, origin and ticket rejection and exactly-once completion during cancellation and replacement. Component tests cover Agent read-only state, a retained prompt draft after rejection and pending-answer exclusion. The keyless native dialog mode exercises alert, confirm, prompt and takeover cancellation; its native runtime execution is a separate acceptance check.

The headless in-flight fixture compiles the production revocation and queue modules with plain signal storage. It covers nested takeover before UI acknowledgement, preserved user dialogs, exact connection/request cancellation, late cancellation after replacement, old guard rejection, window and pop-out isolation, conversation changes, document invalidation, tab closure and deferred cleanup. This source test does not establish WebView2 event ordering in a native GUI run.

Connection-cleanup tests exercise the production cleanup decision with a live owner reader. They cover shared same-window/chat ownership, last-owner removal, different windows and chats, replacement before a deferred callback and release of the registry borrow before teardown. The in-flight fixture queues that same cleanup function while another connection's action is active and verifies retained tab, selection and profile sentinels. It then removes the final owner and verifies that cleanup runs. Native COM page disposal and real reconnect event ordering remain separate GUI acceptance paths.

The headless Host bridge fixture boots the built CLI and Browser service with the production Host bootstrap and a loopback scripted model. Two sessions use distinct authenticated stdio connections and tab inventories through a bounded synthetic Desktop endpoint. The fixture observes background-tab targeting, propagation of rejected bindings, independent pending calls, matching cancellation and resumed ownership. It sends unauthenticated, wrong-connection and obsolete-call replies and verifies that their sentinel text reaches neither model inputs nor durable session history. The endpoint supplies synthetic page state and rejection decisions; native window selection, WebView2 dispatch and the Windows-to-WSL launcher remain separate acceptance paths.

The Windows hidden ownership fixture passed with the production Windows Host pipe and dispatcher and real WebView2 tabs in a main HWND and a session pop-out HWND. Pop-out construction applies hidden, unfocused, non-focusable and taskbar-excluded settings after any window features. Native event and completion checks reject exposed or focused windows. Two sessions retained their explicit source tabs while the user selected personal tabs. Source-page receipts established where input arrived. A synchronous loopback request held a real page click until takeover acknowledged and the other conversation completed independent work. Subsequent input was rejected until control returned to the same tab. The fixture's HTTP protocol checks cover swapped-source rejection and takeover ordering in isolation. Browser actions through an attached WSL Host need a separate acceptance run.

The Windows ownership fixture opens additional Agent tabs behind a selected personal tab, switches the logical target, closes another Agent tab, and submits unpinned input to distinguish the retained target from the oldest surviving tab. Source-page receipts verify each effect. A user-selected Agent surface then follows a switch back to the original document. The fixture verifies the first reveal, native inventory notifications and the other conversation's unchanged personal selection before its existing pending-takeover scenario. Focused pure tests cover the selection policy and close behavior; real WebView2 acceptance requires the matching native executable.

A WebView2 tab can acknowledge native input before its first visible surface while delaying or dropping the page event. Trusted click, hover, key and drag sequences share Chromium focus emulation for tabs that have never been displayed. Button and drag cleanup runs before focus emulation is cleared. The existing dialog-aware queue restores normal focus behavior after loss of authority or an interrupted call. The fixture requires trusted page receipts for each type of input on the background tab.

## Related

The native chrome isolation decision remains in [Embedded browser chrome](2026-08-22-embedded-browser-chrome.md). Chromium-compatible SSO navigation remains in [Chromium-compatible embedded browser navigation](../architecture/2026-08-22-unrestricted-embedded-browser-navigation.md).
