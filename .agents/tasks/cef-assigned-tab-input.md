# Task: CEF assigned-tab input acceptance

Status: in_progress
Updated: 2026-12-05

## Objective

Verify real CEF agent input on assigned tab A while user tab B is selected, followed by takeover and fresh-controller recovery.

## Scope and Constraints

Worktree `D:/hydra-cef-headless-shutdown`, branch `test/cef-assigned-tab-input`, based on verified `a292bc6a48`. Preserve the normal `77daa` worker and preview.9 Desktop receipts. No live CEF/Desktop/browser run until the parent releases its runtime lane. No input-desktop interaction, global input, media, notifications, user profiles, BrowserGym, default switch, push or publication.

## Current State

The existing agent-pointer smoke uses owned loopback event receipts and real controller actions. The private-desktop driver reuses the verified suspended Job launcher, benign desktop inheritance check, foreground ownership monitor and cleanup. Live acceptance remains pending.

## Relevant Files

- `apps/desktop/native-browser-agent-pointer.cjs`: page receipts and controller scenario.
- `apps/desktop/tests/native-browser-agent-pointer.test.cjs`: rejection of incomplete or wrong-tab receipts.
- `packages/experimental/browser-lab/tests/cef-desktop-agent-input.py`: private Desktop entrypoint.
- `packages/experimental/browser-lab/tests/cef-desktop-site-permissions.py`: shared launcher.
- `D:/HydraCEFPreview9/final/desktop-policy-provenance.json`: compatible artifact identities.

## Verification

Node syntax checks, Python AST parsing and CLI help, the Node receipt validator test, scoped CJS Oxlint, Markdown wrap/links, Agent Note format, documentation budgets and `git diff --check` pass. No live Desktop/CEF run has occurred for the expanded scenario. Full `doc-sync` and the build-dependent repository lint remain unrun while packaging owns the runtime lane.

## Next Actions

Prepare a separate D-only Host test overlay containing the updated smoke/helper and compatible installed dependencies, while preserving `native-browser.cjs`. After parent runtime authorization, run the documented private driver with normal `77daa` worker, exact preview.9 Desktop and CLI, and the identified Host overlay. Record source and artifact hashes, actual page events, rejection errors, foreground ownership and normal process/EOF cleanup. Fix genuine fixture or product failures without weakening the assertions. Physical hardware routing and visible virtual-cursor design remain separate.
