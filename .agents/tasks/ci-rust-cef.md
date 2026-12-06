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

On GitHub c2800b7649 the CEF shell's 19 Rust tests, the worker's nine Rust tests, the startup callback regression and the direct worker shutdown fixture pass. The assembled Desktop fixture fails before browser input with WebView2 HRESULT 0x80070578 on the private desktop. Microsoft records the same behavior for administrator processes on custom desktops. On 54beace5e1, SAFER preserved token elevation and the guard correctly rejected it before process creation; its native build cache was saved. The pending correction uses CreateRestrictedToken with LUA_TOKEN and DISABLE_MAX_PRIVILEGE, retaining the non-elevation check and policy enforcement. Local input fixtures pass both normal execution and forced token derivation from this non-elevated account. Only the hosted runner can verify derivation from an actually elevated parent. Receipts distinguish standardUser from privilegesReduced.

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
Validate the normal-token fixture change, publish normally and inspect the hosted CEF result. Keep coverage and native matrix failures blocking merge. The 89 uncovered source files need separate behavior coverage; the Appearance pop-out needs an observed cross-window diagnosis. The separate legacy WebView2 window.open route failed with a missing system-link bridge; the native-API smoke does not certify that related-window route. BrowserGym stays paused and CEF stays opt-in.
