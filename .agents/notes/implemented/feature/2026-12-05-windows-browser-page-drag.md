# Agent Note: Windows Browser page drag

Status: implemented

## Problem

Windows Agent input supports hover and keyboard operations but cannot move page content with the pointer held down. Browser dragging must target its assigned document and leave no held button after a rejected or interrupted gesture.

## Decision

The existing `browser_drag` tool is enabled for Windows Desktop and resolves both refs in the Agent isolated world. Preparation rejects refs outside the observed document, file inputs, disconnected controls, and covered or offscreen endpoints. Validation retains node identity and the destination position while allowing a dragged source to move.

The native gesture sends fixed Chromium pointer events with twelve movement steps when the WebView2 controller is visible and four steps when it is hidden. The hidden controller can acknowledge each movement on a one-second frame interval. Four steps preserve intermediate movement, destination validation and release within the existing ownership fixture's phase deadline. Chromium drag interception keeps HTML drag data inside the page. A native event receiver captures that data for fixed drag-enter, drag-over and drop operations. File payloads are rejected. Every gesture exit attempts to release the button and disable interception, and failures also cancel dragging. Cleanup errors remain visible in the result. The event receiver and retained DOM references are removed when the operation finishes.

## Alternatives considered

**Send Windows drag input.** System input would interfere with the user's pointer and foreground window, and would not reliably target a background Agent tab.

**Dispatch DOM DragEvent objects.** Synthetic DOM events lack the trusted Chromium input and drag-data behavior required by real page controls.

## Consequences

The operation changes no file-upload policy and exposes no raw CDP or general script executor. The headless fixture covers pointer and HTML drag on a background page, rejected replaced refs, and button cleanup. Native validation reads document, loading and paused state between steps. Synchronous cancellation and takeover publication during a pumped native operation remain the owning connection coordinator's responsibility and require native acceptance.
