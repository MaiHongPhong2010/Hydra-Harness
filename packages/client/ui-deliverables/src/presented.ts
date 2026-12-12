/** Durable declaration readers and document-relative native file routes. */
import type { PresentedFile } from './presented-event.ts'

/** Desktop metadata supplied by the serving Host. */
export interface PresentedHost {
  name: string
  available: boolean
  fileManager: 'finder' | 'explorer' | 'directory' | null
}

/**
 * Validate Host metadata before displaying its destination or actions.
 * @param value - decoded HTTP response.
 * @returns whether the supported metadata fields are present.
 */
export function isPresentedHost(value: unknown): value is PresentedHost {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const host = value as Record<string, unknown>
  return typeof host.name === 'string' && typeof host.available === 'boolean'
    && (host.fileManager === null || host.fileManager === 'finder'
      || host.fileManager === 'explorer' || host.fileManager === 'directory')
}

/**
 * Validate a persisted file declaration without changing its original index.
 * @param value - one decoded files entry.
 * @returns whether the path and optional description can be displayed.
 */
export function isPresentedFile(value: unknown): value is PresentedFile {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const { path, description } = value as Record<string, unknown>
  return typeof path === 'string' && path.trim().length > 0
    && (description === undefined || typeof description === 'string')
}

/**
 * Validate the declaration envelope before projecting durable data.
 * @param value - decoded event payload.
 * @returns whether the event identifies a turn, call, and files array.
 */
export function isPresentedData(value: unknown): value is { turn: number; callId: string; files: unknown[] } {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const { turn, callId, files } = value as Record<string, unknown>
  return Number.isSafeInteger(turn) && typeof turn === 'number' && turn >= 1
    && typeof callId === 'string' && callId.length > 0 && Array.isArray(files)
}

/**
 * Address an authorized declaration rather than a caller-supplied path.
 * @param sessionId - viewed Session, including an inherited declaration in a fork.
 * @param seq - persisted declaration event sequence.
 * @param index - original position in the files array.
 * @returns document-relative native action URL.
 */
export function presentedFileUrl(sessionId: string, seq: number, index: number): string {
  return `api/present.open?${new URLSearchParams({ sessionId, seq: String(seq), index: String(index) })}`
}
