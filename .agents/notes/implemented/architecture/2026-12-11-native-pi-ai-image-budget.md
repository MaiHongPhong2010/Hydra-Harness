# Agent Note: Native pi-ai budgets the image bytes sent to each route

Status: implemented

## Problem

An attachment enters the session with immutable source metadata. The bytes sent to an API depend on model input limits and the encoding used for that request. Counting source bytes would overestimate resized payloads and miss the cost of repeated occurrences when the same object appears several times.

## Decision

Configured pi-ai vision routes derive a target from provider settings and any available catalog resize limits. The same attachment ID shares one prepared image per request. Each occurrence contributes its actual base64 length to the request budget and receives a text handle with its own name and prepared dimensions. The request header records the effective sizing policy and encoder version. The [durable image-offload plugin](2026-12-11-native-image-offload.md) records the oldest selected positions and retries within the relevant turn or summary region.

The Host shares its `attachment-local` preparation policy between pi-ai and [DeepSeek Messages](2026-12-11-native-deepseek-messages-files.md). The section accepts `requestImageMinShrinkFactor` (default `1.1`, greater than `1`), `requestImageByteHeadroom` (default `0.95`, in `(0, 1]`) and `imageCompressionConcurrency` (default `2`, from `1` to `8`). DeepSeek Files measures raw variant bytes and its inline fallback measures base64. Request image variants use the verified attachment data. Session history and `read_image` retain access to the source bytes.

Chat Completions groups tool images in an adjacent user message. Anthropic keeps tool image blocks in the result or moves them after the result group for an error. Responses uses native function-output image blocks. For Anthropic vision routes, the signed-thinking replay scope includes a digest of the actual preceding messages, system content and tool definitions. A different prefix, including a resized or offloaded image, invalidates the previous signature.

## Alternatives considered

**Budget by source size.** Source lengths are inexpensive to read. They cannot enforce a provider limit on actual resized bytes or distinguish raw Files from inline base64.

**Mount an image-offload plugin for each adapter or preset.** The persisted position and retry semantics apply across transports and presets. Separate executors could select the same history independently and repeat recovery after reconstruction.

## Consequences

The Rust image encoder produces its own variants. Keyless runs verify the limit against those actual bytes. Catalog resize metadata is optional and the current embedded catalog has no resize entries. [Text-only models](2026-12-11-native-text-only-image-history.md) receive attachment references through the request projection. Local preview text resolves the [normalized source path](2026-12-11-native-normalized-image-paths.md). Route-specific Anthropic manual-thinking continuation during an altered prefix remains a separate parity gap.

## Verification

The [image budget fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-pi-ai-image-budget.rs) cover count quanta, exact base64 limits, oldest position selection, restart and access to the original object. The [tool image fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-pi-ai-tool-images.rs) exercises nested Anthropic and Responses outputs over HTTP. The Anthropic protocol tests cover prefix invalidation. The Host composition test rejects a duplicate registration and verifies inheritance by authored presets.
