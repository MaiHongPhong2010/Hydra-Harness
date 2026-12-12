/**
 * Named wire types exchanged over the Hydra SDK's newline-delimited JSON-RPC stdio transport. The server
 * plugin (`@hydraharness/harness-sdk-jsonrpc-server`) and SDK clients share these shapes;
 * `serverInfo.name` stays the wire-stable `hydra-harness-sdk-runtime`.
 *
 * @module @hydraharness/harness-sdk-protocol/types
 */

import type { CommandExecution } from '@hydraharness/harness-commands/types'
import type { ContentBlock } from '@hydraharness/harness-llm'
import type { SessionEvent } from '@hydraharness/harness-session'
import type { SubagentStopReason } from '@hydraharness/harness-subagent'
import type { AskUserQuestionAnswer, AskUserQuestionItem } from '@hydraharness/harness-user-questions/types'

export type { CommandExecution } from '@hydraharness/harness-commands/types'

/** Parameters for the process-wide SDK handshake. */
export interface InitializeParams {
  /** Working directory recorded on every SDK-created session's header. */
  cwd: string
  /** Explicit provider route; omit with model to use the runtime's workspace or user default. */
  provider?: string
  /** Explicit model id; supply with provider. The server may mount a fallback adapter. */
  model?: string
  /** Optional positive output-token cap inherited by SDK-created agents and their in-process descendants. */
  maxTokens?: number
  /** Optional SDK features requested during initialization. */
  capabilities?: { sessionQuery?: boolean; userQuestions?: boolean }
}

/** Wire-stable server identity returned by initialization. */
export interface InitializeResult {
  /** Wire-stable server identity (`hydra-harness-sdk-runtime`) and version. */
  serverInfo: { name: string; version: string }
  /** Features enabled for this connection. */
  capabilities?: { sessionQuery?: boolean; userQuestions?: boolean }
}

/** Identity of a question batch within the SDK connection. */
export interface SdkUserQuestionCancelled {
  /** Runtime-generated identity used to correlate cancellation with the pending question. */
  requestId: string
  /** Session owning the question. */
  sessionId: string
}

/** Runtime request for structured human input during a turn. */
export interface SdkUserQuestionRequest extends SdkUserQuestionCancelled {
  /** Questions with their available choices, detail and optional presentation intent. */
  questions: AskUserQuestionItem[]
}

/** Human answers, with one entry for every question in the batch. */
export type SdkUserQuestionAnswer = AskUserQuestionAnswer

/** Structured answers or an explicit user dismissal. */
export type SdkUserQuestionResult = SdkUserQuestionAnswer | { cancelled: true }

/** One user turn on one SDK session. */
export interface SessionPromptParams {
  /** The SDK-side session id; an unknown id lazily creates the agent+session pair. */
  sessionId: string
  /** User content; inline images are admitted as durable attachments before enqueue. */
  contentBlocks: SdkPromptContentBlock[]
  /** User zone for this prompt: UTC or IANA Area/Location. Omitted, the native runtime samples its process zone. */
  timeZone?: string
}

/** Inline raster input admitted by the runtime before it enters durable history. */
export interface SdkEncodedImageBlock {
  /** Inline image discriminator. */
  type: 'image'
  /** Canonical base64-encoded image bytes. */
  data: string
  /** Declared image media type, verified against the decoded bytes. */
  mimeType: 'image/png' | 'image/jpeg' | 'image/webp' | 'image/gif'
  /** Optional display name, never a filesystem path. */
  name?: string
}

/** SDK input accepts durable content blocks and inline raster uploads. */
export type SdkPromptContentBlock = ContentBlock | SdkEncodedImageBlock

/** Durable enqueue receipt for one prompt. */
export interface SessionPromptResult {
  /** Identity of the queued user message. */
  messageId: string
}

/** Ordered SDK input routed through native prompt and command admission. */
export type SessionQueryParams = SessionPromptParams

/** A durable prompt receipt or the settled execution of a native command. */
export type SessionQueryResult =
  | ({ kind: 'prompt' } & SessionPromptResult)
  | { kind: 'command'; execution: CommandExecution }

/** The outcome of a native command and any model activity it started. */
export interface SessionQueryCompletedNotification {
  /** Session that received the command. */
  sessionId: string
  /** Identity shared with the command receipt and durable lifecycle events. */
  commandId: CommandExecution['commandId']
  /** Final assistant response or the outcome text of a command without model activity. */
  finalResponse: string
  /** Terminal command, Goal, or model outcome. */
  finishReason: string
}

/** Deployment-mapped SDK outcome: `ok` for an accepted result, `error` otherwise. */
export type SdkRunStatus = 'ok' | 'error'

/** `session.event` payload: one session-log event, streamed as it is recorded. */
export interface SessionEventNotification {
  /** Session the event belongs to (every session in the runtime, not only SDK-created ones). */
  sessionId: string
  /** The full session-log event envelope. */
  event: SessionEvent
}

/** Whole-agent lifecycle state for one session. */
export interface SessionStatusNotification {
  /** Session whose live agent changed status. */
  sessionId: string
  /** The whole-agent state after the transition. */
  status: 'idle' | 'running'
}

/** `subagent.started` payload: an in-runtime child session was created. */
export interface SubagentStartedNotification {
  /** The delegating session. */
  parentSessionId: string
  /** The new child session. */
  childSessionId: string
}

/** `subagent.finished` payload: an in-process subagent run ended (remote runs are not reported). */
export interface SubagentFinishedNotification {
  /** Subagent provider name that ran the child. */
  provider: string
  /** The child agent's id (equals {@link childSessionId} for local runs). */
  agentId: string
  /** The delegating session. */
  parentSessionId: string
  /** The child session. */
  childSessionId: string
  /** Deployment-mapped run outcome. */
  status: SdkRunStatus
  /** The provider-reported stop reason. */
  stopReason: SubagentStopReason
  /** The child's selected assistant output; absent when the child produced none. */
  lastAssistantMessage?: ContentBlock[]
}

/** Server-to-client notifications by JSON-RPC method name. */
export interface HarnessSdkNotificationMap {
  'user-question.cancelled': SdkUserQuestionCancelled
  'session.event': SessionEventNotification
  'session.status': SessionStatusNotification
  'session.query.completed': SessionQueryCompletedNotification
  'subagent.started': SubagentStartedNotification
  'subagent.finished': SubagentFinishedNotification
}

/** Runtime-to-host requests with their parameter and result types. */
export interface HarnessSdkHostRequestMap {
  'user-question/ask': { params: SdkUserQuestionRequest; result: SdkUserQuestionResult }
}

/** Client-to-server request methods with their param and result shapes. */
export interface HarnessSdkRequestMap {
  'initialize': { params: InitializeParams; result: InitializeResult }
  'session/prompt': { params: SessionPromptParams; result: SessionPromptResult }
  'session/query': { params: SessionQueryParams; result: SessionQueryResult }
  'shutdown': { params: undefined; result: Record<string, never> }
}
