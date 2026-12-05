# Agent Note: Windows same-origin iframe form targeting

Status: implemented

## Problem

Windows Agent form actions need an explicit way to address a field in an iframe. Identical selectors in the main page and a child document can identify different controls.

## Decision

Windows accepts `iframe-selector >> field-selector` in one loaded direct-child same-origin HTTP(S) iframe. Typing and form fill accept text-like inputs and textareas. Form fill also accepts native selects. Chromium's same-origin rules must expose the child document before the adapter creates its isolated world. Opaque, foreign, and nested frames are rejected. A batch names the same iframe owner for every field. Unqualified targets keep main-document semantics.

The native call retains the session, tab, main document, and control revision alongside both frame IDs and loaders, the iframe owner's backend node ID, and the child Document and root element. Fixed CDP reads revalidate those identities before and after each field. Writes call a private function retained in the captured child isolated world. That function checks its captured Document, root, and URL synchronously before invoking the field helper. The iframe owner must remain attached, visible, and associated with the same accessible child URL. The adapter queues release of temporary remote objects on completion, rejection, or cancellation.

Validation reads the frame tree and retained root-world owner before describing native node handles. WebView2 can reject a destroyed iframe handle while the root world remains available. An object-operation error becomes observe-again guidance when a fresh frame or owner read proves invalidation. An inconclusive read preserves the original error. Session, control, and permission revocation takes precedence before and after readback.

The [top-document form decision](../bug-fix/2026-12-05-windows-browser-form-fill.md) owns text and select value setters, input/change events, and partial-result semantics. The [Rust Desktop decision](../architecture/2026-11-29-rust-desktop-shell-preview.md) owns tab selection and observations.

## Alternatives considered

**Resolve the suffix in the main document on failure.** An identical selector can point to an unrelated field on the main page.

**Create arbitrary child isolated worlds or grant universal access.** Same-origin ownership is sufficient for these actions. Cross-origin actions require origin approval and independent frame-lifecycle checks.

**Use iframe coordinates for checked fields and editors.** Pointer coordinates belong to the main viewport. Native editor insertion requires verified focus in the child. Both need separate native coverage.

## Consequences

A page handler can apply an earlier field before a later identity check denies further writes. The result reports the number of confirmed fields and advises observing the page again after proven invalidation. Windows iframe form edits produce untrusted DOM input/change events. The caller supplies explicit CSS selectors because find and snapshots cover the main document.

## Testing

The [hidden WebView2 smoke](../../../../apps/desktop-rust/tests/browser-native-frame-forms-smoke.mjs) runs through the packaged CLI and checks the assigned Agent tab alongside a personal tab. It matches 22 provider results to durable session events. Root replacement, iframe owner replacement, and child navigation each confirm the first field's event and deny the next field. The fixture also verifies takeover and fresh observations. Native keyboard, pointer, and editable-region operations inside iframes require separate verification.
