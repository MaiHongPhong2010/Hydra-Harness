# Agent Note: Windows WebView2 owns shell drag and drop

Status: implemented

## Problem

Tauri replaces WebView2's native drop target to emit its own drag events. Hydra's shared image composer and Files panel consume HTML5 drag events, so the default Windows shell configuration intercepts those interactions before their document handlers receive them.

## Decision

The Windows main and session-pop-out builders call `disable_drag_drop_handler()`. The trusted shell receives browser-owned File objects through the shared composer and ordinary HTML5 drag data through Files. Native website builders and other platforms retain their existing configuration.

## Alternatives considered

**Forward native paths through IPC.** This duplicates the shared browser File pipeline and introduces privileged filesystem reads for an operation WebView2 already implements. Restoring HTML5 drops needs no new native command or page privilege.

## Consequences

Dropped image bytes stay subject to the shared composer's supported-type and draft rules. Native Files operations retain workspace validation. Windows verification uses the assembled Host and shell, a disposable profile, a real OLE image transfer and a chat pop-out in [the file-drop fixture](../../../../apps/desktop-rust/tests/windows-file-drop.mjs). Its temporary debugger and mouse driver are fixture-only requirements. Linux and macOS drop behavior is unchanged.
