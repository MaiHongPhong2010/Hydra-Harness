/** Session-addressed file metadata through the native Web Host. */
import type { ResourceProvider } from '@hydraharness/harness-client-ui-slots'
import type { RemoteResult } from '@hydraharness/harness-typert-protocol'

interface WorkspaceFileStat {
  readonly absolutePath: string
  readonly version: string
  readonly bytes?: number
}

declare module '@hydraharness/harness-client-ui-slots' {
  interface ResourceProtocolMap { file: WorkspaceFileStat }
}

type FileFrame = RemoteResult<WorkspaceFileStat>
const prefix = 'dsh-resource://file/'
const maxLine = 64 * 1024
const initialRetry = 500
const maxRetry = 5_000
const contentType = 'application/x-ndjson'
const terminal = new Set([
  'gateway/bad-request', 'workspace-file/unknown-workspace', 'workspace-file/access-denied', 'workspace-file/not-regular-file',
])

function encodeSegment(part: string): string {
  return encodeURIComponent(part).replace(/%3A/gi, ':')
}

/**
 * Address an absolute or workspace-relative path within one Session's filesystem.
 * @param sessionId - Session that owns resolution and access.
 * @param path - Host path under that Session's filesystem.
 * @returns An address with encoded components and normalized separators.
 */
export function sessionFileAddress(sessionId: string, path: string): string {
  const normal = path.replace(/\\/g, '/').replace(/^(?:\.\/)+/, '')
  return `${prefix}session/${encodeSegment(sessionId)}/${normal.split('/').map(encodeSegment).join('/')}`
}

function refused(code: string, message: string): FileFrame {
  return { ok: false, error: { code, message, details: {} } }
}

function resolveAddress(address: string): URLSearchParams | FileFrame {
  const unsupported = (): FileFrame => refused('workspace-file/unsupported-address', 'Invalid file resource address.')
  if (!address.startsWith(prefix)) return unsupported()
  const body = address.slice(prefix.length).split(/[?#]/u, 1)[0] ?? ''
  const [scope, ...segments] = body.split('/')
  try {
    const decoded = segments.map(part => decodeURIComponent(part))
    if (scope === 'absolute' && decoded.some(part => part !== '')) {
      return refused('workspace-file/unknown-workspace', 'A file resource requires a Session.')
    }
    const [sessionId, ...parts] = decoded
    if (scope !== 'session' || sessionId === undefined || sessionId === '' || parts.length === 0) return unsupported()
    return new URLSearchParams({ sessionId, path: parts.join('/') })
  } catch (error) {
    if (error instanceof URIError) return unsupported()
    throw error
  }
}

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function parseFrame(line: string): FileFrame {
  const envelope: unknown = JSON.parse(line)
  if (record(envelope) && envelope.ok === true && record(envelope.value)) {
    const { absolutePath, version, bytes } = envelope.value
    if (typeof absolutePath === 'string' && typeof version === 'string'
      && (bytes === undefined || (typeof bytes === 'number' && Number.isSafeInteger(bytes) && bytes >= 0))) {
      return { ok: true, value: { absolutePath, version, ...(bytes === undefined ? {} : { bytes }) } }
    }
  }
  if (record(envelope) && envelope.ok === false && record(envelope.error)) {
    const { code, message, details } = envelope.error
    if (typeof code === 'string' && typeof message === 'string' && record(details)) {
      return { ok: false, error: { code, message, details } }
    }
  }
  throw new Error('Invalid file resource frame.')
}

async function* readFrames(body: ReadableStream<Uint8Array>): AsyncIterable<FileFrame> {
  const reader = body.getReader()
  const decoder = new TextDecoder('utf-8', { fatal: true })
  let pending = ''
  let ended = false
  try {
    for (;;) {
      const next = await reader.read()
      if (next.done) {
        ended = true
        if (pending + decoder.decode() !== '') throw new Error('Incomplete file resource frame.')
        return
      }
      pending += decoder.decode(next.value, { stream: true })
      for (;;) {
        const newline = pending.indexOf('\n')
        if (newline < 0) break
        if (newline > maxLine) throw new Error('File resource frame is too large.')
        const line = pending.slice(0, newline)
        pending = pending.slice(newline + 1)
        if (line !== '') yield parseFrame(line)
      }
      if (pending.length > maxLine) throw new Error('File resource frame is too large.')
    }
  } finally {
    try {
      if (!ended) await reader.cancel()
    } catch (error) {
      // An aborted fetch already closed its body.
      if (!(error instanceof DOMException && error.name === 'AbortError')) throw error
    } finally {
      reader.releaseLock()
    }
  }
}

function beforeRetry(delay: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal.aborted) { resolve(); return }
    const release = (): void => {
      clearTimeout(timer)
      signal.removeEventListener('abort', release)
      resolve()
    }
    const timer = setTimeout(release, delay)
    signal.addEventListener('abort', release, { once: true })
  })
}

/**
 * Create the `file` protocol provider for the native Host observation route.
 * @param request - Fetch implementation, using the current application origin by default.
 * @returns A provider that shares metadata through the browser resource registry.
 */
export function fileResourceProvider(request: typeof fetch = globalThis.fetch.bind(globalThis)): ResourceProvider<'file'> {
  return {
    protocol: 'file',
    async *open(address, { signal }) {
      const query = resolveAddress(address)
      if (!(query instanceof URLSearchParams)) { yield query; return }
      let retry = initialRetry
      let previous: string | undefined
      const pending = (): boolean => !signal.aborted
      while (pending()) {
        try {
          const response = await request(`api/workspace-files.follow?${query}`, {
            headers: { Accept: contentType }, signal, credentials: 'same-origin', mode: 'same-origin',
            redirect: 'error', cache: 'no-store',
          })
          if (!pending()) { await response.body?.cancel(); return }
          const mediaType = response.headers.get('content-type')?.split(';', 1)[0]?.trim().toLowerCase()
          if (!response.ok || mediaType !== contentType || response.body === null) {
            await response.body?.cancel()
            if (response.status >= 500 && response.status !== 501) throw new Error('File resource Host is unavailable.')
            yield refused('workspace-file/unavailable', 'File updates are unavailable on this Host.')
            return
          }
          for await (const frame of readFrames(response.body)) {
            if (!pending()) return
            retry = initialRetry
            const key = JSON.stringify(frame)
            if (key !== previous) { previous = key; yield frame }
            if (!frame.ok && terminal.has(frame.error.code)) return
          }
        } catch {
          if (!pending()) return
          const frame = refused('workspace-file/disconnected', 'The file update stream closed.')
          const key = JSON.stringify(frame)
          if (key !== previous) { previous = key; yield frame }
        }
        await beforeRetry(retry, signal)
        retry = Math.min(maxRetry, retry * 2)
      }
    },
  }
}
