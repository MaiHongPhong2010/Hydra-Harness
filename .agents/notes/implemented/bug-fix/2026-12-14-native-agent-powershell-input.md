# Agent Note: Keep the persistent agent shell independent of PSReadLine

Status: implemented

## Problem

The Windows Minimal agent sends complete commands over ConPTY. An interactive PowerShell session can load PSReadLine even with profiles disabled. The editor redraws the input, tries to persist the command in the user's history and can display access errors under a restricted token. The first restricted command intermittently failed to return within the native HTTP test deadline on Windows x64 and ARM64.

## Decision

The [persistent agent shell](../../../../apps/desktop-rust/src/host_shell.rs) combines `-NonInteractive` with `-NoExit` on Windows. PowerShell keeps the session alive without the line editor. The separate [user terminal](../../../../apps/desktop-rust/src/terminal.rs) retains interactive input. The [existing command reader](2026-12-12-native-persistent-shell-conpty-start-framing.md) still verifies private markers and status.

## Alternatives considered

A longer timeout would still allow history writes and terminal redraws. Expanding the accepted control sequences would make the reader responsible for more editor behavior. Removing PSReadLine in the first command would require the editor to process that command.

## Consequences

PowerShell commands that request interactive input can fail immediately. The agent supplies complete commands and has no channel for answering these prompts. Working directory, environment, functions, process ownership and permission checks survive across calls.

## Verification

The [Minimal HTTP test](../../../../apps/desktop-rust/tests/fixtures/rust-host-minimal.rs) checks PSReadLine absence, denied writes and reuse of the original process under both restricted policies. The unrestricted session exercises retained state, permission changes, independent chats and process cleanup. It queries PowerShell's function drive directly so checking for an absent session function avoids module discovery.
