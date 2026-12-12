/** Bounded native import transport with strict terminal outcomes and cancellation. */
import type { ImportLimits, ImportProgress, ImportResult } from './types.ts'
import type { ClientTransportHooks } from '@hydraharness/harness-client-connection/client'
import { uploadResponse } from './upload.ts'

const FRAME_BYTES = 4 * 1024 * 1024

function carrier(): ClientTransportHooks['fetch'] | undefined {
  return (globalThis as { __HYDRA_TRANSPORT__?: ClientTransportHooks }).__HYDRA_TRANSPORT__?.fetch
}

function pageFetch(url: URL, init: RequestInit): Promise<Response> {
  const custom = carrier()
  return custom === undefined ? fetch(url, init) : custom(url, init)
}

function object(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function count(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

function failure(value: unknown, fallback: string): Error {
  return new Error(object(value) && typeof value.message === 'string' ? value.message : fallback)
}

/**
 * Read native Host limits before the import dialog is shown.
 * @param signal - cancels the limits request.
 * @returns validated archive limits.
 */
export async function readLimits(signal: AbortSignal): Promise<ImportLimits> {
  const method = 'deepseekChatImport/limits'
  const rpcId = crypto.randomUUID()
  const response = await pageFetch(new URL('api/' + method, document.baseURI), {
    method: 'POST', headers: { 'content-type': 'application/json' }, signal,
    body: JSON.stringify({ type: 'client-request', method, rpcId, payload: { args: {} } }),
  })
  if (!response.ok) throw new Error('DeepSeek chat import is unavailable on this Host.')
  const envelope: unknown = await response.json()
  if (!object(envelope) || envelope.type !== 'server-response' || envelope.rpcId !== rpcId || !object(envelope.result)) {
    throw new Error('The Host returned invalid import limits.')
  }
  const result = envelope.result
  if (result.ok !== true) throw failure(result.error, 'Could not read import limits.')
  const value = result.value
  if (!object(value) || !count(value.maxUploadBytes) || value.maxUploadBytes === 0
    || !count(value.maxSessions) || value.maxSessions === 0 || typeof value.account !== 'boolean') {
    throw new Error('The Host returned invalid import limits.')
  }
  return { maxUploadBytes: value.maxUploadBytes, maxSessions: value.maxSessions, account: value.account }
}

/**
 * Validate a selected archive before starting upload.
 * @param file - selected browser file.
 * @param limits - accepted Host limits.
 * @returns a user-facing reason when the selection cannot be imported.
 */
export function archiveError(file: File, limits: ImportLimits): string | undefined {
  if (!file.name.toLowerCase().endsWith('.zip') && !['application/zip', 'application/x-zip-compressed'].includes(file.type)) {
    return 'Choose a DeepSeek chat export ZIP file.'
  }
  if (file.size > limits.maxUploadBytes) return 'The selected archive exceeds this Host’s upload limit.'
  if (file.size === 0) return 'The selected archive is empty.'
  return undefined
}

function importResult(value: unknown): value is ImportResult {
  return object(value) && typeof value.workspaceId === 'string' && typeof value.workspacePath === 'string'
    && Array.isArray(value.sessionIds) && value.sessionIds.every(id => typeof id === 'string')
    && count(value.conversationCount) && count(value.omittedByLimit) && Array.isArray(value.skipped)
    && value.skipped.every(item => object(item) && typeof item.conversationId === 'string'
      && (item.title === null || typeof item.title === 'string') && typeof item.reason === 'string')
}

/**
 * Upload one export and read its complete progress stream.
 * @param file - archive selected by the user.
 * @param workspaceId - target workspace ID.
 * @param signal - cancels upload, parsing and Host work.
 * @param progress - receives validated Session progress.
 * @returns the Host's acknowledged import result.
 */
export async function uploadArchive(
  file: File, workspaceId: string, signal: AbortSignal, progress: (value: ImportProgress) => void,
): Promise<ImportResult> {
  const url = new URL('api/deepseek-chat-import/archive', document.baseURI)
  url.searchParams.set('workspaceId', workspaceId)
  const custom = carrier()
  const response = custom === undefined
    ? await uploadResponse(url, file, signal, progress)
    : await custom(url, { method: 'POST', headers: { 'content-type': 'application/octet-stream' }, body: file, signal })
  return readImportStream(response, signal, progress)
}

/**
 * Request an export for the Host's currently signed-in DeepSeek account.
 * @param workspaceId - target workspace ID.
 * @param signal - cancels the Host's wait and download.
 * @param progress - receives validated account and Session progress.
 * @returns the Host's acknowledged import result.
 */
export async function importAccount(
  workspaceId: string, signal: AbortSignal, progress: (value: ImportProgress) => void,
): Promise<ImportResult> {
  const response = await pageFetch(new URL('api/deepseek-chat-import/account', document.baseURI), {
    method: 'POST', headers: { 'content-type': 'application/json' }, signal,
    body: JSON.stringify({ workspaceId, client: {
      locale: navigator.language, timezoneOffsetSeconds: -new Date().getTimezoneOffset() * 60,
    } }),
  })
  return readImportStream(response, signal, progress)
}

async function readImportStream(
  response: Response, signal: AbortSignal, progress: (value: ImportProgress) => void,
): Promise<ImportResult> {
  if (!response.ok) {
    await response.body?.cancel()
    throw new Error(`Import request failed (${response.status}).`)
  }
  if (!response.headers.get('content-type')?.toLowerCase().startsWith('application/x-ndjson') || response.body === null) {
    await response.body?.cancel()
    throw new Error('The Host returned an invalid import stream.')
  }
  const reader = response.body.getReader()
  const decoder = new TextDecoder('utf-8', { fatal: true })
  let pending = ''
  let outcome: ImportResult | undefined
  let rejected: Error | undefined
  let previous = -1
  let total: number | undefined
  const aborted = (): void => { void reader.cancel().catch(() => {}) }
  signal.addEventListener('abort', aborted, { once: true })
  const accept = (line: string): void => {
    if (!line.trim()) return
    if (outcome !== undefined || rejected !== undefined) throw new Error('The Host sent data after the import outcome.')
    const frame: unknown = JSON.parse(line)
    if (!object(frame)) throw new Error('The Host returned an invalid import stream.')
    if (frame.type === 'progress' && count(frame.done) && count(frame.total)
      && frame.done <= frame.total && frame.done >= previous && (total === undefined || total === frame.total)) {
      previous = frame.done
      total = frame.total
      progress({ type: 'progress', done: frame.done, total: frame.total })
    } else if (frame.type === 'export' && ['requesting', 'waiting'].includes(String(frame.state))) {
      progress({ type: 'export', state: frame.state as 'requesting' | 'waiting' })
    } else if (frame.type === 'download' && count(frame.received)
      && (frame.total === null || count(frame.total) && frame.received <= frame.total)) {
      progress({ type: 'download', received: frame.received, total: frame.total })
    } else if (frame.type === 'outcome' && object(frame.outcome)) {
      if (frame.outcome.ok === true && importResult(frame.outcome.value)) {
        if (frame.outcome.reusedExportAt !== undefined && !count(frame.outcome.reusedExportAt)) {
          throw new Error('The Host returned an invalid export timestamp.')
        }
        outcome = {
          ...frame.outcome.value,
          ...(frame.outcome.reusedExportAt === undefined ? {} : { reusedExportAt: frame.outcome.reusedExportAt }),
        }
      }
      else if (frame.outcome.ok === false && object(frame.outcome.error)
        && typeof frame.outcome.error.reason === 'string' && typeof frame.outcome.error.message === 'string') {
        rejected = failure(frame.outcome.error, 'The import failed.')
      } else throw new Error('The Host returned an invalid import outcome.')
    } else throw new Error('The Host returned an invalid import stream.')
  }
  try {
    for (;;) {
      signal.throwIfAborted()
      const chunk = await reader.read()
      signal.throwIfAborted()
      pending += decoder.decode(chunk.value, { stream: !chunk.done })
      let newline: number
      while ((newline = pending.indexOf('\n')) !== -1) {
        const line = pending.slice(0, newline)
        if (new TextEncoder().encode(line).length > FRAME_BYTES) throw new Error('The import progress line exceeds its limit.')
        accept(line)
        pending = pending.slice(newline + 1)
      }
      if (new TextEncoder().encode(pending).length > FRAME_BYTES) throw new Error('The import progress line exceeds its limit.')
      if (chunk.done) break
    }
    if (pending.trim()) accept(pending)
    if (rejected !== undefined) throw rejected
    if (outcome === undefined) throw new Error('The import ended before the Host reported its outcome.')
    return outcome
  } finally {
    signal.removeEventListener('abort', aborted)
    await reader.cancel().catch(() => {})
    reader.releaseLock()
  }
}
