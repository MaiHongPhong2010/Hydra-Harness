# Agent Note: Native Desktop packages for the npm CLI

Status: implemented

## Problem

An npm installation can offer Desktop in its menu without supplying an executable. A separate download can also leave a shell paired with the wrong Host. Each supported system needs a matching build without a local Rust toolchain.

## Decision

The [Desktop workflow](../../../../.github/workflows/desktop.yml) packs one [native installation](../architecture/2026-12-10-native-installation-layout.md) per target. Each [npm manifest](../../../../scripts/release/desktop.ts) declares the CLI release version, OS and CPU. Linux packages require glibc. The [CLI packer](../../../../scripts/release/pack-cli-bundle.ts) pins these packages as optional dependencies outside the [bundled JavaScript runtime](../process/2026-10-05-patched-dependencies-in-npm-cli.md). npm selects the applicable package during install.

The [launcher](../../../../apps/cli/src/desktop.ts) resolves the declared package from the selected CLI entry, including the persistent Windows installation used by npx. It checks identity, exact version, the [executable pair](../architecture/2026-12-14-native-desktop-names.md), descriptor and frontend entry. A broken package stops launch. An absent package preserves checkout and PATH discovery. An explicit executable override takes precedence.

The [publication workflow](../../../../.github/workflows/release-publish.yml) requires all six builds from the same tag. Each runner [installs and starts its package offline](../../../../scripts/release/pack-desktop.ts). The [publisher](../../../../scripts/release/publish.ts) verifies the complete set, CLI pins and ordering before registry writes. Platform packages precede the CLI under the existing [npm publication rules](../process/2026-08-10-npm-release-sequences.md).

## Alternatives considered

**Bundle every target with the CLI.** Each install would download five unused native runtimes.

**Download on launch or during postinstall.** This requires a separate download and integrity policy. Disabled lifecycle scripts or an offline launch could prevent startup.

## Consequences

A normal npm install includes the matching Desktop even for Web and Headless users. Omitting optional dependencies skips Desktop and can also affect other native dependencies. Desktop requires a graphical session and the system WebView. The [Cargo version](../../../../apps/desktop/Cargo.toml) is independent of npm package selection.

## Verification

[Discovery tests](../../../../apps/cli/tests/desktop-package.spec.ts) exercise nested and hoisted packages, mismatches, incomplete files, overrides and missing optional dependencies. [Release tests](../../../../scripts/release/desktop.spec.ts) enforce platform selection and reject invalid archives and incomplete publication orders.
