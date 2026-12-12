# Agent Note: More menus open the Plugins list and prepare Creator drafts

Status: implemented

## Problem

The [DeepSeek Web entry menus](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/packages/client/ui-entry-customization/README.md) offer plugin browsing and a reviewable Creator draft from the navigation regions. Hydra already owns the Plugins catalog, Creator preset, workspace blank-session reuse, and conversation draft.

## Decision

The existing agent-preset client contributes one shared menu to the sidebar, conversation views, and the tools panel on Desktop. The sidebar gives More its own row below the existing actions so the trigger stays within the collapsed rail. The conversation header supplies views that fold at its current width and retains all views when no menu renders. Settings reports whether its main Plugins list is available and acknowledges requests to open that exact tab.

Creator entry points use the workspace runtime to resolve a blank conversation and confirm the `cordis` preset through the Host before passing a localized prompt to that session's existing composer. The preset chip follows the confirmation even when the open session is reused. Drafts and staged files remain in the same session. If a reused draft has yet to hydrate in the browser, the composer keeps the pending pasted text until its normal stored draft loads. It then records the stored text as the undo baseline before applying the appended paragraph. The action opens the session for review without submitting.

## Alternatives considered

**Stage a preset in the current header and click New Session.** The staged selection can land after a reused composer already receives input. The workspace flow can confirm the exact target and preset before it appends the draft.

**Open Settings through a browser event.** The Settings owner needs to expose catalog availability and acknowledge the selected tab. An event carrying only intent offers neither.

## Consequences

The navigation owners activate independently. Slot lifetimes prevent leaving an action mounted after its owning region is disposed. The creator flow confirms the Host selection before appending to a reused session, and the settings service rechecks availability before opening.

## Verification

Chromium against the Rust Host exercised the expanded and collapsed sidebar, resetting Plugins to its main list, Creator draft and attachment reuse in standalone and registered workspaces, and selecting a folded conversation view. A separate Chromium fixture exercised the Desktop tools menu with the same inert Desktop bridge used by the Web file-review scenario. The [Creator draft tests](../../../../packages/client/runtime/tests/creator-draft.client.spec.ts) and [sidebar shell snapshots](../../../../packages/client/ui-sidebar/tests/sidebar-snapshot.client.spec.tsx) exercise the durable preset acknowledgment, client draft handoff and menu placement.
