# Agent Note: Dedicated DeepSeek in the Rust Host

Status: implemented

## Problem

DeepSeek's dedicated adapter owns configuration, credential generations, request attribution and history rules beyond generic Completions compatibility. A provider-name alias cannot preserve those rules while allowing the independent pi-ai provider to coexist. The Rust Host also needs durable request facts that canonical session readers and both SDKs can retain.

## Decision

The optional native plugin registers `deepseek-official` independently of pi-ai's `deepseek`. Duplicate ownership makes the conflicting route unavailable before credentials or network dispatch. Disabling the native plugin allows a generic route with that id without adding dedicated serialization or identity headers. Configuration remains in `llm-deepseek`; the complete captured settings generation supplies endpoint, proxy, credential references, thinking, model declarations and retry policy. An externally invalid generation contributes none of those facts.

Advisory model entries constrain declared modalities and conversation endpoints while unknown ids remain text-only. Output-cap defaults and their durable provenance follow the [adapter-default decision](2026-07-30-adapter-owned-max-token-defaults.md). Explicit SDK and auxiliary caps override the configured default without treating it as a hard capacity. A disabled deployment offers only off; generic pi-ai configuration retains its separate requirement for a declared thinking level. Read-only `nativeDeepSeek` request metadata records the image budget and outstanding-read idle interval.

The native runtime reads and writes the existing bare UUID format described by the [shared identity decision](../feature/2026-07-31-telemetry-anonymous-user-id.md). Credential resolution precedes lazy identity creation. Memoization is profile-scoped; a deleted file retains the current process's id until restart. The [dedicated attribution rule](../feature/2026-08-11-deepseek-request-user-id-header.md) keeps identity and session headers outside the model body. Compaction attribution uses the adapter's captured identity rather than a provider-id comparison. Blocking identity and image reads retain the profile writer lease until their work finishes.

The dedicated provider supports [Messages and Files](2026-12-11-native-deepseek-messages-files.md). Its Chat Completions transport checks the encoded image budget before reading retained attachment bytes and places retained tool images in a user message after the tool results. [Durable image offload](2026-12-11-native-image-offload.md) owns occurrence selection and placeholder replay. The native projection preserves reasoning-only history and reasoning from other model sources. Generic adapters remove its dedicated reasoning markers before serialization.

The transport scopes its HTTP(S) proxy to the captured route. A draft discovery endpoint or proxy requires its own supplied key before changing the saved key's recipient. SSE framing accepts BOM and CR/LF variants, requires the terminating blank line and never flushes an incomplete EOF tail. All choices contribute ordered reasoning, text and tool fragments. Tool completion and the latest usage wait for `[DONE]`; missing sentinels, malformed JSON and unknown finish reasons retain distinct failure codes. Quota and context classification uses the canonical ASCII phrases with ECMAScript whitespace, word-boundary and UTF-16 span semantics. Wire token counts are validated before durable publication.

Native conversation recovery rotates credential references through logged retries. Calls without that retry owner buffer each key attempt and publish only a successful stream, including treating a completed empty attempt as a failure before choosing the next key. The Host caps that privileged buffer at 64 MiB. Network deadlines apply while headers or a body read are outstanding; comments count as activity, and slow consumers do not spend a read deadline.

## Alternatives considered

**Infer dedicated behavior from a generic route id.** A disabled dedicated plugin can leave a legitimate generic route with that id. Identity headers, defaults and reasoning passback must belong to the registered adapter instance.

**Resolve the endpoint and credentials independently.** A refused settings generation could pair one deployment's secret with another deployment's endpoint. The captured generation owns their references together, while credential values resolve for that call.

**Flatten tool text before locating omitted images.** Placeholders would move across text or require retaining a second complete tool result. The [durable projection](2026-12-11-native-image-offload.md) retains each occurrence's position until tool text is serialized.

**Publish fallback output immediately.** A failed key's partial tool call could become visible or execute before another key succeeds. Buffered direct fallback gives the successful attempt sole publication authority.

## Consequences

The native provider preserves distinct adapter behavior without a runtime Node process. Generic compatibility, [provider authentication](2026-12-09-native-provider-authentication.md), [request recovery](2026-12-09-native-model-request-recovery.md) and [call observations](2026-12-10-native-model-call-diagnostics.md) retain independent ownership; these active notes are partially related, not superseded. The Cordis adapter and anonymous-identity consumers remain supported and retain their own decisions. The [native title caller](2026-12-10-native-session-titles.md) selects title thinking independently of conversation defaults and preserves requested-cap attribution. Broader providers, plugin composition and distribution acceptance remain outside this provider port.

## Verification

The [real-process fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-deepseek.rs) and [application snapshot](../../../../apps/desktop-rust/tests/snapshots/native-deepseek-turn.json) exercise native Headless, SDK and Web behavior. Independent TypeScript and Python SDK clients resume one native chat; the built Cordis adapter reproduces four captured native request bodies and default headers, and canonical session/invariant/projection plugins consume the durable transcript. The [migration task](../../../tasks/rust-desktop-host.md) records executed checks, binary hashes and remaining acceptance work. Local fixtures do not prove provider entitlement.
