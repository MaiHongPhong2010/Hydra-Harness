# Agent Note: Windows annotation over iframes

Status: implemented

## Problem

Pointer events delivered to an embedded document never reach the top-document annotation picker. A toolbar click also leaves native focus in the desktop shell, where Esc cannot cancel the selection.

## Decision

The picker overlay receives pointer input across the viewport. Hit testing skips the overlay to select the underlying top-document element, including an iframe. The Windows toolbar transfers focus to the Browser WebView before the picker focuses its overlay for Esc.

## Alternatives considered

Installing listeners in each iframe requires per-frame lifecycle handling and access to documents on other origins. A viewport overlay handles both same-origin and cross-origin gestures with the same top-document selection.

## Consequences

An iframe click attaches the element in the top document. A drag can include pixels inside the frame under the existing [screenshot preference](2026-12-05-windows-annotation-ask-confirmation.md). The Windows app was exercised with real clicks, a drag and Esc. The existing hidden WebView2 Ask fixture verifies a click over a cross-site frame.
