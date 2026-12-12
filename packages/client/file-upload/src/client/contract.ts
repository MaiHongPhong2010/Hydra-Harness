import type { Branded } from '@hydraharness/harness-brand'
import type { FileAttachmentRef, ImageAttachmentRef, ImageMediaType } from '@hydraharness/harness-attachment'
import type {} from '@hydraharness/harness-session-projection/types'

declare module '@hydraharness/harness-session-projection/types' {
  interface SessionProjectionMap {
    /** Whether the addressed Session accepts staged ordinary-file receipts. */
    fileUploads: boolean
    /** Whether the addressed Session accepts staged prompt-image receipts. */
    imageUploads: boolean
  }
}

/** Host-minted authority for a staged upload in exactly one Session. */
export type FileUploadReceiptId = Branded<'file-upload-receipt-id'>

/** Successfully staged ordinary file; the receipt authorizes prompt admission. */
export interface FileUploadValue {
  readonly receiptId: FileUploadReceiptId
  readonly file: FileAttachmentRef
}

/** Successfully staged image normalized by the Host attachment service. */
export interface ImageUploadValue {
  readonly receiptId: FileUploadReceiptId
  readonly image: ImageAttachmentRef
}

/** Validated upload outcome returned by the authenticated Host route. */
export type UploadResult<Value> =
  | { readonly ok: true; readonly value: Value }
  | {
    readonly ok: false
    readonly error: {
      readonly code: string
      readonly message: string
      readonly details: Readonly<Record<string, unknown>>
    }
  }

/** Ordinary-file receipt or validated Host refusal. */
export type FileUploadResult = UploadResult<FileUploadValue>
/** Normalized-image receipt or validated Host refusal. */
export type ImageUploadResult = UploadResult<ImageUploadValue>

/** Browser request body accepted by the background file-upload service. */
export type FileUploadBody = Blob | ReadableStream<Uint8Array>

/** Monotone byte progress reported while a browser body is consumed. */
export interface FileUploadProgress {
  readonly loaded: number
  readonly total?: number
}

/** One background upload request. */
export interface FileUploadRequest {
  readonly path: string
  readonly body: FileUploadBody
  readonly headers?: Readonly<Record<string, string>>
  readonly signal?: AbortSignal
  readonly onProgress?: (progress: FileUploadProgress) => void
}

/** Small response returned after the service has sent the body. */
export interface FileUploadResponse {
  readonly status: number
  readonly body: string
}

/** Browser upload service inherited by every Client Cordis scope. */
export interface FileUploadService {
  /** Whether this page has a Host-backed background upload carrier. */
  readonly available: boolean
  /** Validated deployment limit for concurrent staged-file uploads. */
  readonly maxConcurrentUploads: number
  /**
   * Post one Blob or one-shot byte stream without aggregating it on the page thread.
   * The call consumes a stream body and rejects with `AbortError` when its signal fires.
   * @param request - target, body, cancellation, and progress observer.
   * @returns the response status and text body.
   */
  post(request: FileUploadRequest): Promise<FileUploadResponse>
  /**
   * Stage one ordinary file without aggregating its bytes on the page thread.
   * @param sessionId - receiving Session; the receipt cannot be reused in another Session.
   * @param body - exact file bytes, consumed once for stream bodies.
   * @param name - display name, never a filesystem path.
   * @param signal - cancellation for this operation.
   * @param onProgress - consumed-byte progress observer.
   * @returns a validated receipt or Host refusal; transport failures reject.
   */
  upload(sessionId: string, body: FileUploadBody, name?: string, signal?: AbortSignal,
    onProgress?: (progress: FileUploadProgress) => void): Promise<FileUploadResult>
  /**
   * Stage one prompt image through the raw-byte carrier.
   * @param sessionId - receiving Session; its capability must advertise imageUploads.
   * @param body - browser image bytes without page-thread base64 aggregation.
   * @param mediaType - declared image type verified against bytes by the Host.
   * @param name - optional display filename.
   * @param signal - cancellation for this upload.
   * @param onProgress - consumed-byte observer.
   * @returns the normalized image receipt or Host refusal; transport failures reject.
   */
  uploadImage(sessionId: string, body: Blob, mediaType: ImageMediaType, name?: string, signal?: AbortSignal,
    onProgress?: (progress: FileUploadProgress) => void): Promise<ImageUploadResult>
}

/**
 * Fetch-shaped carrier installed by a page that owns its Host transport.
 * @param input - absolute same-origin upload URL.
 * @param init - raw request body, headers, and cancellation signal.
 * @returns the Host response.
 */
export type FileUploadFetch = (input: URL, init: RequestInit) => Promise<Response>

/** Pre-Cordis hook supplied by a page whose Host runs in another execution context. */
export interface ClientFileUploadHooks {
  readonly fetch: FileUploadFetch
}
