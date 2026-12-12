# Agent Note: Sync Rust Host publications through readable directory descriptors

Status: implemented

## Problem

On Linux, cap-std can open a directory for path resolution with `O_PATH`. Cloning that descriptor preserves its flags. A subsequent `fsync` returns `EBADF` even after the file has been written and linked or renamed into place. Attachments, workspace updates, transcripts and plugin installs could therefore report a failure after publication.

## Decision

On Unix, open `.` for reading relative to the directory already held by the Host and synchronize that file. This follows the [workspace file publisher](../../../../apps/desktop-rust/src/files.rs). Propagate failures from both operations. File synchronization still precedes publication.

## Alternatives considered

**Ignore the invalid descriptor error.** This can acknowledge an unsynchronized name after a rename or link.

**Reopen the absolute parent path.** A concurrent rename could redirect synchronization to a different directory.

## Consequences

Publication needs a readable directory and one temporary descriptor per synchronization. The directory stays anchored to the original capability across parent renames. Windows keeps its existing publication path.

## Verification

The [workspace regression](../../../../apps/desktop-rust/src/rust_host_workspace.rs) replaces the original profile path before archiving a session and reopens the moved profile to check the persisted update. The existing upload and transcript tests cover the other writes. On Linux, synchronizing the path descriptor reproduced errno 9. Reopening the same inode through `.` succeeded before and after a parent rename.
