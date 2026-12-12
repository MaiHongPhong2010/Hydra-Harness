# Agent Note: Native child agents and Agent jobs

Status: implemented

Date: 2026-12-10

## Problem

Delegated work needs independent durable sessions, parent authority and cancellation ownership while sharing the Rust model and tool runtime.

## Decision

The [registry](../../../../apps/desktop-rust/src/rust_host_subagents.rs) owns activation epochs and strict descriptors after each immutable seed. The [coordinator](../../../../apps/desktop-rust/src/rust_host_subagent_runtime.rs) uses real Chat admissions, inherited permissions and presets, scoped reports and typed child controls. Ordinary session mutations cannot control a child.

Fresh creation and cold materialization require a declared Host provider alias; resident children retain the provider accepted at activation. Delegation tool configuration is captured with the model step. The builtin composition supplies four active slots and eight admitted attempts per tree; the service itself supplies no implicit quota. Reservations include pending starts and resident continuable children. Setup failure releases active capacity but retains its charged required `subagent/admission` event in the root log. Cold resume spends active capacity only, and malformed or unavailable capped ancestry is refused. Static quota denials retain their domain code in RPC `details.subagentCode`.

[Jobs](../../../../apps/desktop-rust/src/rust_host_jobs.rs) distinguish Process and Agent backends while sharing admission, bounded output, notifications and awaited cleanup. Settlement retains one stable notice until durable parent admission is acknowledged; retries check the actual parent log before resending.

Supervised and standalone Host shutdown cancel active activities and await their terminal writes before task cleanup. Drivers release their transcript writer before awaiting idle settlement. Abrupt process termination retains separate interrupted-turn recovery.

## Alternatives considered

**Shell wrappers.** They lose child ownership and policy. **Synthetic process results.** They misrepresent Agent completion.

## Verification

The [subagent](../../../../apps/desktop-rust/tests/fixtures/rust-host-subagents.rs) and [Agent-job fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-subagent-jobs.rs) pass with real local model/tool effects, scoped reports, foreground drain, independent background work, FIFO continuation, stable settlement admission and restart. Supervised EOF persists an aborted active turn; forced-crash fixtures retain interrupted-call recovery. Recorded transcripts replay exactly. The quota transcript covers concurrent reservations, failed setup, nested contention, provider aliases and persisted creation counts after restart.

## Consequences

Persona and tool filters are rejected until enforced. Cold Hosts do not reconstruct an unadmitted prior-process notice automatically; durable child history remains inspectable. Corrupt headers still fail corpus enumeration.
