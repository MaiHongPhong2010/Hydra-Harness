# Desktop and Host names

Status: completed
Updated: 2026-12-14

## Objective

Use one Desktop checkout and executable pair. Preserve profile access, native coding verification and independent CEF checks.

## Plan

- [x] Inventory executable names, filename collisions and dependencies of the previous launcher.
- [x] Move the native app into apps/desktop and restrict the Windows CEF shell to tests.
- [x] Verify the new build, packaging, CLI, workflow selection, snapshots and documentation.
- [x] Check the installed Desktop and Start Menu shortcuts and preserve rollback.

## Current state

The [Desktop decision](../notes/implemented/architecture/2026-12-14-native-desktop-names.md) records the executable pair and the shared CEF modules. Browser Lab owns the isolated test shell and its development dependencies. The old npm Desktop workspace and launcher are removed.

## Verification

The Windows x64 release build, 54-bundle package, installed Desktop smoke, coding evaluation, CLI discovery and snapshots, CEF packaging probes, workflow tests, lint and 28 documentation gates passed. Desktop and Start Menu shortcuts both point to the new installed Desktop. The previous package and shortcuts are preserved together for rollback.

All four native installation integration tests and 17 CEF shell tests passed. Assigned-tab input, site permission write and restore, and all nine native package checks passed with the CI worker. The older local worker lacked the permission diagnostic command. The installed WebView loaded and exited successfully despite a Windows WebView2 class unregister warning during shutdown. No fixture processes remained.

After the workspace removal, the frozen offline Browser Lab install, 87 Desktop tests, 21 CEF Node tests, 26 fixture unit tests, seven profile importer cases and private Windows input and permissions checks passed. The Web media test launcher opened the Rust window and left no child processes after its forced shutdown fallback. Live media jobs were not run. The previous Node-based installation was recycled separately from the Native installation.
