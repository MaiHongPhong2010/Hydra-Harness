# Agent Note: A persistent PTY belongs to one native Agent session

Status: implemented

## Problem

Minimal needs the shell's working directory, variables and functions to survive a tool call and a user turn. The native Shell provider also owns the session's write policy and subprocess cleanup.

## Decision

The [Agent Shell runtime](../../../../apps/desktop-rust/src/rust_host_persistent_shell_runtime.rs) registers one PTY for a session while holding the Host admission lock. The entry binds the workspace and sandbox mode selected when the worker starts. The permission setter reads that entry under the same lock and refuses a different sandbox mode until the worker completes cleanup.

The [managed process](../../../../apps/desktop-rust/src/rust_host_process.rs) exposes byte streams to the PTY bridge. The [persistent command engine](../../../../apps/desktop-rust/src/rust_host_persistent_shell.rs) serializes commands, frames each result with a random marker, and bounds the captured output separately from the bytes it scans for completion. It strips terminal control sequences from captured command text before returning it. Cancelling a queued command leaves the command already running in the terminal. For an admitted command, cancellation and timeout stop the terminal and await quiescence before release.

On Windows the [permission worker](../../../../apps/desktop-rust/src/rust_host_shell_sandbox_windows.rs) attaches the shell to ConPTY, puts the suspended child into its owned Job, and resumes the child only after assignment. The shell receives console standard handles and a filesystem path PowerShell can use for relative navigation. Restricted invocations retain the existing token, workspace grant and private temp lease. The [POSIX worker](../../../../apps/desktop-rust/src/rust_host_persistent_shell_unix.rs) attaches all three streams to the PTY slave and keeps the same supervised process group. A POSIX session under a restricted preset fails closed through the usual Shell admission path.

## Alternatives considered

**Persist just the current path.** A new shell would still lose variables, functions and the shell's process identity between commands.

**Use the Desktop terminal registry.** Desktop terminal entries follow window lifetime. Agent Shell entries follow the server-owned session and its permission policy.

## Consequences

One Shell provider supplies both command consumers. Minimal selects its platform-specific PTY and `read_image`. The PTY's live process state lasts until shell exit, reset, deletion or Host shutdown. The append-only transcript retains each tool result across those events. The [Node persistent PowerShell decision](2026-08-11-pwsh-persistent-pty.md) owns the separate Node lifecycle.

## Verification

The [native Minimal fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-minimal.rs) exercise the initial schema, shell state and isolation, permission changes, restricted writes and Host teardown. The [parity task](../../../tasks/rust-core-plugin-parity.md) records the platform-specific checks.
