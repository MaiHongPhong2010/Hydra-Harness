# Agent Note: Native Agent preset authoring

Status: implemented

Date: 2026-12-10

## Problem

Native preset authoring needs writable ownership without arbitrary Cordis execution or mutable active-Agent composition.

## Decision

The [confined store](../../../../apps/desktop-rust/src/rust_host_agent_preset_storage.rs) supports bounded copies, document opening and owned removal without overwrite. Workspace authoring requires trust; built-ins remain read-only. The [runtime owner](../../../../apps/desktop-rust/src/rust_host_agent_preset_runtime.rs) pins authored composition bytes to the live Agent. Builtin documents explicitly select registrations; authored documents are direct entry lists.

The [compiler](../../../../apps/desktop-rust/src/rust_host_composition.rs) distinguishes Host implementations from Agent consumers. Exact tool names bind to an owning module and slot, so a delegation alias cannot dispatch as an unrelated filesystem tool. Unsupported enabled configuration, provider-only Agent options and per-Agent Jobs settings produce no plan. The [adapter](../../../../apps/desktop-rust/src/rust_host_composition_runtime.rs) recompiles pinned bytes against current Host configuration each model step. It omits consumer entries owned by switched-off Host plugins before validating their configuration or bindings. Other consumers remain usable, and re-enabling the plugin restores its declared selections from the preset bytes.

Schema generation and execution use one captured consumer configuration. Global model credentials remain live. Web provider configuration stays Host-owned while its tool-consumer settings are captured. Deferred MCP/WASM tools require explicit consumer selection and loading; discovery, schemas and dispatch share that selection. Host WASM policy hooks remain active. Selected tools still obey session permissions and runtime availability. Skill tools have their own consumer, independent of local versus imported discovery.

The [copy-only authoring](../../implemented/simplification/2026-08-08-copy-only-preset-authoring.md) and [per-session composition](../../implemented/architecture/2026-08-03-per-session-agent-presets.md) decisions retain canonical authority.

## Alternatives considered

**Modify built-ins.** This loses a recovery source. **Reload authored files for every call.** Edits could change an active Agent unexpectedly. **Bind only a tool name.** An alias could select the wrong implementation.

## Verification

The [public RPC/model fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-authored-agent-presets.rs) pass for complete asset copies, trust, collisions, private files, removal and live pinning across edits and later turns. The actual authored-preset transcript is recorded and replayed. Global and workspace list/read calls accept the real Settings target's extra layer field while preserving known-field validation and trust checks. The [scoped fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-scoped-composition.rs) replay opposite Todo policies and a tool-free conversation across restart. The [external fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-scoped-external.rs) proves one Agent cannot discover, load or dispatch another Agent's MCP capability.

## Consequences

Owned native consumers and the explicitly supported canonical adapters execute. Unsupported expressions, service isolation/interception and undeclared providers are refused. The pin is live-owned, not a durable complete composition snapshot. Restart resolves current files. Imported Host activation remains separate from selecting a supported Agent preset.
