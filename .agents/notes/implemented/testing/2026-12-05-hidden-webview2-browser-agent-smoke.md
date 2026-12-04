# Agent Note: Hidden WebView2 Browser agent smoke

Status: implemented

## Problem

The headless Browser profile uses Playwright Chromium. The Host pipe smoke sends real Browser frames to a synthetic Desktop endpoint. Native Browser control needs a Windows fixture that can run while the user continues working in another window.

## Decision

The Windows native executable accepts `--smoke-browser-hidden` for the [Browser agent fixture](../../../../apps/desktop-rust/tests/browser-native-agent-smoke.mjs). It starts the production Browser pipe and WebView2 controller with a disposable profile. The shell starts hidden and unfocused. It checks both states after creation and refuses pop-outs. The command is separate from the interactive fixture so an older executable rejects it before opening a window.

The fixture checks screenshots in each private capture directory. Page-action checks use loopback receipts from the fixture's native page events. Compact tool results can omit unchanged text, so a later action's delta does not carry proof of an earlier event.

## Alternatives considered

**Reuse the interactive command with an environment variable.** An older executable could ignore the new variable and open the visible fixture window.

## Verification

The hidden fixture exercised the real WebView2 Host connection on Windows x64. It validated viewport, full-page and clipped PNGs, rejected an index from the previous document, and checked takeover, return and personal-history approval.

A dedicated hidden Site migration phase keeps the fixture profile and exact loopback whitelist. It passes only `fixture_home()/desktop-electron` to the production Site importer; other smoke ledgers do not import Electron state. The [runner](../../../../apps/desktop-rust/tests/browser-site-migration-hidden.mjs) seeds the actual Electron object format and launches three times to check Block with zero website requests, a persisted native edit, and removal that survives the unchanged source. The [renderer workflow unit checks](../../../../apps/desktop-rust/tests/browser-site-migration-hidden.test.mjs) exercise stage ordering and fail closed on missing imports, resurrected rules or a mismatched fixture origin. They do not substitute for a built WebView2 run.

## Consequences

The test covers one hidden shell on the installed WebView2 runtime. Native pop-out ownership, physical key focus and interactive dialogs need their own acceptance checks.
