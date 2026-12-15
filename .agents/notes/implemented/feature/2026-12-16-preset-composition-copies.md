# Agent Note: Native preset composition edits

Status: implemented

## Problem

Native built-ins expose a compact JSON entry list through `agentPreset.read`. Settings needs a readable view and a way to save a variant. The [copy-only design](../simplification/2026-08-08-copy-only-preset-authoring.md) protects installed presets and prevents the Node loader from executing browser-supplied Cordis expressions.

## Decision

The viewer indents generated JSON and preserves authored text. A Native read advertises `canEditCopy` when the Host can compile the composition and the operator can create presets in that scope. **Edit** starts a draft with a fresh identifier. **Save as copy** sends `composition` on the existing privileged `agentPreset.copy` request. The Host resolves the source and destination by ID and the optional workspace ID. A settings layer never selects the directory.

The [Native store](../../../../apps/desktop/src/host_agent_preset_storage.rs) checks the edited document with the authored preset compiler before creating the destination. The existing trust, document size, directory size and collision checks apply. Only the copy's composition and metadata change. The Node Host rejects supplied composition text and retains ordinary duplication.

## Alternatives considered

Editing installed files would lose changes on upgrade. A general file write would grant more authority than preset creation needs.

## Consequences

Copying keeps the original and active sessions intact. A newly saved preset must be selected explicitly for future sessions. A failed save leaves the editor open.

## Testing

The [Native fixture](../../../../apps/desktop/tests/fixtures/host-authored-agent-presets.rs) exercises validation, persisted bytes and source preservation. The [browser scenario](../../../../apps/web/tests/agent-preset-authoring.e2e.ts) checks wrapping and file-based duplication. The [controller tests](../../../../packages/client/ui-agent-preset/tests/section-store.client.spec.ts) cover capability checks, identifier conflicts and rejected drafts.
