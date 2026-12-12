# Agent Note: Native session search and deletion

Status: implemented

Date: 2026-12-10

## Problem

The Rust Host needs content search and permanent deletion without races with owned work.

## Decision

The [query owner](../../../../apps/desktop-rust/src/rust_host_session_queries.rs) scans captured, selected visible messages with bounded output and cancellation. The [mutation owner](../../../../apps/desktop-rust/src/rust_host_session_management.rs) serializes deletion, rejects busy/subagent-owned targets, drains owners and removes conversation descendants and registry references.

The canonical [search](../../implemented/feature/2026-07-27-web-session-search.md), [opt-in deployment](../../implemented/architecture/2026-08-13-session-content-search-opt-in.md) and [deletion](../../implemented/feature/2026-09-16-session-delete.md) decisions remain independent authorities.

## Alternatives considered

**Hide rows only.** Retained logs would expose them again. **Add an index.** Native search instead scans authoritative logs.

## Verification

The [assembled fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-session-management.rs) pass on Windows, including literal phrases, restart, workspace/archive removal, hard-link refusal and junction isolation. The actual management transcript is recorded and replayed. Shared deletion uses the [Windows unlink policy](../bug-fix/2026-12-10-windows-recursive-unlink.md); lifecycle fences remain independent of namespace removal.

## Consequences

NFD normalization approximates SQLite `unicode61`; matching and ranking parity are incomplete. There is no persistent index, and large-corpus performance and canonical deployment-default alignment remain unproven.
