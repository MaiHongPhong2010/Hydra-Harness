# Agent Note: Shared GPU frames in the Windows shell

Status: implemented

## Problem

A native producer needs to know when the renderer has finished reading each frame. Receipt of frame metadata alone does not establish that the compositor released the texture. Preset changes must also preserve the current producer's exclusive claim.

## Decision

One [Host service](../../../../apps/desktop-rust/src/rust_host_shared_texture.rs) owns the claim and tracks frame delivery and settlement. Only the authenticated supervisor pipe carries the random resource name. The [Windows shell](../../../../apps/desktop-rust/src/shared_texture.rs) opens that resource on the selected D3D11 adapter and copies it into a WebView2 texture. The main document receives a borrowed video frame and metadata. Losing the document, device or pipe invalidates outstanding work.

The shell starts the media track when the first submission arrives. WebView2 resolves the track promise after the first presentation, so the native start callback schedules that presentation. A single pending video read keeps metadata paired with its frame. The receiver waits for the original COM texture to become available after the consumer releases its lease.

## Alternatives considered

**Match timestamps across processes.** WebView2 assigns its own media timestamps. Comparing them with the native submission timestamps cannot establish frame identity.

**Mount a producer per preset.** Multiple producers would contend for the same renderer and could retain handles beyond the lifetime of their document.

## Consequences

Presentation requires the experimental WebView2 texture stream and compatible Windows hardware. The native Rust sink accepts NV12. The service has no macOS IOSurface path or Electron addon ABI. A slow consumer can hold up later frames until they expire. The Host keeps per-frame delivery and completion results separate.

## Verification

The [Windows smoke](../../../../apps/desktop-rust/src/shared_texture_smoke.js) pairs rendered pixels with the [producer's receipts](../../../../apps/desktop-rust/src/rust_host_shared_texture_smoke.rs). The [comparison log](../../../tasks/rust-core-plugin-parity.md) records the tested package and registry combinations.
