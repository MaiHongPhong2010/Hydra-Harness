# Agent Note: Recover console evidence after a cancelled navigation

Status: implemented

## Problem

Windows receives NavigationStarting for attachment requests that leave the current document alive. Resetting console authority at that event retires its default context and waits for a new main frame. A rejected download can therefore leave console reads waiting indefinitely while the original page remains usable.

## Decision

A permitted provisional navigation retains one checkpoint of the current console's bounded messages, default context, frame and loader. Its scope also captures the native document, control revision and Agent origin. The existing reset continues to suspend reads and accept early messages from a replacement document.

On a console read, the native adapter requests the fixed `Page.getFrameTree` method under the existing in-flight action guard. Recovery requires an exact match for the saved frame, loader and origin together with the live controller URL, native document and control revision. The normal owning connection, assigned tab, Browsing permission and site checks apply before this operation. The checkpoint is consumed by the reconciliation attempt.

A main-frame commit, default-context replacement or destruction, global context clearing, takeover, explicit clear and subscription restart discard the checkpoint. Unknown frame or context identity also discards it. Early-inline handling for real navigation retains the existing ordering rules. The [Desktop shell decision](../architecture/2026-11-29-rust-desktop-shell-preview.md) remains the broader backend owner.

## Alternatives considered

**Reopen console authority at DownloadStarting.** That callback identifies a download attempt while its document and navigation can still change. Recovery requires the current main-frame proof.

**Remove the navigation reset.** Console authority would remain readable through a document transition, and a new loader event could clear early messages collected from the replacement default context.

**Restore a checkpoint after takeover or a failed proof.** Such a checkpoint has lost its recorded authority. Those paths discard it.

## Consequences

The checkpoint retains at most the existing 100 entries and 32 KiB of message text for one controller. A cancelled attachment can recover earlier messages from its surviving document. Messages emitted while console authority is suspended continue to follow the existing event filtering. Reconciliation adds a fixed native protocol read when a checkpoint is available.

## Verification

The production console-state module's focused tests cover exact same-document recovery, repeated provisional navigation, stale frame, loader, origin, document and revision, missing identity, real navigation with early-inline messages, context destruction, takeover, clearing and subscription restart. The standalone Windows test executable passes fourteen tests. The hidden WebView2 Downloads fixture reads a trusted console marker before an attachment, rejects the download, then reads the same marker and exact refusal notice. A second tab and a replacement document expose no marker. All eighteen observed tool results match the durable session log. The released binary fails with console capture waiting for the main document. The corrected Windows x64 build passes all thirteen Downloads cases and the separate console golden fixture.
