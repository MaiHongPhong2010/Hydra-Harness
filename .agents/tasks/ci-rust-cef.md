# Task: Rust/CEF CI

Status: in_progress
Updated: 2026-12-07

## Objective
Validate the Windows x64 CEF preview and repair integration CI without weakening existing checks.

## Scope and Constraints
- Use only the Hydra-Harness-integration worktree.
- Keep BrowserGym paused and CEF opt-in; CI fixtures do not establish benchmark cutover eligibility.
- Keep the regular Rust Desktop platform matrix and per-file coverage thresholds.
- Keep build receipts under E:/Hydra-Build-Test/current/ci.

## Completed
- Added a Windows x64 CEF workflow with Rust builds, startup regression, three private-desktop fixtures and retained receipts.
- Repaired trusted-policy repository identity, runtime dependencies, package invariants, module graph, Knip inventory and the Linux website-menu import.
- Moved profile imports to the build-dependent smoke. Updated stale discovery mocks and asynchronous test barriers without changing coverage thresholds.
- Changed the session smoke to invoke the native UI API and verify the created window. Browser smoke accepts the Settings close button's accessible name.
- Applied the integration's lint fixes without disabling rules.

## Current State
Commits 0b9b895a13, c2800b7649 and 54beace5e1 are published on PR #1. The coverage partitions report 16,717 passed and 32 skipped, but 89 source files remain below the per-file 100% threshold. Native Electron correctness reports 48 passed and two timeouts (agent keyboard navigation policy, browser activity gradient). The release matrix reaches native smokes but still fails; Linux's current failure is the dark Appearance pop-out receipt.

On GitHub c2800b7649 the CEF shell's 19 Rust tests, the worker's nine Rust tests, the startup callback regression and the direct worker shutdown fixture pass. The assembled Desktop fixture fails before browser input with WebView2 HRESULT 0x80070578 on the private desktop. On 54beace5e1, SAFER preserved token elevation and the guard correctly rejected it before process creation. On fad68d370d, CreateRestrictedToken successfully produces a verified non-elevated LUA token on the hosted runner, but Desktop exits immediately with access denied. The pending correction grants only the fresh disposable home to its creating user's SID at medium integrity and puts TEMP/TMP inside it. The forced token-derivation local input fixture passes with those permissions. Hosted native build caches are confirmed hits and rebuild successfully.

The immutable 54beace5e1 coverage run reports 989 test files and 17,304 tests passed, 41 tests skipped, the same 89 coverage gaps, and one unhandled rejection in SkillRegistry's effect-failure test. Restricting that mock to one call fixes the locally reproduced rejection; all 39 tests pass afterward. The regular Windows terminal timeout also reproduces locally on a private desktop. A diagnostic cursor-position response lets PowerShell produce its marker and exit, but no terminal exit event arrives while its ConPTY remains owned. This product lifecycle issue is outside the fixture privilege correction; keep its native release smoke blocking.

GitHub rejected the first CEF workflow before job allocation because runner.temp was referenced at job-level env. The correction resolves it in the allocated step and publishes it through GITHUB_ENV. Pinned Actionlint now validates the four maintained CI/Desktop/Browser/policy definitions; it accepts the corrected files and rejects the old declaration. The Desktop matrix also cancels superseded runs.

## Verification
- node 24.22.3, pnpm 11.7.0.
- 360 changed-file tests passed; workflow/gate tests also passed (78, one platform skip).
- Seven built profile-import tests, 33 issue-policy tests and 19 JavaScript native-bridge tests passed.
- Release Rust tests: preview shell 19, CEF worker 9, regular Desktop 30 passed.
- Fresh release worker shutdown, assigned-tab input/takeover and site-permission persistence fixtures passed on unswitched private Windows desktops.
- Actual WebView2 Browser navigation/isolation/cookie restart and native session-window smokes passed.
- Host/UI build, runtime closure, package invariants, module graph, Knip, full contracts-ready lint, diff whitespace and 27 documentation checks passed.
- Receipts and command logs: E:/Hydra-Build-Test/current/ci.
- Actionlint 1.7.12 validates the corrected workflow definitions; the original job-level runner expression is a rejected negative control.

## Next Actions
Commit 2c416ed5e4 still fails before opening Desktop with access denied after granting the disposable home. On e03d7462d9 the early standard-user preflight fails with STATUS_DLL_INIT_FAILED (0xc0000142) before Python emits an identity. The same failure persists on 200ae1ad9b after private desktop permissions are set explicitly for the user and SYSTEM at medium integrity. The pending correction applies a user/SYSTEM default object ACL and medium integrity to the restricted token itself; both are checked through the preflight process chain. Local forced token derivation passes. Validate and inspect the hosted early receipt before changing more permissions. Profile creation and Host launch errors identify their operation and path if preflight succeeds. Keep coverage and native matrix failures blocking merge. The 89 uncovered source files need separate behavior coverage; the Appearance pop-out needs an observed cross-window diagnosis. The separate legacy WebView2 window.open route failed with a missing system-link bridge; the native-API smoke does not certify that related-window route. BrowserGym stays paused and CEF stays opt-in.
