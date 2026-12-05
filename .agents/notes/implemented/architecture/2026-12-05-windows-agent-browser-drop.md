# Agent Note: Windows Browser drops use an observed target

Status: implemented

## Problem

Windows Agent tabs support in-page gestures and file-input selection. A website with a drop zone also needs a trusted file or text drop. Approval can be pending while the user takes over the tab, the document navigates, or the site replaces the drop element.

## Decision

The Windows controller advertises drop support on its owner-bound connection. The Host observes the selected tab, HTTP origin, document, control revision and DOM node before requesting approvals. It resolves each file through the Host filesystem and shows the file and destination on its Uploads approval. The Host checks the same target again after approval. The native action enforces the lease and pinned node before sending a fixed copy gesture. A text-only drop follows Browsing policy.

File sources use the existing cancellable native snapshot worker. The Browser retains exposed copies for deferred reads and cleans them after its controllers close. The native action checks that the pinned element receives the viewport hit before each drag event. A frame, embedded document, covered target or changed destination requires a new observation.

## Alternatives considered

**Use the focused tab at dispatch.** Selecting a personal tab would redirect the Agent's drop.

**Dispatch from a raw DevTools tool call.** The Browser drop operation owns file approval, source preparation and the destination checks as one action.

**Reuse a page-synthesized DropEvent.** Real websites can require trusted input and file data that the Browser supplies.

## Consequences

A drop accepts up to 32 files and up to 64 KiB of plain text. File copies share the Browser upload quota. The action uses a copy gesture and the Agent's native controller. Visibility of another tab does not redirect it.

## Verification

The hidden Windows fixture records trusted multi-file and text drops on the assigned tab while the personal tab remains selected. It checks exact file bytes, policy block, rejected requests, replaced elements, stale documents, takeover, fresh approval and an empty native spool before profile cleanup. The fixture compares the eight model-visible drop results, including error flags, with their durable session events. Existing Windows and WSL input-upload fixtures exercise the shared snapshot worker.
