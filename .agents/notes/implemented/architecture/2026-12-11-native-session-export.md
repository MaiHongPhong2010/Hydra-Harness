# Agent Note: Native session exports retain profile ownership through bounded ZIP production

Status: implemented

## Problem

The Rust Host serves the bundled Web client, whose export command expects a host-streamed archive of the stored session text, referenced media and optional descendants. Download work can outlive an HTTP request handler, race a live session writer, or block on a slow client while the profile is shutting down.

## Decision

The native [session exporter](../../../../apps/desktop-rust/src/rust_host_session_export.rs) implements the HTTP archive semantics owned by the [Web session export decision](../feature/2026-08-10-web-session-log-export.md). The Node implementation remains an independent owner of its Cordis persistence and streaming integration; this note owns native snapshot coordination, ZIP production and profile lifetime.

The Chat writer coordinator captures open transcript handles and physical lengths for the selected tree after synchronous committed writes. Root decoding runs outside that coordinator before response headers; descendants decode individually during production. Plaintext and physical zstd prefixes export as their exact decoded JSONL bytes, including whitespace and incomplete text, without parsing and serializing events. Attachment discovery parses those same bytes and skips non-JSON lines. No manifest or reconstructed history is added.

A maintained `zip` streaming writer runs on a blocking worker. Its response channel retains one chunk of at most 64 KiB, and the writer waits for capacity before copying another chunk. Files stream through confined handles with hash and length verification; images retain the existing bounded verified-object path. The producer holds the profile ownership handle and one configured concurrency permit across preflight and response production. Dropping the response closes the channel. Host shutdown cancels preparation and blocked writes, drains tracked producers, and waits for every admitted preflight to release its permit before releasing the profile.

## Alternatives considered

**Build the whole ZIP in memory or on a temporary file.** Both delay the download and retain an additional complete archive. The streaming writer supports non-seekable output, so neither allocation nor temporary-disk lifecycle is necessary.

**Decode the archive while holding the Chat writer coordinator.** This makes transcript compression and slow media verification delay active turns. Captured immutable file prefixes provide the durable read limit while allowing decoding and ZIP production to run outside the coordinator.

**Cancel workers without awaiting ownership release.** A blocked response can retain open profile files after shutdown returns. Admission permits and producer handles make quiescence observable, including preflight work that has not created a response body.

## Consequences

The native archive captures one durable tree cut while holding the writer coordinator. The Node implementation crosses its durability barrier immediately before reading each session, so descendants can include later commits. Both preserve the exact durable bytes they select. A native archive retains open handles for the captured descendants and buffers one decoded log at a time; it does not bound the size of an individual decoded transcript. Compression level and concurrent archive count are validated profile settings.

The authenticated HTTP route and bodyless HEAD preflight use the existing Web download protocol. Missing referenced media fails the response stream rather than silently producing an incomplete successful archive. DeepSeek account sharing and remote telemetry remain independent capabilities.

## Verification

The [native HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-session-export.rs) compares decompressed ZIP entries with original committed bytes, descendants and referenced image objects, checks trust and query rejection, and verifies missing-media stream failure. Exporter unit tests exercise compression levels, bounded producer cancellation and shutdown while a client retains an unread body. The fixture's assembled command transcript is recorded in the [session export snapshot](../../../../apps/desktop-rust/tests/snapshots/native-session-export.json).

Headless Chromium against the packaged Web client verifies slash-menu execution, HEAD preparation, the browser's suggested download filename, the completed download and success dialog, and command history after reload. The downloaded transcript matches every decoded physical zstd frame byte for byte. This check uses an isolated profile and no provider request.
