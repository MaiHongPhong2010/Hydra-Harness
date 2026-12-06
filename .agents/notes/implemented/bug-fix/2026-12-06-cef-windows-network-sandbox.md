# Agent Note: Run the CEF Network Service in a Windows AppContainer

Status: implemented

## Problem

The packaged CEF worker started restricted renderers and an unrestricted Network Service on Windows x64. Enabling the Chromium Network Service sandbox alone caused the process to fall back to an unrestricted token when Windows denied access to the extracted runtime files. Chromium records that launch failure in the Browser profile for the current milestone.

## Decision

The CEF broker grants the restricted AppContainer group read and execute access to its public runtime assets before Chromium initializes. The worker enables `NetworkServiceSandbox` while preserving other Chromium features. If it repairs the runtime permissions, the next Chromium initialization may retry the sandbox for an existing profile with a recorded failure.

## Alternatives considered

**Grant inherited permissions to the entire installation.** A development installation can include unrelated files alongside the CEF assets. Direct access grants cover the runtime and its resource directories while keeping the Chromium profile separate.

## Consequences

The worker adds permissions only when the runtime needs them. A runtime on a read-only installation needs the appropriate permissions before launch. Chromium still owns the decision to persist future network process launch failures.

## Verification

The Windows acceptance reads primary process tokens for the extracted app, navigates to a localhost fixture and a public HTTPS site, and checks an existing CEF profile after a previously recorded sandbox launch failure. The Browser subagent uses the same selected tab through the real Hydra Desktop Host. The [installed WSL transfer smoke](../../../../packages/experimental/browser-lab/README.md#session-isolation-and-approval-checks) reads the Network Service primary token after completing a Linux download. A successful transfer can also occur after a sandbox fallback.
