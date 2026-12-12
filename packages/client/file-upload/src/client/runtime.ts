/** Background browser upload implementation for Blob and byte-stream bodies. */

import { Service, type Context } from '@hydraharness/cordis'
import type { ImageMediaType } from '@hydraharness/harness-attachment'
import type {
  ClientFileUploadHooks,
  FileUploadBody,
  FileUploadFetch,
  FileUploadRequest,
  FileUploadResponse,
  FileUploadService,
} from './contract.ts'

interface UploadWorkerStart {
  readonly url: string
  readonly body: FileUploadBody
  readonly headers: Readonly<Record<string, string>>
}

type UploadWorkerOutput =
  | { readonly kind: 'progress'; readonly loaded: number; readonly total?: number }
  | { readonly kind: 'complete'; readonly status: number; readonly body: string }
  | { readonly kind: 'error'; readonly message: string }

interface UploadWorkerScope {
  onmessage: ((event: MessageEvent<UploadWorkerStart>) => void) | null
  postMessage(message: UploadWorkerOutput): void
}

interface UploadXhr {
  readonly upload: { onprogress: ((event: ProgressEvent) => void) | null }
  status: number
  responseText: string
  withCredentials: boolean
  onload: ((event: ProgressEvent) => void) | null
  onerror: ((event: ProgressEvent) => void) | null
  open(method: string, url: string): void
  setRequestHeader(name: string, value: string): void
  send(body: Blob): void
}

type UploadWorkerFetch = (
  input: string,
  init: RequestInit & { readonly duplex: 'half' },
) => Promise<Response>

/**
 * Self-contained Worker body; its string form becomes the Blob Worker source.
 * @param scope - Worker global used for requests and progress messages.
 * @param createXhr - XMLHttpRequest factory used for Blob progress.
 * @param doFetch - Fetch carrier used for one-shot ReadableStream bodies.
 */
export function fileUploadWorker(
  scope: UploadWorkerScope = self,
  createXhr: () => UploadXhr = () => new XMLHttpRequest(),
  doFetch: UploadWorkerFetch = (input, init) => fetch(input, init),
): void {
  scope.onmessage = (event: MessageEvent<UploadWorkerStart>) => {
    const request = event.data
    if (request.body instanceof Blob) {
      const xhr = createXhr()
      xhr.open('POST', request.url)
      xhr.withCredentials = true
      for (const [name, value] of Object.entries(request.headers)) xhr.setRequestHeader(name, value)
      xhr.upload.onprogress = (progress) => {
        scope.postMessage({
          kind: 'progress',
          loaded: progress.loaded,
          ...(progress.lengthComputable ? { total: progress.total } : {}),
        } satisfies UploadWorkerOutput)
      }
      xhr.onload = () => {
        scope.postMessage({ kind: 'complete', status: xhr.status, body: xhr.responseText } satisfies UploadWorkerOutput)
      }
      xhr.onerror = () => {
        scope.postMessage({ kind: 'error', message: 'background upload transport failed' } satisfies UploadWorkerOutput)
      }
      xhr.send(request.body)
      return
    }
    if (!(request.body instanceof ReadableStream)) {
      scope.postMessage({ kind: 'error', message: 'background upload worker received an invalid body' })
      return
    }
    const source = request.body
    void (async () => {
      const reader = source.getReader()
      let loaded = 0
      const body = new ReadableStream<Uint8Array>({
        async pull(controller) {
          const item = await reader.read()
          if (item.done) {
            controller.close()
            return
          }
          if (!(item.value instanceof Uint8Array)) {
            throw new TypeError('background upload stream produced a non-Uint8Array chunk')
          }
          loaded += item.value.byteLength
          scope.postMessage({ kind: 'progress', loaded })
          controller.enqueue(item.value)
        },
        async cancel(reason) {
          await reader.cancel(reason)
        },
      })
      const response = await doFetch(request.url, {
        method: 'POST',
        headers: request.headers,
        credentials: 'include',
        body,
        duplex: 'half',
      })
      scope.postMessage({
        kind: 'complete',
        status: response.status,
        body: await response.text(),
      })
    })().catch((error: unknown) => {
      scope.postMessage({
        kind: 'error',
        message: error instanceof Error ? error.message : String(error),
      })
    })
  }
}

interface ClientFileUploadGlobal {
  __HYDRA_FILE_UPLOAD__?: ClientFileUploadHooks
}

interface FileUploadTransport {
  post(request: FileUploadRequest): Promise<FileUploadResponse>
}

/** Cordis service that owns one background carrier per upload operation. */
export class FileUploadRuntime extends Service implements FileUploadService {
  readonly available: boolean
  readonly maxConcurrentUploads: number
  private readonly transport: FileUploadTransport

