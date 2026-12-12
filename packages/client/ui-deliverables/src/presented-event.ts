import type { SessionEventMap } from '@hydraharness/harness-session/types'

/** Current workspace file and its optional user-facing description. */
export interface PresentedFile {
  readonly path: string
  readonly description?: string
}

/** Deliverables declared by one successful call in its owning turn. */
export interface PresentedFilesData {
  readonly turn: number
  readonly callId: SessionEventMap['tool/call']['callId']
  readonly files: readonly PresentedFile[]
}

declare module '@hydraharness/harness-session/types' {
  interface SessionEventMap {
    /** Files declared by a successful `present` call. */
    'deliverables/presented': PresentedFilesData
  }
}
