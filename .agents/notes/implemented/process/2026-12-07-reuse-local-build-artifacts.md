# Agent Note: Reuse local build artifacts

Status: implemented

## Problem

Per-change Cargo targets, packaged installs, and extracted app copies repeat dependency files and native binaries. A successful Windows preview pack also leaves a full temporary npm install behind when the caller only needs a ZIP.

## Decision

The [development guide](../../../../docs/development.md#daily-commands) uses focused source checks, reusable checkout builds, and packaging for archive verification or delivery. The [CEF preview packer](../../../../packages/experimental/browser-lab/README.md#windows-preview-archive) accepts existing Cargo target roots and puts its temporary install on the destination volume. A same-volume move publishes the completed ZIP without replacing an existing destination. The invocation removes its staging directory on success and handled failure.

The [Rust build and cache policy](../../../../docs/development.md#rust-build-and-cache-policy) defines when to reuse Cargo targets and how to coordinate compilation and authorized cleanup. Cargo owns artifact freshness because source revisions alone cannot establish whether compiler flags, features, or build script inputs still match.

## Alternatives considered

**Keep a separate build and extraction for every commit.** Test receipts can identify the commit and command without preserving a full copy. Packaging tests and delivery still need a ZIP.

**Sweep old directories by age.** A directory timestamp cannot establish whether a profile, worktree, or extracted app is in use. Per-invocation cleanup handles the temporary install and leaves other artifacts to their owners.

## Consequences

Cargo can reuse native outputs across sequential iterations. The free space on the destination volume must cover staging and the ZIP during packing. Forced termination can leave staging for inspection. The Windows CEF workflow runs an offline packaging fixture that verifies ZIP contents, SHA-256, cleanup after success and archiver failure, and retry at the same destination.
