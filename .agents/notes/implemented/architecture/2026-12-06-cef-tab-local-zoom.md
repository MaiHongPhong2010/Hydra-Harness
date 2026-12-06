# Agent Note: CEF zoom on a user tab at a shared hostname

Status: implemented

## Problem

Chromium's site zoom changes every default-mode tab at the same hostname. That can resize an agent's working page when the user zooms another tab, invalidating the layout used by pending actions.

## Decision

When a user zooms a page at the same hostname as the assigned agent tab, a private DevTools extension frame selects Chromium's automatic per-tab zoom mode using `chrome.devtools.inspectedWindow.tabId`. The CEF UI thread then applies native page zoom after checking that the visible user document is still current. The worker scopes its record of isolation to that document and retains normal site zoom elsewhere.

The Browser recognizes replies only from the extension frame in the DevTools window bound to the requested tab. The extension uses its existing permission and reports through a private frame. The temporary DevTools window is an owned, hidden popup with its own native root and refuses CEF focus requests. Closing its last Chrome-style tab closes that root while the Desktop keeps keyboard focus. An existing visible DevTools window can serve the same request and stays open.

## Alternatives considered

**Pass the CEF browser identifier to the Chromium tabs API.** Alloy's CEF ID and the Chromium session tab ID are independent. The extension resolves the inspected Chromium tab even when two tabs show exactly the same URL.

**Embed the temporary DevTools window within the Browser panel.** Closing that window closed the Desktop during the Windows test. An independent hidden root gives the helper its own lifecycle.

**Use DevTools page scale.** Page scale performs visual magnification, while page zoom changes the layout and exposes the ordinary browser zoom percentage.

## Consequences

The first conflicting zoom on a document may wait for DevTools to load. If that request expires or the visible document changes before completion, the worker declines the zoom. The worker requires no model call, debug port, or additional Host process for the operation.
