# Task: Rust/CEF CI

Status: in_progress
Updated: 2026-12-07T13:47:31+07:00

## Objective
Fix every remaining integration CI failure without lowering test thresholds, then merge PR #1 into main only when its exact head passes all CI.

## Scope and Constraints
- Work only in C:/Users/phong/Desktop/HH/Hydra-Harness-integration, branch integration/cef-lab-windows. Preserve the separate dirty main checkout.
- Keep BrowserGym stopped and CEF opt-in. No release or default cutover is authorized by keyless fixtures.
- Preserve per-file 100% coverage, the platform matrix, native permission assertions, sandboxing, and ordinary Git hooks.
- Keep receipts under E:/Hydra-Build-Test/current/ci and reuse existing target directories.
- Retained build/test storage must fit 30,000,000,000 bytes with 5 GB reserve. The latest full measurement is 63,394,954,045 bytes: E:/Hydra-Build-Test 4,436,424,039; integration excluding .git 2,204,988,809; D:/Hydra-Archive 56,753,541,197. canBuild=false; native rebuilds remain held.
- The user approved deleting the 46 reviewed portable directories. Automatic review rejected that retry and deletion of 52 ignored regenerable caches with "blocked by policy". No deletion ran; manual cleanup was requested and remains unanswered. A fresh path check still finds all 46 portable targets and all 52 cache targets present. Do not bypass the rejection or ask again for approval of the same 46 items. Manifests: old-staging-cleanup-manifest.json and regenerable-cache-cleanup-manifest.json under the receipts directory.

## Completed
- a6747f4a74: canonical temp roots for four fixture suites (221 passed, three existing platform skips); parse each JSONL record in two built CLI smokes (four passed).
- f801123499: isolate preset instruction discovery through the supported preset enablement API before fixture sessions mount. Root Include patches alone do not reach standing preset plugins. Real Chromium /feedback plus hermetic scaffold tests pass four cases with unchanged UI goldens.
- c437c6f269: share identical Browser/CEF prompt sidecars, refresh the page-memory tab-ownership prompt, and update the Windows headless expected tool set. Four Browser snapshot cases replay successfully; the Windows product headless scenario replays successfully. Discarded UUID-only refresh churn from page-memory session.jsonl.
- 625f5c8e99: exercise Desktop IPC authentication, frame bounds, reply ownership, consent/vault/download requests, and cancellation. Twelve tests pass; desktop-bridge.ts and native-command index.ts each reach 100% for all four metrics. This is transport evidence, not native UI verification.
- 29bfa91d5f: direct and prepared concurrent hot-Agent lookup. All 24 related suites pass 420 tests; agent-lookup.ts reaches per-file 100%.
- 96725723fc: fix Hook/MCP invariants to combine common optional-plugin policy with each saved record's desired state. Actual Context policy toggles previously failed because enabled records were legitimately stopped. Tests still reject incorrect stopped/running facts after either policy value. Both registry suites pass 77 cases with per-file 100% for their index and invariant modules. The existing Chromium General experience scenario passes its suggestion/draft, policy On/Off, and live-confetti flow.
- e43c4b8396: consolidate Browser transports/service logic, hook groups, optional-policy observers, preset mutation guards, and duplicate Browser controls. Duplication reports zero clones with unchanged .jscpd.json and no new exclusions.

- 4174ff478c: reproduce and fix three transport faults: JSON null crashes, new model/permission work admitted after close, and duplicate model IDs losing their original cancellation owner. Transport now ignores non-object frames, stops admission before shutdown, and retains each active controller. The before-fix receipt contains three failures; four Browser source suites then pass 160 cases with per-file 100% for the shared/legacy transports and model adapter. Four keyless Browser snapshots replay unchanged.
- 2251c63e42: add 25 Chromium boundary cases using real JSDOM elements, including startup cleanup, reserved Host ports, redirects, tab ownership/close, stale document refs, bounded observations, secret/file inputs, viewport evidence and cancellation. chromium.ts reaches per-file 100%. A separate installed-Chromium probe passes real form fill/click, explicitly addressed tab 1 while tab 2 is active, a 1000x720 capture, stale-ref rejection and Host-port denial. Receipt: chromium-runtime-real.log. The first probe had a malformed fixture handler; correcting that fixture resolves the failure, with no production Chromium change.
- 7583abb5e6: verify the reference provider captures the owner's model when starting an explicit CEF PageAgent task. The combined five-suite run passes 186 tests with per-file 100% for browser-runtime child.ts/chromium.ts and browser-electron child.ts/index.ts/page-agent-llm.ts (coverage-browser-transports.log). No model or BrowserGym benchmark ran.

## Current Source State
Browser runtime owns framing and shared policy. Electron retains its launcher, original private channel, and PageAgent model adapters through the reference subclass. Runtime retains core-tool restrictions and its native/Chromium choice. Navigation session-event ownership moves to runtime with unchanged payload. The reference Config alias and forwarding constructor preserve catalog ownership; its scoped no-useless-constructor exception documents that requirement.

Hook protocol owns runHookGroups matching, cancellation, leases and merging. Dialects still own command execution and durable records. DetachedRuns.track returns its original typed promise; fire-and-forget callers explicitly discard it. observeOptionalPluginPolicy preserves consumer effect labels, serial queues and superseded-change handling. Runtime tests add only workspace dev dependencies on settings/settings-file for the real policy fixture; offline installs downloaded nothing.

