# Agent Note: CEF site permission prompts on user tabs

Status: implemented

## Problem

CEF dismissed a location or notification request when the user was browsing without an agent assigned to the tab. The Browser profile could still apply an earlier decision, so a first visit behaved differently from a returning visit with saved permissions.

## Decision

Show requests from the visible user tab in the Browser panel. Bind the request to the native window, panel view, tab, and document. Present agent-tab requests in the Hydra session that assigned the tab. Both routes use the existing exact-origin Browser profile and wait for the Host to accept a saved decision before continuing the CEF request.

## Alternatives considered

A separate native prompt would need its own lifetime and would overlap the panel's existing dialog handling. A permission prompt in chat would require a chat session when the user is browsing directly.

## Verification

On Windows, the Browser panel displayed the requesting origin and supported dismissing, blocking, and allowing requests from a local fixture. The fixture confirmed that switching tabs dismissed the request and that reloading retained a saved decision. GPT-6-Astra used `browser_task` on a background tab, received the permission question in the assigning chat, and read the denied result while the selected user tab stayed on `about:blank`.

## Consequences

Location and notification permissions can be reviewed and reset in Browser settings. A request from a hidden user tab is dismissed.
