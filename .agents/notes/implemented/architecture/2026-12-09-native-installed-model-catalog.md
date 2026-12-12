# Agent Note: Embedded model metadata for the native Host

Status: implemented

## Problem

Saved provider declarations rely on installed model metadata. Requiring every native deployment to restate API names, endpoints, modalities and reasoning levels changes those declarations and leaves corrected model metadata disconnected from its source. Looking up npm packages at runtime retains an installation dependency after the Host becomes native. Treating a catalog output capability as a configured request cap also changes requests that previously omitted that optional field.

## Decision

The native Host embeds a deterministic JSON projection of the pinned pi-ai model data. The development-only [generator](../../../../scripts/gen-native-model-catalog.ts) preserves the complete source records and version. Its check runs in `doc-sync` and rejects stale bytes. Cargo embeds the artifact directly; runtime lookup uses an immutable process-wide value and requires neither Node nor an npm installation. The source remains covered by the repository [third-party notices](../../../../THIRD_PARTY_NOTICES.md).

The [native resolver](../../../../apps/desktop-rust/src/rust_host_model_defaults.rs) merges configured entries over installed fields. An absent or empty model list serves the installed models; `modelOverrides` customizes existing IDs without renaming them or mixing with a replacement list. API overrides reset vendor compatibility inheritance. Capacity and modality fallbacks remain deployment settings. Only an explicit model output cap becomes an optional request cap; required-cap APIs use resolved capacity. Invalid settings fail before publication.

Installed compatibility constraints follow the model into the native request mapper. Completions controls cover DeepSeek thinking, store and usage fields, cap naming, developer messages and tool-history adaptation. Native request headers record the effective controls without credentials. Plain assistant reasoning is reconstructed from durable content for the same provider and model, including after restart. Unknown compatibility constraints and model headers fail resolution. Installed flags permitting optional strict, cache, grammar and hosted-tool features do not activate features the native request does not use.

## Alternatives considered

**Load npm data at runtime.** This couples startup and packaging to Node's package layout. A checked artifact moves that dependency to development and makes installed native binaries self-contained.

**Maintain a second handwritten catalog.** Provider aliases, capacities and reasoning spellings drift independently. The pinned source data already owns those facts; a deterministic projection and executed drift check preserve that ownership.

**Copy a catalog capacity into every request.** Capability metadata describes a model's ceiling. An optional output cap changes generation behavior and belongs to explicit model configuration or a caller request.

**Ignore vendor constraints while importing their model names.** This makes a provider appear ready while sending a request its endpoint cannot interpret. Unsupported constraints fail visibly rather than being discarded.

## Consequences

Reference-only provider declarations and targeted overrides can use native transports without a replacement catalog. The snapshot remains tied to the installed package version and is refreshed during dependency updates. The [native credential selector](2026-12-09-native-provider-authentication.md) consumes explicit references, stored API keys and standard ambient discovery. Account-based authentication, additional protocols and remaining compatibility controls need their own native implementations. The [Cordis catalog decision](2026-08-03-pi-ai-declared-provider-catalog.md) still owns its provider factories, auth and broader protocol support. [Native reasoning](2026-12-09-native-reasoning-defaults.md) continues to own level resolution, budgets and default-origin recovery.

## Verification

The [Headless fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-model-catalog.rs) exercises real provider inheritance, override rejection without file changes, required and optional output caps, a file tool turn and native SDK restart. The [Completions history snapshot](../../../../apps/desktop-rust/tests/snapshots/native-completions-compat.json) pins role, tool-result, cap and reasoning conversions. Its [transcript snapshot](../../../../apps/desktop-rust/tests/snapshots/native-installed-catalog.json) pins resolved control metadata and visible output. Local model fixtures prove native dispatch; they do not establish real-provider or account acceptance.
