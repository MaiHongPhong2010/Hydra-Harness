# Agent Note: Native personalization and instruction context

Status: implemented

Date: 2026-12-10

## Problem

The Rust Host needs custom instructions, stable conversation tone and explicit local memories without reconstructing model input from mutable settings. Compaction can hide an instruction baseline while durable preferences must survive it. Document edits and memory commands also need the same writer ownership as chat mutations, with bounded filesystem access and no inferred permission to save memories.

## Decision

Port the [personalization semantics](../../../../packages/context/personalization/README.md) through the [native domain](../../../../apps/desktop-rust/src/rust_host_personalization.rs) and [Chat coordinator](../../../../apps/desktop-rust/src/rust_host_personalization_runtime.rs). Fold personality, memory policy and prior-step facts from raw durable history. Reconstruct instruction comparison state separately from the selected visible history. A hidden baseline cannot suppress guidance the model no longer sees; compaction therefore permits a fresh complete baseline. Global personality settings seed only an unstarted chat; a logged choice or an already-used implicit pragmatic default remains stable on resume.

Preserve the [workspace-context decision](../../implemented/feature/2026-06-24-workspace-context.md), [local overlays](../../implemented/feature/2026-07-21-local-instruction-overlay.md) and [per-candidate deduplication](../../implemented/feature/2026-07-21-instruction-load-all-dedup.md). Discover global instructions, root-to-cwd base and local candidates, fixed workspace `.hydra` instructions and successfully touched descendant scopes in canonical precedence order. For each authorized touch, resolve its parent in the same canonical form as the active directory before walking ancestors. A short Windows path or an aliased temporary root can otherwise lose a valid scope. An unresolved parent or a target outside the active directory contributes no new instructions. The [native instruction preparer](../../../../apps/desktop-rust/src/rust_host_instruction_context.rs) emits bounded, framed user-role guidance with typed source, baseline identity and per-candidate set/replace/remove digests. Distinct siblings remain independent; trimmed duplicate siblings render once. Unavailable sources retain established guidance rather than asserting removal. Changed discovery or budget identity supersedes the visible baseline explicitly.

Prepare contexts without changing live state, then append preference records and entered instruction/recall messages through the root Chat disk coordinator before the model request. Reconcile again after a history replacement before the next request in the same step. Successful first-party filesystem touches and explicit foreground Shell hints select descendant discovery; command strings do not. Web project access follows the same registered-root and private-storage checks as native file tools. Projectless Web sessions retain only global instructions. The durable source and rendered content remain together, preserving [context-form semantics](../../implemented/feature/2026-08-05-context-form-vocabulary.md) and model-visible provenance.

The [document owner](../../../../apps/desktop-rust/src/rust_host_personalization_storage.rs) resolves instruction targets from the profile or registered workspace identity, never an arbitrary caller path. Global edits target `AGENTS.md`; workspace edits target shared `.hydra/AGENTS.md` or local `.hydra/AGENTS.local.md`. Preserve the [instructions editor's byte-hash revisions](../../implemented/feature/2026-08-31-settings-personalization-section.md): read exact bytes, compare an optional expected SHA-256 revision against a fresh locked snapshot, and publish with filesystem version checks. Writes reject content above 65,536 UTF-8 bytes. Confined fixed-name files and private directories bound access; public RPCs retain their carrier trust checks.

Memory is opt-in through `memory.enabled`, false by default. Session `memory/policy` records preserve independent use/save choices. Recall enters a top-level chat's first eligible step as a sourced user message explicitly framed as untrusted background. Only explicit top-level `/memories` commands can accept text; model output and a save-enabled policy never constitute acceptance. Accepted text is trimmed and common secret patterns are redacted before private storage. The global profile file is bounded to 100 entries, 2,000 UTF-16 units per text and 32 KiB; malformed documents fail closed. Store no automatic extraction or hidden acceptance path.

Commit `command/run` before invoking a memory mutation, and record its result and any `memory/accepted` event through the same writer after completion. Omit raw command arguments so redacted secrets do not remain in its command record. While enabled, the native memory command occupies its name in both dispatch and the advertised roster; an imported command cannot present a different handler under that name. Retain the exact existing live Agent when opening an idle command writer, including pending instruction touches and autonomous-goal state. Retain operation ownership across caller cancellation and serialize document access with chat mutations. The file write and final log append are separate commits; a recorded command intent does not make them one filesystem transaction.

The four private document and memory RPCs require loopback access with same-origin browser metadata, matching the native private-control policy. The canonical notes remain active for their domain, editor and Cordis requirements. This decision owns native write coordination and context preparation, with explicit filesystem and refresh differences below.

## Alternatives considered

**Resolve every request's tone from current global settings.** It retroactively changes existing chats and makes historical model input depend on external mutable state.

**Use raw history for instruction suppression as well as preferences.** A compacted instruction message would remain marked loaded although absent from the model's visible context.

**Treat enabled memory generation as permission to save model suggestions.** It replaces explicit acceptance with inferred consent and creates an automatic memory feature outside the canonical local command model.

## Consequences

Native discovery follows same-root file links through confined handles but rejects off-root targets. This differs from the canonical [unconditional symlink-following decision](../../implemented/feature/2026-07-21-follow-instruction-symlinks.md); shared off-root instruction setups remain unsupported here.

The native preparer rescans bounded files without the canonical warm provider-version cache or excluded-scope bookkeeping. Read cost and performance parity are unproven. Native JSON cannot preserve lone UTF-16 surrogates. Secret-pattern redaction is heuristic, and local memories remain profile-global rather than workspace- or account-partitioned. Positive UI interactions, other-platform behavior and full profile migration retain separate acceptance.

## Verification

All 94 Host unit tests and all 284 executable integration tests pass on Windows. Actual RPC/model fixtures verify raw BOM/CRLF revisions, competing CAS writers, a full 65,536-byte document requiring JSON escaping, oversized-write refusal, scoped targets, secret redaction, explicit memory acceptance and removal, stable tone, once-only recall, direct and nested Code Mode touches, instruction replacement/removal, immediate pressure/overflow reinjection, projectless/private-root refusal and real Shell hints. A multibyte memory exceeds 1024 UTF-8 bytes while remaining within the 2000-unit UTF-16 limit; a 2001-unit entry is refused without changing storage.

The [personalization transcript](../../../../apps/desktop-rust/tests/snapshots/native-personalization.json) matches the canonical renderer oracle during an actual native model flow. Recorded compaction, Shell and command transcripts replay exactly; imported commands cannot override the enabled native memory command. A direct lifecycle test preserves the same live Agent, pending hints and durable sequence cursor across idle memory controls. The extracted normal package passes shared native-release and Agent-cookie checks without a Node child or production-profile mutation.
