# Agent Note: Native user questions in Web chats

Status: implemented

## Problem

The Web composer already handles question requests and answers. Rust drivers need the same interaction for the default DeepSeek blocking tool and the Plan review tool.

## Decision

The [native question runtime](../../../../apps/desktop-rust/src/rust_host_questions.rs) owns a pending reply for each live root call. The shared mux publishes the pending request and includes it with the same identifier when a client reconnects. The response route checks the session ID, question order, option labels and selection counts before claiming a reply. Turn cancellation and driver teardown remove the pending request. Valid answers enter the normal event log as tool results.

Standard and PTC expose the question tool through the same registry. In PTC the blocking tool stays directly callable, so a wait for the composer has the lifetime of the tool call. Plan review uses the same transport with its own presentation intent. Both calls can run only in interactive root Web chats. Sandbox tool approval uses its separate response policy.

## Alternatives considered

**Use the permission approval registry.** Question replies can contain multiple selections and custom text. An approval grants an individual tool call under its permission policy.

**Persist the pending wait.** The original tool call owns the blocking wait. The next live turn can ask again after recovery, while a completed tool result already replays from the event log.

## Consequences

A client reconnect can recover a blocking prompt during a live turn. After a Host restart, settled blocking tool results replay from disk. [Timed questions](2026-12-11-native-timed-user-questions.md) use the same tool registration and add durable late answers.

## Verification

The [runnable HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-questions.rs) covers a reconnect, invalid and duplicate replies, the next model request, a dismissed request, turn cancellation and direct PTC dispatch. Executed results are recorded in the [migration task](../../../tasks/rust-core-plugin-parity.md).
