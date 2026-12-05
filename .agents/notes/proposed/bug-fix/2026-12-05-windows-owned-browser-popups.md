# Agent Note: Isolated gesture popups in Windows Browser tabs

Status: proposed

## Problem

Windows Agent pages deny every engine popup. The personal popup handler is skipped for Agent tabs, including pages under manual takeover. A trusted click on a same-origin link with `target="_blank"` can report completion without opening its destination. Electron has a guarded new-tab path for that request.

## Proposal

Keep the engine popup route denied. Admit one main-frame popup through a separate handler using a current trusted native input permit and the original revocable Agent call. Require an unchanged source document, URL, control revision, owning session and exact approved origin. Create the child blank, hidden, unfocused and unselected in the same session's incognito profile. Check the source and authority before loading its URL. Preserve both personal selection and the Agent's assigned tab. Return the new tab id in the action message and require an explicit tab selection or target for subsequent operations.

A visible taken-over Agent page can open a user-initiated popup through the same isolated profile. The child starts paused. The user's explicit gesture may select this child, while the Agent assignment remains unchanged. Source and child retain the existing per-page Return control semantics. Agent operations remain blocked while either page is paused. Personal pages keep their existing popup handler and profile.

## Alternatives considered

**Reuse the personal popup command.** That command creates a normal personal-profile tab. An Agent destination must retain the source's isolated session profile during takeover as well as automation.

**Create a selected child and restore selection.** WebView2 creation pumps native callbacks. The creation path must leave selection unchanged throughout Agent popup admission.

**Drain after the native call finishes.** The existing lease revokes its authority on completion. Agent admission must consume the queued request while that original call remains valid.

## Acceptance criteria

Use the same keyless loopback fixture to prove that exact `52d6ead153` blocks a trusted same-origin popup and that the candidate opens an isolated background child. Verify trusted click and Enter routes, retained source assignment, a different selected personal tab, unchanged personal cookies, same isolated session cookie in the child, explicit child targeting, automatic and foreign popup refusal, and exact durable results. Cover queued source/document/ownership revocation and a manually opened paused child with explicit Return control. Require clean owned process and profile teardown. No native runtime has been run for this candidate.

## Risks

Popup admission is restricted to the main frame and one queued destination per input action. Cross-origin Agent destinations require the normal explicit navigation approval flow. The WebView2 frame-attribution interfaces and incognito cookie sharing require actual runtime verification. The paused user child adds another page that must be returned explicitly. Native source changes are a prototype until the real fixture passes.

## Verification

The first private-desktop `52d6ead153` attempt stopped before its popup action. Enter in the inherited page-actions setup left the form at `Keyboard pending`. The next attempt stopped while decoding the tab list. The [tool output renderer](../../../../packages/browser/tool-browser/src/index.ts) supplies tab lines to the model. These results do not establish a popup failure. The popup scenario uses a navigation-and-observation setup and reads the exact rendered tab format. Regular page-actions and page-key action rosters remain unchanged. Original results and graceful process/profile cleanup remain at `D:/HydraWindowsBrowserPopups/red52-1` and `red52-2`. The clean `09c68ee` Windows executable compiled with 275 recorded desktop inputs. Its actual popup acceptance remains pending.

The third exact `52d6ead153` run delivered a trusted click and reported `Clicked element`, while the tab list retained only the assigned source and no popup HTTP request occurred. The negative control passed with the expected fixture exit 1. The candidate's first run stopped at the shell helper's cross-origin fetch. Test-owned shell routes bind one observed loopback Origin and permit only their fixed GET or JSON POST/preflight headers. Browser Origin and preflight traces are required in the acceptance result. The exact negative evidence remains at `D:/HydraWindowsBrowserPopups/red52-3`, and the failed candidate evidence remains at `green09-3`. Both Jobs and private desktops closed without forced termination, their profiles were removed, and installed executable and CLI hashes remained unchanged.
