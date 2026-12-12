/** Bounded text pages fetched with the viewed Session's file authority. */

/** One Host-authorized line window of a regular text file. */
export interface TextPage {
  readonly absolutePath: string
  readonly version: string
  readonly bytes?: number
  readonly offset: number
  readonly text: string
  readonly lines: number
  readonly eof: boolean
}

/** Safe UI failure categories for an unavailable text page. */
export type TextPageFailure = 'unavailable' | 'missing' | 'notText' | 'tooLarge'

/** A page or a classified failure, excluding Host-private diagnostic text. */
export type TextPageResult = { readonly ok: true; readonly value: TextPage }
  | { readonly ok: false; readonly failure: TextPageFailure }

/** Read a page while the caller holds the corresponding resource and cancellation. */
export type ReadTextPage = (sessionId: string, path: string, offset: number, limit: number,
  signal: AbortSignal) => Promise<TextPageResult>

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function page(value: unknown, offset: number, limit: number): value is TextPage {
  return record(value) && typeof value.absolutePath === 'string' && value.absolutePath !== ''
    && typeof value.version === 'string' && value.version !== ''
    && (value.bytes === undefined || (typeof value.bytes === 'number' && Number.isSafeInteger(value.bytes) && value.bytes >= 0))
    && value.offset === offset && typeof value.text === 'string' && typeof value.eof === 'boolean'
    && typeof value.lines === 'number' && Number.isSafeInteger(value.lines) && value.lines >= 0 && value.lines <= limit
    && (value.lines > 0 || (value.text === '' && value.eof))
}

/**
 * Fetch a same-origin text page and classify HTTP or wire failures for the view.
 * @param sessionId - authorizing viewed Session.
 * @param path - file path carried by the declared deliverable.
 * @param offset - one-based first line.
 * @param limit - maximum lines to return.
 * @param signal - closing or navigating the preview aborts the request.
 * @returns validated page data or a failure category suitable for localized copy.
 */
export const readTextPage: ReadTextPage = async (sessionId, path, offset, limit, signal) => {
  const query = new URLSearchParams({ sessionId, path, offset: String(offset), limit: String(limit) })
  const response = await fetch(`api/workspace-files.read?${query}`, {
    signal, credentials: 'same-origin', mode: 'same-origin', redirect: 'error', cache: 'no-store',
  })
  if (!response.ok) return { ok: false, failure: 'unavailable' }
  const envelope: unknown = await response.json()
  if (record(envelope) && envelope.ok === true && page(envelope.value, offset, limit)) {
    return { ok: true, value: envelope.value }
  }
  if (record(envelope) && envelope.ok === false && record(envelope.error)) {
    switch (envelope.error.code) {
      case 'workspace-file/not-found': return { ok: false, failure: 'missing' }
      case 'workspace-file/not-text': return { ok: false, failure: 'notText' }
      case 'workspace-file/too-large': return { ok: false, failure: 'tooLarge' }
      default: break
    }
  }
  return { ok: false, failure: 'unavailable' }
}
