# Agent Note: Serve authenticated native Web traffic over TLS

Status: implemented

## Problem

The native Web owner exchange needs a protected network listener before the same owner can open the Web UI and event streams on a trusted interface. DeepSeek loads configured PEM files before binding and derives Origin and cookie behavior from the listener's protocol. [DeepSeek Web server](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/host/webserver/README.md#serving-https)

## Decision

The native HTTPS listener loads a leaf-first certificate chain and one matching unencrypted PEM key before opening its socket. It uses rustls with the ring provider and serves HTTP/1.1 over TLS 1.2 and 1.3. A bounded handshake pool limits pending TLS handshakes and their duration. The listener uses the existing Hyper router after handshake, including its WebSocket upgrades. Startup reports an HTTPS URL with the bound port and the configured advertised hostname, which also enters the authority allowlist.

The actual listener protocol selects the required Origin scheme and default port. HTTPS requires owner authentication and issues a separate authority-scoped `Secure` cookie. The Host ignores forwarded protocol headers. Admission and upgrades carry the same peer lifetime. On orderly shutdown the Host stops admissions and ends live authentication scopes while durable browser cookies remain eligible after restart. [Native Web authentication](2026-12-12-native-web-owner-auth.md) [OWASP transport guidance](https://cheatsheetseries.owasp.org/cheatsheets/Transport_Layer_Security_Cheat_Sheet.html)

## Alternatives considered

**Recognize a TLS proxy solely from request headers.** The headers do not identify the transport that accepted the connection. Direct TLS gives the native Host a single source for Origin, cookie and advertised-URL semantics.

**Fall back to the plaintext listener when certificate loading fails.** The startup token and owner session require the configured transport. A binding failure in this mode therefore exits before issuing a launch URL.

## Consequences

The native listener accepts Web, RPC, and WebSocket traffic for an authenticated owner on a configured interface. Host-local controls and OAuth callback admission retain their loopback checks. Certificate trust and renewal belong to the deployment. [HTTPS Web settings](../../../../apps/desktop-rust/README.md#https-web) [Browser invitations](2026-12-12-native-remote-invite.md)

## Verification

The [native TLS replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-web-tls.rs) uses generated fixture certificates and clients that validate the issuer and hostname. It exercises real native RPCs, WSS streams, secure cookie admission and logout.

The packaged runtime probe negotiates TLS 1.2 and 1.3 on a private non-loopback interface and verifies CA, hostname, authenticated RPC, WSS and logout. Chromium verifies the real Web renderer and Secure owner cookie with a dedicated fixture key pin. Evidence at `E:/Hydra-Build-Test/tmp/hydra-web-tls-private-interface-egey69pw/receipt.json` and `E:/Hydra-Build-Test/tmp/hydra-web-tls-browser-pagiB3/receipt.json`.
