# Task: Native HTML Preview and delivery checks

Status: completed
Updated: 2026-12-13

## Objective

Review each external script before execution in Windows Hydra Preview and give the Agent a chance to repair broken HTML before declaring it.

## Scope and decisions

Use the native deliverables consumer, shared resource policy and private Desktop pipe. Keep local paths confined and serve the exact bytes approved by the Agent for the current document. Preserve Browser permission decisions and other active sessions.

## Completed

- [x] Reproduced a blocked Three.js script in Edge using the installed Desktop policy. Verified the original URL returns the library.
- [x] Inspected Desktop Preview, Host composition and file delivery. Located compatible Windows Cargo caches on E:.

- [x] Verified Host delivery, active and inactive Browser paths, startup rendering, cancellation and replay.
- [x] Packaged both native executables and 54 web client bundles. Verified the installed pair, backup and both shortcuts.

## Script review follow-up

- [x] Replace CDN trust with per-file inspection and an Agent decision.
- [x] Verify review, refusal and changed documents in tests and packaged WebView2.
- [x] Update the installed pair with a separate rollback directory.

## Current state

Verified the Windows upgrade, retained the previous installation for rollback and checked both shortcuts. The original HTML is unchanged. A document-specific review pins Three.js 0.160.0 after comparing the CDN response with the SHA-512 verified npm archive.

## Verification

All 25 focused release checks and 28 documentation gates passed. The keyless Host fixture covers Standard, Cordis and Code Mode. Isolated WebView2 tests used a loopback model and real HTTPS responses. They covered inspection, wrong digest, denial, uncertainty, a page change between steps, a second disallowed URL on the same origin, two approved libraries, ES modules, disabled Browser access, a blank canvas and the original WebGL page. The first two-library test had no visible content and correctly failed the startup check. Adding visible output exercised both libraries successfully. A blocked Browser removes the tool before execution, which the permission test now checks.

The staged and installed packages returned HTTP 200 and shut down cleanly. Both executable hashes, the backup and both shortcuts were checked. The installed package restarted with the isolated receipt profile. Literal counts do not certify a script, and no live model judgment was tested. The checker observes startup only.
