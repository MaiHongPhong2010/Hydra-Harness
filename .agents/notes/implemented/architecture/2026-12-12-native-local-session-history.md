# Agent Note: Exclude saved Session logs from DeepSeek Messages

Status: implemented

## Problem

The [incremental uploader](2026-12-12-native-deepseek-session-log.md) followed upstream behavior. One saved choice could disclose tool output, file contents and older events that the current model conversation omits. Local replay and Memories work independently of that upload.

## Decision

The Rust Host has no Session log provider, registration, enablement action or Settings control. All presets use the same [request registry](2026-12-11-native-deepseek-request-extensions.md). The [profile reader](../../../../apps/desktop-rust/src/rust_host_profile.rs) discards the retired boolean before native plugin validation. This keeps profiles readable without rewriting files at startup. Other unknown native IDs still fail validation.

## Alternatives considered

**Hide the switch or default it off.** A saved opt-in or a direct inventory request could still enable disclosure.

**Reject the old preference.** This would block users from opening their local Sessions until they edited their profile.

## Consequences

Dedicated Messages requests retain normal model context and subagent attribution. A [separate decision](2026-12-12-native-retire-outbound-collectors.md) removes package inventory reporting. The separate event stream cannot be enabled. Old acknowledgment events remain ignorable. Removing the sender leaves existing conversations and any previously delivered data untouched.

## Verification

The [Messages fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek-messages.rs) checks both endpoint forms with prior enablement, restart and local replay. The [registry tests](../../../../apps/desktop-rust/src/rust_host_native_plugins.rs) reject attempts to toggle the removed ID.
