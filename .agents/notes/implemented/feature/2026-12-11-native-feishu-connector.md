# Agent Note: Bind and verify Feishu accounts in the native CLI registry

Status: implemented

## Problem

Feishu separates application linking from user authorization. The CLI reports application setup failures on stderr, authorization on stdout, and the active identity through a separate status check. Its official package can prepare a missing executable when the application starts. [Upstream Feishu account](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/connector/feishu/src/account.ts)

## Decision

The native CLI registry owns the Feishu adapter and the existing Plugins tab displays it. A typed operation selects fixed argv and validates the relevant output stream. It verifies the default account against the device authorization completion, including when the CLI reports missing scopes. The comparison uses the private identity without recording it in the account view. Application replacement and sign-out require confirmation. Active links use the shared authorization policy and operation lifecycle.

The managed installer selects a pinned Lark CLI release for the Host platform, verifies archive and executable digests, and publishes the executable and its license under the private profile cache. The startup preparation and UI checks share one installer. Calls that use a supplied `binDir` use the explicitly configured executable. The skill catalog and the required model context use the same availability check. [Lark CLI release](https://github.com/larksuite/cli/releases/tag/v1.0.100)

## Alternatives considered

**Invoke the npm package's install script.** The native package needs the executable and a license. Verified native artifacts avoid bringing a Node runtime and executable install scripts into the account operation.

**Treat the completion event as the final account.** The CLI configuration is shared with the terminal. A post-login status check confirms which identity actually owns the active account and can report the current account if verification fails.

## Consequences

Feishu uses one registration across Agent presets and shares its local CLI credentials with the terminal. Its embedded guides are exposed through a local `feishu` skill. Installable extensions still require a runtime registration lifecycle. [Feishu configuration](../../../../apps/desktop-rust/README.md#feishu-connector)

## Verification

The [assembled fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-feishu.rs) checks native argument lists and stream ownership, post-login verification, confirmations, cancellation and the model's sourced CLI context. Tests use a local executable double. The installer tests validate the publication path with the pinned public release archive.
