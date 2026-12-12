/** Browser ZIP upload with measured byte progress and streamed response text. */
import type { ImportProgress } from './types.ts'

const MAX_RESPONSE_CHARS = 32 * 1024 * 1024

/**
 * Bridge XHR's upload progress and incremental UTF-16 response into a readable response.
 * @param url - same-origin archive route.
 * @param file - selected archive bytes.
 * @param signal - cancels upload and response consumption.
 * @param progress - receives measured upload bytes.
 * @returns the response once its HTTP headers arrive.
 */
export function uploadResponse(
  url: URL, file: File, signal: AbortSignal, progress: (value: ImportProgress) => void,
): Promise<Response> {
  signal.throwIfAborted()
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest()
    let stream: ReadableStreamDefaultController<Uint8Array>
    let responded = false
    let finished = false
    let offset = 0
    const encoder = new TextEncoder()
    const cleanup = (): void => { signal.removeEventListener('abort', abort) }
    const fail = (error: Error): void => {
      if (finished) return
      finished = true
      cleanup()
      if (responded) stream.error(error)
      else reject(error)
    }
    const abort = (): void => {
      xhr.abort()
      fail(new DOMException('Import cancelled.', 'AbortError'))
    }
    const body = new ReadableStream<Uint8Array>({
      start(controller) { stream = controller },
      cancel() {
        finished = true
        cleanup()
        xhr.abort()
      },
    })
    const flush = (last: boolean): boolean => {
      const text = xhr.responseText
      if (text.length > MAX_RESPONSE_CHARS) {
        fail(new Error('The import response exceeds its limit.'))
        xhr.abort()
        return false
      }
      // XHR can expose half of a surrogate pair between network chunks.
      const tail = text.charCodeAt(text.length - 1)
      const end = !last && tail >= 0xd800 && tail <= 0xdbff ? text.length - 1 : text.length
      if (end > offset) {
        stream.enqueue(encoder.encode(text.slice(offset, end)))
        offset = end
      }
      return true
    }
    xhr.open('POST', url.href)
    xhr.setRequestHeader('content-type', 'application/octet-stream')
    xhr.upload.onprogress = (event) => {
      if (!finished && event.lengthComputable && Number.isSafeInteger(event.loaded) && Number.isSafeInteger(event.total)
        && event.loaded >= 0 && event.total > 0 && event.loaded <= event.total) {
        progress({ type: 'upload', sent: event.loaded, total: event.total })
      }
    }
    xhr.onreadystatechange = () => {
      if (!finished && !responded && xhr.readyState >= 2 && xhr.status >= 200) {
        responded = true
        resolve(new Response(body, {
          status: xhr.status, headers: { 'content-type': xhr.getResponseHeader('content-type') ?? '' },
        }))
      }
    }
    xhr.onprogress = () => { if (!finished && responded) flush(false) }
    xhr.onload = () => {
      if (finished) return
      if (!responded) {
        fail(new Error('The archive upload ended without an HTTP response.'))
        return
      }
      if (!flush(true)) return
      finished = true
      cleanup()
      stream.close()
    }
    xhr.onerror = () => { fail(new Error('The archive upload failed.')) }
    xhr.onabort = () => { fail(new DOMException('Import cancelled.', 'AbortError')) }
    signal.addEventListener('abort', abort, { once: true })
    try { xhr.send(file) }
    catch (error: unknown) { fail(error instanceof Error ? error : new Error('The archive upload failed.')) }
  })
}
