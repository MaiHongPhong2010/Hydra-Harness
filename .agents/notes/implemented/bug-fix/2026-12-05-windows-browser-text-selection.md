# Agent Note: Windows Browser confirms selected text

Status: implemented

## Problem

The Windows selection operation reported success without returning `selectedText`. It also treated read-only controls as unwritable selection targets and could report success after a focus handler removed the input being selected. The model guidance and shared action type require the actual selection result.

## Decision

The fixed page operation returns the text from the final DOM selection or input selection range. The result's message includes that same text. Empty selections report failure. A read-only text input or textarea supports selection because the action preserves its value. Password, file, disabled and unsupported input types remain excluded.

Input selection retains the exact resolved node and value through focus and selection. A detached target, redirected focus, changed value or incomplete selection fails before the adapter reports success. Element and coordinate selections verify that the resulting range still matches the requested nodes and offsets. Existing native checks retain the owning tab, document and cancellation authority around the fixed operation.

The [Browser action completion decision](2026-09-13-browser-action-completion.md) owns acknowledgement and already-applied effects. A page can change its selection after the result is captured. The result describes the selection confirmed during this operation.

## Alternatives considered

**Return a generic success message.** The model cannot determine which text was selected, and an empty or detached selection can appear successful.

**Reuse writable-field validation.** Read-only controls support copying and selection. Requiring them to accept text excludes a valid non-mutating operation.

**Resolve the target again after focus.** A replacement can match the same selector while representing another node. Retaining and checking the original target prevents silently selecting the replacement.

## Consequences

Selection results expose the actual selected text through the existing action fields and session log. They add no clipboard access or system pointer input. A page that changes its target or selection requires a new observation. Coordinate selection remains subject to Chromium's DOM caret range support.

## Testing

The focused DOM tests cover ordinary and read-only controls, empty selections, unsupported and sensitive types, stale indexes, focus replacement, detachment and collapsed ranges. The native page-actions scenario compares the model-visible text with page-side document and input selection receipts, then verifies rejection of a target replaced during focus.
