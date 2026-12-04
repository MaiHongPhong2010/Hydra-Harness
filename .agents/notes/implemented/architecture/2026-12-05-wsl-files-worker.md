# Agent Note: Confined Linux Files worker for Windows WSL sessions

Status: implemented

## Problem

WSL's Windows share rejects `FileIdInfo` and Windows security descriptors. The supported 64-bit file index permits reading, but replacing a saved file through the Windows backend cannot preserve its Unix permissions. Ignoring the descriptor failure can change a private file's mode. Writing in place also loses atomic replacement.

## Decision

The GUI-independent `hydra-files-worker` binary compiles the same Rust `WorkspaceFiles` implementation used on Unix Desktop. Its request enum and core operation dispatch are shared with Desktop. Linux traverses directories with no-follow handles, checks stale versions, uses exclusive rename and atomically saves through a temporary file with the source's Unix mode. Windows Desktop serializes mutations before launching the helper in its owned WSL distribution.

The Desktop captures `HYDRA_DESKTOP_WSL_FILES_WORKER` from its process environment at WSL startup. It accepts an absolute Linux path without traversal. Browser pages, renderer requests and model tools cannot set it. The operator owns trust in that executable. One process handles one stdin request with protocol `hydra-files/1`, an authoritative Host workspace root and a structured operation. Input and output are limited to 8 MiB. The Windows client bounds stderr, applies a 15-second timeout, and terminates and waits for the owned process on transport failure. Replies must carry the same protocol and an explicit success or error. Missing helpers fail with setup instructions.

Open in System App, Reveal and Format retain their Windows integration through the selected distro's share. The helper does not execute those actions. Its feature does not enable Tauri, GTK or WebKit. This replaces the Files execution choice in the [Rust shell preview](2026-11-29-rust-desktop-shell-preview.md); that note continues to own Host startup, windows and environment selection.

## Alternatives considered

Skipping Windows access-list copying changes Linux file modes. In-place writes lose the original file if interrupted. A Node helper based on checking paths before an operation would weaken handle-relative confinement. Launching the Linux Desktop executable as a worker would require GUI libraries inside WSL. The dedicated binary reuses the existing Unix implementation without those dependencies.

## Consequences

WSL file mutations use Linux filesystem semantics and a separate short-lived process. The explicit executable is a trusted operator configuration, not a signed artifact verification mechanism. Linux desktop archives include the helper and run its non-GUI fixture before archiving. Windows archives do not yet include a Linux companion; packaged Windows/WSL acceptance remains open. A configured helper is required for WSL Files, while Terminal and chat retain their existing launch requirements.

## Testing

The non-GUI worker fixture performs real operations against a disposable Linux workspace. It verifies atomic text saves, mode 640, BOM and CRLF retention, stale-save rejection, rename/move collisions, deletion without following an outside symlink, root replacement, malformed requests and frame limits. The Windows client fixture exercises discovery and the actual Rust stdio transport through WSL. Both fixtures preserve an outside sentinel and use no Host profile or account.
