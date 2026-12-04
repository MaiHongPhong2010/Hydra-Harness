# Agent Note: Windows terminal process trees belong to their ConPTY session

Status: implemented

## Problem

Terminating a Windows shell process does not terminate a detached child. Closing ConPTY reaches attached console clients, so a detached build helper or server can survive a terminal tab or window. Electron's Windows terminal stop explicitly used `taskkill /T /F`; a direct root-process kill cannot preserve that lifecycle. A shell can also exit before its detached descendants.

## Decision

The Windows native terminal backend creates a private Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. `CreateProcessW` receives both the ConPTY and `PROC_THREAD_ATTRIBUTE_JOB_LIST` in its extended startup attributes. Windows assigns the process before it executes user code, so startup children inherit ownership. The job permits no breakaway. Stop terminates the job even if the shell has exited, then waits for zero active members and the root process exit, with a five-second failure deadline. A failed explicit stop retains the terminal entry for retry. Closing the last job handle provides the process-exit backstop. This extends the terminal lifecycle in the [shell preview](../architecture/2026-11-29-rust-desktop-shell-preview.md).

Rust owns the Windows ConPTY spawn because portable-pty 0.9 does not expose creation flags, its extended attribute list, or a suspended primary-thread handle. Windows command preparation uses `std::process::Command` to retain UTF-16 arguments, explicit environment entries, workspace directories and the existing shell options. The shared terminal registry, bounded input queue, output reader, shell PID and window ownership remain unchanged. Unix retains portable-pty. The Windows sandbox provider's kill-on-close job is the existing repository precedent; its suspended-spawn assignment sequence cannot be reused across the TypeScript/Rust boundary.

Every native handle is owned on successful creation. The Job handle is not inherited by children. Startup failure drops pipes, attributes, ConPTY and the empty job. Output pipes are either drained by the reader thread or closed before ConPTY, including failure paths. No bootstrap process is inserted between Hydra and the selected shell.

## Alternatives considered

**Assign after spawn.** Assigning a job after portable-pty returns leaves a startup interval in which descendants can escape.

**Stop by shell PID.** A shell-PID `taskkill` cannot reliably recover a tree after its root exits.

**Own every process together.** Assigning Hydra itself to a job would combine unrelated terminals.

**Wrap the shell.** A bootstrap process would add a host and change the reported shell PID. The Windows-specific spawn keeps ownership in the kernel's process-creation operation without changing the dependency source.

## Consequences

Detached Windows descendants share terminal lifetime. Other terminal jobs and unrelated processes remain independent. The native backend owns Windows command-line quoting and ConPTY resource cleanup. A failure to establish job ownership rejects startup rather than launching an unowned shell. Linux descendants inside WSL are governed by the WSL console session; the Windows job contains the WSL client process tree.

## Testing

The window-free `--smoke-terminal-tree` application scenario uses the production terminal registry and real processes. Its checked transcript covers input/output, resize, workspace and Unicode argument/environment retention, a detached listener, shell exit before child exit, repeated stop, independent owners, an unrelated process, and invalid startup. Windows CI runs the same binary scenario against the built native executable. A separate portable-pty 0.9 negative control confirms that killing the shell and closing ConPTY leaves its detached child alive. Neither scenario uses a provider account or Host profile.
