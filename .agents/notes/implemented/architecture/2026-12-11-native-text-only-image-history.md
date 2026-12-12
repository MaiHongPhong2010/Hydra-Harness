# Agent Note: Text-only requests preserve historical attachment references

Status: implemented

## Problem

A session can outlive the model that received its images. The legacy Node selection rule treats those images as a permanent model requirement. A separate summarization model also needs a representation of that history when it accepts only text.

## Decision

The shared Host request projection uses the resolved model for each conversation or summary call. A text-only request replaces each historical user or tool image with the same short attachment reference as [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/llm/llm/src/content.ts). It keeps occurrence order and uses the first eight hex digits of the immutable digest. The selected model can consume images already admitted to the inbox as text references. The new-image prompt and `read_image` checks still consult the selected model before handling new data.

The request projection reads only attachment metadata before provider serialization. It uses the short reference for images already selected by [durable image offload](2026-12-11-native-image-offload.md) and preserves the offload selection. `imageProjection` records `text-only-v1` in the request header, the enabled call log, and successful compaction provenance when the corresponding request projects images.

## Alternatives considered

**Gate model selection on the session history or pending inbox.** A text route can use a reference for each historical attachment. The summarization request can resolve a separate model even when the conversation keeps its vision route.

**Record a durable image offload at model selection.** Offload applies to later requests across routes. A temporary text-only route needs a representation whose lifetime is the request, with the original occurrence still available to later vision requests.

## Consequences

Choosing a vision model again exposes retained images from the canonical history. Previously committed offload decisions still apply to vision calls. The text-only projection leaves attachment access and ordinary compaction replacement rules intact. Anthropic replay uses the projected text when matching a saved signed prefix.

## Verification

The [model-switch fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-text-only-image-history.rs) verifies user and tool images, new image input and tool refusal, the request record, and exact attachment recovery after restart. The [compaction fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-compaction-images.rs) verifies the selected summary model receives text references for retained and previously offloaded images while the conversation keeps its vision route.
