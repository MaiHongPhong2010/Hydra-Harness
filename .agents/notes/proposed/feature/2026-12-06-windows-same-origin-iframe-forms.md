# Agent Note: Windows same-origin iframe form targeting

Status: proposed

## Problem

Windows Agent form targets resolve only in the main isolated document. A visible form embedded in an iframe cannot be addressed with Electron's explicit frame-selector syntax. Treating a child selector as an ordinary main-document selector risks applying input to a similarly named unrelated control.

## Proposal

Accept one explicit `iframe-selector >> field-selector` for text-like inputs, textareas and native selects in a loaded direct-child same-origin HTTP(S) iframe. Keep top-document targeting unchanged. The child must expose an accessible document under Chromium's same-origin rules before its isolated world is created. Opaque, foreign and nested frames reject the operation; no universal-access grant or parent-document fallback is permitted.

One native call retains its existing session/tab authority, main document and control revision, both frame IDs and loaders, the iframe owner's backend node ID, and the child Document and root element. Fixed CDP reads revalidate those identities before and after each field. Field writes call a private function retained in the captured child isolated world, rather than resolving a numeric execution-context ID for each operation. The function also checks its captured Document, root and URL synchronously before entering the existing field helper. Changing the child root invalidates the call when Chromium retains the same loader. The owner must remain attached, visible and associated with the same accessible child URL. Temporary remote objects are released on success, denial or cancellation.

Every iframe batch names the same owner explicitly and resolves each next field after the previous field completes. Partial completion retains the existing count and warning. Text and select controls preserve the existing value setter and DOM input/change semantics, including untrusted event status. This slice introduces no keyboard, pointer or editable-region handoff in a frame.

Validation reads the frame tree and retained root-world owner before describing native node handles. WebView2 can reject a destroyed iframe handle while that root world is still available. An object-operation error receives the public observe-again message only when a fresh frame or owner read positively proves invalidation. Missing or malformed readback data preserves the original native error. Session, control and permission revocation takes precedence before and after readback.

The [top-document form decision](../../implemented/bug-fix/2026-12-05-windows-browser-form-fill.md) remains authoritative for field semantics, partial results and trusted checked-state/editor actions. The [Rust Desktop decision](../../implemented/architecture/2026-11-29-rust-desktop-shell-preview.md) retains tab ownership and observation scope. Both remain active; this proposal extends neither trusted input nor child-frame observations.

## Alternatives considered

**Resolve the suffix in the main document on failure.** Identical selectors in separate documents identify different controls; fallback would silently change the action's target.

**Create arbitrary child isolated worlds or grant universal access.** Browser-accessible same-origin ownership is sufficient for this slice. Cross-origin actions need explicit origin approval and a separately scoped frame lifecycle design.

**Reuse iframe coordinates for checked fields and editors.** Pointer coordinates belong to the main viewport, while native editor insertion requires proven focus in the child. Those controls need separate native acceptance before they can share this addressing syntax.

## Acceptance criteria

Pure selector and identity tests reject mixed-frame batches, stale loaders, owner replacement, changed documents and lost control. DOM checks verify exact child values and input/change receipts, same-named main-document isolation, unsupported controls, inaccessible documents and foreign/opaque destinations. Real hidden WebView2 and an assembled tool transcript must confirm the native route, loaded-frame identity, focused personal-tab preservation and takeover rejection before release. No production login or external model is required.

## Risks

Page handlers can apply effects before a later identity check rejects confirmation. A partially applied form cannot be rolled back safely. DOM-only tests do not establish Chromium origin enforcement, native context selection, trusted input or Windows focus behavior. Find and snapshots remain top-document observations, so agents need an explicit CSS frame and field selector for this first slice.
