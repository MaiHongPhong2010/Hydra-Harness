# Agent Note: Windows Browser manual page commands

Status: implemented

## Problem

Wry's new-window callback omits WebView2's native user-gesture flag. Allowing that callback to create personal tabs would also accept unsolicited scripts. Creating a WebView inside a WebView2 event can reenter the tab registry.

## Decision

For personal pages, the [Windows Browser](../../../../apps/desktop-rust/README.md) marks native new-window events handled and queues only requests with `IsUserInitiated`. The owning window drains its source document's command during the next Browser state request. The source must remain the visible active personal tab. Rust validates the destination through the existing address and site policies and creates an independent tab without an opener. Agent pages use the separate [isolated popup handler](../bug-fix/2026-12-05-windows-owned-browser-popups.md).

Link and image commands use the target addresses reported by WebView2. A search command takes selected text from the target frame outside editable fields and encodes it as a Google query. These commands use the same queue and destination policy. WebView2 keeps the clipboard and download commands. The callback reads link, source and selection values only when the native target reports them. Custom menu items stay alive through the selection callback and are replaced on the next request.

Print and View page source use the same document-bound queue. Print opens WebView2's browser print UI. Source reads the cached main-document response through the private fixed DevTools operation. Escaping and a restrictive Content Security Policy keep source markup inert in an unprivileged tab. Reload and Duplicate reuse the captured response. Source content is limited to 8 MiB and does not enter agent context or session logs.

## Alternatives considered

**Allow Wry's new-window callback.** Its missing gesture field prevents the required unsolicited-popup rejection.

**Create the new tab inside the native callback.** WebView creation pumps messages and can reenter the tab registry. The state-request queue uses the existing trusted window dispatch.

**Refetch or serialize the current DOM for source.** A second request can differ from the loaded document and repeat authenticated effects. DOM serialization includes page mutations. The cached response preserves the loaded resource without another navigation.

## Consequences

Personal link requests open after the next Browser state poll. A tab switch or document change drops a queued command. Source access can fail when Chromium has evicted the response. Native print-dialog acceptance and the assembled Windows fixture require an interactive Windows run.

## Verification

Windows Rust tests check HTTP destinations, rejected targets, selection encoding, stock command replacement, and the source tab's escaping and Content Security Policy. The disposable `--page-menu-only` fixture covers unsolicited popup denial, native commands for links and images, Host denial, original response text, missing bridges and opener, Reload and Duplicate. The assembled context menu and native print dialog require an interactive Windows run.
