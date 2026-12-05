# Agent Note: Printable page keys for Windows Browser actions

Status: implemented

## Problem

The native Windows page-key parser rejects punctuation accepted by the Electron input route, including `/` and literal `+`. A page that opens search on a slash key event cannot receive that action through text filling. Shifted digits also retain their unshifted character.

## Decision

The [native parser](../../../../apps/desktop-rust/src/browser_agent_keys.rs) translates printable ASCII through a fixed US key/code/Windows virtual-key table. It preserves literal characters and explicit modifiers, maps Shift to the paired printable character, and omits inserted text for Control, Alt or Meta chords. Literal `+` is one key. Shifted plus chords use `Shift+=`. Empty key segments and repeated modifiers reject the action. CDP keyboard dispatch retains the assigned-tab, dialog, cancellation and ownership guards.

## Alternatives considered

**Fill the text field.** Page shortcuts depend on trusted keyboard events and can operate while a button has focus. Text filling addresses editable values.

**Use the operating-system keyboard layout and input.** Fixed CDP page events keep this operation inside the owned Browser controller and give scripted actions repeatable key semantics across Windows layouts.

## Consequences

The fixed mapping follows US page-key semantics. Non-ASCII text continues through the text-entry tools. Physical keyboard layout behavior remains a separate manual interaction. The optional `--hidden --page-actions --page-keys` mode of the [assembled driver](../../../../apps/desktop-rust/tests/browser-native-agent-smoke.mjs) checks trusted native events and byte-identical durable results against a disposable loopback page.

## Verification

Four dependency-free Rust tests cover every printable ASCII character, punctuation pairs, named keys, modifiers and malformed chords. Two Node fixture tests pass and reject wrong characters, key codes, modifiers, untrusted input, extra events and events on the personal tab.

The clean Windows x64 release build at `e40b898` passed with 270 recorded desktop inputs. The same executable and stock Preview 3 CLI passed actual hidden WebView2 on the first run. Slash expanded the hidden search region and native input produced `+!?`. All six page-key events were trusted. Two malformed chords and the takeover key were refused, the personal tab received zero keys, and nine model-visible key results matched the durable log exactly. The driver removed its profile. Process-identity observation and a separate normalized-path check found no owned processes or remaining profile entries. Evidence is `D:/HydraWindowsBrowserKeys/run-page-keys-1/result.json` and `normalized-cleanup-check.result.json`. The SDK class-unregister warning 1412 remains in stderr. The fixture exited 0 without forced termination.
