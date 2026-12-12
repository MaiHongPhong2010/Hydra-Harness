# Agent Note: Retire outbound collectors from the Rust Host

Status: implemented

## Problem

The native [package reporter](2026-12-12-native-deepseek-plugin-packages.md) disclosed the active plugin list with ordinary Messages calls. Separately, operators could configure exports of [Desktop usage](2026-12-12-native-desktop-product-analytics.md) or a conversation prefix through a [feedback event](2026-12-11-native-session-feedback.md). Local debugging and rating a response require none of these exports.

## Decision

Remove the package reporter, feedback exporter, product event intake, product exporter and their shared OTLP transport from every Rust Host. The Web stager omits package metadata. The client menu performs its action without reporting it. The [registry](../../../../apps/desktop-rust/src/rust_host_native_plugins.rs) excludes the old analytics client even if an older graph names it.

The [settings reader](../../../../apps/desktop-rust/src/rust_host_profile.rs) discards saved booleans for the retired IDs before validating the remaining entries. Opening a profile leaves its files unchanged. The retired settings carry no authority to register a provider. Invalid values and unknown native IDs still fail validation.

## Alternatives considered

**Disable the exporters by default.** Existing settings, launch variables or a direct inventory request could restore collection.

**Remove local records with the exporters.** Feedback, replay and Trajectory consume local events independently. Removing those events would impair debugging and alter saved conversations.

## Consequences

Legacy destinations receive no new events from the Rust collectors. Earlier disclosures remain outside the Host's control. DeepSeek authentication, normal model context, provider identity headers, Device Hub and local feedback retain their own behavior. The legacy Node implementation is outside this decision.

## Verification

The [feedback fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-session-telemetry.rs) exercises message ratings, withdrawal, command feedback, restart, absent analytics routes and a loopback listener. The [Messages fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek-plugin-packages.rs) checks absence of both outbound fields in a profile with old opt-ins. [Packaged checks](../../../tasks/rust-core-plugin-parity.md#outbound-collector-removal) cover preset selection and local diagnostics.
