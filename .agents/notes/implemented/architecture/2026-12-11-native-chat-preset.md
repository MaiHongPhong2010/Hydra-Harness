# Agent Note: Compose Chat with shared Rust tools and scoped request effects

Status: implemented

## Problem

[DeepSeek Chat](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/bundle/web-app/presets/chat.patch.yml) combines a complete persona, the latest-reminder effect, Web tools and isolated compaction. Rust had Web tools and compaction but lacked this preset and its sourced date message.

## Decision

Expose Chat through the existing preset catalog and select the shared Web tool registrations. Compile its compaction section from independent defaults and use that policy in both automatic and manual compaction. A cold manual command recovers the Session's selected composition. Keep the persona attributable to Hydra across providers.

The reminder is an opt-in native effect with one registered owner. On admission of a step that takes human input, append the reminder after the admitted messages in the same Session commit. Use the same timestamp for the text and its event. The event is existing `user/message` with source `latest-reminder`, so the model can recover the exact text from the log and the Client can distinguish it from human content.

## Alternatives considered

**Create a separate Chat engine.** The existing Agent loop and provider registry already support the required tool execution, sourcing and compaction behavior.

**Add a date to the persona.** A human-input reminder belongs at the admitted input position. Sampling a date during replay could change or duplicate an already committed message.

## Consequences

Chat's Web selections share registration identities with other presets. Chat's reminder configuration and compaction policy apply to its selected composition. A personal preset already named `chat` retains priority. The mandatory working-directory context introduced in the same upstream snapshot remains an independent capability.

## Verification

The [Chat preset HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-chat-preset.rs) checks Web fetch and its tool-only continuation, authored reminder selection, browser time zones, cold replay and isolated manual compaction.
