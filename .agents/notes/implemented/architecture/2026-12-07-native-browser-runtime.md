# Agent Note: Native Browser runtime ownership

Status: implemented

## Problem

CEF model routing and encrypted autofill assets depend on a reference provider that also installs and launches Electron. This keeps a second browser implementation in the dependency graph and duplicates the available launch paths.

## Decision

The Browser runtime owns managed transport, Chromium fallback for standalone profiles, captured CEF model routing and the framework-independent autofill vault asset. Rust Desktop and the Windows CEF preview use the same Host permission service. The CEF launcher requires an absolute worker executable and supervisor; it has no Electron launch path. A stale Electron backend selection fails at startup.

The persisted `browser-electron` settings namespace and legacy profile readers remain data interfaces. Keeping those identifiers preserves saved preferences without reinstalling the retired framework. Source profiles remain available for manual recovery.

The [owned Browser control decision](2026-09-07-hydra-owned-browser-control.md) retains its independent permission, observation and context-cost rationale; its Electron implementation is superseded by this runtime ownership. The [Rust shell cutover](2026-11-29-rust-desktop-shell-preview.md) retains its platform, focus and process-ownership rationale. Historical reference snapshots remain fixed fixtures.

## Alternatives considered

**Keep an Electron fallback.** This retains a second executable and runtime dependency despite the user's explicit request to remove it.

**Delete the provider and its shared helpers together.** CEF would lose its owner-selected model route and vault asset. Moving those framework-independent parts preserves the native implementation.

## Consequences

The workspace and packed preview do not require Electron or its vendored preload engine. Managed transport and Browser policy tests live with the surviving provider. A separate real Chromium correctness gate covers standalone input, tab ownership, document reference retirement, viewport evidence and Host denial; native Rust/CEF jobs continue to own platform behavior. Removing Electron does not establish BrowserGym performance thresholds or authorize a CEF default cutover.
