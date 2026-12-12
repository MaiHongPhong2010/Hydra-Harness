# Agent Note: Share Ralph, language navigation and research limits across native presets

Status: implemented

## Problem

Hydra Node presets select [Ralph](../../../../packages/workflow/tool-ralph/README.md) and [language navigation](../../../../packages/lsp/tool-lsp/README.md). A [research policy](../../../../packages/guard/research-policy/README.md) covers the whole delegation tree. Defining these features separately for each model adapter or tool presentation would allow duplicate registrations and inconsistent limits.

## Decision

Register each feature once in the [Host registry](../../../../apps/desktop-rust/src/rust_host_native_plugins.rs). The [preset compiler](../../../../apps/desktop-rust/src/rust_host_composition.rs) maps native and legacy tool names to the same registrations and checks their dependencies. Research limits belong to the Host so an authored preset cannot override the parent budget.

Run [Ralph](../../../../apps/desktop-rust/src/rust_host_ralph.rs) through the existing Workflow executor. Only a fresh spawn provider may start a round. A fixed script validates the handoff before admitting the next round. The parent sees the final worker report and must assess its evidence.

Use an explicit Host executable for [language navigation](../../../../apps/desktop-rust/src/rust_host_lsp.rs). Each query owns its [stdio process](../../../../apps/desktop-rust/src/rust_host_lsp_stdio.rs), source snapshot and cleanup. A preset may configure output and timeout limits. It cannot choose an executable.

Admit Web and Browser tools in the shared [dispatch path](../../../../apps/desktop-rust/src/rust_host_chat.rs). Check the root transcript and append the charge under the same disk lock. The append precedes the operation so concurrent siblings cannot both spend the last call. A new root starts a fresh budget. Replay excludes charges inherited in its seed.

## Alternatives considered

**Run a persistent language server for every project.** This needs document synchronization, project trust checks and ownership across session shutdown. Query-scoped execution keeps the current workspace read authoritative.

**Count provider HTTP requests.** A single search can make multiple requests. This would miss browser actions and charge administrative probes.

## Consequences

Starting a server on each query trades indexing latency for independent lifetimes. A trusted server still runs with the user's OS access. Research charges survive a provider switch and failed attempts. They contain counts and ownership. The normal tool transcript retains the arguments.

## Verification

The [Ralph fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-ralph.rs) checks fresh child history and terminal reports. The [LSP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-lsp.rs) exercises the stdio lifecycle, workspace access and Code Mode. The [research fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-research.rs) exercises admission, restart and a child sharing the parent budget. The [task record](../../../tasks/rust-core-plugin-parity.md#native-ralph-language-navigation-and-research-limits) tracks executed checks.
