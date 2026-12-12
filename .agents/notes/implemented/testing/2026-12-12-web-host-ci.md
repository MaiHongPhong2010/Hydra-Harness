# Agent Note: Verify shared Web features against the connected Host

Status: implemented

## Problem

The shared Web client probed Schedule and Team Mode on Hosts without their RPC methods. The built image-generation check reported three HTTP 404 errors on the Node Host. Workspace replay could select the automatic projectless session instead of the persisted conversation, and the CLI smoke used one settings file for two different scopes.

## Decision

[Host discovery](../../../../packages/host/apiproxy/src/api/host.ts) advertises optional Schedule and Team Mode support for the current connection. The Rust Host reports these features when chat is available. Clients require the matching flag before sending a request, re-evaluate on connection changes and reject unsupported actions locally.

Web replay selects the recorded session in an expanded group. Startup tests distinguish first adoption from a switch between two real sessions. The CLI smoke uses a separate home for global settings. Keyless replay retains the real tool and approval assertions, the assembled browser fixture selects the CEF catalog before registration, and the headless check validates the raw prompt length before comparing across temporary directories.

The paged-history fixture checks the disabled breadcrumb against the actual workspace name before substituting its temporary basename. The Schedule fixture switches to a different time zone even when the runner starts in UTC. The workspace recovery fixture waits for the specific child to finish before checking that its registration is gone. Disk error tests inject the platform-dependent failure at the filesystem or home directory provider.

The [workspace browser scenarios](../../../../apps/web/tests/workspace-management.e2e.ts) hover the current row and click its enabled action within the same polling attempt. A registry update can move a row after the button becomes visible. A click that cannot reach the button leaves enough time for the next attempt to hover the new position. The menu, rename, persistence and deletion assertions still require the real controls.

## Alternatives considered

**Ignore HTTP errors in browser tests.** This would hide broken routes, including failed image downloads.

**Treat the first visible session as the fixture.** A new projectless session can occupy that row. Initial adoption and session changes have different requirements for retaining drafts.

## Consequences

Hosts that omit the flags cannot expose the two native controls. The flags describe availability only. Each Host still owns authorization and validation. [CEF permission checks](2026-12-12-cef-site-permission-system-overlay.md) verify browser state independently of these flags.

## Verification

The client suites cover supported, missing and withdrawn capabilities. Built-client tests check real image requests, session identity, permissions and workspace selection. The repository keeps its per-file coverage thresholds, duplication checks and platform runners.
