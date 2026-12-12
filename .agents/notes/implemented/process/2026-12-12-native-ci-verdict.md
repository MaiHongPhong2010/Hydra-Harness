# Agent Note: Include selected native builds in the required CI verdict

Status: implemented

## Problem

The primary verdict could pass when the independent Desktop or CEF workflow failed. Neither workflow exercised the assembled Rust CEF package. The Browser runtime and Web frontend can also require different Chromium revisions.

## Decision

[Primary CI](../../../../.github/workflows/ci.yml) owns automatic triggers. The [planner](../../../../.github/scripts/native-ci.mjs) asks Git about both sides of renames and selects the full native suite when the comparison is unavailable. The existing required jobs always run. The verdict expects success from every selected job and accepts a skipped result only for an unselected native job. Complete Windows Node checks remain observational.

The [Desktop matrix](../../../../.github/workflows/desktop-rust.yml) and [CEF preview](../../../../.github/workflows/browser-cef.yml) run independently. The worker artifact is available before legacy permission fixtures run. A legacy failure still fails the verdict while the native check can test the same build. The [package fixture](../../../../apps/desktop-rust/tests/ci-cef-package.ps1) records results outside the profile and published package. It exercises the extracted binaries against a local model. Each Chromium test consumer installs its own pinned browser revision. The Node 24 artifact job runs the built CLI with the headless Browser and a loopback model. The Windows Desktop checks still exercise visible approval controls, profile isolation and takeover.

Desktop jobs use UTC for a reproducible process clock. Fixtures that clear their environment set the same zone. This avoids depending on the runner’s system time zone when initializing reminder settings. Explicit time zone validation and browser provenance remain covered independently.

The [title timeout fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-title-llm.rs) needs a live request to test stream cancellation. The Host starts its deadline before it writes the request and resolves the model. The fixture configures two seconds for the whole title operation and withholds the model reply. It checks the elapsed time, connection closure, timeout event, fallback title and absence of a second title request. The ten-second test wait and production settings stay unchanged.

Linux runs the Rust tests under Xvfb and a private D-Bus session so the deliverable preflight can verify a real display. A headless Host still refuses desktop handoff. The runner supplies a physical temporary directory for native fixtures. A macOS temporary path under `/var` can cross a link before reaching the fixture. Resolving only the runner directory keeps the Host and Browser checks against linked profile components intact.

The [mapped-image test](../../../../apps/desktop-rust/tests/fixtures/rust-host-mapped-images.rs) requires the Windows shell to copy under workspace-write. Where native write confinement is unavailable, the same command must fail under workspace-write and leave both files unchanged. The fixture then explicitly authorizes the owner session for the copy and verifies that its original remains read-only. It checks the restored permission before the foreign session attempts access. This policy change is confined to a disposable test profile.

The [bridge tests](../../../../apps/desktop-rust/tests/build-native-package.test.mjs) start their cancellation timers when the child reaches the blocked operation. A separate deadline rejects a missing signal. The [Agent Browser fixture](../../../../apps/desktop-rust/tests/browser-native-agent-smoke.mjs) reads the document until the expected URL and controls are ready. The Browser pane can appear while the previous conversation still owns the approval controls. The fixture waits for the requested conversation’s composer before binding the session. The CLI opens both conversations in the same fixture workspace and selects the model before reloading the renderer. Explicit session IDs identify the saved writer and the fresh isolation chat independently of generated titles. Reopening a blank writer, reusing the isolation chat or receiving another ID fails the fixture. Each cookie phase uses a distinct tool call ID. A cookie navigation must reach the local HTTP server before the model can finish that phase. Sending another navigation while the first is pending can make the initial cookie write observe its own result. The fixture still checks every incoming cookie, the stale element rejection and isolation after restart.

The [platform Browser](../../../../apps/desktop-rust/src/browser_platform.rs) exposes a blank address until WKWebView commits its first navigation. Wry returns an error for a new WKWebView with no URL. Calling that getter while creating the first tab left the address field disabled. After the first commit, URL errors propagate normally. The [Browser smoke](../../../../apps/desktop-rust/src/browser_platform_smoke.js) requires exactly one active blank tab before navigation. The macOS pop-out reports its own tab through the test window because the two private WKWebView stores cannot rely on a shared BroadcastChannel.

