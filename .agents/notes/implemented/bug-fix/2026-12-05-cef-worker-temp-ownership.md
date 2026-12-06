# Agent Note: CEF worker temporary directory ownership

Status: implemented

## Problem

Chromium's updater can leave temporary directories after a normal CEF process exit because its cleanup tasks may be skipped during shutdown. The browser process's own kill-on-close Job cannot remove those files after its owner exits, and waiting for one process or pipe does not establish descendant quiescence. Durable spill locators and the disposable Hydra home have separate retention rules.

## Decision

The Windows Host launches CEF through a hidden supervisor mode in its matching Rust Desktop executable, before GUI or profile initialization. The supervisor creates a random child under the effective TEMP, overrides TEMP/TMP only for the worker, and owns a noninheritable outer kill-on-close Job without UI restrictions or breakaway. The worker joins that Job before any CEF API, consumes its internal Job environment variable before launching sandboxed helpers, and preserves its existing inner Job. The supervisor announces the spawned PID; the worker separately acknowledges containment before the Host accepts its HWND. Helpers inherit Job membership without opening the named Job.

The supervisor forwards the existing protocol through bounded frames, a fixed input queue and a total byte budget. Independent atomic control flags keep termination deliverable when worker input blocks. It preserves the Host's four/ten-second shutdown phases and uses the existing one-second forced-exit wait for Job termination. The direct child handle must signal exit, IsProcessInJob must confirm that same process belonged to the outer Job, and QueryInformationJobObject must report zero active processes before cleanup. Failed or unproven membership retains the directory, including on startup-output failure. The retained process handle also supports fast initialization-failure exits without relying on polling a live PID. Completion-port notifications are nonguaranteed. Failed accounting, forced termination or removal remains a shutdown failure.

After Job quiescence, the supervisor exchanges the directory handle for one with delete access and verifies the volume and file ID. Both handles exclude delete sharing. The delete handle keeps the root stable while the supervisor removes its contents and marks that exact directory for deletion. Sharing violations can occur after CEF exits because Windows allows other processes to hold the directory or a child open. The supervisor retries only the sharing violation and only within the current cleanup deadline. [Windows directory handles and delete access](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-setfileinformationbyhandle)

A Chromium component download can remain in the Windows BITS queue after the CEF processes exit, including when BITS reports that the transfer finished. An ordinary Chromium BITS subdirectory triggers one lookup in the current user's queue before the supervisor removes it. Cancellation requires the Chromium updater job name, one download destination, and a canonical Chromium transfer directory directly under the verified worker TEMP. Chromium can supply an extensionless destination name. The supervisor then retries file removal within the existing cleanup deadline. [BITS job ownership](https://learn.microsoft.com/en-us/windows/win32/api/bits/nf-bits-ibackgroundcopymanager-enumjobs) Ã‚Â· [BITS job completion and cancellation](https://learn.microsoft.com/en-us/windows/win32/bits/completing-and-canceling-a-job)

The [disposable-profile path decision](2026-12-05-cef-disposable-profile-paths.md) retains its independent Windows CacheStorage preflight and diagnostic home lifetime. The [spill policy](../architecture/2026-07-08-tool-output-spill-files.md) retains files referenced by durable sessions. Neither location is redirected into worker TEMP.

## Alternatives considered

**Delete the caller's TEMP contents or known Chromium name prefixes.** Those files can belong to other applications or earlier diagnostic runs. A newly created exclusive child establishes ownership without scanning shared storage.

**Clean inside the CEF browser after shutdown or infer completion from its exit.** Its inner Job is closed at process exit and helper termination can still be pending. The surviving supervisor owns both the process handle and the Job accounting query.

**Use atomic Job assignment through Rust Command attributes.** The standard spawn_with_attributes API is nightly-only. Self-assignment before CEF avoids duplicating Windows process quoting and pipe setup; invalid or unavailable internal Job configuration fails before CEF initialization.

**Increase shutdown time or suppress the component updater.** A cleanup task skipped at shutdown is not repaired by more idle time, and updater policy is a separate decision. The supervisor preserves the existing deadlines and OS policy.

## Consequences

CEF Host, Desktop and worker binaries must be built from compatible sources. Direct worker fixtures without the internal environment keep their existing bootstrap and profile behavior. An externally hard-killed supervisor can leave its owned directory; failure evidence must preserve it rather than manufacture a clean shutdown. The supervisor never changes installed extensions, enterprise policy, user profiles or OS TEMP settings. This resource change introduces no model-visible input or transcript text.

## Verification

Focused Node tests drive the actual Host controller with fake process streams to check worker identity, containment refusal, the existing deadline phases, supervisor termination and the unchanged Electron route. Rust tests use exclusive fixture directories to check accounting refusal, allocation reuse rejection, root replacement prevention and cleanup scope. A real empty Windows Job rejects an unjoined process and an invalid process handle. Input queue tests cover accepted bursts, frame overload and byte-budget reuse. A bounded Windows x64 Cargo check compiles the actual changed native modules and their tests without CEF or GUI. Full private CEF package acceptance remains required before release.

Microsoft documents [nested Job membership](https://learn.microsoft.com/en-us/windows/win32/procthread/nested-jobs), [direct process membership queries](https://learn.microsoft.com/en-us/windows/win32/api/jobapi/nf-jobapi-isprocessinjob), [nonguaranteed completion notifications](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_associate_completion_port) and [Job accounting queries](https://learn.microsoft.com/en-us/windows/win32/api/jobapi2/nf-jobapi2-queryinformationjobobject). Rust documents [Windows environment mutation safety](https://doc.rust-lang.org/std/env/fn.remove_var.html#safety), [symlink-safe recursive removal](https://doc.rust-lang.org/std/fs/fn.remove_dir_all.html) and the [nightly Command attribute API](https://doc.rust-lang.org/std/os/windows/process/trait.CommandExt.html#tymethod.spawn_with_attributes).
