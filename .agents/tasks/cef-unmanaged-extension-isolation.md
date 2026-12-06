# Task: CEF unmanaged extension isolation

Status: in_progress
Updated: 2026-12-05

## Objective

Prevent unmanaged Windows extension discovery in the CEF worker without changing user extension/policy registration, disabling the owned Hydra helper, or rewriting frozen source456 artifacts.

## Current State

Independent worktree `D:/hydra-cef-unmanaged-extensions`, branch `fix/cef-unmanaged-extension-isolation`, base `45628f26200c0eaf87d8a149af674e540c00a9ed`. Product source commit `017968a3116a5dad02622473b72a4d4d2efb7f32` adds one browser-process switch; callback configuration checks and proposed Agent Note accompany it. All actual source456 functional receipts and the 37,130,246-byte TEMP residue remain preserved under `D:/HydraCEFPointerPreviewRelease/acceptance` and `D:/hpi9qa`; package admission is pending.

## Next Actions

The std-only callback regression passes two configuration cases; both negative controls fail with exit 101 when the switch is removed. Markdown links/wrap, Agent Note format/classification, documentation budgets and `git diff --check` pass. Exact logs are under `D:/HydraCEFPointerPreviewRelease/acceptance/startup-candidate-check`. Full repository and runtime certification are not claimed.

`pnpm run doc-sync` stops before its gates with `ERR_PNPM_ABORTED_REMOVE_MODULES_DIR_NO_TTY` while trying to reinstall the shared dependency junction. No purge or hook bypass is used; the complete documentation gate remains blocked.

Normal pinned Windows build passes in fresh `D:/hue-t`, jobs 1, with no copied target cache. First attempt exits 101 at the missing selector dependency after 266.91s; a physical Playwright Core 1.61.1 copy with all file hashes verified permits the same-target retry in 53.12s. Candidate DLL SHA256 is `62d8b525f07a4e36064ac798d8258f82c1eb94330c8a21fa5318ab4a29628b15`; bootstrap/libcef and protected stock artifacts remain unchanged. Build receipts are in `acceptance/unmanaged-build`.

The native private helper case completes clear-cache and exits 0 with empty TEMP, but its unsupported persisted-helper predicate fails. Preserve `unmanaged-runtime-1/result.json`; `helper-operation.assessment.json` seals source and native evidence for the extension-only completion path. Empty `D:/hue9qa` remains retained.

Matched hybrid policy write/restore passes in 6.5514s/4.0349s with the exact stock456 app and fixture plus only the worker overridden. `hybrid-policy-1/receipt.json` records exit 0, empty Jobs, profile removal, private desktop absence, unchanged stock/candidate hashes and only two empty spill directories in retained `D:/hup9qa`. No installer files are observed. No stock baseline, installed app, notification delivery, BackgroundFetch or benchmark is rerun.

Root owns any next artifact, pointer/WSL matrix or fixture-owned TEMP finalization. Mandatory-policy behavior remains unproven. No old residue deletion, release, push or default switch is authorized by this task state.
