# Agent Note: Incremental native Session delivery to DeepSeek

Status: implemented

## Problem

The [DeepSeek contributor](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/session/session-log-deepseek/README.md) sends complete events, including historical conversations and tool results, to eligible Messages destinations. The native Host can switch models and presets within a Session. Existing local transcripts and [feedback authorizations](2026-12-11-native-session-feedback.md) predate this delivery channel.

## Decision

The [removal decision](2026-12-12-native-local-session-history.md) supersedes this provider. Two records from earlier builds can still exist on disk.

The global inventory stored a boolean under `plugins.enabled` for `hydra-native:session-log-deepseek`. General and Plugins shared that choice. It covered every preset. A request could include a committed prefix of Session events and host facts in addition to its model context. Per-request destination checks and the byte budget applied before transmission.

The ignorable `session-log-deepseek/delivery-accepted` event identifies a Session, format and last included sequence. The maximum accepted sequence for the same Session and format represented progress across overlapping HTTP responses. A fork had a separate sequence. The live writer serialized acknowledgments with other events. Reopening a Session now treats these entries as opaque history.

## Alternatives considered

**Reuse the feedback cursor.** Feedback releases a prefix through a user action and its collector consumes batches. The Messages acknowledgment covers the exact range in a particular HTTP request and must survive restart.

**Keep the writer captured by preparation.** An auxiliary request can outlive the foreground activity. Reusing its old writer can conflict with an active conversation or a newly attached Session.

## Consequences

A delivery receipt only records HTTP success. It cannot establish remote retention or completion of the response stream. Local history can retain receipts without contacting the endpoint.

## Verification

The [Messages replay fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek-messages.rs) verifies that saved choices cannot reactivate delivery.
