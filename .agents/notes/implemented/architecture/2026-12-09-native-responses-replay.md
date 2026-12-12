# Agent Note: Native stateless Responses replay

Status: implemented

## Problem

The Rust model transport needs Responses support to serve configured routes without pi-ai or a Node process. Visible assistant text and function arguments alone cannot reconstruct a stateless reasoning request: the provider also returns ordered reasoning items, encrypted content, message IDs and assistant phase. Replaying unfinished items or carrying them to another credential can invalidate a later request.

## Decision

The [native Responses adapter](../../../../apps/desktop-rust/src/rust_host_responses.rs) sends `store: false`, requests encrypted reasoning and replays complete output items rather than relying on a remote response cursor. It follows the provider's [stateless migration guidance](https://developers.openai.com/api/docs/guides/migrate-to-responses) and [streaming events](https://developers.openai.com/api/reference/resources/responses/streaming-events/). Typed events feed the existing text, reasoning and tool stream. Item completion must agree with streamed prefixes; terminal output must agree with every completed item. Unsupported output kinds and malformed or unfinished streams fail before tool dispatch.

Successful responses use the existing `ReplayEnvelope.response` slot with a versioned `rust-responses` payload. The adapter retains ordered output items, including message content, and checks replayed text and calls against the canonical assistant content before sending them. This duplicates some durable content but preserves provider-owned fields without inventing a second lossy item representation. The envelope belongs to the exact provider, model, endpoint and effective credential fingerprint. Authentication retries build each request for its own credential, so a fallback cannot receive another credential's opaque state. Credential values never enter replay data. A different route, unknown replay version or unusable envelope receives canonical visible history and function results. Local tool IDs map back to the provider call IDs used by the retained items.

The common chat driver writes replay data with the terminal chunk and assistant message before dispatching any tool. Errors and cancellation retain no replay envelope. An output-token limit discards tool calls from durable assistant content and never dispatches them, for both supported protocols. The native Responses adapter also drops opaque state for an incomplete response, sacrificing reasoning continuity while keeping canonical continuation available. The [provider ownership decision](2026-07-14-provider-routed-llm-adapters.md) and [max-token alignment decision](../bug-fix/2026-08-15-max-token-replay-state-alignment.md) remain independently useful; per-block metadata retention across truncation belongs to the pi-ai implementation.

## Alternatives considered

Remote response cursors depend on provider retention and do not reconstruct a request from the local session log. Replaying the item-added event can preserve incomplete encrypted content. Keeping only text and tool arguments drops reasoning continuity. Sending opaque state after a credential or route change can bind a request to the wrong provider context. Reusing Chat Completions wire events cannot represent typed Responses output.

## Consequences

Headless, JSON-RPC, ACP and the shared chat driver use the same native route. Prompt images retain their durable attachment references and become Responses image parts at dispatch. Function tools keep their existing optional argument schemas through explicit non-strict mode. Event count, item count and buffered bytes are bounded. The [native reasoning policy](2026-12-09-native-reasoning-defaults.md) supplies explicit effort mappings and durable defaults. Account authentication, hosted tools and other provider protocols remain separate ports. The desktop launcher and Agent cookie profiles are unaffected.

## Verification

The [executable fixture](../../../../apps/desktop-rust/tests/fixtures/rust-host-responses.rs) runs real Headless and stdio processes with an empty executable search path. It covers a file tool turn, completed reasoning and phase replay after restart, credential changes, ACP images and refusals, malformed and interrupted streams, and truncated tool calls in both protocols. The [turn snapshot](../../../../apps/desktop-rust/tests/snapshots/native-responses-turn.json) and [failure snapshot](../../../../apps/desktop-rust/tests/snapshots/native-responses-failures.json) pin the assembled transcript. A separate Python controller splits UTF-8 SSE records across arbitrary bytes and observes the native process tree through a Headless run and stdio restart.
