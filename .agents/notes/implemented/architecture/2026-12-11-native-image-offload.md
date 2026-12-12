# Agent Note: Image budget recovery records each omitted occurrence

Status: implemented

## Problem

A model request that silently drops old images diverges from reconstructed history. A retry, route change or reopened session can insert an image the model had already lost. Summary requests also need a way to shed image bytes within their selected history.

## Decision

The [dedicated DeepSeek route](2026-12-10-native-dedicated-deepseek.md) and [configured pi-ai routes](2026-12-11-native-pi-ai-image-budget.md) return `IMAGE_OFFLOAD_REQUIRED` with the number of oldest occurrences to remove. [Messages and Files](2026-12-11-native-deepseek-messages-files.md) measure prepared request variants before sending them. Dedicated DeepSeek Chat Completions checks encoded sizes and occurrence count before opening attachments. Its legacy byte-limit setting uses a minimum-prefix removal when the limit is below the default inline byte quantum.

One shared Host plugin appends `image/offload` with exact message sequences and depth-first image indexes. A decision commits only after every target has validated against the current history. Request rendering and token estimates consume the same projection. Agent recovery retries the same step. [Summary recovery](2026-12-10-native-context-compaction.md) stays within the selected region and rebuilds its messages and token estimate before retrying. A text-only tool-result prune inherits the source selection after verifying the replacement keeps the same ordered attachment references.

## Alternatives considered

**Cache the server's shortened history in the request adapter.** The adapter lacks version, fork, and compaction ownership. Its private history cannot reconstruct what the model saw after restart.

**Replace or delete attachment data.** Repeated references can occur in different messages or versions. Removing bytes would affect other occurrences and prevent the user from reopening the original.

## Consequences

The decision changes model input across later routes without changing attachment custody. Disabling recovery leaves committed decisions replayable. A canceled attempt retains decisions committed before cancellation. Recovery spends neither provider retry budget nor the compaction context-overflow budget. The next attempt records a fresh model call under the same step while the native request header continues to describe configuration. The placeholder carries an attachment identity and may include the active world's [read-only normalized source path](2026-12-11-native-normalized-image-paths.md).

## Verification

The [native HTTP fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-image-offload.rs) cover the agent retry, retained bytes, reopened history and summary region. The [native SDK fixture](../../../../apps/desktop-rust/tests/present-sdk-smoke.py) compares the event and reopened Session history in TypeScript and Python.
