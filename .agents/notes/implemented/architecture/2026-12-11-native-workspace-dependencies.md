# Agent Note: Keep workspace dependency preparation on the native Host

Status: implemented

## Problem

[DeepSeek's workspace dependency tool](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/skill/tool-workspace-dependencies/README.md) resolves a deployment's bundled script runtime. The Agent can choose the interpreter explicitly and inspect recorded library versions. An Agent preset or workspace setting can supply tools from a different scope, so it cannot also choose the Host's runtime source or installation directory.

## Decision

One native provider owns the configured carrier and its preparation. The Host reads the source and optional install directory from its launcher environment. An Agent composition selects the provider's empty-argument tool. The compiler resolves the DeepSeek package alias to the same registration and rejects duplicate selections.

The Host validates platform, architecture, manifest and declared entries. It uses the carrier in place or stages a copy beside the dedicated install directory. The installer validates the copy before publishing it and uses a sibling lock to serialize preparations targeting the same directory. A previous complete installation is retained during replacement and can be restored after an interrupted publish. Failing preparation leaves the query retryable. Success is shared across Agent presets for the lifetime of the Host.

## Alternatives considered

**Discover interpreters via the Agent's shell.** Discovery would return the ambient environment instead of the carrier and its declared library versions.

**Let each preset prepare a runtime.** That would let preset authors choose Host installation paths and repeat validation or copying for the same payload.

## Consequences

Rust Desktop requires a separately supplied carrier. The tool returns recorded versions and paths. Existing session policy governs use of those interpreters through the Agent's tools.

## Verification

The [native HTTP scenarios](../../../../apps/desktop-rust/tests/fixtures/rust-host-workspace-dependencies.rs) exercise catalog visibility with and without a carrier, direct and Code Mode calls, the authored alias, duplicate rejection, recorded output, install failure and retry. The installer tests inspect filesystem reuse, restoration and failure behavior.
