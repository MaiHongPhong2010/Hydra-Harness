# Agent Note: Native session feedback in the owning log

Status: implemented

## Problem

The Rust Host serves the existing feedback controls but needs durable command capture and per-message judgments with the same version checks as the referenced DeepSeek Host. The legacy Hydra Node implementation stores message judgments in a lifecycle-bound sidecar. Preserving those values requires a read path that recognizes the existing header identity while native mutations use the selected session writer.

## Decision

The [native feedback runtime](../../../../apps/desktop-rust/src/rust_host_feedback.rs) records message changes as log-only `feedback/message-put` and `feedback/message-delete` events. Each payload names its owning session. Folding a forked prefix ignores another session's judgments while retaining the accepted assistant-message targets inherited in that prefix. Each material edit gets a UUID version, preserves creation time, and advances update time monotonically. Matching no-ops and absent deletes keep the durable log unchanged. Target, note, and version failures return the business result expected by the existing client Remote.

The Host serializes reads, comparisons and appends with the Chat disk coordinator. Only finalized, nonempty, append-origin assistant messages are ratable. Native writes sync the log before acknowledging. A live child session uses its existing writer or the writer of its parked transcript. A detached child is unavailable until its owning runtime resumes it. Validation rejects malformed complete feedback events during replay and append preparation.

The runtime seeds current items from the existing `storages/message_feedback.json` document when its `{createdAt, cwd}` matches the target header. It reads that file through confined handles and leaves it unchanged. Native events then replace or delete those seed items. This preserves a deletion across restart without rewriting an imported sidecar. A reused session id with a different lifecycle receives no seed items. The [sidecar decision](2026-08-10-message-feedback-sidecar.md) remains the owner of the Node implementation and its independent persistence API.

The `/feedback` command records a trimmed `feedback/record` with one command lifecycle. Its raw input is omitted from `command/run`. The acknowledgement uses the same home-scoped anonymous identity as native DeepSeek requests. `sessionFeedback/record` accepts optional text and the fixed DeepSeek category vocabulary. Message judgments accept the same optional category. Feedback stays outside model history.

The [outbound collector removal](2026-12-12-native-retire-outbound-collectors.md) keeps feedback local even when a launch environment specifies the former feedback-only mode and collector URL. Previously the feedback writer authorized a committed prefix through the owner-scoped event. That prefix could disclose earlier messages, tool output and files, including inherited history.

`message-feedback.maxNoteBytes` is the deployment-owned UTF-8 bound for optional message notes and defaults to 8192. Empty or whitespace-only notes fail. A note retains its submitted whitespace after validation. The command grammar and shared identity continue to follow the [feedback command](../feature/2026-07-28-feedback-command.md) and [shared identity](2026-08-07-shared-feedback-telemetry-user-id.md) decisions.

## Alternatives considered

**Write new judgments to the legacy sidecar.** The selected DeepSeek behavior uses session-owned events. Keeping native writes in the log uses the existing writer serialization and durable publication path, and the payload's owner id keeps forked judgments independent.

**Copy imported feedback into the log on read.** A feedback list operation would mutate storage and require migration bookkeeping. A read-only seed plus owner-scoped mutations preserves the old values and gives later changes an explicit durable source.

**Include feedback as ordinary user input.** Feedback would alter the model request it comments on. Log-only records retain the human's exact judgment while the conversation continues from its existing messages.

## Consequences

New message edits are retained in the append-only log after a later deletion. Legacy readers can skip their ignorable event envelopes. Legacy Node keeps its sidecar implementation and does not project native message edits back into that sidecar. The native receipt reports local persistence.

## Verification

The native executable fixture covers note byte limits, version conflicts, no-op retries, updates and deletion after restart, session-level categories, command capture, and exclusion from the following real loopback model request. Unit checks cover inherited ownership, append-origin targets, malformed records and a read-only legacy seed with lifecycle fencing. The shared build and browser verification results belong to the [core parity task](../../../tasks/rust-core-plugin-parity.md).