The Browser viewport can have stable dimensions while a modal dialog hides the native window. Provider setup can finish after the Browser address field becomes usable. The placement check handles only the testing notice and Settings, then measures the visible native rectangle again. Other dialogs keep the check pending. A missing rectangle and errors above two pixels on any edge still fail.

The [Files fixture](../../../../apps/desktop-rust/src/files_workspace_smoke.js) checks disk contents after the editor clears its unsaved marker. A Windows save keeps an exclusive handle through the replacement. Reading as soon as the click returns can cause a sharing violation. The editor clears the marker only after the save request succeeds. A missing editor, a stale file or a read error still fails the check.

The [launcher](../../../../apps/desktop-rust/src/environment.rs) explicitly unlocks the profile when its owner drops. On Unix a child between fork and exec can retain a duplicate file description after the parent closes its handle. Waiting for that descriptor to close can block an immediate relaunch. The regression test holds a duplicate across the handoff and verifies that the new owner still excludes competitors.

The [Code Mode worker](../../../../apps/desktop-rust/src/rust_host_code.rs) records whether its deadline interrupted QuickJS. The interrupt can reach the Host before its own timer wakes. Both paths return the same timeout text and omit partial output. An ordinary exception with the text `interrupted` still reports the exception and retains prior output. Matching exception text would let the program misreport its outcome.

The [parallel Workflow fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-workflow.rs) reserves two concurrent agents in its private settings. It must observe two live children before releasing either model reply. The engine defaults to one concurrent child on machines with at most three available CPUs, so the second request would wait for the first reply indefinitely. The engine's default and admission checks stay unchanged.

The [TLS fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-web-tls.rs) issues a local certificate for one day with five minutes of clock tolerance. macOS rejected the previous multi-decade lifetime before the owner login reached the server. The fixture tests both a current certificate and an expired one through the native client with the test authority installed only on that client.

The [workspace smoke](../../../../apps/desktop-rust/src/workspace_smoke.js) waits for the initial directory listing before typing, confirms that the field retains the draft through the next frame and waits for the chooser to close. The [appearance smoke](../../../../apps/desktop-rust/src/appearance_smoke.js) checks pop-out readiness separately from each native and WebView theme. The pop-out repeats observations until the main window acknowledges them. The [Browser placement probe](../../../../apps/desktop-rust/src/browser_platform_smoke.js) compares both axes and dimensions within two pixels only when the same visible element has the same rectangle before and after the native measurement. Failed measurements report both rectangles, display scale and window size.

The [zoom fixture](../../../../apps/desktop-rust/src/zoom_smoke.js) checks the screen pixel ratio independently of page zoom on WebKitGTK. Other engines retain the scaled-ratio check. All engines verify the effective viewport dimensions, controls and layout at each zoom level. The [Linux Browser fixture](../../../../apps/desktop-rust/src/browser_smoke.js) issues each bookmark shortcut after the preceding toolbar update has painted and its event listener has refreshed.

Windows runners can create a profile whose inherited permissions allow only the elevated process to write. Both [preview](../../../../packages/experimental/browser-lab/tests/cef-desktop-site-permissions.py) and [packaged](../../../../apps/desktop-rust/tests/browser-cef-native-smoke.py) fixtures prepare a fresh empty child directory for the runner's own SID at medium integrity before creating its contents. The Desktop still runs with the standard user token. Package files, parent directories, system policy and site permissions are outside the grant.

## Alternatives considered

**Separate branch protection entries for independent path-filtered workflows.** A required check can remain pending on a change that does not match its workflow paths. A single verdict can validate the expected result for each selection.

**Rebuild both binaries in the preview job.** This duplicates compilation and tests a different build from the Desktop artifact. Transferring the Windows binaries and the CEF runtime costs storage and download time but preserves the tested inputs.

## Consequences

Native changes can extend the required check to the slowest Desktop target and the Windows package test. An unrelated change avoids both native workflows. Desktop jobs allow 90 minutes for a cold build, the HTTP suite and both sets of package checks. The Intel macOS job allows 120 minutes after a run spent 76 minutes reaching the end of the HTTP suite, before building release binaries and testing both extracted packages. Each individual smoke retains its own deadline. The intermediate worker archive expires after three days. A later rerun may require rebuilding its producer. The package and fixture receipts remain available for seven days.

## Verification

The [workflow tests](../../../../scripts/ci-workflow.spec.ts) exercise routing in a temporary Git repository and execute the aggregate verdict against successful, skipped, cancelled and failed jobs. The Windows fixture checks launch, isolation and six packaged scenarios.
