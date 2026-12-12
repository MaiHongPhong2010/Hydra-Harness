# Agent Note: Native conversation file attachments

Status: implemented

## Problem

The native prompt parser accepted text and inline images. Ordinary files needed an upload path for chat clients and a durable reference for session export.

## Decision

Reuse [DeepSeek's session-scoped receipt format](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/client/file-upload/src/index.ts) and [binary route](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/client/file-upload/src/http-route.ts). An upload streams into private content-addressed storage. The upload service temporarily maps an opaque receipt to one session. Prompt admission binds the receipt to one pending message. Durable content carries the `sha256:` attachment ID, name and byte count. Taking or removing the pending message retires the receipt. A restart drops staged receipts and preserves accepted files.

The model and context meter share [the file description](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/llm/llm/src/content.ts). The local path is available when the current workspace grants local reads, the preset offers `read`, and the stored alias verifies. The `read` tool verifies the committed reference again against the session's selected history. ZIP export verifies and streams the original bytes.

The Web composer uses the existing optional [file-upload client provider](../../../../packages/client/file-upload/README.md). Its draft owns the staged receipt for the selected session. Removal aborts active uploads, retry stages the file again after a failed or expired receipt, and confirmation clears the submitted draft entries. The transcript renders file metadata from the committed message.

An upload URL with `mediaType` stages an image in the same receipt registry. The Host bounds the incoming image before decode and uses the inline path's MIME, size, dimensions and decode checks. Prompt admission turns an image receipt into a canonical `image` block and charges its original byte count. Streamed and inline images use the same immutable objects and request projection. [DeepSeek image receipt test](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/api/session-controller/tests/commands-upload-file.host.spec.ts#L254-L283)

Provider-independent image storage uses the [DeepSeek attachment limits](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/attachment/attachment-local/src/index.ts#L35-L109) and [normalization rules](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/attachment/attachment-local/src/normalization.ts#L36-L125). The source limits and stored limits are independently configurable. Image references name the digest and media type of stored bytes. They include original oriented dimensions when storage resizing changes them. Workspace reads share the same admission path. Provider request variants apply the selected model's limits to the stored reference. Lossy transparent WebP uses the bundled libwebp encoder and the 85, 75, and 60 quality settings.

The native SDK accepts [DeepSeek's inline raster fields](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/sdk/protocol/src/types.ts#L69-L83) on `session/prompt`. The stdio reader reserves room for the configured aggregate image limit and the JSON envelope. The adapter maps `mimeType` to the common admission fields. Text and image ordering survives admission, and the transcript holds verified references. SDK input grants authority to bytes in the prompt. File receipts and caller-supplied attachment references require their own session authorization.

## Alternatives considered

**Include file bytes with the prompt.** Base64 would put arbitrary binary data in the RPC and risk retaining it in message logs. A receipt keeps upload transport separate from prompt admission.

## Consequences

The raw route allows four concurrent streams. File limits apply to the received byte count and the platform's representable file size. Binary and empty files are exportable. The regular text reader requires UTF-8. History advertises `fileUploads` and `imageUploads` for writable user sessions across presets, with local `read` access determined separately by the workspace and tool selection. Tightening source limits applies to new image intake. History reads still verify previously stored references.

## Verification

The [native Host fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-file-uploads.rs) and [snapshot](../../../../apps/desktop-rust/tests/snapshots/native-file-uploads.json) exercise raw upload, session isolation, receipt lifetime, prompt projection, file read, ZIP export and restart. Storage unit tests cover exact bytes and immutable file resolution.

The [image normalization fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-image-normalization.rs) verifies the inline and receipt routes against the same stored reference. It covers passthrough, EXIF orientation, resizing, the first transparent animation frame, source limits, request projection, and replay from ZIP and session history. Rust uses a separate resampler and JPEG encoder, which can produce different encoded bytes for the same source.
