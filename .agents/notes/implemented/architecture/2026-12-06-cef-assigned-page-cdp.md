# Agent Note: CEF DevTools sessions for assigned pages

Status: implemented

## Problem

The CEF Browser shares a DevTools client across accessibility queries, iframe discovery, and diagnostics. Raw agent commands can change domain configuration and interrupt those consumers. An approval recorded before a navigation or takeover can also refer to a page the agent no longer owns.

## Decision

The worker attaches a flattened session to the tab's own Chromium page target through the existing internal CEF DevTools client. The worker chooses the target and binds the approval to its origin, document instance, and live assignment. It checks that identity before attaching, before sending the command, and before returning the result. Navigation, takeover, a new PageAgent operation, a blocked site, and disabling Browser control or CDP invalidate the session and its bounded event stream.

The Host uses the existing deployment policy and opt-in, with native confirmation in Settings and a fresh approval for every command or event read. The worker rejects browser-wide commands and methods that bypass the app's file transfer, cookie, certificate, or target controls.

## Alternatives considered

**Use the shared DevTools session.** Raw commands would change the domain subscriptions that own iframe discovery and diagnostics. A separate flattened session holds its own subscriptions.

**Listen on a remote debugging port.** The internal CEF client can attach to the assigned tab and keeps CDP within the existing worker IPC.

## Consequences

Raw debugging requires fresh approval after a page or assignment changes. Event cursors apply to retained events from the current session. Structured Browser tools and the browser subagent keep their existing scoped interfaces.
