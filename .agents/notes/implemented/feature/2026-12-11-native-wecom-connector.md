# Agent Note: Register the WeCom connector in the native CLI account Host

Status: implemented

## Problem

Both WeCom authorization states can return exit code zero. A successful binding command still requires a second status check. The vendor plugin also waits for its guides before giving an Agent the CLI path. [DeepSeek WeCom operation](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/connector/wecom/src/account.ts)

## Decision

The existing `hydra-native:cli-accounts` registration owns the WeCom adapter. Private Host settings select the installed executable and an optional local guide override. The DeepSeek Host declaration resolves to the same WeCom configuration, and duplicate registrations fail composition. The adapter uses the managed process owner, forwards only standalone authorization links from stdout, clears the link at the next stage, and applies the shared authorization domain policy. The Host reports the observed bot ID and requires explicit confirmation before replacing a connected bot.

The Host fetches the fixed upstream guide archive when enabled with no local override. It bounds reads and verifies the digest over sorted kept paths, lengths and contents. Only verified guides and their license are published atomically. A shared preparation owner avoids duplicate downloads, and cancel or shutdown waits for in-flight work. The WeCom skill and its recorded CLI context depend on the same ready state.

## Alternatives considered

**Map CLI exit codes to account states.** Both states can return zero, and a binding can finish without authorization. A typed adapter reads the status and confirms it after binding.

**Expose the guide cache through general workspace file access.** Guide reads only require a confined path rooted in the registered skill resources. A scoped read through the existing skill tool leaves workspace grants under their existing owner.

## Consequences

WeCom uses the CLI's existing local credentials. The Host can honor an installed official CLI without a Node runtime. Shipping vendor executable artifacts and registering connectors dynamically from installable extensions require separate integration. The guide reader handles text resources up to the existing native skill limit. Larger helpers remain files in their verified directory and are subject to normal shell permissions. [WeCom profile configuration](../../../../apps/desktop-rust/README.md#wecom-connector)

## Verification

The [assembled fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-wecom.rs) uses a native CLI double to exercise both status results, binding, cancellation, replacement confirmation and the logged skill context. The [guide tests](../../../../apps/desktop-rust/src/rust_host_wecom_guides.rs) validate cache publication and the exact upstream digest. The [existing client package](../../../../packages/client/ui-connector-account/README.md) tests the replacement confirmation and operation stages.
