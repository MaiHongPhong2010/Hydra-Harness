# Agent Note: Native plugin bundle lifecycle

Status: implemented

## Problem

The Rust Host can admit authored MCP and WASM manifests, but managing their installation through the legacy CLI requires Node and does not provide one publication operation for a complete bundle. Editing active directories in place exposes mixed revisions, while deleting a bundle can race a process still loading its files. Interrupted staging also needs bounded ownership and recovery.

## Decision

The [native bundle manager](../../../../apps/desktop-rust/src/rust_host_plugin_bundles.rs) owns local bundle inspection, installation, replacement, activation, removal and cache pruning. It uses the existing [MCP confinement](../../implemented/architecture/2026-12-09-managed-external-plugin-confinement.md) and WASM admission checks. Inspection validates the complete tree and component interfaces without starting plugin processes or running WASM initialization. The [legacy profile bundles](../../implemented/architecture/2026-08-05-profile-plugin-bundles.md) remain a separate source for the installed Cordis launcher.

Bundle bytes reside in immutable revision directories below private plugin data. A versioned registry at the profile root selects active revisions; publishing that document activates a completed bundle atomically. Installation copies through confined handles, rejects links, bounds file count, depth and total bytes during copying, and verifies the staged fingerprint. Replacement requires both the reviewed incoming fingerprint and the registered outgoing fingerprint. Runtime parsers reject cached bytes that differ from the registered revision. Installed activation belongs to the registry rather than a mutable flag inside the bundle.

A permanent, empty management file carries an OS file lock. The operating system releases ownership when the CLI terminates, so an interrupted writer does not leave a lock that requires manual deletion. Operator tool grants share this lock with installation changes. Removing an MCP installation forgets its grants before withdrawing its registry record; private plugin data remains independent. A replacement cannot inherit authorization for a different complete bundle fingerprint.

Trusted MCP workers hold a shared cache lease for their process lifetime. Pruning requires an exclusive lease, validates cache ownership and contents, and retains bundles still in use. Lease files live outside the payload directory so Windows can remove a bundle while the exclusive guard remains held. Empty lease files persist across reinstallations so each revision retains one synchronization object. Sentinel validation uses metadata: reading even an empty file through a second handle can conflict with a Windows byte-range lock. WASM hooks verify their registry installation as well as their manifest so cached files cannot keep a removed hook active. Cache size is a validated registry setting; installation accounts for both payload and ownership-record bytes. Staging records identify interrupted copies without placing partial bundles in the active catalogs.

## Alternatives considered

Copying directly into the active directory permits discovery of partial input and makes interrupted upgrades ambiguous. Renaming an active executable directory depends on platform file-sharing rules and cannot provide a reliable operator lifecycle. A lease inside the payload directory prevents Windows deletion while its handle remains open; closing it before cleanup permits a new process to race pruning. Delegating native bundle installation to npm would retain a Node dependency and conflate native permissions with Cordis package composition. Clearing all plugin data during removal would destroy state that belongs to the plugin rather than its executable revision.

## Consequences

MCP executables and import-free WASM components share installation, revision selection, cache ownership and removal semantics. Existing authored directories remain useful for local development and cannot be shadowed by an installation with the same ID. The runtime's current permission limits still apply; installation does not grant workspace, network, credentials or subprocess access. Marketplace downloads, imported Codex/Claude bundle installation and UI extensions require their own implementations. The [native installation layout](2026-12-10-native-installation-layout.md) owns application packaging and the default data root shared with the bundle manager.

## Verification

The [Headless bundle fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-plugin-bundles.rs) exercises the native CLI and the shared Host. Its snapshots cover installed WASM hook enforcement and MCP revision changes, approval invalidation and removal. Cache checks cover stale fingerprints, unsupported components, hard links, in-use leases and retained private data. A packaged Python MCP runtime supplies separate evidence that installation and execution do not require an ambient interpreter or Node in the Host.
