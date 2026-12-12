# @hydraharness/harness-sdk-protocol

The shared wire protocol for the Hydra harness SDK runtime: one newline-delimited JSON-RPC 2.0 transport class plus the named request, result, and notification types both wire ends speak. The package root enumerates the protocol consumer interface; source modules are not exported as deep imports. The server side is the [`@hydraharness/harness-sdk-jsonrpc-server`](../server/README.md) plugin; clients are [`@hydraharness/harness-sdk-client`](../client/README.md) (TypeScript) and the [Python SDK](../../../python/README.md) (which mirrors these shapes but does not import them). A pure library — no plugin, no Config, no registration.

## Transport

`JsonRpcLineTransport` frames JSON-RPC 2.0 over caller-owned byte streams, one compact JSON frame per `\n`-terminated line. Frames with `id` and `method` are requests, `id` alone is a response, `method` alone is a notification; malformed JSON lines are ignored. `start()` attaches stream listeners, `close()` detaches them and rejects pending requests without destroying the streams. Missing request handlers answer `-32601`; handler rejections answer `-32603` with the error message. An error response rejects the pending `request()` with `JsonRpcResponseError`, which preserves the wire `code` and optional `data`. `JsonRpcTransportPeer` is the outbound surface (request/notify) the server class is typed against.

## Wire types

`types.ts` names the payloads shared by the runtime and SDK clients.

| Direction | Method | Types |
|---|---|---|
| client→server | `initialize` | `InitializeParams` → `InitializeResult` |
| client→server | `session/prompt` | `SessionPromptParams` → `SessionPromptResult` (durable enqueue receipt) |
| client→server | `session/query` | `SessionQueryParams` → `SessionQueryResult` (prompt receipt or command execution) |
| client→server | `shutdown` | no params → `{}` |
| server→client | `user-question/ask` | `SdkUserQuestionRequest` → `SdkUserQuestionResult` |
| server→client | `user-question.cancelled` | `SdkUserQuestionCancelled` (runtime abort) |
| server→client | `session.event` | `SessionEventNotification` (every session in the runtime, unfiltered) |
| server→client | `session.status` | `SessionStatusNotification` (whole-agent `running`/`idle` transition) |
| server→client | `session.query.completed` | `SessionQueryCompletedNotification` (terminal command activity) |
| server→client | `subagent.started` | `SubagentStartedNotification` |
| server→client | `subagent.finished` | `SubagentFinishedNotification` (in-process runs only) |

`HarnessSdkRequestMap` and `HarnessSdkNotificationMap` index these by method name. `SessionPromptResult.messageId` identifies the queued `UserMessage`; it does not identify a later assistant message, turn ending, or prompt result. Clients combine the open-ended `session.event` stream with agent-wide `session.status` according to their own activity ownership. `SubagentFinishedNotification.lastAssistantMessage` contains the child's last non-empty assistant message or, when no such message exists, its accumulated assistant text; the field is absent when the child produced neither. `InitializeParams.maxTokens` is an optional positive safe integer that caps each conversation-model output for SDK-created agents and their in-process descendants; omission allows the selected adapter's exact-model default to apply, or otherwise preserves provider behavior. The notification payload types depend on `SessionEvent` (`@hydraharness/harness-session`), `ContentBlock` (`@hydraharness/harness-llm`), and `SubagentStopReason` (`@hydraharness/harness-subagent`) — the protocol streams full session-log envelopes, so the session vocabulary is part of the wire contract. `serverInfo.name` stays the wire-stable `hydra-harness-sdk-runtime`.

`InitializeParams.provider` and `model` are an optional pair: omission selects the runtime's global user default; supplying only one rejects initialization. Defaults are resolved for each new session. Existing sessions retain their selected model.

`SessionPromptParams.contentBlocks` uses `SdkPromptContentBlock[]` for durable `ContentBlock` values and inline `SdkEncodedImageBlock` values `{ type: 'image', data, mimeType, name? }`. `data` is canonical base64. Supported MIME types are `image/png`, `image/jpeg`, `image/webp`, and `image/gif`. The display name is optional. The runtime converts inline bytes to durable image references before enqueue. Results and notifications use `ContentBlock`.

Clients request `initialize.capabilities.sessionQuery` to discover query support. A runtime that echoes `true` accepts `session/query` for that connection. Clients use `session/prompt` when the response omits that capability. A query's command receipt carries an execution ID. The client subscribes before sending the query because an immediate `session.query.completed` notification can arrive before the receipt. A command that starts model work completes after its activity settles.

Clients with a question callback advertise `initialize.capabilities.userQuestions`. A supporting runtime uses `HarnessSdkHostRequestMap` to ask for structured choices. Reply with `answers` or `{ cancelled: true }` to dismiss. Runtime cancellation carries the original `sessionId` and `requestId`, and closes the pending question.

## Model Experience

None, as this package defines the client-facing wire protocol; the model-visible surfaces belong to the runtime plugins composed behind the serving [`@hydraharness/harness-sdk-jsonrpc-server`](../server/README.md) entry.

#### KV Cache effect

None; this package neither assembles nor sends a provider request.

## Known Limitations and Deferred Work

- **No protocol-version negotiation** — the handshake carries only `serverInfo.version` (`0.0.1`, unvalidated by clients); pre-release stance, no compatibility promise.
- **No cancel or session-close methods** — a client abandons a turn by closing the runtime process; see the [`@hydraharness/harness-sdk-jsonrpc-server` README](../server/README.md).
