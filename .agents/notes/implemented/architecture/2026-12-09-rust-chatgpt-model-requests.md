# Agent Note: Rust ChatGPT model requests

Status: implemented

## Problem

ChatGPT consent and usage do not implement model generation. Subscription requests require Codex endpoints and account headers, and their history must remain usable when request-local selection changes accounts.

## Decision

The [native account pool](../../../../apps/desktop-rust/src/rust_host_account_pool.rs) shares serialized refresh between usage, discovery and model requests. Selection rotates the canonical pool once per model request. Each attempt resolves its selected identity from the current durable record, validates its authorization scope and refreshes under the shared credential modifier. Canceling a pending refresh prevents later publication. Shutdown drains admitted modifiers before releasing the profile writer.

The [ChatGPT adapter](../../../../apps/desktop-rust/src/rust_host_chatgpt.rs) resolves saved `llm-account-auth.providers.chatgpt` profiles into the common native model driver. Codex uses its own endpoint, account header, request instructions and function tools. Output capacity remains catalog metadata because this protocol does not accept an output token cap. Configured output caps and unsupported controls fail before provider work. The [transport runtime](../../../../apps/desktop-rust/src/rust_host_codex.rs) supports SSE, full-input WebSocket and cached WebSocket. Auto tries cached WebSocket before pre-event HTTP fallback. The existing [Tokio Tungstenite connector](https://docs.rs/tokio-tungstenite/0.30.0/tokio_tungstenite/fn.connect_async_tls_with_config.html) enables connect and native TLS; peer validation uses the platform trust store.

A failed attempt can advance to another account only before delivering a text, reasoning or tool update. The original request deadline covers selection, refresh and all attempts. Canonical assistant text and tool calls/results reconstruct every request. Raw opaque provider items remain in the transcript for provenance and are never resubmitted as request input. Server continuation is confined to one authenticated socket; rotation, refresh and reconnect use full canonical history. Transport call ids are normalized together with their results; collisions fail before I/O.

Socket ownership binds the full session id, endpoint, model, account identity and token digest. Provider cache/session headers use the same first 64 characters as the installed SDK; truncation never changes local socket ownership. Background readers process ping during idle reuse, with bounded event channels. Cached continuation compares the entire canonical prefix and all non-input request fields before sending new input with a connection-scoped response id. It keeps `store: false`. Changed credentials or account selection retire the old connection and its context. Missing continuation reconnects once with full history; a connection-limit rejection has one reconnect before fallback. API/protocol failures and failures after provider events do not become same-account HTTP retries.

The runtime retains at most 128 sockets and 64 MiB of serialized continuation data; cache pressure discards optimization state and preserves full-context requests. Idle expiry uses the configured stream idle interval, and sockets retire at the installed SDK's 55-minute age limit. Setting cache retention to none creates independent sockets and request ids. Cancellation drops active ownership; shutdown signals operations, waits for their guards and drains reader/expiry tasks. Expiry generations prevent an older timer from deleting a reused socket.

Live discovery uses the first saved account and the saved endpoint. It refreshes that identity without advancing the generation cursor, keeps exact live ids, filters hidden/disabled rows and returns reported model metadata. Draft URLs or credentials cannot redirect a saved grant. Discovery does not establish model entitlement or synthesize media support.

## Alternatives considered

**Use the API-key Responses route.** Its credential headers, endpoint, output-cap behavior and opaque-state replay differ from Codex account requests.

**Keep independent refresh implementations for usage and generation.** Diverging lock and cancellation behavior can race refresh rotation or account removal. Both operations use one account lease owner.

**Rotate accounts after visible output.** A second stream can duplicate text or tool intent. Attempts stop advancing as soon as an update reaches the shared driver.

## Consequences

The Rust account route preserves the installed SDK's canonical pool and request-local selection without starting Node. Configured request failures enter [shared native recovery](2026-12-09-native-model-request-recovery.md), independently of transport fallback and account selection. Browser-callback login, other account providers and account media remain separate work. Provider retryPolicy is distinct from hidden HTTP maxRetries. The existing [account-pool decision](../feature/2026-09-13-native-account-provider-pools.md) and [subscription transport decision](2026-10-03-native-subscription-account-routes.md) retain their wider SDK requirements.

## Verification

The [Headless fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-chatgpt.rs) targets the real executable with local issuers and model endpoints. Seven assembled fixtures pass: account headers and rotation, tool dispatch, saved-history reconstruction after restart, pre-output fallback, partial-stream failure, locked refresh, EOF cancellation, saved-only discovery, reasoning mapping, disabled prompt caching, idle timeout, missing accounts and rejected output caps. Invalid settings preserve their bytes; stale revisions reject edits. The shared Responses parser retains its existing terminal consistency checks. The [socket fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-codex.rs) and [application snapshot](../../../../apps/desktop-rust/tests/snapshots/native-codex-websocket-turn.json) cover connection reuse, canonical deltas, full input, disabled caching, account changes, missing continuation, upgrade/connect fallback, bounded connection-limit recovery, malformed/API failures, partial streams, idle expiry and EOF. Local fixtures cannot establish real ChatGPT consent, entitlement or production endpoint acceptance.
