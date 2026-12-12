# Agent Note: Native provider activation and credential selection

Status: implemented

## Problem

A provider directory must offer routes before they are configured and distinguish a shipped provider from a custom declaration. Otherwise a reference-only profile is presented as a hand-declared gateway requiring a replacement catalog. Native requests also need the existing credential-record and ambient-key workflows without changing which identity a configured request uses.

## Decision

The native directory offers dormant installed providers whose default model declarations the Host can resolve. Configured routes retain their entries, including failures, so operators can repair them. `declared` describes catalog ownership: changing a shipped provider's profile does not turn it into a custom provider. Removing its profile restores the dormant entry. Unresolved endpoint templates fail before publication and require an explicit resolved URL.

The [native credential selector](../../../../apps/desktop-rust/src/rust_host_provider_auth.rs) follows the [shared credential formats](2026-08-13-credential-records-and-authorization-flows.md). Explicit profile references select their own key chain and never fall back to stored records or ambient discovery. Without explicit references, an `llm-pi-ai/<provider>` API-key record owns the provider. Its key wins; otherwise its scoped environment overrides the credential service while the provider resolves its declared names. A stored grant fails without ambient fallback until a native account adapter can consume it. Reference-layer precedence remains inherited environment, managed references, project `.env`, then user `.env`.

The [metadata generator](../../../../scripts/gen-native-model-catalog.ts) records credential names from the installed standard environment-key factories. It runs only resolvers identical to the public standard helper, supplies an environment that always answers absent, and rejects a manufactured default credential. Custom resolvers are not invoked: they may need files, account exchanges or network operations. The compiled metadata contains names, never credential values. Anthropic's explicit native rule preserves its auth-token, OAuth-token and API-key alias order; ordinary auth tokens use Bearer while API keys use `x-api-key`. Anthropic OAuth-prefixed tokens require the account adapter's additional request behavior and fail before network I/O.

Opaque replay binds the effective authentication header kind as well as the key, endpoint, provider and model. Switching an identical secret from `x-api-key` to Bearer cannot carry signed provider data across that change. Canonical visible history remains usable. Credential values do not enter provider descriptors, settings responses or session headers.

The [native authorization runtime](../../../../apps/desktop-rust/src/rust_host_authorization.rs) exposes the existing browser RPCs for standard API-key login and local record deletion. Generated login labels and prompts come from factories whose login implementation matches the installed standard helper; Anthropic has an explicit native key prompt. Custom login factories never run during generation. A prompt answer writes an opaque provider record through the generic credential store's locked read-modify-publish operation. It preserves reference keys, sibling records and their comments, then emits record-updated before authorization-settled. Storage diagnostics and answers never enter the public attempt state.

Authorization commands serialize admission, cancellation and durable writes. Cancellation before answer admission leaves credentials unchanged; once an answer is admitted, its commit completes before the next cancellation or sign-out. Carrier disconnects do not abandon admitted writes. Shutdown closes admission and waits for the active commit before clearing transient attempts. Terminal attempts expire after five minutes and are capped at 128; pending attempts remain owned by their registered provider. Restart keeps committed records and discards attempts. Sign-out can forget an orphan record without a registered flow and never changes Browser sign-ins or reference keys. API-key entries expose no account inventory or fabricated usage.

The HTTP adapter accepts TCP half-close so a client that finishes sending a complete request does not cancel its handler merely by closing that direction. Header, origin and complete-body validation still precede command admission. An incomplete or rejected request grants no mutation. The native authorization fixture closes its answer carrier before reading a response and observes the committed record and settlement through the separate Host event socket.

## Alternatives considered

**Treat every saved provider as custom.** A corrected catalog entry and a hand-declared route both have settings. Only catalog membership distinguishes them, and the editor relies on that distinction when deciding which fields must be supplied.

**Fall back to environment credentials after an unavailable stored grant or explicit reference.** This silently changes the account a request uses. The stored record or explicit reference chain owns that selection, including a failure to resolve it.

**Execute every installed authentication factory during generation.** Custom resolvers can inspect host files or exchange tokens. Classifying the standard helper before invoking it obtains its reference names without running account authentication.

**Bind replay to the secret alone.** Header changes can select different authentication mechanisms even when the bytes are equal. Including the header kind gives replay the actual request identity distinction.

**Cancel an answer's write when its HTTP client disconnects.** Losing the response does not undo an admitted filesystem mutation. Letting the Host finish the atomic commit gives a reconnecting client an authoritative outcome and prevents a late write after shutdown.

**Retain every login attempt or evict pending attempts.** Unbounded terminal state grows with repeated configuration activity; evicting a live prompt removes the human's cancellation and answer handles. The native runtime bounds completed state separately from active flows.

## Consequences

API-key onboarding, canonical stored keys and standard ambient discovery work through the shared Rust driver. The [Rust account decision](2026-12-09-rust-account-device-authorization.md) owns ChatGPT device authorization, account management and usage refresh. Browser-callback and other provider-specific exchanges, extensible authorization runners and additional protocols remain separate ports. The [Cordis authorization decision](2026-08-13-credential-records-and-authorization-flows.md) retains its general flow lifecycle, account-store and lock semantics; the native key flows use the same record format and lock without replacing that architecture.

## Verification

The [Headless/protocol fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-provider-auth.rs) exercise managed-key activation, dormant restoration, credential precedence, refusal without identity fallback, exact header selection and signed-replay invalidation with an identical secret. Their [activation](../../../../apps/desktop-rust/tests/snapshots/native-provider-activation.json) and [authentication](../../../../apps/desktop-rust/tests/snapshots/native-provider-auth.json) snapshots cover public output. Local fixtures do not prove provider entitlement. A separate live OpenAI Headless check on Windows performs two model steps, executes and persists Todo, and returns its requested marker without a Node child; its ephemeral receipt records the binary hash and verifies that the original settings and credential files are unchanged.

The [authorization executable fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-authorization.rs) and [snapshot](../../../../apps/desktop-rust/tests/snapshots/native-authorization.json) exercise interactive key admission, generic failures, cancellation, stale answers, bounded attempts, orphan sign-out, live settlement events and a tool turn after restart. The transcript excludes the stored key. These fixtures use a local model server and do not establish OAuth or account-transport parity.
