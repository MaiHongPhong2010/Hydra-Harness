# Agent Note: Windows uploads require current tab control after approval

Status: implemented

## Problem

An Agent can wait for file approval after the native Browser has validated the target. Taking over and returning that tab can preserve both its origin and document. Approval captured before takeover must expire even when those two fields still match.

## Decision

The Windows upload target reports the tab's control revision with its origin and document. The Host pins all four values before requesting approval. The native Browser checks them before opening the local file and before passing it to WebView2. A new selection after control returns resolves a fresh target.

A WSL Host approves the canonical Linux path. The trusted Windows window obtains the selected managed WSL environment. Its local worker first tries the selected distro share and verifies that the opened source handle resolves back to the approved Linux path. For a local Windows volume whose share is unavailable, one fixed shell program receives the approved path as an argument in that same distro. It reports canonical path, whole-volume DrvFs mount metadata, forward/reverse `wslpath` translations and Linux file identity. Rust verifies the mount source and root, the exact relative Windows path, and matching Linux device, inode and size through the reverse path. This supports verified custom mountpoints. A reverse path with a different Linux identity is rejected. The opened native handle must resolve to the exact verified Windows path. Unknown mappings and bind-subdirectory mounts fail closed.

Source opening, mapping and copying run on the existing native worker under one preparation deadline and cancellation owner. A pending file-count reservation is acquired before resolution and its byte charge is applied after opening. Cancellation terminates the exact owned probe process and requests synchronous source-I/O cancellation. The worker reaps its probe on every return path.

The worker copies the pinned source into a private Windows snapshot with the original filename. The closed writer's file identity and copied SHA-256 must match the reopened read-only handle and its exact native final path. Chromium receives only this native snapshot path. The running Host, tab, origin, document, control revision and current call remain required before publication and selection. Native Windows Hosts retain their existing Windows path selection.

Snapshots that may have reached CDP remain in a run-scoped store until the event loop returns after Browser views close. This includes CDP errors, cancellation after dispatch, navigation and tab closure: a page can retain a File object and submit later. Copy results that never reach publication are deleted. Byte and count reservations remain charged if deletion fails. Recovery checks exact owner markers, refuses unknown or reparse entries, preserves locked live runs and retries abandoned local snapshots.

## Alternatives considered

**Check whether control is paused when the approval arrives.** After control returns, that flag cannot distinguish the old approval from a fresh request.

**Accept a Windows path or distro from the upload request.** The model must not choose a separate native file or WSL distribution after the Host approves a Linux path. The Windows application supplies the environment. Guessing `/mnt/<drive>` mappings ignores custom mount points; launching `wslpath` synchronously blocks the Browser thread.

**Select the WSL share directly while holding a Win32 read handle.** Linux can still write and rename that source. A native local snapshot prevents Chromium from reopening changed Linux data. Deleting a snapshot at tool return or navigation breaks deferred File reads.

## Consequences

Uploads that cross a takeover require a new request. Ask, Allow, Block, and exact-origin checks continue to apply. WSL snapshots are limited to 64 MiB per file, 256 MiB and 32 entries per run. A 30-second deadline or revocation wakes the UI, requests cancellation of the owned probe and source I/O, and prevents selection. A source driver that delays cancellation can retain its private reservation until process exit and startup recovery. Source identity, length and timestamps detect changes during capture. The copy begins after approval and can observe intervening Linux changes. Mounted-volume preparation uses the existing distro shell, coreutils, `findmnt` and `wslpath`.

## Testing

The hidden Windows fixture takes over and returns the same document while an upload approval is pending, accepts the old card, and checks that the file stays unselected. A fresh approval in the same tab delivers the expected bytes to the loopback page.

The Rust path tests accept the selected distro's supported UNC aliases and preserve Linux path case. They reject another distro, server, device path and changed file; native final-path comparisons remain exact. Standalone extraction checks cover these helpers and the authority predicate without a Desktop build. The [WSL runner's upload suite](../../../../apps/desktop-rust/tests/browser-native-wsl-ownership-smoke.py), selected with `--suite upload`, requires a real hidden Windows WebView2 with its Host, scripted model, private rootfs files and upload page inside the selected distro. It shares the native Windows upload scenario and requires exact approved-path text, stale-document rejection, old-approval takeover rejection and fresh approved bytes. The Windows x64 hidden WebView2 run with Ubuntu 22.04 delivered all three expected uploads, rejected the stale input and old takeover approval and checked the source path shown in approvals. The live suite exercises the root filesystem path that the selected distro exposes to Windows.

The standalone Windows spool tests verify SHA-256, downstream reads after sealing, source replacement, denied native file and parent-directory renames, retained quota, abandoned-run recovery, live-owner preservation and explicit teardown. The live WSL root filesystem fixture replaces the original Linux path after selection and receives the original captured bytes on submission. Normal Desktop exit empties the native spool before the outer harness removes the Windows profile.

The mounted-volume unit checks cover standard and custom mountpoints, changed mount sources and Linux identity, native path mismatch, owned probe cancellation, pending-count reservations and failed source resolution. A read-only probe of an Ubuntu 22.04 D-drive fixture produced valid mount and file identity evidence. The separate hidden WebView2 fixture uses `--suite upload --upload-source mounted` to exercise the full approval flow and verify deferred source reads and cleanup on a Windows volume.
