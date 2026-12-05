# Agent Note: CEF download volume roots use the local Windows resolver

Status: implemented

## Problem

WSL Browser settings can arrive at the Windows Host with a volume GUID download directory. Node's native and promise realpath operations reject the volume root with EISDIR on Windows, before the download can request approval. Resolving the complete destination instead requires it to exist and cannot support a new download directory.

## Decision

All CEF settings paths resolve only a strictly parsed volume GUID root through the existing authenticated local Desktop transport. The Rust action uses std::fs::canonicalize, accepts only a conventional DOS drive spelling, and checks that its mount point and the requested root have the same canonical volume identity. Querying both identities accommodates volumes with several GUID aliases. A changed or unresolved mapping fails. It creates no directories and never opens a destination suffix. The Host preserves that suffix unchanged and rejects components whose conventional DOS interpretation would change the named path. Ordinary drive and UNC settings retain their existing path.

The dedicated local request/result names keep this metadata exchange separate from generic Host replies, which the WSL relay translates and forwards to Linux. A bounded caller lifetime releases the reply listener on abort. Download approvals and completed-file translation remain on their existing paths; a failed conversion has no fallback destination.

## Alternatives considered

**Resolve the complete destination or its existing ancestor in Node.** An absent top-level destination still reaches the failing volume root. Creating it to make resolution succeed would add filesystem effects before download approval.

**Use Node realpath on the root or append a dot.** Both native and promise variants reject the root in the observed Windows runtime; adding a dot has the same failure. The Rust standard-library implementation resolves it without another executable or dependency.

**Return the root through the generic native-request result.** With WSL selected, that reply is translated to a Linux path and sent to the remote Host. The Windows Browser controller requires a local DOS root.

**Assume a drive letter or retain an unsupported device spelling.** Either can select a different destination or defer an unresolvable mapping into CEF. The resolver accepts only the verified DOS mount of the requested volume.

## Consequences

The matching Desktop, Host and native-command bridge must ship together. A volume without a resolvable DOS mount fails configuration rather than selecting a default. The roundtrip checks identity during conversion; it is not a lease preventing a later administrator mount change. The action does not inspect directory contents, alter OS mounts or change filesystem permissions. The broader [CEF lab proposal](../../proposed/architecture/2026-12-03-cef-browser-lab.md) retains ownership of WSL transport and tab/session behavior.

## Verification

The converter regression first reproduces EISDIR, then verifies that only the root reaches the native callback and an uncreated Unicode suffix remains unchanged. Windows-specific negatives cover changed DOS interpretation, malformed roots and native lookup failure. Bridge tests keep local and generic replies distinct and verify abort/error cleanup. A real Windows Rust test resolves the current volume, compares GUID and drive spellings of its owned directory and leaves the requested missing suffix uncreated; grammar and roundtrip tests reject invalid roots and changed volume identities. Full matched Windows/WSL application acceptance remains a release requirement.

Rust documents its [Windows canonical path spelling](https://doc.rust-lang.org/std/fs/fn.canonicalize.html). Windows documents [volume identity lookup for a DOS mount point](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-getvolumenameforvolumemountpointw).
