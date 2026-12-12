# Agent Note: Desktop product analytics and feedback permissions

Status: implemented

## Problem

An operator may authorize anonymous product usage statistics without authorizing uploads of a conversation. The supervised Desktop and standalone Web applications run the same Host executable, and Agent presets share its services. Reading the same destination in every launch mode would broaden the scope of that decision.

## Decision

The [collector removal](2026-12-12-native-retire-outbound-collectors.md) supersedes the Desktop exporter. Earlier builds used separate Host-wide intake and delivery preferences for launch, compaction and menu events, independent of [session feedback](2026-12-11-native-session-feedback.md). A configured endpoint and OTel were required. Event validation restricted fields, reduced install references to categories and excluded account identity. Changing the intake policy left queued records eligible for delivery until the shutdown deadline.

## Alternatives considered

**Share the session queue and endpoint.** The session exporter can include a complete transcript. Separate queues preserve distinct destinations and keep product failures independent from feedback capture.

**Activate collection from a preset.** Preset changes can occur in several sessions concurrently. The Host owns the connection lifetime and watches the same live enablement state as the plugin controls.

## Consequences

Existing profiles can contain both settings. The Host ignores these booleans and declines the analytics client in older staged graphs. Local diagnostics remain available independently of the former queues.

## Verification

The [HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-session-telemetry.rs) checks that old settings cannot activate the endpoints, and that the Host records feedback locally without contacting a configured collector.
