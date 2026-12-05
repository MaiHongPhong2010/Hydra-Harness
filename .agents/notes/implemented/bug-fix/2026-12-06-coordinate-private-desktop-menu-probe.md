# Agent Note: Coordinate menu samples on private desktops

Status: implemented

## Problem

The coordinate fixture samples native popup menus before starting Hydra and after each input phase. A fresh unswitched private desktop can return zero from window enumeration with no Win32 error. Treating that result as a failure prevents the fixture from reaching its browser checks.

## Decision

The probe obtains the runner thread's desktop and uses `EnumDesktopWindows` on that handle. It clears the thread's last error before enumeration and captures the native error immediately afterward. A zero result with error zero represents an empty desktop. Invalid desktop handles and nonzero enumeration errors fail the fixture. Menu counting and the optional input-desktop cursor proof retain their assertions.

## Alternatives considered

**Assume every zero return means zero menus.** An invalid desktop can also return zero and needs to fail.

**Enumerate the input desktop.** Browser acceptance runs on an unswitched private desktop. Its menu observations must describe that desktop.

## Consequences

The fixture can sample an initially empty private desktop without changing desktops, showing a window or reading the system pointer. The exported compilation helper lets a browser-free regression exercise the same C# probe. This correction changes test instrumentation only.

## Verification

The exact `789de3a310` probe reproduces `Could not inspect Windows popup menus` on a fresh private desktop before any browser starts. The corrected probe passes two Node tests on another private desktop, including a hidden owned window and invalid-handle rejection. Both owned Jobs empty and both desktops close without forced termination. The original packaged Windows failure remains retained. Full coordinate acceptance against the packaged executable is a separate check.

Microsoft documents the desktop argument and extended errors for [EnumDesktopWindows](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-enumdesktopwindows) and ownership of the handle returned by [GetThreadDesktop](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getthreaddesktop).
