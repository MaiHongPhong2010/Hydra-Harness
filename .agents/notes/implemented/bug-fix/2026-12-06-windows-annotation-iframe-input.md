# Agent Note: Windows annotation over iframes

Status: implemented

## Problem

Pointer events delivered to an embedded document never reach the top-document annotation picker. A toolbar click also leaves native focus in the desktop shell, where Esc cannot cancel the selection.

## Decision

The picker overlay receives pointer input across the viewport. Hit testing skips the overlay and maps the same-origin iframe viewport back to the top document. The picker checks the element and rectangle again at delivery so a frame change during screenshot consent can expire the selection. The Windows toolbar transfers focus to the Browser WebView before the picker focuses its overlay for Esc.

## Alternatives considered

Installing listeners in each iframe requires per-frame lifecycle handling and access to documents on other origins. A viewport overlay captures both kinds of gesture. The picker can descend into accessible documents without installing listeners inside the frames.

## Consequences

A same-origin click attaches the element inside the iframe when the coordinate mapping is available. The frame remains the target if browser access rules or transformed geometry prevent the mapping. A drag can include pixels inside the frame under the existing [screenshot preference](2026-12-05-windows-annotation-ask-confirmation.md). The Windows app was exercised with real clicks, a drag and Esc. The existing hidden WebView2 Ask fixture verifies a click over a cross-site frame and the element and screenshot crop from a same-origin frame.
