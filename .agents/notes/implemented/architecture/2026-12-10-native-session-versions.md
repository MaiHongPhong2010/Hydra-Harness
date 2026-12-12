# Agent Note: Native session versions and fork workspaces

Status: implemented

Date: 2026-12-10

## Problem

Prompt revisions need reproducible transcript selection, while forks need distinct identity and predictable filesystem ownership.

## Decision

The [coordinator](../../../../apps/desktop-rust/src/rust_host_session_versions.rs) serializes fork, revision and selection with idempotent admission. [Preparation](../../../../apps/desktop-rust/src/rust_host_session_branches.rs) validates completed-turn prefixes and bounded references. Revisions retain one log; ordinary forks create another session.

The [worktree owner](../../../../apps/desktop-rust/src/rust_host_session_worktrees.rs) copies bounded uncommitted data into a distinct Git checkout, checking source stability. Canonical [versions](../../implemented/architecture/2026-10-03-session-local-prompt-versions.md) and [fork actions](../../implemented/feature/2026-07-27-web-session-fork-actions.md) retain independent authority.

## Alternatives considered

**Clone every edit.** It duplicates prefixes and identity. **Inject every version.** It mixes mutually exclusive histories.

## Verification

Eight [public RPC fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-session-versions.rs) pass for immutable selection, images, retry/restart, Goal cancellation, inherited titles and actual child file/Shell/Review effects. The versions transcript matches its authored expected values. The extracted headless UI also selects a real fork, displays its distinct cwd and verifies child-only Review changes.

## Consequences

Git copying flattens staged and unstaged changes into the child working tree; index identity is not preserved. Clean tracked files follow Git checkout settings; arbitrary filter/EOL parity is unproven. Non-Git forks share the canonical cwd. Historical transcript selection does not undo external effects. Native Desktop Files/Terminal selection retains separate UI acceptance.
