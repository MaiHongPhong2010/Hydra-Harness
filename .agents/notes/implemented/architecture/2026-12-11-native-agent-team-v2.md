# Agent Note: Native Agent Team v2 on the root Session log

Status: implemented

## Problem

Named subagents need one shared board that survives a turn, a Host restart and Agent preset selection. Members need checked ownership and task dependencies while retaining independent inbox delivery.

## Decision

The [board](../../../../apps/desktop-rust/src/rust_host_agent_team.rs) derives Team identity from the physical root Session header. `team/mode` records the saved Team selection. `team/task` v2 records each complete task revision under that root ID. The writer folds committed Team records into its context. Root forks use their own IDs and apply the new-root default after the inherited prefix. Conversation version selection leaves the root board intact.

The [Node experimental Team packages](2026-08-18-experimental-agent-teams-packages.md) retain their separate release exclusion. Their historical roster and mailbox entries remain readable in Rust.

The [native Team runtime](../../../../apps/desktop-rust/src/rust_host_agent_team_runtime.rs) uses the existing public subagent tree to resolve the exact caller, root and assignee. Mode changes and task mutations hold the Host disk lock through writer append. Creating and editing a task first prepares the next snapshot from the committed board. Failed writes leave the prepared snapshot unapplied. CAS compares the latest committed revision while the transaction owns the lock.

Model tools check mode when they start. Subsequent steps select permitted Team schemas from the one native provider for either direct presentation or PTC. The Web client consumes the committed board and changes mode through root Session RPC. Membership and messaging are supplied by the existing subagent runtime.

The [Team client](../../../../packages/client/ui-agent-team/README.md) uses the Session's `agentTeam` projection for mode and tasks. The connection supplies capability and committed request-use metadata for the model menu and its disable confirmation. The conversation header's Shared tasks action opens a read-only view of that projection.

## Alternatives considered

**Give every preset its own board.** An activation already has a root. Loading a different Agent plan would create a second task identity and strand assignments that refer to the shared tree.

**Keep tasks in a sidecar file.** Root log history provides the revision order and a single write barrier for the visible projection.

## Consequences

Task IDs are monotonic. Deletion retains a tombstone without consuming the active task limit. Historical roster and mailbox entries leave the native board unchanged. Corrupt Team history retains the last valid board and blocks further task operations while mode remains adjustable. Disabling Team mode preserves tasks. Task transitions and mode changes leave pending inbox work untouched.

## Verification

The [native Team fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-agent-team.rs) check shared root and child access, revision races, readiness, mode changes, replay, fork isolation and nested PTC calls. The [parity task](../../../tasks/rust-core-plugin-parity.md) records the verification results, pinned DeepSeek Agent Team sources and remaining comparisons.
