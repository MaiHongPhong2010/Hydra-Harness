# Task: CEF native agent pointer indicator

Status: in_progress
Updated: 2026-12-05

## Objective

Display an agent pointer above the assigned CEF viewport without website DOM/AX/capture changes, input interception, activation or OS cursor movement.

## Scope and Constraints

Isolated worktree `D:/hydra-cef-pointer-indicator`, branch `feat/cef-agent-pointer-indicator`, base `35a64fa66d`. Preserve the earlier worktree, extracted `.9` artifacts and normal `77daa` worker. No default change, release, push, model or BrowserGym. Parent authorizes the benign Python-only private Win32 probe, lightweight checks, a normal locked CEF build in a new D target using the existing SDK, and isolated private CEF acceptance once the candidate is ready. No user foreground or installed application effects.

## Completed

The private Win32 probe accepts direct ARGB bitmap presentation with `UpdateLayeredWindow`. Layered/disabled/transparent/no-activate child styles, native parent geometry, `HTTRANSPARENT`, `MA_NOACTIVATE`, skip-flags child resolution, blocking negative control and directed messages are checked. No focus/activation messages, leaked private HWNDs/GDI resources/processes or input-desktop exposure are observed. Initial WM_PAINT attempts remain failed receipts; `RealChildWindowFromPoint` returns the indicator and cannot be used alone to prove pass-through. Evidence: `D:/HydraCEFPointerWindowProof/`.

Product source adds a worker-owned bitmap child and captures accepted main-session mouse input. Its ticket includes tab/document/view/lease epoch/latest input and native geometry. Selection, ownership loss, navigation, resize and DPI transitions clear it. Invalid geometry disables the optional indicator until the viewing scope changes; action results are retained. Native window code type-checks offline against pinned windows-sys; two standalone Rust scope/geometry tests pass.

Normal Windows x64 sandbox build of source `947bb017db54fe179543fd2117a51d1461f24b31` passes in `D:/hpi-t`, 316.52s, jobs1, offline/locked and existing SDK. `build-result.json` under the proof directory records process15160 and protected hashes unchanged. Candidate runtime `D:/hpi-t/release/build/hydra_cef_worker.exe` retains bootstrap `ccf3aef...` and libcef `41555ff2...`; new DLL is `c9371a31cf9873fa0cce849091f1d5bcc7e2f517b01ff2ba755064609d2f919f`. No installed application or old runtime was modified.

## Relevant Files

- `packages/experimental/browser-lab/cef-worker/src/browser/pointer.rs`: input acknowledgement and viewing scope.
- `packages/experimental/browser-lab/cef-worker/src/browser/pointer_scope.rs`: late-callback and coordinate validation.
- `packages/experimental/browser-lab/cef-worker/src/browser/pointer_window.rs`: owned non-interactive layered child.
- `packages/experimental/browser-lab/tests/cef-pointer-window.py`: private native-window probe.
- `packages/experimental/browser-lab/tests/cef-desktop-pointer-indicator.py`: assembled Desktop entrypoint.
- `packages/experimental/browser-lab/tests/cef-pointer-inspect.py`: private worker HWND inspector with default-desktop rejection.

## Next Actions

Coordinate an independent full CEF compile and private acceptance run. Use the real assigned-tab fixture on the rebuilt worker: show A and inspect the native indicator, compare AX/DOM and stable CDP screenshots before/after indicator creation, select B while agent input stays on A and require no indicator, then restore A and require fresh accepted input before redisplay. Check takeover, navigation, close, resize, DPI/zoom, stale callbacks and normal process/EOF cleanup. Verify native hit-testing over the actual Chrome child; keep physical hardware routing separate. Device-metrics emulation and pinch zoom currently hide the indicator rather than use unverified coordinates. Do not infer installed-feature parity from the benign probe or source checks.
