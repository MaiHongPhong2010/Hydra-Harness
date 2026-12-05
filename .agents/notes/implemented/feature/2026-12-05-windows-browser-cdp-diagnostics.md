# Agent Note: Read-only CDP diagnostics for Windows Agent tabs

Status: implemented

## Problem

The Windows Browser uses WebView2's DevTools API for internal actions. An agent needs layout, performance and document load milestones for the tab assigned to its session. Forwarding arbitrary protocol methods could escape the browser's ordinary navigation, input, file-transfer and target permissions.

## Decision

The separate Windows **Allow agent CDP diagnostics** preference defaults off. The organization CDP ceiling and Browser control also gate it. While enabled, the agent's command schema lists `Page.getLayoutMetrics` and `Performance.getMetrics`, with no caller-supplied protocol parameters. A fresh one-use approval names the command, canonical HTTP(S) origin and tab. The native Browser accepts the exact document and control revision named by the Host preflight. Takeover invalidates an earlier preflight even when the user subsequently returns control. Disabling the preference revokes pending authorization.

The Windows dispatcher enforces the fixed method list again and bounds results to numeric layout or performance data. Performance collection is enabled only for the read and is disabled on completion or interruption. Site policy, the current conversation and the bound tab are rechecked during asynchronous reads. The existing [Desktop Browser settings](2026-08-26-desktop-browser-settings.md) note owns the Electron raw-command and event permissions.

One-use approval also gates the lifecycle reader. Chromium replays recorded milestones when the reader enables its lifecycle notifications. The receiver keeps only the top-frame loader's `DOMContentLoaded` and `load` names and monotonic timestamps. It closes after the read and uses the observed document for the cursor. The collector binds to the frame and loader because a subframe and a replacement document can emit the same event names.

## Alternatives considered

**Reuse the Electron raw-command gate.** Origin and target checks cannot constrict every protocol method to read-only metrics or prevent local file access and cross-target commands.

**Use the current document alone for approval.** The tab can return to the agent after takeover with its document unchanged, so the approval also needs the control revision.

**Buffer events while the agent browses.** Replay provides both requested milestones at read time. A buffer would persist earlier document activity across the navigation and takeover transitions that invalidate approval.

## Consequences

The Windows Browser exposes viewport and content dimensions, performance metrics and two lifecycle milestones for the current document. The isolated benchmark auto-approval rule delegates the Windows diagnostics to the ordinary approval chain.

## Testing

Host and Rust tests cover opt-in, method and payload validation, target identity, one-use approval and revocation. The hidden native fixture exercises the actual Settings toggle, layout and performance, lifecycle pagination, approval rejection, takeover and return, a changed same-origin document, and a separate selected personal tab. The loopback model and the session history verify the returned milestones.
