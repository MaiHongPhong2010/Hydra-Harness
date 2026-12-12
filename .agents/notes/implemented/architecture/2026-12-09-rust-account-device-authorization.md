# Agent Note: Rust account device authorization

Status: implemented

## Problem

An account-backed deployment cannot remove Node from its Host while its sign-in and refresh operations still load the provider SDK. Replacing an account pool with a single access token also discards independent identities, refresh rotation and account-specific sign-out.

## Decision

The [Rust authorization runtime](../../../../apps/desktop-rust/src/rust_host_authorization.rs) owns ChatGPT device-code attempts through the existing authorization RPCs. Its [provider implementation](../../../../apps/desktop-rust/src/rust_host_oauth_chatgpt.rs) follows the installed SDK's device endpoints and public client identity, using the [documented device sign-in](https://learn.chatgpt.com/docs/auth#login-on-headless-devices). The verification URL and user code reach the configuration client; the device identifier, exchanged code, verifier and tokens stay in the Host. No provider request or polling begins before an explicit login. Pending polls observe provider pacing, slow-down adds five seconds, and cancellation or the configured deadline ends the attempt.

The [account record adapter](../../../../apps/desktop-rust/src/rust_host_accounts.rs) owns the canonical version-one pool at `llm-account-auth/chatgpt`. Stable identities include workspace/account and user claims when both exist. Repeated sign-in updates that identity in place; another user in the same workspace retains a separate entry. The generic credential modifier rereads the record under its shared lock, preserves references and sibling records, and publishes before public settlement. Account listing exposes ids and labels; removing one account retains the pool's other entries. Forgetting the record preserves Browser sign-ins.

Usage resolves its explicitly selected account from the durable pool. An expired token refreshes inside the record modifier, so concurrent requests observe one committed replacement rather than racing a rotated refresh token. Refresh retains the account's id, label and extra credential fields and refuses a changed account identity. Raw provider responses and storage diagnostics never enter public failures. Only provider-reported usage fields are projected.

Credential writers acquire the shared file lock before observing the document into a local value. They hold the cache mutex only to publish the observed result, including a no-op, so independent reference reads continue while refresh waits on network I/O. Both reference and record writers use this order; mixing it with cache-before-file locking would deadlock a waiting reference write against refresh publication. Wire inventories contain at most 256 accounts. Oversized stored pools fail without truncation, and adding another identity at capacity leaves the entire record unchanged.

Authorization admission closes before shutdown waits for admitted operations and device tasks. Cancellation before a credential commit prevents publication; an atomic commit already admitted finishes before cancellation or sign-out. In-flight reads and refreshes also finish before the profile writer is released. Completed attempts use the existing bounded retention policy.

The native `authorization.chatgpt` settings hold the issuer and usage URLs, public client id, login deadline, request deadline and overall usage deadline. URLs accept HTTPS or loopback HTTP, with no userinfo, query or fragment; redirects are refused. Loopback issuers make the same runnable Host flow verifiable without real consent or a provider account. New grants bind these endpoints and the client in `hydraNativeAuth`; changing that configuration cannot send an old grant to another issuer or usage service. Legacy unscoped records retain their default OpenAI issuer, usage service and public client. These settings contain no credential values and remain independent of model route activation.

## Alternatives considered

**Invoke the installed Node OAuth module.** It would retain a runtime Node dependency and move token ownership into a second lifecycle. The Rust flow consumes the same canonical record instead.

**Treat a workspace as an individual account.** A workspace can contain several users. Combining its identity with the user prevents one sign-in from replacing another user's refresh credentials.

**Refresh outside the credential modifier.** Concurrent readers could submit the same single-use refresh token or overwrite a later account removal. Keeping refresh and publication in the shared modifier preserves the selected record's ownership.

**Expose connected accounts as callable model routes.** Consent alone establishes no model protocol or entitlement. Model adapters must independently implement their request behavior before the directory advertises generation.

## Consequences

ChatGPT device authorization, durable account management and account-scoped usage run in Rust without a Node process. The [Rust model adapter](2026-12-09-rust-chatgpt-model-requests.md) owns ChatGPT SSE/WebSocket generation and discovery through the same refresh owner. Browser-callback login and other account providers remain separate ports. The [existing account-pool decision](../feature/2026-09-13-native-account-provider-pools.md) still owns the broader request-local selection and rotation requirements. The [subscription route decision](2026-10-03-native-subscription-account-routes.md) retains its SDK transports and provider-specific limitations; neither is fully superseded by this Rust implementation.

## Verification

The [native executable fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-account-oauth.rs) and [snapshot](../../../../apps/desktop-rust/tests/snapshots/native-account-oauth.json) drive device exchange, shared-workspace identities, upsert, restart, redacted views, individual removal, concurrent refresh, cancellation, deadline and remote-error handling. Concurrent credential reads complete while the witnessed refresh still holds its file lock, and a queued reference write preserves the refreshed grant. Capacity, malformed-pool, changed-identity and late-response cases preserve existing records. Local issuers verify request and storage behavior, not real consent, subscription access or generation entitlement.
