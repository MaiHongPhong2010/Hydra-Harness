# Agent Note: Keep required working directory context within the Session workspace grant

Status: implemented

## Problem

[DeepSeek's working-directory context](https://github.com/deepseek-ai/deepseek-harness/blob/741a7ae1a55f760398cf93ae3fd9dbd97cb07e90/packages/context/working-directory-context/README.md) names a verified current directory on every Agent request. Rust used its saved project directory for local tools and had no durable current-directory decision or required prompt contribution.

## Decision

Store the selected directory in a local `workspace-root/change` event. The Session header remains the original project and its file and shell grant. An existing absolute target must resolve inside that project. Forks retain their own saved roots and ignore directory selections inherited in the parent prefix. Session replay uses the selected history for subsequent directory changes.

Validate the directory before assembling the model request. Recover an unavailable selection to the original project when possible and persist the change with a model notice. Record a single user-role snapshot whenever the retained directory snapshot differs or was shadowed. Its source identifies the working-directory context separately from a human message.

New local shell processes use the selected directory with the original sandbox grant. File tools resolve relative inputs there and open them through the original workspace capability. Existing processes retain the directory chosen when they started.

## Alternatives considered

**Rewrite the Session header on a move.** Directory selection is versioned Session state. The header supplies the original project, workspace registration and recovery target.

**Add the directory to the system prompt.** A move must be reconstructable from Session events. A runtime context snapshot makes its effective value visible outside the static prompt.

## Consequences

One Host plugin owns the context contribution across all presets. The local Web setter retains the original project grant. External execution-host selection and the public SDK setter require further ports.

## Verification

The [native HTTP fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-working-directory.rs) exercises the required context, directory selection, tool execution, cold replay and fallback through an assembled Host. The Session vocabulary recognizes the same event in the Node decoder.
