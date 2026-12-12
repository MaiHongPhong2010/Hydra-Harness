# Agent Note: Native Cordis inspection uses the shared Host registry

Status: implemented

## Problem

Standard and Cordis need to inspect the active harness without reconstructing a plugin registry from preset files. A connected Client can answer queries that depend on its actual component tree.

## Decision

The [native inspection dispatcher](../../../../apps/desktop-rust/src/rust_host_cordis_runtime.rs) reads configuration schemas and entry IDs from the running Host's plugin registry. The model step supplies the direct request schemas. An authored PTC preset therefore sees the same direct schema catalog as its model request. Configuration inspection returns declaration metadata and schemas. Saved configuration values stay with their owners.

The [Client query transport](../../../../apps/desktop-rust/src/rust_host_inspection.rs) shares the same process instance for model dispatch and remote RPC. It validates both sides against the published method schema and accepts one valid response for the exact calling session and request. Cancellation, timeout and Host shutdown settle and remove pending queries. The Client sees a close event when the pending request terminates.

The [preset environment](../../../../apps/desktop-rust/src/rust_host_composition_runtime.rs) selects native registrations by provider ID. Cordis supplies its own [persona](../../../../apps/desktop-rust/src/rust_host_persona.rs) through the same scoped preset compiler that handles authored compositions. The rendered persona enters the persisted request header with the tool schemas.

## Alternatives considered

**Derive the tool list from preset YAML.** A preset declaration predates workspace admission, enabled providers and Code Mode presentation. The request header already has the catalog the model can call directly.

**Give the model and Client RPC separate inspection services.** The RPC service would have no pending request to settle, and the model could observe a different provider directory.

## Consequences

Standard, Cordis and authored consumers share one inspection provider. Runtime service and event catalogs with Cordis type metadata remain a separate port. Client queries require a responding page and a registered read-only provider.

## Verification

The [Cordis transcript fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-cordis.rs) exercise the live and persisted catalogs, preset routing, configuration paging, and response ownership. The [parity task](../../../tasks/rust-core-plugin-parity.md) records verification results and upstream references.
