# Agent Note: Printable page keys for Windows Browser actions

Status: proposed

## Problem

The native Windows page-key parser rejects punctuation accepted by the Electron input route, including `/` and literal `+`. A page that opens search on a slash key event cannot receive that action through text filling. Shifted digits also retain their unshifted character.

## Proposal

Translate printable ASCII through a fixed US key/code/Windows virtual-key table in the [native parser](../../../../apps/desktop-rust/src/browser_agent_keys.rs). Preserve literal characters and explicit modifiers, map Shift to the paired printable character, and omit inserted text for Control, Alt or Meta chords. Recognize literal `+` as one key. Require `Shift+=` for a shifted plus chord and reject empty or repeated modifier segments. Keep the existing assigned-tab, dialog, cancellation and ownership guards around CDP keyboard dispatch.

## Alternatives considered

**Fill the text field.** Page shortcuts depend on trusted keyboard events and can operate while a button has focus. Text filling addresses editable values.

**Use the operating-system keyboard layout and input.** Fixed CDP page events keep this operation inside the owned Browser controller and give scripted actions repeatable key semantics across Windows layouts.

## Acceptance criteria

Dependency-free Rust parser tests cover every printable ASCII character, punctuation pairs, named keys, modifiers and malformed chords. The optional `--hidden --page-actions --page-keys` mode of the [assembled driver](../../../../apps/desktop-rust/tests/browser-native-agent-smoke.mjs) must observe six exact trusted page-key events, two malformed-key refusals, a takeover refusal, zero personal-tab key events and nine byte-identical durable key results. The page must receive `+!?` from actual native input. The driver must remove its disposable profile before emitting its acceptance event.

## Risks

The fixed mapping follows US page-key semantics. Non-ASCII text continues through the text-entry tools. Physical keyboard layout behavior remains a separate manual interaction. Native WebView2 acceptance is pending a dedicated runtime slot.

## Verification

Four dependency-free Rust tests and two Node fixture tests pass locally. The fixture verifier rejects wrong characters, key codes, modifiers, untrusted input, extra events and events on the personal tab. No WebView2 process has been launched for this candidate.
