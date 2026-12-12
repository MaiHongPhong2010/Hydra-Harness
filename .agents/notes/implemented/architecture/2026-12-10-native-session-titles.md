# Agent Note: Session titles in the Rust Host

Status: implemented

## Problem

A native chat needs durable fallback names and explicit renames across Web, Headless and SDK access. Title events share the conversation's append sequence, while an idle session has no active driver writer. Opening another writer during a model stream could lose sequence or folded context state.

## Decision

The native title plugin follows the event and normalization rules of the [log-backed title capability](../feature/2026-07-21-log-backed-session-titles.md). Fallbacks use the first eligible human message in the full raw log, with text blocks joined by newlines. Later selected versions do not redefine the title's source. Positive word and UTF-8 byte limits live in the `session-title` namespace; fallback bytes cannot exceed accepted-title bytes.

Title commits hold the shared disk coordinator and use the current activity writer. An idle or blank chat opens the existing command writer, attaches its recovered state and publishes recovery events before the title. Explicit renames use user provenance and no human source sequences. The resulting log-only event updates projections without changing conversation messages, turn numbers or token usage. An unnamed chat projects a null title.

Complete persisted title records require normalized nonempty text and valid provenance. Fallback and provider source sequences must name earlier eligible human events in increasing order. User titles require an empty source list. A malformed complete record is rejected without repair; only an incomplete physical tail is recoverable through the existing writer lifecycle.

Forks preserve an inherited title in an ignorable, log-only `session/title-inherited` event containing the original `parentSessionId`, `sourceEventSeq` and complete title data. Repeated inheritance retains the ancestor citation domain and original pin meaning. It creates no local human source or synthetic user rename. Ordinary `session/title` validation still requires eligible local citations. The [version coordinator](2026-12-10-native-session-versions.md) owns fork selection and seed publication.

The first-prompt and all-prompts native providers share the canonical framing and request policy. The default composition enables the first provider; the alternative requires disabling it before enabling all-prompts. Both require the title service, and simultaneous providers fail validation. Each provider has its own settings namespace with explicit language, byte, token and deadline limits and an optional paired route override. Keyless fixtures explicitly disable both providers in their declared settings.

Each newly committed human message reserves work at its raw sequence. First-prompt activation matches the first eligible human sequence, even when one step claims several messages; all-prompts reserves a newer revision on each eligible message. Dispatch starts after the main route is logged, including unchanged-header steps. Raw input is captured from an independently opened committed log prefix, decoded outside the disk coordinator and limited to the reserved sequence. Later appends cannot extend that read. Per-message text digests validate complete historical request citations without keeping another full copy of every human text in folded context.

The caller appends the exact `session/title-llm-request` before model preparation and network dispatch. That record includes the provider identity, exact source sequences, route, system, identified plugin message and requested output cap. The model call has `session-title` diagnostic purpose and no conversation coordinates. Title output never dispatches tools or enters conversation messages or usage. A completed title may append after the main turn becomes idle; every mutation resolves the current writer again under the disk coordinator.

User rename and newer all-prompts revisions cancel older work. Shutdown cancels the title task set and awaits network completion, blocking source reads and admitted writes. The network future may be cancelled while the collector finishes its durable appends; joining both prevents a dropped persistence future from releasing the disk coordinator before its blocking write settles. Acceptance rechecks revision, user pin and deadline while holding the coordinator, including after reopening an idle writer.

Title calls select exact-model off, then minimal, or reject with `UNSUPPORTED_REASONING_EFFORT`; dedicated DeepSeek forces thinking off independently of its conversation defaults. Requested caps remain distinct from provider wire behavior. The pinned Codex adapter omits the title cap and uses explicit `none` effort with summary `off`. The pinned Anthropic adapter can expand a minimal-thinking wire cap; diagnostics and the title request retain the caller's requested cap. These rules belong to the title caller and do not change ordinary conversation or compaction policy.

Codex title calls use a unique ephemeral internal socket slot while preserving the original session in the provider request, prompt cache key and attribution headers. They share the runtime's connection limit and configured transport with conversations, but retain no title continuation or fallback state. A held title therefore cannot claim the conversation's busy key, evict its cached socket or replace its previous response id. This follows the pinned adapter's uncached concurrent-call behavior.

## Alternatives considered

**Write names into a separate metadata file.** This would give titles a second durability and replay mechanism. The canonical event already carries the accepted text and provenance.

**Retain an idle writer independently of the driver.** A later driver could advance a different writer's sequence and context. Every standalone mutation resolves the current writer under the same disk coordinator.

**Derive fallback names from the selected model surface.** Compaction and version selection can hide the first human input. Raw source sequences preserve title provenance without making titles part of model history.

**Decode background source history while holding the disk coordinator.** A large transcript would delay conversation writes. An independently opened finite prefix preserves the committed source while allowing later appends.

**Abort the whole background task on cancellation.** An admitted blocking append can outlive its async caller. Cancelling only network work and joining the collector keeps the write coordinator owned until persistence settles.

**Share the conversation's Codex socket slot or force auxiliary SSE.** Sharing rejects an overlapping request or replaces main continuation state. Forcing SSE overrides the configured transport. A one-shot internal title slot keeps the provider-visible session and shared resource limit while isolating client connection state.

## Consequences

Native titles share the existing log format and need no runtime Node process. Fallbacks and explicit renames need no model call; the enabled model provider adds auxiliary requests whose usage remains separately observable. Errors retain the latest title. Explicit service refresh, generic profile composition and dynamic provider replacement require additional native integration. The canonical title note retains the full provider-service semantics; the [native startup decision](2026-12-08-rust-host-startup-preview.md) retains distribution ownership.

## Verification

The [fallback application fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-titles.rs) and [snapshot](../../../../apps/desktop-rust/tests/snapshots/native-session-titles.json) exercise provenance, human eligibility, rename, restart and corrupt complete records. The [background-call fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-title-llm.rs), [provider-wire fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-title-models.rs) and [model-title snapshot](../../../../apps/desktop-rust/tests/snapshots/native-session-title-llm.json) exercise actual dispatch, late acceptance, supersession, deadlines, source validation and provider controls. The [WebSocket fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-title-codex-ws.rs) holds an auxiliary socket while the conversation completes and then reuses its own cached continuation. Independent TypeScript and Python SDK clients reopen the same native chat; canonical readers consume its title events. Executed checks and remaining migration work live in the [migration task](../../../tasks/rust-desktop-host.md).
