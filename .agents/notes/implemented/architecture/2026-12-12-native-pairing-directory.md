# Agent Note: Keep one Device Hub identity through browser pairing

Status: implemented

## Problem

An owner reviewing a remote applicant needs to see the device before and after approving it. DeepSeek associates a pending directory entry with the identity that its credential issuer will bind after approval. The pending entry ends on withdrawal or when the issued credential takes ownership. [DeepSeek pairing lifecycle](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/client/remote-connection/src/pairing-requests.ts#L154-L176)

## Decision

Each native pairing generation owns a provisional device UUID independently of its applicant and review identifiers. The HTTPS directory reads unexpired pending and approved applicants from the same request pool and takes its authenticated snapshot under that pool's lock. The directory limits pending rows to its configured device capacity and retains the granted browser roster. Pending rows contain a public device ID, status and available display hints. Host-normalized platform and mobile hints only affect display. Approval codes stay in the owner approval card.

Only the authenticated applicant can collect an approval, and collection passes the provisional UUID and monotonic deadline to Web Auth. The credential transaction checks eligibility under the file lock before committing its grant. An admitted commit gives the first response its cookie even if writing outlasts the deadline. Later collection requests still enforce the original expiry. The durable grant takes the same device ID into preparing and live states until profile recognition can group it with other grants. [HTTPS device directory](2026-12-12-native-https-device-hub.md)

## Alternatives considered

**Replicate pairing lifecycle into a separate Device Hub request map.** Two copies would need to coordinate cancellation, expiry, collection and issuance. Taking an ordered snapshot from the pool, then reading Web Auth in the same order as collection, gives the directory a single handoff.

**Use the approval review ID as the device ID.** Review targets identify each decision generation. A separate device ID supports public directory state without reusing the identifier accepted by the approval operation.

## Consequences

The owner sees one pairing row before collection and one preparing or live row after collection. Pending rows use the approval controls and issued rows use Device Hub sign-out. Requests end with the process, while issued device membership follows the durable browser credential. [Signed-in devices](../../../../apps/desktop-rust/README.md#signed-in-devices)

## Verification

The [native HTTPS replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-web-tls.rs) covers the provisional device identity through request, approval, collection and live presence, plus removal on denial, cancellation and expiry. Unit tests pin deadline handling, roster limits, and the handoff from pairing state to the stored grant.

The packaged browser replay verifies public and rendered row identity through collection, live presence and profile recognition. The private-interface replay verifies the same handoff when the applicant uses a trusted TLS alias. [Verification results](../../../tasks/rust-core-plugin-parity.md#native-pairing-device-directory-handoff)
