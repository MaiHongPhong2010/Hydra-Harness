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
CI repairs through 335da6823f are published on PR #1. That immutable coverage run reports 17,304 passed tests, 41 skipped tests, no unhandled errors, and 89 source files below the per-file 100% threshold. The regular release matrix builds and passes Rust tests but still fails smokes: terminal completion on Windows, dark Appearance pop-out on Linux, and Browser pane readiness on macOS. Native Electron correctness previously reported 48 passed and two timeouts (agent keyboard navigation policy, browser activity gradient) locally.

On GitHub c2800b7649 the CEF shell's 19 Rust tests, the worker's nine Rust tests, the startup callback regression and the direct worker shutdown fixture pass. The assembled Desktop fixture fails before browser input with WebView2 HRESULT 0x80070578 on the private desktop. On 54beace5e1, SAFER preserved token elevation and the guard correctly rejected it before process creation. On fad68d370d, CreateRestrictedToken successfully produces a verified non-elevated LUA token on the hosted runner, but Desktop exits immediately with access denied. The pending correction grants only the fresh disposable home to its creating user's SID at medium integrity and puts TEMP/TMP inside it. The forced token-derivation local input fixture passes with those permissions. Hosted native build caches are confirmed hits and rebuild successfully.

The SkillRegistry effect-failure mock originally caused an unhandled rejection despite passing assertions. Restricting it to one call removes the locally reproduced rejection; all 39 tests pass afterward, and the hosted 335da6823f coverage run has no unhandled errors. The regular Windows terminal timeout also reproduces locally on a private desktop. A diagnostic cursor-position response lets PowerShell produce its marker and exit, but no terminal exit event arrives while its ConPTY remains owned. Keep its native release smoke blocking.

On 335da6823f the hosted standard-user preflight passes after token integrity and default object access are normalized. The Host/UI build, 19 shell tests, nine worker tests, startup regression, four worker-shutdown scenarios and assigned-tab input/takeover fixture pass. The site-permission write phase fails at `Site settings granted prompt`: geolocation remains `prompt` after the allow rule is submitted. It has not reached notification approval; the underlying cause is unconfirmed. Both assembled fixtures clean up their owned processes and homes without forced termination. Run: https://github.com/MaiHongPhong2010/Hydra-Harness/actions/runs/47707692825. Local forced-token input/takeover and both site-policy phases pass with the same token configuration.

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
Compare the actual CEF RequestContext geolocation setting and scoped option dictionary with the page's effective permission in the failing hosted write phase. Check Windows Server location capability state before attributing this to the OS. Relevant code: cef-worker/src/browser/site_permissions.rs and apps/desktop/native-browser-site-permission-policy.cjs. Keep the grant assertion and browser sandbox enforced. Then address the 89 coverage gaps and the regular native smokes; the separate legacy WebView2 window.open route also failed a local system-link bridge check and is not certified by the native-API smoke. BrowserGym stays paused and CEF stays opt-in. Immutable logs and receipts are under E:/Hydra-Build-Test/current/ci/remote-335da, coverage-335da.log, windows-335da.log, mac-arm-335da.log and linux-335da.log.
