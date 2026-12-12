# Agent Note: A presented file opens from its committed Session declaration

Status: implemented

## Problem

A completed turn can deliver an existing file whose path never appears in a mutation result. A desktop-open request also needs a source that establishes which file was delivered in the viewed Session.

## Decision

The native `present` consumer verifies each target against the Session's confined Files access and records `deliverables/presented` in the same batch as its successful tool result or Code Mode dispatch. The event stores the absolute paths and descriptions. Standard, PTC, Cordis, and authored compositions select the same consumer ID from the Host registry.

The Deliverables client folds declarations into the owning Turn. Native file actions address a committed event and its file index. The Host opens the current regular file after resolving the selected Session history and verifying the workspace scope again. The local desktop action uses the existing HostActions admission and shutdown lifecycle.

## Alternatives considered

**Infer final deliverables from edits or the final response.** An existing file can be a deliverable without an edit, and prose lacks the event coordinates required for native opening.

**Copy each target into an attachment store.** Delivery opens the current workspace file, so copying adds independent retention and makes later changes invisible at the declared path.

## Consequences

The log alone restores the closing cards and their coordinates. Nested Code Mode results can declare files before the outer program finishes. The Native Files capability defines the access scope. Default desktop opening and folder reveal use the same verified coordinates. Application enumeration remains a separate desktop capability.

## Verification

The [native HTTP fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-present.rs) cover the direct and nested event order, replay, scope checks and opener coordinates. The [Deliverables client tests](../../../../packages/client/ui-deliverables/tests/produced-files.client.spec.tsx) exercise turn projection and closing-file actions.

The [SDK fixture](../../../../apps/desktop-rust/tests/present-sdk-smoke.py) runs both source clients against the native Host and compares the delivery event and notifications with a shared golden snapshot. It verifies the saved event after Host restart.
