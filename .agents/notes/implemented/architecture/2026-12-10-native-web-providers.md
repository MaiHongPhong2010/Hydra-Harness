# Agent Note: Native Web providers and sealed HTML conversion

Status: implemented

Date: 2026-12-10

## Problem

The shared Rust Host needs search and anonymous page retrieval without a Node provider process. Search selection, credential references, auxiliary model logging, HTTP policy, decoded response limits and saved presentation must agree with the existing Web capability. Replacing the HTML converter also risks changing retrieved text and its citation identity.

## Decision

Keep provider selection, requests, policy, cancellation and result delivery in Rust. Preserve the [independent search selection](../../implemented/feature/2026-09-07-web-search-provider-selection.md) and [multi-query](../../implemented/feature/2026-08-17-web-search-multiple-queries.md) decisions: the shipped composition requires explicit saved selection, chat credentials do not imply search consent, and product search does not silently change providers. Standalone compositions retain their explicit fallback list. Snapshot only referenced credentials at operation entry and expose safe provider diagnostics.

Commit the exact DeepSeek auxiliary request event before contacting that provider. Concurrent queries cancel and drain siblings after a failure. Anonymous fetch validates every DNS answer, pins the approved addresses, disables ambient proxies and cookies, revalidates redirects, and accepts only configured exact-origin exceptions. Apply declared-length checks and decoded response bounds separately; decode compression through maintained streaming libraries with bounded buffers and awaited cancellation.

Generate one sealed QuickJS resource from the pinned canonical Turndown, Domino and GFM implementation and its existing conversion helpers. Node participates only in reproducible generation and the package freshness gate. The running guest has no filesystem, network, process or Host callbacks. A Host-owned formatter pool enforces validated deployment budgets, and conversion uses the configured tool deadline. Preserve dependency licenses in the distributed package.

The provider-selection and multi-query notes remain active because their routing, consent and merge requirements also govern the Cordis implementation. This decision owns the native transport, resource ownership and generated converter. Browser interaction retains its own authenticated profiles and policy.

## Alternatives considered

**Retain a Node subprocess for Web tools.** It keeps a required runtime dependency and adds a separate cancellation and credential lifecycle.

**Port HTML conversion with a different parser or regular expressions.** It changes table, malformed markup and whitespace behavior while creating another conversion implementation to maintain. Reusing the pinned pure converter preserves its observable behavior within the guest's resource limits.

**Give the formatter guest Host bindings.** The converter needs only an input string and a character budget. Filesystem, network and process access introduce authority unrelated to formatting.

**Collect compressed responses before decoding.** It removes streaming bounds and makes cancellation depend on an unbounded temporary body. Maintained decoders can consume a bounded channel and stop at the decoded limit.

## Consequences

Guest limits can reject expensive documents even when a Node implementation could convert them. The native JSON representation and scalar-safe truncation cannot preserve lone UTF-16 surrogates. These limitations must remain explicit until stronger parity evidence exists. Public-network behavior, supported-platform matrices and the final production profile and shortcut cutover require additional acceptance beyond local HTTP fixtures.

## Verification

All 77 Host unit tests and all 271 executable integration tests pass, including six assembled local-HTTP Web cases. These exercise provider selection, credential changes, safe probes, query merging, durable pre-network request logging, exact Markdown, charset and compression decoding, response limits, redirect policy, Code Mode and live/history metadata. Formatter checks validate sixty-five hashed inputs; disposable copies prove changed sources and generated resources are rejected. Seventeen package tests pass. The actual extracted distribution includes the unchanged formatter license notices and passes the [shared distribution checks](../../implemented/process/2026-12-10-native-package-build-and-validation.md) with no Node process in its runtime tree. Public-network and cross-platform acceptance remain unverified.
