# Agent Note: Read-only Cordis profile inventory for the Rust Host

Status: implemented

## Problem

A production Host replacement needs to account for the effective Cordis plugin rows and user overrides before it can start with an existing profile. Running the legacy launcher on that profile for discovery can bootstrap directories and rewrite its root configuration.

## Decision

The [Rust Host migration command](../../../../apps/desktop-rust/README.md#rust-host-startup-preview) inventories declared profile layers directly from their YAML and package manifests. Precedence follows bundle order, profile patch, home patch, recorded enablement, then explicit invocation overlays. The inventory retains row order and group scope, reports unresolved targets and package mismatches, and marks the native preview's known counterparts. It classifies tagged expressions by their supported conversion patterns. Expression values, configuration values, and package version specifications do not enter the report.

Layer resolution retains private literal values, expressions, group child identities, dependency metadata and source/update positions. The shared native compiler analyzes Host rows and explicitly supplied `--agent <id>=<file>` direct entry lists; it never infers Agent scope from a Host group. Reports expose static diagnostics and counts, not raw configuration or tool aliases. Missing Browser transport and an uncertified client artifact remain explicit limitations; `fullyAnalyzed` and `readyForCutover` remain false.

`native-preview` identifies a declared package adapter, not successful compilation, tested provider behavior or permission to activate an imported profile. The [default consumer decision](2026-12-10-native-default-tool-consumers.md) records separate executable acceptance for version reads, Obsidian knowledge and media generation. Those checks do not relax either readiness flag.

The Rust build reads the canonical Web RPC map and generated session event vocabulary. The inventory compares the registered native RPC names with the canonical list. This is method coverage, so schema and behavior parity still need executable fixtures. The session reader uses the same event vocabulary as the legacy persistence backend and requires an explicit ignorable marker on unknown events.

The independent `--inspect-data` mode validates saved documents and replays actual session events with the owned reader and context projector. It never opens the chat writer or credential migration path. Stored and decoded log bytes and inventory entries are bounded. Before/after fingerprints cover the reported settings, credentials, workspace registry and transcripts; a quiescent source is required because these observations are not a filesystem snapshot. Browser directory counts do not certify cookie ownership or site authentication. The [inspection fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-profile-inspect.rs) pin privacy, refusal, bounded replay and the complete CLI JSON report.

## Alternatives considered

**Use the Node launcher's config dump as the production migration entry point.** Its resolved inventory is useful as a test oracle on a disposable profile. The Rust command can inspect an existing profile without launching Node or refreshing that profile's bootstrap files.

## Consequences

The inventory cannot activate an imported profile. It describes declarative inputs and leaves runtime-dependent activation conditional. The coverage of expression conversion and profile activation can expand while the existing installation remains the owner of its profile. The [executable fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-migration.rs) check precedence, nested rows, tag handling, safe diagnostics, and preservation of profile files.
