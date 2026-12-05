# Agent Note: Hidden annotation screenshot decisions

Status: implemented

## Problem

An annotation screenshot Ask prompt belongs to a native Windows modal. Opening it during an unattended hidden test exposes UI on the user's desktop, while a mocked picker cannot verify native PNG evidence or expired selection authority.

## Decision

The hidden annotation Ask fixture replaces only the confirmation callback with an explicit Yes, No or Cancel. It uses the saved Host screenshot preference, actual WebView2 picker, layout and PNG capture, and the native pending annotation lifecycle. Quick annotate enters its shared selection and completion path without opening the context menu. Every response identifies the decision as injected.

The test-only request requires the hidden Browser smoke argument, its exact fixture phase, an invisible owning window and the personal tab at the fixture's IPv4 loopback origin. It cannot enable an injected decision for ordinary Browser requests. Native default Ask continues to show its parented dialog.

## Alternatives considered

**Show a native dialog on the active desktop:** unattended tests would interfere with the user's session. A real dialog on a private unswitched desktop needs a separate acceptance fixture.

**Mock annotation results:** this cannot prove PNG evidence, native viewport checks or cancellation after a document or conversation change.

## Consequences

The fixture verifies native decision dispatch and evidence with deterministic answers. It does not verify actual dialog display, button activation or modal keyboard behavior. The [confirmation decision](../bug-fix/2026-12-05-windows-annotation-ask-confirmation.md) owns consent ordering after geometry validation. The existing annotation handoff note remains authoritative for draft validation and paired image cleanup.
