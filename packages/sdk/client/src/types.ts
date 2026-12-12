/**
 * Types for the TypeScript SDK client: launch options, notification shapes,
 * and owned activity results.
 *
 * @module @hydraharness/harness-sdk-client/types
 */

import type { ContentBlock } from '@hydraharness/harness-llm'
import type { SessionEvent } from '@hydraharness/harness-session'
import type { SdkUserQuestionRequest, SdkUserQuestionResult } from '@hydraharness/harness-sdk-protocol'

/** One server-to-client notification as received off the wire. */
export interface HarnessNotification {
  /** The JSON-RPC notification method name. */
  method: string
  /** The raw params object; see `HarnessSdkNotificationMap` for the shapes per method. */
  params: Record<string, unknown>
}

/** Predicate deciding whether a subscription receives a notification. */
export type NotificationFilter = (notification: HarnessNotification) => boolean

/** Launch and timeout options for {@link HarnessClient}. */
export interface HarnessClientOptions {
  /** Answer or dismiss runtime questions; observe the signal to release work on cancellation. */
  onUserQuestion?: (request: SdkUserQuestionRequest, context: { signal: AbortSignal }) => Promise<SdkUserQuestionResult>
  /** The runtime executable (the `hydra-jsonrpc-agent` bin, a packaged exe, or `node`). */
  command: string
  /** Arguments passed to {@link command}. */
  args?: string[]
  /** Working directory for the runtime process itself. */
  cwd?: string
  /**
   * The complete child environment. `undefined` inherits the parent env
   * verbatim; passing an object replaces it entirely, so callers own
   * credential policy (see `scrubbedParentEnv` in `@hydraharness/harness-subprocess`
   * for the shared scrub-then-merge base).
   */
  env?: NodeJS.ProcessEnv
  /** Per-request timeout (ms); `undefined` waits indefinitely (a turn can legitimately run long). */
  requestTimeoutMs?: number
  /** Bound (ms) on the protocol `shutdown` exchange inside `close()` (default 1000). */
  shutdownTimeoutMs?: number
  /** Grace (ms) for the runtime's stdin-EOF quiesce during `close()` (default 6000). */
  disposeEofGraceMs?: number
  /** Termination confirmation window (ms) after SIGTERM/SIGKILL during `close()` (default 3000). */
  disposeGraceMs?: number
}

/** Options for the high-level {@link HydraHarness} wrapper. */
export interface HydraHarnessOptions {
  /** Question callback forwarded to the runtime client, overriding the launch callback when supplied. */
  onUserQuestion?: HarnessClientOptions['onUserQuestion']
  /** Launch spec for the runtime subprocess (command, args, cwd, env, timeouts). */
  launch: HarnessClientOptions
  /** Workspace cwd recorded on every SDK-created session (default: the launch cwd, else `process.cwd()`). */
  cwd?: string
  /** Explicit provider route; omit with model to use the runtime's workspace or user default. */
  provider?: string
  /** Explicit model id, supplied together with provider. */
  model?: string
  /** Maximum output tokens for each conversation-model request. */
  maxTokens?: number
}

/** One owned prompt interval or native command completion. */
export interface RunResult {
  /** The session the activity ran on. */
  sessionId: string
  /** Native command response or concatenated text of the interval's last assistant message. */
  finalResponse: string
  /** Native command outcome or last ordinary turn reason; null when the runtime omits it. */
  finishReason?: string | null
  /** Every `session.event` payload for the root session, in wire order. */
  events: SessionEvent[]
  /** Every notification for the root session and discovered descendants, in wire order. */
  notifications: HarnessNotification[]
}

/** Re-exported content-block alias so SDK callers need no extra import. */
export type { ContentBlock }
export type { SdkEncodedImageBlock, SdkPromptContentBlock, CommandExecution, SessionQueryResult } from '@hydraharness/harness-sdk-protocol'
export type { SdkUserQuestionRequest, SdkUserQuestionAnswer, SdkUserQuestionResult, SdkUserQuestionCancelled } from '@hydraharness/harness-sdk-protocol'
