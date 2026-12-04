# Agent Note: Trusted Windows Agent clicks

Status: implemented

## Problem

Calling `element.click()` omits pointer and mouse input events and produces an untrusted click. Websites that require those events cannot be controlled through the Windows Agent Browser.

## Decision

The shared target resolver prepares a hit-tested point and retains the exact node in the Agent isolated world. The native click sends Chromium mouse move, down and up to that page's WebView2. Preparation supports snapshot indexes, Find refs, CSS selectors and existing name targeting. File inputs and their labels are rejected. Node identity, hit testing, document state and the captured operation guard are checked between input phases.

A pending JavaScript dialog ends the action with the existing dialog instruction. Pointer cleanup bypasses revoked action authority and queues a neutral mouse release outside the page. When pointer-down opens a dialog, cleanup waits until the dialog deferral has been completed or cancelled. The callback retains only the fixed WebView2 receiver and isolated context. Page destruction cancels its dialog and drains cleanup before its view is dropped. Isolated-context cleanup cannot execute in a later document.

## Alternatives considered

**Keep DOM click and synthesize extra DOM events.** Manually dispatched events remain untrusted and do not provide Chromium input behavior.

**Complete mouse-up at the original point after a dialog decision.** That would finish an action after its tool call has already returned and may activate changed content. Neutral cleanup releases input without finishing the click.

## Consequences

The system mouse and foreground window remain independent. The existing popup and dialog policies continue to govern website actions. Source tests distinguish target preparation from completed input. The headless Chromium fixture verifies trusted event ordering, index/Find/CSS resolution, background-tab ownership, covered and replaced targets, and neutral release after a pointer-down dialog. Native WebView2 and operation-cancellation acceptance require the integrated Windows build.
