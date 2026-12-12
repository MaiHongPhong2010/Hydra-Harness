/** Native import limits and acknowledged archive results. */

/** Limits read when the user opens the import dialog. */
export interface ImportLimits {
  maxUploadBytes: number
  maxSessions: number
  account: boolean
}

/** Durable import result reported by the Host. */
export interface ImportResult {
  workspaceId: string
  workspacePath: string
  sessionIds: string[]
  conversationCount: number
  omittedByLimit: number
  skipped: { conversationId: string; title: string | null; reason: string }[]
  reusedExportAt?: number
}

/** Import phases displayed by upload and account transfers. */
export type ImportProgress =
  | { type: 'upload'; sent: number; total: number }
  | { type: 'progress'; done: number; total: number }
  | { type: 'export'; state: 'requesting' | 'waiting' }
  | { type: 'download'; received: number; total: number | null }
