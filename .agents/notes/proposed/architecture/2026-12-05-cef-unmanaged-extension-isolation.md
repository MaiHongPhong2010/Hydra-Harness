# Agent Note: CEF unmanaged extension discovery

Status: proposed

## Problem

A fresh private-desktop package smoke leaves Chromium external-extension installation files outside the removed disposable profile. The retained `D:/hpi9qa/scoped_dir31944_1162149697/CRX_INSTALL` manifest identifies McAfee WebAdvisor 8.2.0.1650; its directory PID matches the policy-write CEF worker. Four empty `hydra-spill-*` directories also remain. Spill retention is an independent documented storage decision: resumed or forked sessions may retain spill locators, so the product backend must not delete them on process exit.

## Proposal

Pass `--disable-default-apps` in the CEF browser-process startup callback. Keep the explicit Hydra helper `--load-extension` path and fake-media fixture option. Do not modify Windows extension registration, antivirus, browser policy or the frozen preview package.

The pinned SDK is CEF `158.0.6+g23f1736+chromium-158.0.8127.89`. Chromium's [versioned external-provider creation](https://github.com/chromium/chromium/blob/158.0.8127.89/chrome/browser/extensions/external_provider_impl.cc) returns for this switch before constructing the Windows registry and preinstalled providers, after mandatory and recommended policy providers. The [switch definition](https://github.com/chromium/chromium/blob/158.0.8127.89/chrome/common/chrome_switches.h) identifies its automated-testing purpose. [Explicit command-line extension loading](https://github.com/chromium/chromium/blob/158.0.8127.89/chrome/browser/extensions/extension_service.cc) occurs separately. CEF's pinned `chrome_browser_extensions` patch does not modify provider creation. This source evidence supports a narrow candidate; it does not establish native runtime success or suppress policy extensions.

Fixture TEMP ownership remains separate: a test-created TEMP/TMP root must be inventoried and removed after all owned Jobs, private desktop objects and disposable profiles are gone. Retained source456 receipts remain functional passes with TEMP admission pending; deleting evidence cannot retroactively make automatic cleanup pass.

## Alternatives considered

**Disable all extensions.** This also disables the owned Hydra helper and changes supported browser behavior.

**Edit Windows extension or policy registration.** This affects the user's installed software and exceeds worker-local isolation.

**Block all background network traffic or extend shutdown deadlines.** Neither addresses the external-provider selection responsible for these files.

**Delete spill storage at Host exit.** This conflicts with persisted spill references; the fixture owns cleanup of its disposable TEMP root.

## Acceptance criteria

The std-only startup regression executes the actual callback body and checks browser/renderer selection, absent command lines, preserved helper loading and fake media. Removing the new switch must fail its negative control. A separately built pinned worker must then pass private startup, API permission and pointer gates with no unmanaged external-extension registration or install files; mandatory policy behavior and the owned data-clear helper require distinct proof. Frozen source456/package artifacts and original failed receipts remain unchanged.

## Verification

Worker source `017968a3116a5dad02622473b72a4d4d2efb7f32` builds normally against the pinned SDK in an independent target. The initial build stops at the selector generator's missing package-local dependency; an independently copied exact Playwright Core 1.61.1 package permits the locked/offline retry. Callback configuration checks and removed-switch negative controls pass. Full `doc-sync` remains blocked before its gates by the linked dependency lane's pnpm installation refusal.

The private clear-cache worker case exits normally after eight seconds of startup observation, leaves no TEMP entries and returns success from the exact extension URL's awaited `chrome.browsingData.remove` operation. Its added assertion that the unpacked helper appears in persisted extension settings fails; that failed receipt is retained separately from the affirmative operation evidence. A matched write/restore comparison uses unchanged source456 Host, CLI, Desktop and fixture with only the candidate worker overridden. Both phases pass with clean Jobs, profiles and private desktop teardown. TEMP contains two empty spill directories and no installer files, compared with the retained stock installation residue. These are bounded diagnostic observations, not mandatory-policy, pointer, WSL or fresh-package certification. Evidence is retained under `D:/HydraCEFPointerPreviewRelease/acceptance`.

## Risks

The switch also omits default/preinstalled apps and external components. Mandatory and recommended policies remain active. Existing profile extensions and all possible background services are outside this switch's guarantee. Windows extension discovery and TEMP cleanup need actual native acceptance; source/config checks are insufficient. No BrowserGym thresholds or backend-default changes follow from this candidate. The [broader CEF lab proposal](2026-12-03-cef-browser-lab.md), [native pointer decision](../../implemented/architecture/2026-12-05-cef-native-pointer-indicator.md) and [spill storage decision](../../implemented/architecture/2026-07-08-tool-output-spill-files.md) remain independently useful and are not superseded.
