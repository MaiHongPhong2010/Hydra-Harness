# Task: CEF native agent pointer indicator

Status: completed
Updated: 2026-12-05

## Objective

Display an agent pointer above the assigned CEF viewport without website DOM/AX/capture changes, input interception, activation or OS cursor movement.

## Scope and Constraints

Isolated worktree `D:/hydra-cef-pointer-indicator`, branch `feat/cef-agent-pointer-indicator`, base `35a64fa66d`. Preserve the earlier worktree, extracted `.9` artifacts and normal `77daa` worker. No default change, release, push, model or BrowserGym. Parent authorizes the benign Python-only private Win32 probe, lightweight checks, a normal locked CEF build in a new D target using the existing SDK, and isolated private CEF acceptance once the candidate is ready. No user foreground or installed application effects.

## Completed

The private Win32 probe accepts direct ARGB bitmap presentation with `UpdateLayeredWindow`. Layered/disabled/transparent/no-activate child styles, native parent geometry, `HTTRANSPARENT`, `MA_NOACTIVATE`, skip-flags child resolution, blocking negative control and directed messages are checked. No focus/activation messages, leaked private HWNDs/GDI resources/processes or input-desktop exposure are observed. Initial WM_PAINT attempts remain failed receipts; `RealChildWindowFromPoint` returns the indicator and cannot be used alone to prove pass-through. Evidence: `D:/HydraCEFPointerWindowProof/`.

Product source adds a worker-owned bitmap child and captures accepted main-session mouse input. Its ticket includes tab/document/view/lease epoch/latest input and native geometry. Selection, ownership loss, navigation, resize and DPI transitions clear it. Invalid geometry disables the optional indicator until the viewing scope changes; action results are retained. Native window code type-checks offline against pinned windows-sys; two standalone Rust scope/geometry tests pass.

Normal Windows x64 sandbox build of source `947bb017db54fe179543fd2117a51d1461f24b31` passes in `D:/hpi-t`, 316.52s, jobs1, offline/locked and existing SDK. `build-result.json` under the proof directory records process15160 and protected hashes unchanged. Candidate runtime `D:/hpi-t/release/build/hydra_cef_worker.exe` retains bootstrap `ccf3aef...` and libcef `41555ff2...`; new DLL is `c9371a31cf9873fa0cce849091f1d5bcc7e2f517b01ff2ba755064609d2f919f`. No installed application or old runtime was modified.

Strict actual CEF acceptance passes at `D:/HydraCEFPointerWindowProof/indicator-3.result.json`, 10.8851s. Four native indicator HWNDs across fourteen stages are scoped to selected/assigned A=1, absent on personal B=2, takeover, navigation and actual tab removal. Native focus/capture/activation state is identical before/after first presentation. DOM and PNG hashes match exactly; canonical full AX hashes match and recorded raw differences are only ephemeral node/child identities. Old refs fail and the next owner recovers. Desktop/Host exit0, no remaining or forcibly cleaned processes, no input-desktop violations, home removed. Earlier failed raw AX baseline receipt is preserved; no product accessibility state was changed to stabilize the assertion.

The unchanged `35a64fa66d` safe Site Permissions/origin fixture passes against the exact `947bb017db` candidate in `site-policy-947.result.json`: write 7.1046s / restore 4.6393s, both exit 0, Host exited, no remaining/forced processes or window violations, home removed. Original full notification/location delivery failure and fresh-package gates remain separate. Extracted preview.9 is unpublished; no publication/default change occurred.

Final focused CJS lint, three Node helper tests and Python AST checks pass. `pnpm run doc-sync` stops before its gates because pnpm attempts automatic installation and refuses to remove the linked dependency directory without a TTY (`ERR_PNPM_ABORTED_REMOVE_MODULES_DIR_NO_TTY`). Shared dependencies are preserved; the complete documentation gate is not certified.

## Relevant Files

- `packages/experimental/browser-lab/cef-worker/src/browser/pointer.rs`: input acknowledgement and viewing scope.
- `packages/experimental/browser-lab/cef-worker/src/browser/pointer_scope.rs`: late-callback and coordinate validation.
- `packages/experimental/browser-lab/cef-worker/src/browser/pointer_window.rs`: owned non-interactive layered child.
- `packages/experimental/browser-lab/tests/cef-pointer-window.py`: private native-window probe.
- `packages/experimental/browser-lab/tests/cef-desktop-pointer-indicator.py`: assembled Desktop entrypoint.
- `packages/experimental/browser-lab/tests/cef-pointer-inspect.py`: private worker HWND inspector with default-desktop rejection.

## Next Actions

The bounded native-indicator feature and its core 96-DPI private acceptance are complete. Remaining separate gates: physical hardware routing, wider DPI/zoom/resize matrix, annotation image equivalence, actual visible pixel inspection, device-metrics/pinch feedback, performance/BrowserGym and fresh optional-package certification. No further live run, publication or default switch is implied. Root owns any next release checkpoint.
