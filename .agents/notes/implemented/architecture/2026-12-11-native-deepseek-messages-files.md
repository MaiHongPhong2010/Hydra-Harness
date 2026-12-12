# Agent Note: DeepSeek Messages reuses credential-scoped Files IDs

Status: implemented

## Problem

DeepSeek Messages uses structured content, optional thinking signatures and an upload API for images. The dedicated native adapter needs to restore ordered blocks from the session and prevent file IDs from crossing a provider endpoint or credential.

## Decision

The [dedicated Host provider](2026-12-10-native-dedicated-deepseek.md) selects Messages for the official endpoint and retains the legacy Chat Completions endpoint forms. It prepares Messages tool results and signed or unsigned thinking from ordered canonical blocks. Native replay stores only block kinds and optional signatures, scoped to endpoint, key and model. Canonical text, thinking and tool arguments remain in the assistant message.

Image requests derive immutable variants from verified attachments. The default Files and inline limits are 128 MiB raw and 20 MiB encoded with a 600-occurrence bound. Each limit measures the actual variant and counts repeat occurrences. Its own removal quanta feed [durable image offload](2026-12-11-native-image-offload.md). Files uses private durable records scoped to the API root and selected key. Concurrent resolution of a variant shares upload ownership. Recovery invalidates the exact rejected generations and refreshes them once before a stream begins. Eligible upload failures use inline images for the same request and credential. Quota recovery only deletes indexed harness-owned files within the configured cleanup batch.

## Alternatives considered

**Reuse file IDs by attachment digest alone.** The API key, API root and encoded variant all constrain the meaning of an ID. The original normalized attachment digest cannot distinguish those cases.

**Replay the provider's raw assistant response.** This duplicates the model-visible text and can restore stale content from another credential. Scoped signature metadata lets the current request derive text from canonical history.

## Consequences

Raw attachments stay available through session media. The Rust encoder preserves alpha with lossless WebP and uses [the Host's attachment preparation settings](2026-12-11-native-pi-ai-image-budget.md). Its results differ from the upstream Sharp encoder. Consolidated system prompts and full tool declarations use the native Host's existing request projection. DeepSeek account routes, provider extensions and dynamic in-history system or tool changes have separate owners.

## Verification

The [Messages update decision](2026-12-11-native-deepseek-message-updates.md) owns the order and replay of dynamic system and tool changes.

The [native HTTP fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek-messages.rs) exercise Messages replay, Files reuse and invalidation, and the inline image offload fallback. The [Files implementation tests](../../../../apps/desktop-rust/src/rust_host_deepseek_files.rs) check local scope and generation ownership. The [shared SDK snapshot](../../../../apps/desktop-rust/tests/snapshots/native-deepseek-messages-sdk.json) verifies ordered blocks and restored signature metadata in both source SDKs.
