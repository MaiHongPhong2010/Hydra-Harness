# Agent Note: Windows same-origin iframe form targeting

Status: implemented

## Problem

Windows Agent form actions need an explicit way to address a field in an iframe. Identical selectors in the main page and a child document can identify different controls.

## Decision

Windows accepts `iframe-selector >> field-selector` in one loaded direct-child same-origin HTTP(S) iframe. Typing and form fill accept text-like inputs, textareas and editable HTML regions. Form fill also accepts native selects. Chromium's same-origin rules must expose the child document before this path creates its isolated world. Cross-origin targets use [separate iframe approval](2026-12-06-windows-cross-origin-iframe-approval.md). An explicit batch names the same iframe owner for every field. Unqualified targets keep main-document semantics.

The native call retains the session, tab, main document, and control revision alongside both frame IDs and loaders, the iframe owner's backend node ID, and the child Document and root element. Fixed CDP reads revalidate those identities before and after each field. Writes call a private function retained in the captured child isolated world. That function checks its captured Document, root, and URL synchronously before invoking the field helper. The iframe owner must remain attached, visible, and associated with the same accessible child URL. The adapter queues release of temporary remote objects on completion, rejection, or cancellation.

Validation reads the frame tree and retained root-world owner before describing native node handles. WebView2 can reject a destroyed iframe handle while the root world remains available. An object-operation error becomes observe-again guidance when a fresh frame or owner read proves invalidation. An inconclusive read preserves the original error. Session, control, and permission revocation takes precedence before and after readback.

The [top-document form decision](../bug-fix/2026-12-05-windows-browser-form-fill.md) owns text and select value setters, input/change events, and partial-result semantics. The [Rust Desktop decision](../architecture/2026-11-29-rust-desktop-shell-preview.md) owns tab selection and observations.

`browser_find` searches up to four loaded, visible same-origin frames within the shared search budget. A scoped ref retains the exact child node, every enclosing iframe owner, their documents and roots, their URLs, and the control revision. A mutation in an enclosing document invalidates dependent refs. A new find or a top-document change retires all current refs. Form actions recheck the ref after focus and before writing. Labels omit nested control values and option text.

Editable regions use the shared Chromium text insertion path. Preparation selects the editor contents in its owner document. Before insertion, the native call confirms focus through the enclosing frames, the selection and the retained target. Readback checks the same live editor and the resulting literal text, allowing the expected DOM change caused by editing.

Iframe click and hover use Chromium's content quads in top-viewport coordinates and retain the observed element in the isolated world. The pointer validates each hit before dispatch. The hit must be the retained control or a descendant in the same live document. The click sequence shares the main-document virtual pointer and releases a pressed button at neutral coordinates if validation fails after the press. The fixed pointer methods use no system mouse. File inputs and their labels require the upload path.

## Alternatives considered

**Resolve the suffix in the main document on failure.** An identical selector can point to an unrelated field on the main page.

**Create arbitrary child isolated worlds or grant universal access.** Same-origin ownership is sufficient for these actions. Cross-origin actions require origin approval and independent frame-lifecycle checks.

**Add iframe offsets to a child bounding rectangle.** Borders, scrolling, and transforms can make those coordinates point at a different element. Chromium provides top-viewport geometry and an independent hit test.

## Consequences

A page handler can apply an earlier field before a later identity check denies further writes. The result reports the number of confirmed fields and advises observing the page again after proven invalidation. Windows iframe form setters produce untrusted DOM input/change events. Editable regions, pointer actions and page keys use Chromium input. Full snapshots retain top-document coverage.

## Testing

The [hidden WebView2 smoke](../../../../apps/desktop-rust/tests/browser-native-frame-forms-smoke.mjs) runs through the paired CLI and checks the assigned Agent tab alongside a personal tab. Root replacement, iframe owner replacement and child navigation each confirm the first field's event and deny the next field. The fixture checks trusted nested-frame pointer, keyboard and editor input, focus replacement, input cancellation, takeover and durable replay.
