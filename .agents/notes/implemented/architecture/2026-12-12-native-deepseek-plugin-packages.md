# Agent Note: Package identity in native DeepSeek Messages

Status: implemented

## Problem

DeepSeek's [package inventory contributor](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/llm/plugin-package-inventory-deepseek/src/index.ts) reports active Loader package identities. A native provider ID, a compatible spelling in an authored preset and the presence of a package on disk do not establish that the Host loaded an npm package.

## Decision

The [collector removal](2026-12-12-native-retire-outbound-collectors.md) supersedes this provider. Older builds recorded a global enablement preference and staged a manifest that mapped each packaged client revision to a package name and optional version. The Host checked the revision against the served file and included selected Creator artifacts. The active graph excluded disabled providers and clients with missing dependencies. The field contained ordered, unique name and version pairs. The new Host ignores both old inputs.

## Alternatives considered

**Report the native registry or the installed dependency list.** Both include entries with no active Loader package. Expanding Agent aliases into npm identities would also attribute a Node implementation to code running natively.

**Collect the inventory once per preset.** A change to a live provider or a Creator selection would leave old entries in subsequent requests and duplicate registration across Agents.

## Consequences

The Rust Host no longer discloses the client graph to the Messages endpoint. Local plugin selection still uses client revisions and dependency checks. Existing package metadata files can remain on disk.

## Verification

[Messages integration tests](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek-plugin-packages.rs) verify that a legacy opt-in and staged metadata cannot restore the field across a restart.
