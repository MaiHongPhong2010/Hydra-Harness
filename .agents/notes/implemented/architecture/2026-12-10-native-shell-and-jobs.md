# Agent Note: Native shell process and background job ownership

Status: implemented

Date: 2026-12-10

## Problem

The shared Rust Host needs shell execution without a Node subprocess provider. Foreground deadlines, background ownership, output retention, write policy and durable completion notices must agree across its entry points. A worker killed on timeout cannot reliably revoke its own temporary filesystem grants.

## Decision

Keep the execution roles separate: [managed process trees](../../../../apps/desktop-rust/src/rust_host_process.rs) own bounded raw output, capped private spill files and awaited termination; [shell requests](../../../../apps/desktop-rust/src/rust_host_shell.rs) resolve executable, directory and configured deadlines; [jobs](../../../../apps/desktop-rust/src/rust_host_jobs.rs) own admission, session access, consuming reads and completion reporting. The shared Chat dispatcher supplies these tools to direct calls and Code Mode. [Presentation](../../../../apps/desktop-rust/src/rust_host_shell_presentation.rs) derives optional live/history views from logged calls and results without changing model content.

Use the pinned process-wrap provider for Windows Job Objects and Unix process groups. The [Windows shell worker](../../../../apps/desktop-rust/src/rust_host_shell_sandbox_windows.rs) preserves the canonical [restricted-token write policy](../../implemented/feature/2026-08-08-windows-acl-restricted-token-sandbox.md). Its parent creates, pins and owns each private temporary directory and grant. The managed supervisor releases that resource only after the complete tree and output readers stop; pre-spawn refusal and failed spawn release it too. Cleanup traverses opened handles and removes reparse entries themselves. A stable workspace grant and lock remain reusable.

Private directories use explicit current-user ownership and a protected inheritable DACL granting that user and SYSTEM Full Control. An OWNER RIGHTS-only DACL can deny the LUA-derived child access even when the directory owner equals its user SID. PowerShell then cannot write its startup probe in the private temp directory, enters ConstrainedLanguage, and may replace an inaccessible initial working directory. An isolated same-executable control with explicit user ACEs restores FullLanguage and the original timeout/junction scenario without changing the restricting token or outside-write policy.

PowerShell explicitly selects the resolved working directory before the command. Its argument uses the existing ordinary DOS/UNC spelling: selecting a verbatim `\\?\` path produces a PowerShell provider-qualified location that .NET file APIs do not recognize. Retaining ordinary directory spelling keeps relative shell paths and .NET gate/file checks consistent without changing filesystem confinement.

Reserve completion delivery before persistence, acknowledge it after the inbox commit, and release the reservation on failure. Explicit reads and cancellation reporting take precedence over a released reservation. Idle transitions retry notices deferred during maintenance. Wake limits reset when actual human input is claimed. Retained-job admission may evict only reported terminal jobs outside delivery; active and unreported work remains protected.

## Alternatives considered

Retaining Node for shell execution keeps a required runtime dependency. Letting the worker own temporary cleanup loses that cleanup when it is force-killed. Treating a child kill request as completed teardown can leave descendants or pipe readers running. Rendering diagnostics inside the raw process output changes the structured shell result received by Code Mode.

## Consequences

Windows confinement reports partial write enforcement; ambient reads, network access and the canonical Everyone-write and hard-link limitations remain. Unsupported restricted modes fail closed. Background jobs are process-local; their completion notices enter the durable chat inbox. Foreground and background retention have explicit configured bounds. Imported shell hooks, persistent terminals, non-Windows restricted runners and trusted background sandbox-failure classification require separate work.

## Verification

The release `desktop,rust-host` build passes without warnings. All twenty-two Host unit tests and all 242 executable integration tests pass, including recorded Shell/job and wakeup/quiet transcripts, direct and Code Mode execution, cross-chat denial, live/history presentation, cancellation and shutdown, actual Windows write denial, and timeout cleanup of a private directory containing a junction to an unchanged external sentinel. Existing MCP and workspace transcripts retain their non-roster values. The [shared package validation](../../implemented/process/2026-12-10-native-package-build-and-validation.md) owns extracted-distribution verification.
