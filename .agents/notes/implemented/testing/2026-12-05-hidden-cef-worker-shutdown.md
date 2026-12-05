# Agent Note: Hidden CEF worker shutdown acceptance

Status: implemented

## Problem

Desktop shutdown reports a CEF marker before `cef::shutdown` runs. A failure after that marker does not identify whether the worker process, its pipe, or Desktop's resource cleanup exceeded its deadline.

## Decision

The lab has a direct Windows worker fixture with an unpresented parent window on a private Windows desktop and disposable profiles. The user's desktop is never switched. It tests idle closure, creation of another tab and a private cache-clearing browser, cancellation of a pending location prompt, and closure while that prompt remains pending. The prompt is never granted. The fixture checks its owning HWND, samples visible worker windows and foreground ownership, and records marker arrival, OS exit, pipe EOF and profile removal independently. A benign observer on the same private desktop queries the worker's native active and focused HWNDs at startup, after browser creation and during the pending prompt. Both must remain null. Windows refuses that query from another desktop.

The existing [disposable profile paths](../bug-fix/2026-12-05-cef-disposable-profile-paths.md) decision continues to govern short Windows fixture paths. Each test records the selected executable and adjacent DLL hashes so a rebuilt diagnostic worker is distinguishable from an extracted release.

## Alternatives considered

**Infer completion from the marker.** The marker precedes CEF shutdown and cannot establish process exit or pipe closure.

**Use the Desktop Site Permissions smoke alone.** Its permission, presentation and Host lifecycle cover additional behavior. The direct fixture isolates worker closure while that full acceptance run remains independently necessary.

**Run an unpresented worker on the user's desktop.** A continuously sampled probe observed the worker's hidden `HydraCefLab` HWND gaining foreground ownership during startup. A private desktop contains that activation and checks the [native focus policy](../bug-fix/2026-12-05-cef-native-focus-ownership.md), while foreground behavior on the user's desktop remains a separate acceptance requirement.

## Consequences

The fixture uses only Python's standard library and a Windows CEF runtime. It needs no model, Desktop window, provider account or capture device. It does not certify product foreground activation, notification display, granted device access or Desktop's shutdown deadline.
