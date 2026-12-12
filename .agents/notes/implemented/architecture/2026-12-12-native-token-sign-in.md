# Agent Note: Reuse the HTTPS Host launch credential for Token sign-in

Status: implemented

## Problem

DeepSeek allows a signed-in owner to retrieve the current Host launch link and an anonymous browser to sign in with either that link or its Token. The link remains useful across recipients until the Host restarts. [DeepSeek Token authentication](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/client/remote-connection/README.md#authentication-and-failures)

## Decision

The native HTTPS management page reads the advertised origin separately. It requests the private URL only when the owner chooses to copy it. Web Auth checks the signed Browser grant against current records under its mutation lock before sharing the existing process credential for the advertised origin. Each direct link exchange or form submission uses the existing Browser cookie issuer.

The copy operation preserves the Host's advertised spelling, including an explicit port. The anonymous form accepts the canonical Token or a launch URL for the current browser-normalized HTTPS origin. It requires the literal root path and single Token parameter. It submits the Token in the body of a same-origin request and opens the clean root when Web Auth sets the cookie. The direct launch link redirects to the clean root after its own exchange.

## Alternatives considered

**Issue a separate reusable credential for the settings card.** A second credential would introduce another issuance and rotation lifecycle. The Host already owns a launch credential with the required process lifetime.

**Navigate to a generated query URL after form submission.** A same-origin POST keeps the pasted credential out of the form's navigation history while preserving the direct-link entry point.

## Consequences

The copied link grants full owner access until restart. Each independently issued browser login has its own sign-out. The one-time QR issuer and owner-approved pairing retain their own credential lifecycles. [Token sign-in links](../../../../apps/desktop-rust/README.md#token-sign-in-links)

## Verification

The [native HTTPS replay](../../../../apps/desktop-rust/tests/fixtures/rust-host-web-tls.rs) exercises owner link retrieval, anonymous form admission, independent Browser cookies, and process Token rotation on the same authority. The isolated browser check exercises the authenticated settings card, the actual clipboard and both form inputs. [Verification results](../../../tasks/rust-core-plugin-parity.md#native-https-token-sign-in)
