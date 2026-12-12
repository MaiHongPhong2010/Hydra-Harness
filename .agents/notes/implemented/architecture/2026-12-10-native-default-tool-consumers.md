# Agent Note: Native default tool consumers

Status: implemented

Date: 2026-12-10

## Problem

The Node base bundle mounts version readers, Obsidian knowledge and media consumers independently of an Agent template's Todo selection. A native migration that follows only template rows can omit these shipped capabilities while still reporting complete RPC coverage. Native presets also need to preserve Host credential ownership when selecting those tools.

## Decision

The native registry provides two version readers, three Obsidian tools and four media tools. Builtin Standard and Code compositions select their registrations; an authored Agent receives only the names it declares. Schema generation and execution use the same captured configuration. The [preset ownership decision](2026-12-10-native-agent-preset-authoring.md) retains authority for pinning and tool selection.

Version readers use the calling session's authoritative events and the shared bounded reference formatter. They do not select a version, read another session or inject unread histories. `maxReferenceBytes` and `catalogPageSize` are consumer settings and may differ between Agents.

Obsidian's MCP endpoint and media settings stay Host-owned. Those settings include provider destinations, credential references, model routing and fallback behavior; permitting Agent overrides would let a preset redirect a Host credential. Selecting a tool must not replace or silently reset its inherited provider settings. Saved generation preferences and account grants also remain Host inputs.

Knowledge operations use the existing [MCP-only storage policy](2026-08-24-mcp-only-obsidian-knowledge-storage.md). Each model request offers the selected Obsidian tools and vault guidance only when the plugin is enabled and the Host resolves a nonempty `OBSIDIAN_API_KEY`. Vault guidance applies to requests that need the user's notes so web search and other independent work can proceed when Obsidian is unavailable. The wrapper verifies vault identity, keeps raw MCP methods outside the model registry and binds approval to the immutable prepared save before writing.

Media consumers preserve [generation endpoint selection](2026-10-02-generative-model-endpoints-and-fallback.md), bounded downloads, cancellation and immutable attachment publication. Generation-only Google metadata does not advertise a conversation adapter. Direct-only media calls refuse nested Code Mode execution before generation. Runtime availability and authentication errors remain explicit.

The [media presentation adapter](../../../../apps/desktop-rust/src/rust_host_media_presentation.rs) wraps cards as call or result views for both the WebSocket and history response. The [history schema](../../../../packages/host/apiproxy/src/api/sessions.schema.ts) rejects an entire page when any attached view lacks its discriminator. The native media fixture compares live views with the same session reopened after Host restart.

SDK and Headless admission futures use heap ownership under the [standalone startup policy](2026-12-08-rust-host-startup-preview.md). Inline copies of these futures can exhaust the Windows main thread's default stack before their first poll. The runtime retains the default 1 MiB stack reserve.

## Alternatives considered

**Treat these tools as optional custom plugins.** They are mounted by the shipped Node base bundle, so their absence changes the default model-visible capabilities.

**Expose a generic MCP catalog instead of knowledge wrappers.** It loses the narrow read/write policy and exposes remote operations outside the approval owner.

**Allow every consumer setting in Agent presets.** Provider endpoints and key references are not read limits; changing them can redirect Host authentication.

**Use registration counts as completion evidence.** A named tool does not prove its provider, storage, cancellation or approval behavior.

## Verification

The final Windows build passed 209 Host unit tests in 0.70 seconds, 16 library tests in 0.23 seconds and 348 executable HTTP integration tests in 42.33 seconds, with no failed, ignored or filtered cases. The verified Host SHA-256 is `9ceda6d661e5308b2fb49bd7cc137b6806e9a6365b1cdd05b5e99bbab083ead6`; the Desktop SHA-256 is `acbdc826243adf1246a170ade5b0b6ab3b73aa5ac1e7ac5878af29149194efba`.

The [version](../../../../apps/desktop-rust/tests/fixtures/rust-host-version-tools.rs), [knowledge](../../../../apps/desktop-rust/tests/fixtures/rust-host-knowledge.rs), [media](../../../../apps/desktop-rust/tests/fixtures/rust-host-media.rs) and [Gemini retrieval](../../../../apps/desktop-rust/tests/fixtures/rust-host-gemini-web-media.rs) fixtures exercise the assembled native runtime. Four new transcripts and two existing roster snapshots were recorded and replayed; the existing snapshots changed only by the nine declared tool names. The suite covers session authority, bounded reads, real local MCP reads and approved saves, captured provider requests, attachment publication and refusal paths.

Three ChatGPT image adapter unit cases and an assembled saved-preference case verify the captured HTTP request. Exact Code Mode schemas exclude all four media SDK functions, and nested calls issue no HTTP request. SDK and Headless executable cases pass with the unchanged stack reserve. The measured admission carrier frames total 8760 bytes, compared with 388792 bytes for inline ownership; the copied submission future is 408 bytes, compared with 380680 bytes. These measurements describe compiler frames and future copies, not total stack consumption.

## Consequences

Public-provider availability, codecs and platform behavior need separate acceptance; a local HTTP fixture does not establish them. Immutable media objects can remain unreferenced if cancellation or transcript publication fails after object publication. Distribution, startup benchmarking and the [profile activation proposal](../../proposed/architecture/2026-12-10-native-profile-composition.md) remain pending. Static inventory labels and these consumer fixtures do not certify an installation cutover.
