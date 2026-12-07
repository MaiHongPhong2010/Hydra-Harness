# Agent Note: Rust Host startup preview

Status: implemented

## Problem

Desktop waits for its Node Host to load the plugin tree before creating the window. A native Host needs the same Desktop launch and loopback semantics throughout the runtime migration so it can be exercised with the packaged frontend.

## Decision

The `rust-host` Cargo feature builds a standalone Rust process. It owns the ephemeral IPv4 listener, the Desktop readiness line, the instance response, and shutdown when the launcher closes its input pipe. Hyper handles HTTP parsing. Asset reads use the supplied build directory as a filesystem capability. The read RPCs preserve request correlation and reject cross-origin and non-JSON requests. Workspace listing preserves saved ordering and archive state. A registry that requires initialization or recovery returns an RPC error.

The Rust Host reads the [JSONL persistence format](../../../../packages/session/session-persistence-jsonl/README.md) through the profile's session directory. Listing reads headers and accepts title and ordering checkpoints only for a matching header identity. History expands Zstandard frames and packed chunks into exact events, then pages the selected session version. Preview reads preserve the source files and reject incomplete physical records.

Writable chat requires an initially empty profile and keeps an exclusive lock on its ownership marker. The writer uses the existing header and checksummed Zstandard append batches. It syncs each admission before acknowledging it or dispatching the model and syncs events before sending them on the WebSocket. A repeated prompt request ID reports the stored admission. User cancellation stops the model stream and records the partial reply. A later prompt closes a logical turn interrupted by process exit. The preview preserves malformed physical tails for recovery. `todo_write` commits the call, checklist and result in a single batch because its entire effect belongs to that transcript.

The [staging command](../../../../apps/desktop-rust/stage-rust-host-web.mjs) packages the assembled Web shell and graph in the frontend artifact. The built-in client modules retain the boot order determined by the Web build. The command verifies each client bundle against the graph revision before publishing the directory. Staging uses a disposable build profile. The Rust process reads the staged artifact without resolving npm packages or launching Node.

## Alternatives considered

**Prototype a separate protocol for Rust.** Desktop would need a second supervisor and the existing frontend could not exercise the first migrated endpoints.

**Select the preview from the normal Desktop shortcut.** The normal launcher requires the user's profile, workspace and Agent preset support, provider and credential composition, tool approvals and Browser transport. The production launcher starts the complete Host while these capabilities migrate.

## Consequences

The [binary smoke](../../../../apps/desktop-rust/tests/rust-host-http.rs) exercises packaged asset responses, the Host instance and RPC response envelopes, workspace ordering, raw and packed Zstandard session reads, request rejection, and parent-driven shutdown through the Desktop supervisor. The [chat fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-chat.rs) drives the native RPCs and WebSockets against a local model with no Node process. It checks admission, committed event delivery, restart and request replay, interruption, and the durable todo result supplied to the next model step. Edge loaded the staged Web shell with its module loader active. The Desktop Browser continues to own Agent cookies.
