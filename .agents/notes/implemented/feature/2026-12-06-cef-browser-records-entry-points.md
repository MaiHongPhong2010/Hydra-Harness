# Agent Note: Browser history and download entry points

Status: implemented

## Problem

The Electron Browser offers history and downloads through its application menu. The CEF Browser stored both ledgers and could manage them from Settings. In the Desktop panel, a user had to leave the Browser controls and open Settings to find either ledger.

## Decision

The CEF Browser menu opens the existing profile managers in the desktop renderer. Settings and the Browser panel share one component. The native CEF keyboard handler routes Ctrl+H and Ctrl+J from the visible user tab to that renderer. Browser toolbar shortcuts handle the same keys before the global Desktop shortcut listener.

## Alternatives considered

**Open Settings at the Browser section.** That adds navigation and nested dialogs to a user action that only requires a profile ledger.

## Consequences

The Browser menu can show profile records while an agent owns the selected page. The existing user navigation route keeps that page assigned and opens a new user tab for a history entry. The panel's modal coverage hides the native viewport for the duration of either manager.

## Verification

The desktop Browser component test checks tab ownership, the profile menu, and shortcut consumption. The Windows acceptance opens the shipped managers from the actual Browser panel and exercises the shared Settings entry points against the same profile data.
