# Agent Note: Pair a browser through an owner decision

Status: implemented

## Problem

A browser that knows the Host address needs to request access while the owner stays on the other device. The owner needs to compare a code before granting that exact request a login. [DeepSeek pairing reference](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/client/remote-connection/README.md#pairing-requests)

## Decision

The anonymous HTTPS sign-in page starts pairing after a user action. It retains a generated request ID and a 256-bit private secret in memory. Host and Origin admission precede body parsing. The Host stores a digest of the secret, the normalized HTTPS authority and the socket source IP. A separate eight-character code appears on the applicant and owner screens. A Host-generated review ID identifies the particular row the owner can approve or deny.

One bounded Host pool owns the requests for all presets. The first decision is retained, and the applicant can cancel approval before collection. A successful collection issues an independent browser cookie. The Host returns that same cookie for verified collection retries until the original request expires. Neither a retry nor a decision extends the request deadline. The applicant checks the authenticated application after an uncertain delivery. [Native Web authentication](2026-12-12-native-web-owner-auth.md)

## Alternatives considered

**Use the applicant's request ID as the owner's approval target.** The applicant can deliberately reuse its ID after an expired entry is evicted. A separate Host-issued review ID binds a decision to the generation the owner saw.

**Use the display code as a login credential.** The display code travels between people for comparison. A separate private secret keeps collection bound to the requesting browser, even if several people see the code.

## Consequences

The request pool and QR invitation slot have independent lifetimes. Approval grants the same owner permissions as a redeemed QR invitation. The committed credential carries the request's provisional Device Hub identity into authenticated presence. [Pending device identity](2026-12-12-native-pairing-directory.md) [Device pairing settings](../../../../apps/desktop/README.md#device-pairing)

## Verification

The [HTTPS replay](../../../../apps/desktop/tests/fixtures/host-web-tls.rs) compares the inline style and script digests with the policy on each served remote page. HTML loaded from disk omits this header, so a screenshot of the file alone cannot detect a stylesheet rejected after a template edit.

The [HTTPS pairing replay](../../../../apps/desktop/tests/fixtures/host-web-tls.rs) verifies anonymous entry, owner-only decisions, independent QR state, terminal cancellation and denial, expiry, authentic session history and independent logout. Pool unit tests exercise both racing collection and a stale review ID after applicant ID reuse.

The packaged browser check verifies that the applicant and owner display the same code, approval unlocks actual RPCs and WSS, and logout is independent. The private Ethernet replay verifies the certificate issuer and hostname and checks source attribution directly against the socket. [Verification results](../../../tasks/core-plugin-parity.md#native-owner-approved-pairing)
