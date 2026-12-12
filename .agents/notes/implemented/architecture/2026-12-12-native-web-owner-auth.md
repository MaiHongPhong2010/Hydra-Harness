# Agent Note: Authenticate native Web owners at the Host

Status: implemented

## Problem

Native Web authority and Origin checks constrain the request destination and browser context. They give the Host no identity to carry between unary calls, open streams and browser sign-out. DeepSeek authenticates the same owner for those operations through a launch-token exchange and an authority-bound cookie. [DeepSeek authentication-token](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/host/authentication-token/README.md)

## Decision

The standalone native Web command enables optional owner authentication on HTTP loopback and requires it on HTTPS. It issues one process launch token and stores its browser signing key and revocation records in the profile credential store. A root exchange redirects the browser to the clean URL and sets a host-only cookie. The signed claims bind the listener's scheme and authority including port, credential kind, peer identity and absolute expiry. The cookie name includes the authority so different local ports retain independent logins. Browser mutations also require the request's own Origin. [TLS listener](2026-12-12-native-web-tls.md)

Authenticated page, RPC, HTTP stream and WebSocket admission use the same peer. Sign-out commits revocation before notifying existing subscriptions. Browser cookies retain their signing key and revocation history after restart. Reissuing a login preserves its identity, so a sign-out applies to every issued cookie for that login. [OWASP session management](https://cheatsheetseries.owasp.org/cheatsheets/Session_Management_Cheat_Sheet.html)

The `/connect` exchange issues a separate process-local API peer. That peer can make ordinary native HTTP calls and own one Remote stream socket. Closing the socket revokes later admissions for that credential. The mux supports the connector account watch stream and refuses interactive event subscription for non-interactive peers. [DeepSeek Remote stream protocol](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/api/gateway/src/stream-protocol.ts#L218-L240)

## Alternatives considered

**Reuse the Device Hub browser token.** That token owns directory presence and report actions. Making it a Web owner credential would grant access to unrelated Host APIs and tie authentication to a UI presence lifecycle.

**Authenticate only HTTP RPCs.** A revoked browser could keep consuming data from its existing streams. The Host instead carries the credential lifetime into each protected stream and upgrade.

## Consequences

One Host owns credentials and peer lifetimes for all Agent presets. Invitation-issued peers, scoped resource authorization and interactive API result ownership require separate integrations. [Native Web command](../../../../apps/desktop-rust/README.md#authenticated-local-web)

## Verification

The [native Web authentication replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-web-auth.rs) uses the standalone command, the real session RPCs, a connector account stream and distinct browser and API credentials.

The packaged Chromium replay signs in two tabs, checks their real UI and graph sockets, then signs out one tab. Both tabs lose admission while independent browser and alias logins retain access. Evidence at `E:/Hydra-Build-Test/tmp/hydra-web-auth-browser-tLOyPP/receipt.json`.
