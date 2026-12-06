# Agent Note: Portable Windows GUI launch

Status: implemented

## Problem

The Windows CEF preview shipped a PowerShell entry point. Its nested Desktop executable required explicit Node and Host paths, so opening it from Explorer failed before a window appeared. The Electron option was available through a development environment variable.

## Decision

The archive places the Windows Desktop executable at its root as `Hydra.exe`. This entry point resolves the bundled CLI relative to its own location and uses the preview's isolated profile. The PowerShell entry point delegates to the same executable and accepts a named Browser backend. The standard Desktop binary also remains at its npm package location for the installed CLI.

## Alternatives considered

**Generate a Windows shortcut.** A shortcut would require a creation step after extraction and would store environment-dependent target arguments.

## Consequences

The portable app can start without a terminal. It keeps its native Host launch and resolves both Browser runtimes from the bundled application. The Electron Browser and CEF use separate profile directories. GUI startup reports missing prerequisites in a native dialog.

## Verification

The Windows acceptance launches the packaged executable from an unrelated working directory, then runs both Browser smoke modes through the PowerShell launcher.