The latest combined 12-suite run passes 379 tests with per-file 100% for hook protocol, optional-policy index, Hook/MCP index and invariant modules, and imported-plugin runtime index. Coverage includes error logging, multiple/idempotent leases, delayed unload, re-enable, and individual desired choices. Selected source scope does not claim repository-wide coverage. Protocol's 88 recorder-based tests now run on Windows; the two real POSIX bridge packages remain excluded there. WSL replay did not start because its Linux Rolldown binding is absent (hooks-wsl.log).

Browser's latest five source suites pass 186 cases and the five transport/reference/Chromium modules listed above reach 100%. browser-runtime/src/index.ts still requires coverage for native assigned-tab helpers, site permissions, PageAgent navigation and default launch selection; do not claim the complete Browser package passes coverage. Other focused UI evidence: Browser settings 22 component cases and verify-ui-controls pass; mapped controls have no intended DOM change.

Full current Oxlint, export JSDoc, package companions, workspace constraints, note format/budgets, and Markdown wrapping pass. Regenerated config, event, persistence and module catalogs pass freshness checks. CodeGraph CLI sync is current; MCP is unavailable. No emitting build was added during this continuation. Per-package no-emit checks pass for Browser runtime/reference and hook protocol. The Host no-emit check sees stale declaration outputs lacking runHookGroups/observeOptionalPluginPolicy; current standard Host/client/artifact builds remain required before a push. The prior successful Host build/doc-sync precedes these exports.

## Remote State
PR https://github.com/MaiHongPhong2010/Hydra-Harness/pull/1 remains OPEN/UNSTABLE on main, mergedAt=null. Fresh read after 7583abb5e6 still shows remote head 2b42c59842e06a3b15c0f87e7c0f928c82fed0a8. Local commits above are not pushed. Coverage, snapshots/artifacts, Windows native complete, all six Desktop matrix jobs, CEF preview, and the aggregate are red on that published head. No merge or release ran.

## Unverified Native Changes
Working changes in apps/desktop-rust/src/{main.rs,terminal_ipc.rs,terminal_smoke.js} and tests/snapshots/terminal-lifecycle.expected.json release ConPTY after shell exit with its reader unlocked, cache the exit code until output drains, and answer cursor-position requests in the raw smoke. Expected PTYs exit 7 and 0. The old executable still times out on an unswitched private desktop (terminal-before-fix.json). Do not claim the fix works until rebuilding and running that same raw smoke without CDP workarounds. Update the owning shell note/README after real verification.

## Remaining Failures and Evidence
- Full baseline coverage at 335da reported 17,304 passing tests, 41 skips, no unhandled errors, and 89 files below per-file 100%. That inventory is stale after the fixes above; refresh full coverage after builds are available. coverage-335da.log is immutable; coverage-gaps.json retains older header counts.
- POSIX headless expected output still contains the broad Electron tool set. Windows refresh proves its own platform only; obtain Linux execution before updating that golden. Agent-instructions/code-mode-workspace-context POSIX snapshots also differ in their workspace instruction baseline. Keep strict comparisons and normalizers unchanged.
- Other web failures include cold seeded-history selection, first-workspace hero identity, geometry, produced files, and action timeouts. Current Windows Code Mode replay additionally lacks sub-dispatches; do not use that platform failure to rewrite its Linux golden. Logs: snapshot-current.log and web-code-mode-current.log.
- Windows raw terminal timeout, Linux dark Appearance popout acknowledgement, and current macOS typed-path workspace/session readiness remain blocking. terminal-workspaces.mjs already realpaths its fixture root; a simple /var alias hypothesis does not establish the macOS cause. Logs: native-current.log, linux-current.log, mac-current.log.
- Hosted CEF preflight, Host/UI build, 19 shell tests, nine worker tests, startup callback, four shutdown scenarios and assigned-tab input/takeover pass at 335da. Site write expects "granted prompt" but sees "prompt prompt" for geolocation, before notification approval. Cause remains unconfirmed; local forced-token input and both permission phases pass. Inspect actual RequestContext settings and Windows location state; do not fake permission grants, relax sandboxing, or skip the assertion. Receipts: remote-335da and cef-token-dacl-remote.log.
- Preserve the verified private-desktop LUA token, medium integrity, user/SYSTEM default DACL, fresh disposable home permissions and job ownership. No SANDBOX_INERT/SAFER bypass; no foreground user desktop.

## Next Actions
1. After manual cleanup, rerun check-storage.py on the same three roots. Never certify the global budget by excluding D:/Hydra-Archive.
2. Build the current Host/client and run relevant artifact/doc checks with existing outputs; validate new exports and strict types before pushing. Unverified native changes remain outside the source-refactor commits.
3. Rebuild regular Tauri using E:/Hydra-Build-Test/current/ci/tauri, run the raw terminal lifecycle smoke on a private desktop, then address the Linux/macOS and CEF permission failures.
4. Cover browser-runtime/src/index.ts through the existing service harness (default launch, native assigned-tab transfer/capture, site permission and PageAgent navigation). Chromium and the model/transport modules are already at 100%; rerun those only if later edits affect them. Finish remaining repository coverage and Linux snapshot replay. Keep BrowserGym stopped.
5. Push normally through the incremental typecheck hook only after relevant checks pass, verify remote HEAD, follow its CI, repair failures, and merge PR #1 only when every exact-head check is green.
