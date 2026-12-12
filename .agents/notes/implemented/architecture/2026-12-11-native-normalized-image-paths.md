# Agent Note: Local tools reopen the normalized image referenced by the session

Status: implemented

## Problem

Request variants depend on the model and can be dropped to fit its budget. The model needs a stable path to the same normalized source when the current filesystem can read it. A raw path beside the request image also needs a tool-side rule establishing which chat can open it.

## Decision

The Host uses the [DeepSeek filesystem mapping](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/llm/llm/src/content.ts#L36-L45) for a local chat with a bound filesystem and an effective native `read_image` tool. Its path points to the extensionless, content-addressed normalized object. Preview dimensions describe the bytes sent to the provider. The mapped path's dimensions and MIME describe the source object. Request-time rendering resolves paths anew for [offloaded occurrences](2026-12-11-native-image-offload.md), whose durable events store positions. The request header, enabled call log, and compaction provenance record `normalizedImageAccess` when the route can resolve paths. Text-only calls keep their short references.

The image store seals new objects as Unix mode `0400` or Windows read-only. A legacy mutable object must pass digest and content validation on a held regular file handle before the store seals it. Normalized path lookup uses metadata for sealed objects. `read_image` recognizes the exact object path, checks the committed session attachment reference and verifies its bytes before returning it. Workspace file mutations use the existing workspace policy. Code Mode exposes the mapped path together with the finalized attachment reference and retains the `read_image` image field used by native scripts.

## Alternatives considered

**Copy each image into the workspace.** A second file gives the model a writable path with a lifetime tied to workspace changes. One normalized object gives preview, offload and `read_image` a common identity across resize targets.

**Expand the workspace root to include the Host profile.** Workspace grants would cover unrelated chats and credentials. Exact path matching and a committed reference authorize one normalized object through `read_image`.

## Consequences

The shell uses its existing OS read authority and write restrictions. The image file mode provides read-only behavior for normal opens. An unrestricted process running as the file owner can change that mode. Code Mode can use a normalized path to bind an [inspectable image](2026-12-11-native-code-image-inspection.md). The native token meter continues to estimate omitted images from its stable placeholder.

## Verification

The [mapped image fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-mapped-images.rs) exercises preview and offload mapping, exact source recovery, cross-session `read_image` refusal, a writable workspace copy, and a session without a bound filesystem. Attachment tests exercise sealing, legacy objects and refusal to change permissions on a corrupt object or an external hard link.
