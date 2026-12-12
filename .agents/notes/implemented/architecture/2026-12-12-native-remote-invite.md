# Agent Note: Issue one-use browser invitations from the HTTPS Host

Status: implemented

## Problem

A second device needs a browser login without receiving the reusable startup credential. DeepSeek's remote connection service uses a short-lived ticket in the URL fragment so opening or previewing a link leaves the credential on the device. [DeepSeek remote connection](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/client/remote-connection/README.md)

## Decision

The native HTTPS Host owns one invitation slot. An authenticated browser owner creates a ticket with 256 bits of randomness. The Host retains the digest, a public ID and a fixed deadline. It returns the invitation link and QR image only at creation. The status lookup uses the public ID, and cancellation affects only the matching pending ticket. Issuing a ticket replaces the previous one across all owners and presets.

The receiving page removes the fragment from the address bar before showing confirmation. An explicit action submits the credential to the advertised HTTPS origin. Origin, media type and body validation precede the atomic consume. A successful exchange issues a fresh browser grant through native owner authentication. Logout uses that grant's independent identity. Both pages use inline content whose hashes are pinned in their Content Security Policy and serve without caching or referrer data. [Native Web authentication](2026-12-12-native-web-owner-auth.md)

## Alternatives considered

**Share the launch URL.** A reusable startup credential would reach the receiving browser and remain valid for further exchanges. A short-lived invitation gives the sending owner a cancellation control and confines exchange to one use.

**Exchange on page open.** Requiring confirmation makes opening a preview or scanning a code safe before the recipient decides to sign in.

## Consequences

All presets share the invitation slot in the HTTPS listener. Each redeemed invitation grants Web owner access. Pairing uses its own request pool and the same HTTPS browser login issuer. The deployment supplies a reachable advertised address and a certificate trusted by the receiving device. [Native pairing](2026-12-12-native-remote-pairing.md) [Browser invitation settings](../../../../apps/desktop-rust/README.md#browser-invitations)

## Verification

The [native HTTPS replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-web-tls.rs) exercises authenticated management, fragment-only links, cancellation, replacement, expired and repeated exchange, real session RPCs and independent browser logout. Unit tests cover one-use consumption under concurrent requests.

The packaged Chromium check verifies that the rendered QR and copied link agree, opening the link removes its fragment, and a confirmed browser can read real session history. The private-interface replay verifies issuer and hostname validation, the advertised authority, and independent logout. [Verification results](../../../tasks/rust-core-plugin-parity.md#native-browser-invitations)
