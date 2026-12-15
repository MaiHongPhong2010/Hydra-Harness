# Task: CEF assigned-tab input acceptance

Status: completed
Updated: 2026-12-05

## Objective

Verify real CEF agent input on assigned tab A while user tab B is selected, followed by takeover and fresh-controller recovery.

## Scope and Constraints

Worktree `D:/hydra-cef-headless-shutdown`, branch `test/cef-assigned-tab-input`, based on verified `a292bc6a48`. Preserve the normal `77daa` worker and preview.9 Desktop receipts. Parent authorized the private runtime fixture after releasing its packaging lane. No input-desktop interaction, global input, media, notifications, user profiles, BrowserGym, default switch, push or publication.

## Current State

The real private-desktop assigned-tab scenario passes, including cancellation, stale authority, fetch cancellation and fresh-controller recovery. The private `agent-input` selector avoids the separate interactive smoke's `GetCursorPos` query, which Windows refuses on a non-input desktop. The original interactive check and all production browser guards remain unchanged.

## Relevant Files

- `packages/experimental/browser-lab/cef-shell/native-browser-agent-pointer.cjs`: page receipts and controller scenario.
- `packages/experimental/browser-lab/cef-shell/tests/native-browser-agent-pointer.test.cjs`: rejection of incomplete or wrong-tab receipts.
- `packages/experimental/browser-lab/tests/cef-desktop-agent-input.py`: private Desktop entrypoint.
- `packages/experimental/browser-lab/tests/cef-desktop-site-permissions.py`: shared launcher.
- `D:/HydraCEFPreview9/final/desktop-policy-provenance.json`: compatible artifact identities.

## Verification

Node syntax checks, Python AST parsing and CLI help, Node fixture-script/receipt validator tests, scoped CJS Oxlint, Markdown wrap/links, Agent Note format, documentation budgets and `git diff --check` pass. Full `doc-sync` and build-dependent repository lint remain unrun; the change contains no TypeScript or production input/lifecycle modification.

The first private runtime attempt is preserved at `D:/HydraCEFPreview9/final/desktop-agent-input.result.json`: Desktop exited1 before controller actions because the interactive smoke called `GetCursorPos` and received access denied. Benign desktop inheritance passed; no input-desktop HWND/foreground violations or processes requiring forced cleanup remained, and the home was removed. Protected binary and prior overlay hashes match `desktop-agent-input-preflight.json`.

The private selector baseline passes at `desktop-agent-input-private.result.json` in the same receipt directory. The held-fetch completion experiment fails at `desktop-agent-input-late.result.json`; takeover cancels that fetch. The authored subsequent-heartbeat variant passes at `desktop-agent-input-poll.result.json`.

Final receipt: `D:/HydraCEFPreview9/final/desktop-agent-input-final.result.json`, 5.4476s, Desktop/Host exit0, no remaining or forcibly cleaned processes, no owned input-desktop visibility/foreground violations, disposable home removed. Four inventories retain assigned A=1 and selected B=2. A receives trusted pointer, insertion, Backspace, selection and recovery input; B receives none. The old pending wait and client reject, the successor rejects the old index, and a new post-takeover page condition is observed by that successor. The pending fetch is open before takeover, then its response is destroyed unfinished and the page reports `TypeError`. Protected `.9` Desktop/CLI and normal `77daa` worker hashes remain unchanged; the final Host overlay is `D:/hcf-host-input-final` and its source hashes are in `desktop-agent-input-final-preflight.json`.

## Next Actions

The fixture is complete for its isolated acceptance scope. Physical hardware routing, OS pointer coordinates, visible virtual-cursor design, the model-driven `browser_task` loop and full original `.9` Site Permissions acceptance remain separate. No default switch, benchmark, push or publication is authorized by this fixture result.
