# Agent Note: Native MCP result projection

Status: implemented

## Problem

A serialized MCP reply is suitable for neither rich model input nor Code Mode's typed result. Using that JSON as model text hides text-block boundaries, embeds image base64 in the transcript and prevents durable image admission. Replacing it with rendered text alone would instead discard protocol content and structured values needed by programs.

## Decision

The [native projector](../../../../apps/desktop-rust/src/rust_host_mcp_result.rs) separates a supported MCP execution value from its model content. Code Mode receives `{content, structuredContent?}` directly. The shared tool dispatcher retains this value only for its immediate caller, while committed tool results contain the core text/image projection. Existing approval, cancellation, revocation and tool availability checks still precede invocation. The [Cordis MCP bridge decision](../feature/2026-07-07-mcp-client-plugin.md) owns the distinction between protocol values and model projection and remains active.

Text-like runs join with newlines; admitted images split those runs at their original positions. Resource links retain their name and URI. Unsupported audio and embedded resources produce diagnostic text while remaining available in the successful programmatic value. MCP `isError` produces an error result with text diagnostics and no programmatic success value or image storage.

An image-bearing successful reply requires positive image capability from the model that made the tool call. The native dispatcher captures that capability with the step rather than consulting a later unrelated route. `Prepared::new` decodes and validates the entire image batch before any image is published. A refusal projects each image as diagnostic text and saves no batch member. Blocking storage retains the profile writer lease and checks cancellation before preparation and publication. Cancellation after publication can leave unreferenced content-addressed objects; it cannot create a successful tool result after cancellation.

Ordinary MCP responses retain the Host's 32 KiB result limit. Image-bearing responses use the existing attachment prompt budget before projection. Attachment admission independently bounds image count, dimensions and decoded bytes. Code Mode's own execution limits still apply to its protocol value. Model requests read admitted references after applying [durable image offload](2026-12-11-native-image-offload.md). [Tool-result pruning](2026-12-10-native-tool-result-pruning.md) retains its separate authority over committed model content.

## Alternatives considered

**Keep serializing the entire reply into model text.** This sends a JSON wrapper instead of ordered content and makes image bytes ordinary prompt text. The protocol value belongs to the programmatic caller.

**Return only projected core blocks to every caller.** Code Mode would lose structured values and raw supported protocol blocks. Its separate ephemeral return value preserves those fields without placing them in the durable model projection.

**Save images one at a time while projecting.** A later malformed image would leave a partially admitted batch. Whole-batch preparation precedes storage.

**Change the session preset to avoid approving a test tool.** Global MCP tools retain their one-time approval policy. The real-process image scenario responds to the existing approval request before invocation; no product policy is weakened.

## Consequences

Model-visible MCP output uses content rather than a serialized reply wrapper. Native snapshots and consumers of that obsolete wrapper change with the projector. Code Mode retains protocol values and forwards admitted image content through its existing generic bridge. The [native startup preview](2026-12-08-rust-host-startup-preview.md), bundle lifecycle and permission decisions remain active; this result port does not replace their ownership.

The native transport still uses rmcp's typed result parser. Unknown or malformed wire content can fail before projection, whereas the Cordis bridge accepts raw JSON before validating it. Full raw-result compatibility, advertised output-schema validation and the remaining reconnect behavior require additional ports. These limits do not authorize silently discarding a supported content block.

## Verification

The [real-process scenarios](../../../../apps/desktop-rust/tests/fixtures/rust-host-mcp-results.rs) cover batch refusal, ordered text and resource diagnostics, separate Code Mode values and durable image forwarding. The [rich-result snapshot](../../../../apps/desktop-rust/tests/snapshots/native-mcp-rich-result.json) records program output, dispatched content and approval. The dedicated provider's [image-tool scenario](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek.rs) retains stored references while excluding old request images. Executed results and remaining checks belong to the [migration task](../../../tasks/rust-desktop-host.md).
