# Agent Note: Verify CEF site permission and Windows location separately

Status: implemented

## Problem

The Windows CEF CI fixture can observe geolocation `prompt` after Host persists site ALLOW. The failing receipt contains ALLOW in both Chromium profile setting formats, while the machine registry says location consent Deny. Registry values alone do not establish the Windows capability result used by Chromium.

## Decision

The assembled private-desktop smoke reads the worker's effective RequestContext settings and queries `AppCapability.Create("location").CheckAccess()` on a COM STA thread. This read-only diagnostic is available only through an explicitly enabled smoke command; agent requests cannot invoke it. Host scrubs and reissues the diagnostic environment flag only for that scenario.

The fixture independently requires ALLOW in legacy geolocation and both precise/approximate settings. It then requires the exact page permission state from a successful Windows capability result: Allowed means granted, UserPromptRequired means prompt, and DeniedBySystem, DeniedByUser or NotDeclaredByApp means denied. API errors, unknown or inconsistent status values, missing settings and a changed Chromium version fail the smoke. Existing site BLOCK, reset, notification, origin-isolation, takeover and restart assertions remain enforced. No diagnostic requests Windows access or changes consent, and the page never acquires an allowed location or creates a notification.

The mapping is pinned to Chromium 158.0.8127.89. Its [system geolocation permission context](https://github.com/chromium/chromium/blob/158.0.8127.89/components/permissions/contexts/geolocation_permission_context_system.cc) overlays OS status only on site ALLOW: not-determined becomes ASK, denied becomes BLOCK and allowed retains site ALLOW. Its [Windows source](https://github.com/chromium/chromium/blob/158.0.8127.89/services/device/public/cpp/geolocation/system_geolocation_source_win.cc) queries the same capability on a COM STA worker. Although Chromium maps capability API errors to not-determined, this smoke rejects those errors rather than allowing them to conceal a CEF failure.

## Alternatives considered

**Require granted on every Windows runner.** This contradicts Chromium's supported OS permission overlay when Windows returns UserPromptRequired or a denial.

**Infer permission from registry consent or allow either prompt or granted.** Registry consent does not establish the capability result in the actual worker, and permissive page assertions can hide missing CEF ALLOW settings. The fixture requires both independent measurements and one exact page state.

**Change Windows policy or grant a synthetic location.** This would change the system under test or bypass genuine permission mediation. The diagnostic reads capability without invoking RequestAccessAsync.

## Consequences

The worker adds the already cached Windows 0.62.2 bindings used by native Desktop, preserving existing locked worker versions. Private smoke receipts include raw settings, Chromium version and worker capability status. A hosted rerun remains necessary to establish the precise capability result behind the historical runner failure; its registry snapshot alone cannot prove that cause.

## Verification

Seven focused regressions cover all capability statuses, invalid measurements and settings, and assembled-policy rejection when page grants contradict a denial or not-determined status, or when Windows allows but the page denies. All 21 Desktop Node tests, 15 worker tests and 19 legacy Desktop tests pass. Both locked release builds reuse E: targets and cached CEF. The assembled private-desktop smoke passes write and restore with real Windows Allowed, both CEF formats ALLOW and page granted, normal exits and no remaining owned processes. Standalone permission, four shutdown scenarios and protected-Host isolation also pass. The first assembled attempt used a stale legacy Desktop executable and failed before permission measurement; rebuilding its current supervisor resolves that startup failure. Hosted runner capability evidence remains outstanding.
