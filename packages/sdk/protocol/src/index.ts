/**
 * Shared wire protocol for the Hydra harness SDK runtime: the
 * newline-delimited JSON-RPC stdio transport plus the named request, result,
 * and notification types both wire ends speak. The runtime server plugin
 * (`@hydraharness/harness-sdk-jsonrpc-server`) serves this protocol; SDK clients
 * (`@hydraharness/harness-sdk-client`, the Python SDK) drive it.
 *
 * @module @hydraharness/harness-sdk-protocol
 */

export { JsonRpcLineTransport, JsonRpcResponseError } from './transport.ts'
export type { JsonRpcTransportPeer } from './transport.ts'
export type {
  CommandExecution,
  HarnessSdkHostRequestMap,
  HarnessSdkNotificationMap,
  HarnessSdkRequestMap,
  InitializeParams,
  InitializeResult,
  SdkRunStatus,
  SdkEncodedImageBlock,
  SdkPromptContentBlock,
  SdkUserQuestionAnswer,
  SdkUserQuestionCancelled,
  SdkUserQuestionRequest,
  SdkUserQuestionResult,
  SessionEventNotification,
  SessionStatusNotification,
  SessionPromptParams,
  SessionPromptResult,
  SessionQueryParams,
  SessionQueryResult,
  SessionQueryCompletedNotification,
  SubagentFinishedNotification,
  SubagentStartedNotification,
} from './types.ts'
