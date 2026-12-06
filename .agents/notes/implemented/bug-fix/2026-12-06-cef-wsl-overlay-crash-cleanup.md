# Agent Note: Clean each WSL CEF overlay after its Host exits

Status: implemented

## Problem

After the WSL Host received SIGKILL, Windows closed the CEF workers and the staged Browser plugin and patch remained under the Linux profile. Only the Linux process had tracked the temporary directory.

## Decision

Windows chooses a fresh directory ID for the automatic overlay and supplies it to its WSL Host. The Linux exit handler removes the two staged files on ordinary exit. If the Host exits with an error, the Windows supervisor runs the same cleanup in the launch's distro and Linux scope before reporting the exit.

## Alternatives considered

**Remove every bootstrap directory on the next launch.** A second Desktop instance can still be using its staged overlay in the same profile.

## Consequences

Cleanup targets one launch directory and two known files. Browser memory, session logs, custom overlays, and other launches keep their separate paths. The recovery command runs only after a failed Host exit and has a bounded timeout.

## Verification

The Windows CEF preview opened a local fixture. After the test stopped the isolated Linux Host with SIGKILL, the CEF workers exited and the Windows supervisor removed that launch's overlay. An older sibling directory and the Browser memory database remained. The launcher test covers ordinary exit and interrupted exit with an installed CLI peer, repeat cleanup, and preservation of separate profile data.
