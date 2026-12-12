# Agent Note: Address native workspace files and secondary subagent chats

Status: implemented

## Problem

The Web renderer supplies the shared [resource registry](2026-12-11-client-resources.md). A registered protocol also needs an owning service to resolve an address, hold an authorized source and release its work. [DeepSeek client resources](https://github.com/deepseek-ai/deepseek-harness/blob/da0d9842537f4ce472691d53ad9467eaa5a0b0a8/docs/subsystems/client-resources.md) uses that mechanism for file metadata and addressed subagent sessions.

## Decision

The native Workspace Files owner resolves the requested Session to its workspace, opens an authorized regular file and returns metadata from that handle. Relative and absolute paths use that same scope. The browser's `file` provider starts one snapshot-first stream for the held address through the shared registry. A missing file can become available on the same stream. Deliverables observes a file while the user points to it or focuses its controls. Opening or revealing still goes through the persisted deliverable coordinates.

The Sessions client owns retained addressed references separately from primary navigation. The `subagentchat` provider hands a secondary conversation a reference resolved from the direct parent and child address. The view uses the existing secondary conversation renderer. Closing its last holder releases that reference.

## Alternatives considered

**Resolve files through the selected conversation.** Selection can change while a file tab still holds a different Session's address. The resource supplies the Session explicitly and the Host supplies the scope.

**Select the child on open.** A secondary chat must keep the parent visible. An independent reference also lets several consumers share one conversation subscription.

## Verification

The [native HTTP fixtures](../../../../apps/desktop-rust/tests/fixtures/rust-host-workspace-file-resources.rs) cover initial stat, path limits, cold Session resolution and loss and recovery of the observed file. Chromium on the native Host verified the real Deliverables row and secondary chat. The file changed, disappeared and returned on the same stream. An actual one-shot child opened under the exact parent address without changing the primary conversation. Closing the tab released the resource. Reopening a child already listed by the Host could use its cached history.

## Consequences

The Host observes metadata inside the native workspace scope. DeepSeek's broader composed-filesystem reads and complete Workspace Files surface have additional permissions and operations. Any subagent continuation uses the existing Host authorization for that exact direct-parent address.
