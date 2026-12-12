# Agent Note: Windows recursive unlink with open readers

Status: implemented

Date: 2026-12-10

## Problem

Classic Windows deletion can leave a child in its parent's directory list while another handle references that name. Removing the parent then fails with OS145. A retained final-path transcript writer or unread snapshot reproduces this in an isolated control; consumed snapshots do not.

## Decision

Handle-relative removal uses `FileDispositionInfoEx` with `DELETE | POSIX_SEMANTICS`, closing each deletion handle before its parent. No-follow traversal, ACL checks and read-only refusal remain enforced. Unsupported filesystems or operating systems return their error. Removal has no waits or retries.

The chat driver releases its writer before awaiting settlement after idle. Namespace removal does not replace lifecycle fences, awaited jobs or writer retirement.

Microsoft documents [POSIX disposition](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntddk/ns-ntddk-_file_disposition_information_ex) and [classic close behavior](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fsa/d142c93a-72bc-4b05-9d96-8e00371c3308). Use Windows10 1709 or later as the conservative EX baseline; filesystem support remains required.

## Alternatives considered

**Retry directory removal.** Timing cannot establish ownership. **Ignore read-only attributes.** That changes operator permissions unnecessarily. **Follow reparse targets.** That can delete outside the owned tree.

## Verification

Two shared-files regression tests pass for retained-reader access after recursive namespace removal and read-only refusal. Actual Host session deletion passes busy/hard-link refusal, restart, registry cleanup and junction isolation. The isolated POSIX control also preserves an existing transcript snapshot and the external junction sentinel.

## Consequences

Existing readers may retain data until they close; unlink does not prove storage reclamation. The particular transient owner in the Host failure has not been identified.
