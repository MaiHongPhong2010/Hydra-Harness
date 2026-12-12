# Agent Note: Host-owned native Schedule tasks

Status: implemented

## Problem

Timed tasks need to deliver even when their conversation is cold. The Host must preserve the next occurrence, destination identity and receipt across restarts. Standard and PTC both require the same task management operations.

## Decision

The [Schedule store](../../../../apps/desktop-rust/src/rust_host_schedule_store.rs) holds version 2 tasks in `storages/schedule.json`. It accepts compatible version 1 Host-domain rows without rewriting storage on open. The next UTC occurrence remains authoritative across clock and time-zone changes. The [timing evaluator](../../../../apps/desktop-rust/src/rust_host_schedule_timing.rs) evaluates calendar rules with the earlier instant in an overlap and skips gaps.

The [Host runtime](../../../../apps/desktop-rust/src/rust_host_schedule_runtime.rs) serializes timer scans, edits and deliveries through one queue. Each reused task holds its slot for the target's activity, and due recurring tasks for one existing conversation share an inbox message. The Host saves a fresh destination reservation before creating the conversation. A later attempt reuses that identity. Save errors that can leave the on-disk state uncertain close Schedule until the next Host start.

The Host commits the inbox message before the task receipt. Inbox recovery wakes the persisted message by identity when the last receipt still names queued work. The delivery window and per-task retention limit control how many receipts the store retains. The native profile allows up to 64 MiB for the Schedule domain.

## Alternatives considered

**Use the conversation event log as the timer's source.** [The legacy Node overlay](../../../../packages/schedule/schedule/README.md) binds the timer to a live Agent. Scanning conversation logs would couple cold delivery, global edits and timing migrations to conversation activation. Historical `schedule/change` records stay inert in the native Host.

**Record the receipt before enqueueing.** A Host crash between those writes could permanently consume a timed occurrence. Inbox-first delivery may repeat after a crash before the receipt is committed.

## Consequences

Delivery acknowledges a durable inbox write. Agent output and billing remain part of the target conversation. Native Web packages expose a task manager dialog. The source-observation submission service and upstream dedicated Schedule navigation are separate integration work.

## Verification

The [native HTTP fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-schedule.rs) exercise the tools, due delivery across restart, reusable and per-run destinations, and admission while a conversation runs. The [parity task](../../../tasks/rust-core-plugin-parity.md) records release and UI evidence.
