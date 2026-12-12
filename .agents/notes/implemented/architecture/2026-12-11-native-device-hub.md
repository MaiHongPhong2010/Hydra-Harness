# Agent Note: Bind local Web device presence to Host-issued sessions

Status: implemented

## Problem

The [DeepSeek Device Hub](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/host/device-hub/README.md) groups authenticated connections by recognized device. Local native Web needs a directory issuer for same-origin loopback requests on HTTP.

## Decision

Native Web admits local browser connections to one Host-owned directory. Admission requires the existing loopback peer and exact Origin checks. Each admitted connection receives an idle-limited bearer credential scoped to Device Hub. The Host keeps a digest of the credential and authorizes directory operations against its current binding. A presence stream holds a lease until the browser disconnects or the binding is revoked.

Each browser document uses the shared [browser descriptions service](../../../../packages/client/ui-device-info/README.md) to report display fields after presence opens. Device recognition uses a private per-origin UUID generated in one IndexedDB transaction. The Host derives the public device ID and combines independent leases from the same browser profile.

The native package assembler selects the Device Hub client in its isolated Web composition. The ordinary Node Web composition leaves that client unmounted.

## Alternatives considered

**Treat a browser-supplied device ID as a credential.** Directory IDs are query results. Authentication derives from a current Host-issued credential, and only its binding receives a browser report.

**Associate browser identity with individual Agent sessions.** Browser presence and identity span preset choices and simultaneous chat sessions. The installed Host and shared Web plugin own their respective lifetimes.

## Consequences

The local issuer keeps directory state in memory. Recognized device IDs can recur when a browser of the same origin reconnects. Device logout revokes the issuer's credentials and ends their presence streams. The HTTPS issuer uses durable Web Auth membership. [HTTPS Device Hub](2026-12-12-native-https-device-hub.md)

## Verification

The [native HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-device-hub.rs) covers admission, report authority, recognition, coalesced streams, device logout, and independence from Agent preset selection. Chromium confirms real IndexedDB coalescence and selective logout against the packaged Windows Host.
