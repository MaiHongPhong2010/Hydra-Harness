# Agent Note: Authorize delegated Remote peers on resolved resources

Status: implemented

## Problem

The native HTTPS Auth service issues Browser and API owner logins. Those credential kinds select transports. DeepSeek's default Gateway also relies on a policy service for principals supplied by plugins. A delegated credential needs different authority from an owner login even when both use the same listener and transport. [DeepSeek Remote Access](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/api/remote-access/README.md)

## Decision

The Host mounts one Remote Access registry and keeps the issuer's verified principal on each admitted peer. A policy provider owns one registration for its principal kind. Disposing the registration invalidates access snapshots. The registry accepts an endpoint action and canonical resources. Each named resource requires its own grant. An empty resource set checks the global resource.

`remoteAccess/follow` sends the calling peer's own baseline. The owner baseline carries owner authority. The delegated viewer stream sends scope grants and updates from its own subscription. Credential expiry and revocation stop further calls and close the viewer's connection.

The opt-in HTTPS issuer exchanges a one-time proof for a separate viewer cookie bound to its authority and Session. The shared Gateway checks history scope before lookup and again before the response. The list resolves only permitted Sessions and rechecks each row. The viewer reads the selected version's user and assistant text with pagination. Each authorized Session event sends a cursor. The page refreshes after the subscription-ready baseline and clears the transcript when it loses the grant. [Shared Session transcripts](../../../../apps/desktop-rust/README.md#shared-session-transcripts)

The owner page uses same-origin JSON POSTs to `/api/remoteAccess/shares/list`, `/create` and `/revoke` under the share namespace. List accepts `{}` and returns Session choices and live grant state. Create takes `sessionId` and returns the grant `id` and one-use `url`; revoke takes `id`. The roster projects the grant ID, assigned Session, state and remaining lifetime. The issuer stores digests, and only the creation response supplies the link proof. The manager keeps the clipboard transfer within that operation.

## Alternatives considered

**Add a read-only Agent preset for the shared session.** A preset controls the Agent's tools and prompt. It leaves the peer's authority over other sessions and owner routes unresolved.

**Give each shared session a separate HTTP listener.** A listener can limit network reachability, but a separate route stack would also have to enforce row visibility, event delivery and revocation. The existing Gateway already owns endpoint dispatch and Session projections.

## Consequences

The viewer cookie belongs to the optional local issuer. Owner management uses the authenticated Browser API through the Remote access page. The shared page displays text and receives public event cursors. Raw transcripts, attachment stores, child Sessions, workspace paths and model request headers retain their own permissions. Expanded access, including prompting under a read-only agent policy, requires a grant and enforcement in the receiving service. The experimental Liveshare relay and its additional modes remain separate integrations.

## Verification

The [TLS replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-web-remote-access.rs) exercises an actual owner and viewer, resource denial, isolated listing and event delivery, and revocation with the stream open. Rust tests cover policy removal, credential expiry, failed conditions and complete resource matching. The packaged Ethernet replay verifies the real certificate and listener alias. [Verification results](../../../tasks/rust-core-plugin-parity.md#native-read-only-session-sharing)

The [owner manager replay](../../../tasks/rust-core-plugin-parity.md#native-owner-share-manager) drives the opt-in card, clipboard, roster refresh and revocation against the native package. Its default Host check confirms the disabled card issues no sharing requests.
