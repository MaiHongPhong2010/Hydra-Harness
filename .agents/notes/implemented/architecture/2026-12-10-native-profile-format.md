# Agent Note: Native profile admission and writer ownership

Status: implemented

## Problem

A native data import must retain its source for rollback and refuse incompatible writers. Earlier Rust chat writers accepted any regular ownership marker without reading its contents, so adding a version field to that file would not exclude them.

## Decision

Native profile version one uses a `.hydra-rust-chat` directory containing only `descriptor.json` and an empty `writer.lock`. The bounded descriptor requires `formatVersion: 1`, `runtime: hydra-native` and `state: ready`; unknown fields and unsupported values refuse. Linked entries and unsupported legacy markers refuse without upgrading. Session event format remains independent.

Initialization publishes a private descriptor directory atomically without replacing an existing marker. Chat holds an exclusive writer lease. Plugin management validates the profile before taking its separate management lock, allowing plugin commands while the Host owns the chat writer. Installed entry points validate the original configured path before canonicalization; chat and plugin mutations retain their own admission checks. Source-preview frontend serving can operate without opening a chat writer.

Imported data belongs in a separate native home. The source installation and its data remain the rollback path; the marker does not make every historical administrative entry point safe to run against native data.

## Alternatives considered

**Version the regular marker.** Historical chat writers ignore its contents and could accept a newer profile.

**Automatically upgrade unsupported markers.** This would erase evidence about which writer owns existing data and could activate an incomplete import.

## Consequences

An interrupted unpublished initialization remains in a private staging directory. Existing unsupported profiles require explicit preparation rather than implicit conversion. [Profile fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-profile-format.rs) exercise malformed formats, unchanged rejected inputs, a single writer, concurrent plugin management and restart.