  /**
   * @param ctx - providing Client context.
   * @param config - upload scheduling settings; invalid limits fail before requests start.
   */
  constructor(ctx: Context, config: import('./index.ts').Config = {}) {
    super(ctx, 'fileUpload')
    const concurrency = config.maxConcurrentUploads ?? 2
    if (!Number.isSafeInteger(concurrency) || concurrency < 1) {
      throw new Error('file-upload.maxConcurrentUploads must be a positive safe integer.')
    }
    this.maxConcurrentUploads = concurrency
    const hook = (globalThis as ClientFileUploadGlobal).__HYDRA_FILE_UPLOAD__
    this.available = hook !== undefined || !isFixturePage()
    this.transport = hook === undefined ? workerTransport() : customTransport(hook.fetch)
  }

  /**
   * Post one body with the carrier selected before Cordis boot.
   * @param request - target, body, cancellation, and progress observer.
   * @returns the response status and text body.
   */
  post(request: FileUploadRequest): Promise<FileUploadResponse> {
    if (!this.available) return Promise.reject(new Error('background upload is unavailable in fixture mode'))
    return this.transport.post(request)
  }

  /**
   * Stage exact file bytes in one Session and validate the Host's receipt.
   * @param sessionId - receiving Session identity.
   * @param body - raw file body.
   * @param name - optional display filename.
   * @param signal - upload cancellation.
   * @param onProgress - consumed-byte observer.
   * @returns a staged receipt or business failure; transport and malformed responses reject.
   */
  async upload(sessionId: string, body: FileUploadBody, name?: string, signal?: AbortSignal,
    onProgress?: FileUploadRequest['onProgress']): Promise<import('./contract.ts').FileUploadResult> {
    const query = new URLSearchParams({ sessionId })
    if (name !== undefined) query.set('name', name)
    return this.stage(query, body, fileUploadValue, signal, onProgress)
  }

  /**
   * Stage an image without encoding its bytes on the page thread.
   * @param sessionId - receiving Session identity.
   * @param body - browser image bytes.
   * @param mediaType - declared image MIME type.
   * @param name - optional display filename.
   * @param signal - upload cancellation.
   * @param onProgress - consumed-byte observer.
   * @returns the validated image receipt or Host refusal.
   */
  uploadImage(sessionId: string, body: Blob, mediaType: ImageMediaType, name?: string, signal?: AbortSignal,
    onProgress?: FileUploadRequest['onProgress']): Promise<import('./contract.ts').ImageUploadResult> {
    const query = new URLSearchParams({ sessionId, mediaType })
    if (name !== undefined) query.set('name', name)
    return this.stage(query, body, imageUploadValue, signal, onProgress)
  }

  private async stage<Value>(query: URLSearchParams, body: FileUploadBody, parse: (value: unknown) => Value,
    signal: AbortSignal | undefined, onProgress: FileUploadRequest['onProgress']): Promise<import('./contract.ts').UploadResult<Value>> {
    const response = await this.post({
      path: `/api/session/uploadFileBinary?${query}`,
      body,
      headers: { 'content-type': 'application/octet-stream' },
      ...(signal === undefined ? {} : { signal }),
      ...(onProgress === undefined ? {} : { onProgress }),
    })
    if (response.status !== 200) throw new Error(`File upload failed with HTTP ${response.status}.`)
    let result: unknown
    try {
      result = JSON.parse(response.body)
    } catch {
      throw new TypeError('Invalid file upload response.')
    }
    if (!isRecord(result) || typeof result.ok !== 'boolean') throw new TypeError('Invalid file upload response.')
    if (!result.ok) {
      const error = result.error
      if (!isRecord(error) || typeof error.code !== 'string' || typeof error.message !== 'string' || !isRecord(error.details)) {
        throw new TypeError('Invalid file upload refusal.')
      }
      return { ok: false, error: { code: error.code, message: error.message, details: error.details } }
    }
    return { ok: true, value: parse(result.value) }
  }
}

function fileUploadValue(value: unknown): import('./contract.ts').FileUploadValue {
  const file = isRecord(value) ? value.file : undefined
  if (!isRecord(value) || typeof value.receiptId !== 'string' || value.receiptId === ''
      || !isRecord(file) || typeof file.attachmentId !== 'string' || file.attachmentId === ''
      || typeof file.name !== 'string' || typeof file.bytes !== 'number' || !Number.isSafeInteger(file.bytes) || file.bytes < 0) {
    throw new TypeError('Invalid file upload receipt.')
  }
  return {
    receiptId: value.receiptId as import('./contract.ts').FileUploadReceiptId,
    file: {
      attachmentId: file.attachmentId as import('@hydraharness/harness-attachment').FileAttachmentRef['attachmentId'],
      name: file.name, bytes: file.bytes,
    },
  }
}

