# Agent Note: Desktop and Host executable names

Status: implemented

## Problem

The Windows CEF preview and native Desktop occupied separate application directories. Reusing the preview executable name could cause a CLI lookup on PATH to start a different Host. The browser tests also depended on process supervision code in the preview.

## Decision

The [Desktop crate](../../../../apps/desktop/Cargo.toml) owns `hydra-desktop`, `hydra-harness` and the shared CEF worker modules. The [package builder](../../../../apps/desktop/package-native.mjs) publishes the pair with a descriptor, frontend and licenses. The [CLI](../../../../apps/cli/src/desktop.ts) requires the adjacent Host during automatic discovery, including [npm platform packages](../feature/2026-12-16-npm-native-desktop.md). An explicit `HYDRA_DESKTOP_BIN` selects a specific executable for development and isolated checks.

The [CEF integration shell](../../../../packages/experimental/browser-lab/cef-shell/native/README.md) belongs to Browser Lab and builds as `hydra-cef-fixture`. It shares the worker modules and icon with Desktop. Its Node dependencies are development dependencies of the experimental package. Desktop has no npm workspace, product launcher script or dependency on the test shell. The production JavaScript dependency inventory starts at the CLI and Web manifests.

## Alternatives considered

Looking up the Desktop filename alone also selects older installations. Renaming existing profile directories would require a separate data migration with checks for open sessions and Browser cookies. Keeping the old npm package inside Desktop includes test dependencies in the application inventory and exposes Cargo to cycles in Windows workspace junctions.

## Consequences

Rebuild the [native package](2026-12-10-native-installation-layout.md) and recreate Windows shortcuts together. The CLI skips unpaired executables on PATH. Executable discovery leaves profile ownership intact. Installations with a nested profile require a separate [offline transfer to the shared home](2026-12-15-shared-hydra-home.md).

The [discovery tests](../../../../apps/cli/tests/desktop.spec.ts), [packaging tests](../../../../apps/desktop/tests/package-native.test.mjs) and [extracted package smoke](../../../../apps/desktop/tests/native-release-smoke.mjs) cover selection, archive contents and launch.
