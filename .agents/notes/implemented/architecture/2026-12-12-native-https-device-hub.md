# Agent Note: Bind HTTPS device management to Web Auth

Status: implemented

## Problem

Remote browsers admitted by the native HTTPS Host need a device entry that represents the actual owner credential. Revoking a Device Hub bearer would close a directory connection while leaving the browser's application login valid. DeepSeek binds the credential issuer's admitted peer to its device directory and dispatches revocation to that issuer. [DeepSeek Device Hub](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/host/device-hub/README.md) [DeepSeek Remote session issuer](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/client/remote-connection/src/remote-sessions.ts#L152)

## Decision

The Host selects the Device Hub issuer from the actual transport and matched Origin. HTTPS Device Hub calls use the active Web Auth Browser peer. Web Auth durably records each issued login and its recognized device ID in the signing record. The directory projects only unexpired grants belonging to this listener's HTTPS authorities. Recognition uses live presence and stores the derived device ID. The credential issuer checks self-targeting and writes the target group's revocations before signalling the live peers. Existing stream ownership then closes the open app and directory transports.

## Alternatives considered

**Mint a second Device Hub bearer for a signed HTTPS browser.** Two credentials would give a directory grant and the application cookie different lifetimes. Reusing the admitted Browser peer gives device sign-out one issuer with control over all affected transports.

**Keep browser-to-device membership only in the Hub process.** The owner needs to revoke an offline credential after restarting the Host. Persisting membership with the credential makes lookup and revocation one transaction.

## Consequences

The configured HTTPS authorities define the eligible device directory, including aliases on the same listener. Durable membership preserves the identity and login time. The Hub collects browser descriptions and online state from running tabs. The local HTTP bearer issuer remains available for loopback deployments. [Signed-in devices](../../../../apps/desktop-rust/README.md#signed-in-devices)

## Verification

The [native HTTPS replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-web-tls.rs) exercises secure admission, browser profile grouping, offline directory retention, credential revocation across restart, and closure of real protected streams. Chromium verifies the actual Device Hub client and Settings entry. The private Ethernet replay confirms management across trusted aliases on one listener with verified TLS. [Verification results](../../../tasks/rust-core-plugin-parity.md#native-https-device-directory)
