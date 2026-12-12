# @hydraharness/harness-sdk-client

The TypeScript client SDK for driving a Hydra harness runtime as a subprocess over stdio JSON-RPC — the design twin of the [Python SDK](../../../python/README.md) (`hydra-harness-sdk`), sharing the same runtime peer, protocol, and layering: `HydraHarness` is the high-level owned-run API, `HarnessClient` the lower-level protocol client. The package root enumerates the consumer interface: the two client layers, caller-facing types, and `JsonRpcResponseError`; source modules, normalization helpers, and subscription-delivery machinery are not consumer imports. A pure library: it registers nothing on a Cordis context; the runtime process it spawns is a complete harness whose composition its own `cordis.yml` decides.

Unlike the Python SDK, the launch spec is fully explicit (`command`/`args`): this package is for repo-adjacent TypeScript consumers — including the [`@hydraharness/harness-subagent-sdk`](../../subagent/subagent-sdk/README.md) backend and automation — that know which runtime they are launching. Bundled-runtime resolution (finding a packaged executable) remains the Python distribution's concern.

## HydraHarness

The SDK keeps runtime console windows hidden on Windows. Protocol input and output use the owned stdio pipes.

```ts
import { HydraHarness } from '@hydraharness/harness-sdk-client'

await using harness = new HydraHarness({
  launch: { command: 'node', args: ['lib/bin.js', 'cordis.yml'] },
  provider: 'deepseek-official',
  model: 'deepseek-v4-flash',
  maxTokens: 49_152,
})
const result = await harness.run('say hi')
console.log(result.finalResponse)
```

The subprocess starts lazily on first use and stays owned by the instance across `run()` calls; `close()` (or `await using`) is required so the child is always reaped. `start()` memoizes the `initialize` handshake (the workspace cwd — resolved absolute before it crosses the wire — plus an optional provider/model pair and positive `maxTokens` output cap). Omit both route fields to use the runtime's workspace or user default; provide both for an explicit override. A failed handshake reaps the runtime and swaps in a fresh client, so a later call retries with a new subprocess (until `close()`, which is terminal). The cap applies to each root-agent request and is inherited by in-process descendants; compaction plugins own their separate summary limits. `session(id?)` opens a named or fresh session handle.

For ordinary input, `run(input, { sessionId?, onNotification? })` owns one activity interval: it queues the prompt, waits until its `MessageId` appears in a durable `agent/inbox/spliced` receipt, then collects through the next whole-agent `idle`. It returns `RunResult { sessionId, finalResponse, finishReason, events, notifications }`. `finalResponse` is the last committed root-session assistant text in that interval, not a response causally assigned to the prompt; steering, injected context, and other queued work may contribute before idle. `events` contains root-session events, while `notifications` also contains descendants discovered from `subagent.started`, all in wire order. `finishReason` is the last root turn reason, or `null` when the runtime omits it; it is not a prompt-level status. Transport loss, timeout, and protocol violations reject; model outcomes remain observable in the event stream without being attributed to one input.

`HydraHarness.start()` requests `capabilities.sessionQuery`; only an explicitly true runtime response enables `session/query`. On that path, `run()` dispatches registered slash commands and waits for the exact command ID in `session.query.completed`, returning its `finalResponse` and `finishReason`. The subscription opens before dispatch, so immediate command completions are retained. Command event collection starts at its matching `command/run`; unrelated completions do not settle it. A rejected query is never retried as a prompt. Runtimes without the capability continue to receive `session/prompt`.

## HarnessClient

The native runtime accepts `prompt(sessionId, contentBlocks, { timeZone })` and high-level `run(input, { timeZone })`. `timeZone` is UTC or an IANA Area/Location name; the runtime validates and canonicalizes it before accepting the prompt. Omission samples the native runtime's process zone for that prompt. The logged user-message source retains the resolved zone without changing the prompt text or enqueue receipt.

Both prompt APIs accept `SdkPromptContentBlock[]`, re-exported with `SdkEncodedImageBlock` from this package. To submit a raster image, use `{ type: 'image', data: bytes.toString('base64'), mimeType: 'image/png', name: 'sample.png' }` alongside text blocks. The runtime validates and stores the image before returning its enqueue receipt; streamed results contain durable `ContentBlock` references. See the [protocol input types](../protocol/README.md#wire-types) for supported media types and the [Node server wiring](../server/README.md#wiring) for the required attachment provider.

The protocol client under the owned-run API: explicit `start()`/`initialize()`/`prompt()`/`query()`/`request()`/`close()`, plus notification subscriptions. `prompt()` returns the queued message id as soon as the runtime accepts it; it never waits for agent activity. `subscribe(filter?)` returns a `NotificationSubscription` (awaitable `next()`, non-blocking `tryNext()`, async iteration); `subscribeSessionTree(id)` scopes to one session and the descendants discovered from `subagent.started` lineage edges — the runtime notifies for every session in its context, and scoping is client-side, exactly like the Python SDK. Error surfaces are typed and exported from this package: `JsonRpcResponseError` (wire error response, code/data preserved), `RequestTimeoutError` (a configured bound elapsed), `SdkProtocolError` (a response outside the documented protocol), `TransportClosedError` (the runtime is gone — message carries the exit code and a bounded stderr tail).

`close()` requests protocol `shutdown` (bounded by `shutdownTimeoutMs`, default 1000 ms), then walks a stdin-EOF → SIGTERM → SIGKILL ladder (`disposeEofGraceMs` default 6000, `disposeGraceMs` default 3000) until the process has actually exited. The ladder is private to this client: it runs outside any harness context, so it cannot ride the [`@hydraharness/harness-subprocess`](../../subprocess/README.md) service — the seam's documented exception for SDK-managed transports. It is idempotent, and a closed client refuses reuse.

`HarnessClientOptions.env` replaces the child environment entirely when given (`undefined` inherits the parent's); callers own credential policy — `scrubbedParentEnv` from `@hydraharness/harness-subprocess` is the shared scrub base for isolation-minded launches.

Set `onUserQuestion(request, { signal })` on `HydraHarnessOptions` or its `launch` options to answer runtime questions, including Plan review. Initialization requests `capabilities.userQuestions` only when a callback is installed. The callback receives `{ sessionId, requestId, questions }` and returns `{ answers: [{ id, selected, custom? }] }`; use the question's `intent.approve` label for Plan approval, or return `{ cancelled: true }` to dismiss the request. Observe `signal` to release application work: a matching runtime cancellation, client closure, or transport failure aborts it, and late answers are discarded. Cancellation matches both identities, so another session's question stays live. The question types are re-exported from the SDK package root.

For additional server requests, call `client.start()` then `client.onRequest(async (method, params) => result)` before initialization. Native questions retain their dedicated callback; an unknown request without an additional handler produces a JSON-RPC error.

## Model Experience

None, as this is a client-process library; the model runs in the spawned runtime, whose experience is owned by the plugins its `cordis.yml` composes.

#### KV Cache effect

None; this package neither assembles nor sends a provider request.

## Known Limitations and Deferred Work

- **No bundled-runtime resolution** — callers name the runtime executable explicitly; packaged-executable discovery stays Python-side until a TypeScript distribution consumer exists.
- **No mid-turn cancel** — the wire has no prompt-cancel method; abandoning a turn means closing the runtime (see the protocol's [Known Limitations](../protocol/README.md)).
- **No per-prompt result or cancel** — low-level `prompt()` returns only an enqueue receipt; ordinary input uses receipt-to-idle collection, and abandoning it means closing the runtime.
- **Client→server notifications are unimplemented**; outbound requests and runtime question responses use JSON-RPC request/response frames.
