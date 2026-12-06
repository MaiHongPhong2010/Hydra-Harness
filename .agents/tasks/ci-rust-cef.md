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
Preparing the verified CI changes for publication. The exhaustive Windows coverage run is still in progress; its result and the new remote Linux/macOS matrix are not certified. The previous remote coverage report had 17 failed tests and uncovered code in 92 files.

## Verification
- node 24.22.3, pnpm 11.7.0.
- 360 changed-file tests passed; workflow/gate tests also passed (78, one platform skip).
- Seven built profile-import tests, 33 issue-policy tests and 19 JavaScript native-bridge tests passed.
- Release Rust tests: preview shell 19, CEF worker 9, regular Desktop 30 passed.
- Fresh release worker shutdown, assigned-tab input/takeover and site-permission persistence fixtures passed on unswitched private Windows desktops.
- Actual WebView2 Browser navigation/isolation/cookie restart and native session-window smokes passed.
- Host/UI build, runtime closure, package invariants, module graph, Knip, full contracts-ready lint, diff whitespace and 27 documentation checks passed.
- Receipts and command logs: E:/Hydra-Build-Test/current/ci.

## Next Actions
Commit and push normally, inspect the new remote CI and finish the exhaustive coverage audit before merging. Retest the macOS Browser readiness fix on its native runner. The separate legacy WebView2 window.open route failed with a missing system-link bridge; the native-API smoke does not certify that related-window route. BrowserGym stays paused and CEF stays opt-in.