function imageUploadValue(value: unknown): import('./contract.ts').ImageUploadValue {
  const image = isRecord(value) ? value.image : undefined
  if (!isRecord(value) || typeof value.receiptId !== 'string' || value.receiptId === ''
    || !isRecord(image) || typeof image.attachmentId !== 'string' || image.attachmentId === ''
    || !(image.mediaType === 'image/png' || image.mediaType === 'image/jpeg' || image.mediaType === 'image/webp' || image.mediaType === 'image/gif')
    || !isSafeSize(image.bytes) || !isSafeSize(image.width) || image.width < 1 || !isSafeSize(image.height) || image.height < 1
    || (image.name !== undefined && typeof image.name !== 'string')
    || (image.originalDimensions !== undefined && !isDimensions(image.originalDimensions))) {
    throw new TypeError('Invalid image upload receipt.')
  }
  return {
    receiptId: value.receiptId as import('./contract.ts').FileUploadReceiptId,
    image: {
      attachmentId: image.attachmentId as import('@hydraharness/harness-attachment').ImageAttachmentRef['attachmentId'],
      mediaType: image.mediaType, bytes: image.bytes, width: image.width, height: image.height,
      ...(image.name === undefined ? {} : { name: image.name }),
      ...(image.originalDimensions === undefined ? {} : { originalDimensions: {
        width: image.originalDimensions.width, height: image.originalDimensions.height,
      } }),
    },
  }
}

function isSafeSize(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

function isDimensions(value: unknown): value is { width: number; height: number } {
  return isRecord(value) && isSafeSize(value.width) && value.width > 0
    && isSafeSize(value.height) && value.height > 0
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function customTransport(customFetch: FileUploadFetch): FileUploadTransport {
  return {
    async post(request) {
      const init: RequestInit & { duplex?: 'half' } = {
        method: 'POST',
        ...(request.headers === undefined ? {} : { headers: request.headers }),
        body: request.body,
        ...(request.body instanceof ReadableStream ? { duplex: 'half' as const } : {}),
        ...(request.signal === undefined ? {} : { signal: request.signal }),
      }
      const response = await customFetch(resolveUrl(request.path), init)
      return { status: response.status, body: await response.text() }
    },
  }
}

function workerTransport(): FileUploadTransport {
  return {
    post(request) {
      if (typeof Worker !== 'function') {
        return Promise.reject(new Error('background upload requires Web Worker support'))
      }
      const workerUrl = URL.createObjectURL(new Blob([
        `(${fileUploadWorker.toString()})()`,
      ], { type: 'text/javascript' }))
      const worker = new Worker(workerUrl, { name: 'hydra-file-upload' })
      URL.revokeObjectURL(workerUrl)
      return new Promise((resolve, reject) => {
        let settled = false
        const abort = (): void => {
          settled = true
          worker.terminate()
          request.signal?.removeEventListener('abort', abort)
          reject(new DOMException('The operation was aborted.', 'AbortError'))
        }
        const finish = (settle: () => void): void => {
          if (settled) return
          settled = true
          request.signal?.removeEventListener('abort', abort)
          worker.terminate()
          settle()
        }
        worker.onmessage = (event: MessageEvent<UploadWorkerOutput>) => {
          const output = event.data
          if (output.kind === 'progress') {
            request.onProgress?.({
              loaded: output.loaded,
              ...(output.total === undefined ? {} : { total: output.total }),
            })
          } else if (output.kind === 'complete') {
            finish(() => { resolve({ status: output.status, body: output.body }) })
          } else {
            finish(() => { reject(new Error(output.message)) })
          }
        }
        worker.onerror = (event) => {
          finish(() => { reject(new Error(event.message || 'background upload worker failed')) })
        }
        if (request.signal?.aborted === true) {
          abort()
          return
        }
        request.signal?.addEventListener('abort', abort, { once: true })
        const message: UploadWorkerStart = {
          url: resolveUrl(request.path).href,
          body: request.body,
          headers: request.headers ?? {},
        }
        if (request.body instanceof ReadableStream) worker.postMessage(message, [request.body])
        else worker.postMessage(message)
      })
    },
  }
}

function resolveUrl(path: string): URL {
  const pageLocation = Reflect.get(globalThis, 'location') as unknown
  const origin = typeof pageLocation === 'object' && pageLocation !== null
    && 'origin' in pageLocation && typeof pageLocation.origin === 'string'
    ? pageLocation.origin
    : undefined
  return new URL(path, origin === undefined || origin === 'null' ? 'http://hydra.internal' : origin)
}

function isFixturePage(): boolean {
  const pageLocation = Reflect.get(globalThis, 'location') as unknown
  return typeof pageLocation === 'object' && pageLocation !== null
    && 'search' in pageLocation && typeof pageLocation.search === 'string'
    && new URLSearchParams(pageLocation.search).has('fixture')
}
