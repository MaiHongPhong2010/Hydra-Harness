# Agent Note: Windows annotation screenshot confirmation

Status: implemented

## Problem

The native annotation picker can complete after the viewport moves. Asking for screenshot permission before checking the selected rectangle and viewport presents a prompt for evidence that cannot be captured.

## Decision

The screenshot path validates its rectangle against the current WebView2 layout before requesting confirmation. Only an explicit Yes includes the PNG. No and Cancel keep the text annotation without a screenshot. Document identity is checked before confirmation and before delivering the annotation; screenshot capture also verifies the viewport after capture.

The [annotation handoff decision](../feature/2026-09-14-browser-annotation-handoff-and-cleanup.md) continues to own draft validation and paired image cleanup.

## Alternatives considered

**Prompt before validation:** this requests consent even when the selected viewport or rectangle already prevents capture.

**Discard annotations when screenshots are declined:** the screenshot preference governs image evidence; users can retain the selected text without an image.

## Consequences

Ask confirmation applies to a captureable selection. It cannot guarantee a screenshot if the page changes during the modal prompt or capture. Fixed Include and Never preferences do not invoke confirmation. Focused Rust tests cover explicit decisions; native acceptance must distinguish an injected decision from a real dialog response.
