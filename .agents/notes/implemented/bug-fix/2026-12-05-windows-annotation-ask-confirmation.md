# Agent Note: Windows annotation screenshot confirmation

Status: implemented

## Problem

The native annotation picker can complete after the viewport moves. Asking for screenshot permission before checking the selected rectangle and viewport presents a prompt for evidence that cannot be captured.

## Decision

The screenshot path validates its rectangle against the current WebView2 layout before requesting confirmation. The native prompt offers Yes, No and Cancel. Only an explicit Yes includes the PNG. No, Cancel and closing the dialog keep the text annotation without a screenshot. Document identity is checked before confirmation and before delivering the annotation; screenshot capture also verifies the viewport after capture.

The [annotation handoff decision](../feature/2026-09-14-browser-annotation-handoff-and-cleanup.md) continues to own draft validation and paired image cleanup.

## Alternatives considered

**Prompt before validation:** this requests consent even when the selected viewport or rectangle already prevents capture.

**A Yes/No-only prompt:** the Windows MessageBox backend disables close and exposes no Cancel action. Injecting a Cancel result does not establish that users can produce it.

**Discard annotations when screenshots are declined:** the screenshot preference governs image evidence; users can retain the selected text without an image.

## Consequences

Ask confirmation applies to a captureable selection. It cannot guarantee a screenshot if the page changes during the modal prompt or capture. Fixed Include and Never preferences do not invoke confirmation. Focused Rust tests cover explicit decisions; native acceptance must distinguish an injected decision from a real dialog response. A private unswitched Windows desktop permits targeted messages to the verified dialog HWND and buttons without moving the user pointer or sending global input. Real-dialog acceptance checks Yes, No, Cancel and close against the resulting WebView2 evidence, including the selected region pixels.
