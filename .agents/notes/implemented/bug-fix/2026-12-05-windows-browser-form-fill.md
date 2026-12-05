# Agent Note: Windows Agent form fills confirm control state

Status: implemented

## Problem

The Windows form-fill adapter assigned input values without distinguishing checkboxes and radios, so it reported success while their checked state remained unchanged. It rejected selects despite the Electron provider supporting them. Resolving all fields before writing also retained detached nodes when an earlier input handler replaced a later field.

## Decision

The native adapter executes between one and 32 fields sequentially through the existing Agent operation path. Each field resolves against the current isolated document. Named and CSS targets can identify a replacement field; a detached node from an observed index or ref is rejected. Focus and input handlers cannot cause a detached field to be counted as confirmed.

Text fields retain the existing native value setter and input/change events. Selects share the unique enabled-label selection operation. Checkboxes and radios accept only `true` and `false`; radio clearing requires another option. A state already matching the request needs no click. Otherwise the existing trusted pointer adapter clicks the exact prepared node, retaining hit testing, document checks and neutral release on interruption. The checked type and prior state are checked before input, and the final checked state is verified on the same connected node.

Editable HTML regions use Chromium text insertion after the isolated operation focuses the exact host and selects its contents. The native call revalidates the selected node before insertion and confirms the connected, focused host and resulting text afterward. Empty and plaintext-only editable attributes participate in DOM observations. The pending editor reference is scoped to the current isolated document and cleared by the existing dialog-aware cleanup. This preserves rich-editor input handlers and keeps markup in tool text literal. Chromium's extra terminal blank block is accounted for when confirming text ending in a newline.

Every field and native pointer step retains the owning session's cancellation and document guard. A pending dialog stops the batch before another field starts. A stopped batch reports how many fields were confirmed and states that earlier fields may already be applied. File and password inputs remain excluded. The [action completion decision](2026-09-13-browser-action-completion.md) continues to own acknowledgement and the inability to undo already-dispatched page effects.

## Alternatives considered

**Assign every input's value.** Assigning a checkbox's submitted value leaves its checked state unchanged. Dropdown selection requires an enabled option.

**Set checked directly or invoke a synthetic click.** Sites can require trusted pointer input. The existing native adapter also revalidates visibility and exact node identity between input steps.

**Resolve the entire batch first.** Synchronous input and focus handlers can replace controls between fields, leaving an apparently valid but disconnected target.

**Rollback earlier fields on failure.** Page event handlers can have effects beyond the form. An accurate partial result avoids claiming a transaction that the browser cannot provide.

**Assign an editable region's HTML or text property.** Direct assignment can remove editor state without the native input events its handlers expect. Chromium text insertion performs the edit while preserving event handling and the distinction between literal text and markup.

## Consequences

One batch may require several CDP operations. It can partially apply before a failure; a changed document or lost authority prevents subsequent fields. A field that the site replaces or normalizes during input requires another observation. This change adds no password access, file selection, cross-frame targeting or arbitrary script capability.

## Testing

The focused DOM fixture covers idempotent checked states, invalid radio clearing, sensitive fields, stale indexes, replacement during focus/input and select-option replacement. Headless Chromium checks trusted checkbox/radio events and isolation from an unrelated tab. The native hidden scenario sends both form tools through the real CLI and WebView2, validates page-side receipts, rejects a replaced observed field and retains takeover checks. Receipt checks use an explicit full snapshot because compact action observations can omit unchanged controls.

The editable-region fixture exercises rich, empty and plaintext-only hosts with native Chromium input, multiline text, clearing, literal HTML, changed selection and node replacement. Sensitive input types remain excluded even when a page adds a contenteditable attribute. The native form scenario includes rich and plain editors, trusted page receipts for batched fill and direct typing, and rejection after replacement on focus. The hidden ownership scenario requires a trusted text receipt from an editor on a newly opened background Agent tab. Insertion there uses the same scoped focus emulation as other native input.
