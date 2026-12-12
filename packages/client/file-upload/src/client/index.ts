/** Browser background-upload Cordis service. */

import type { Context } from '@hydraharness/cordis'
import { FileUploadRuntime } from './runtime.ts'

export type {
  ClientFileUploadHooks,
  FileUploadBody,
  FileUploadFetch,
  FileUploadProgress,
  FileUploadRequest,
  FileUploadResponse,
  FileUploadReceiptId,
  FileUploadResult,
  FileUploadValue,
  ImageUploadResult,
  ImageUploadValue,
  UploadResult,
  FileUploadService,
} from './contract.ts'

declare module '@hydraharness/cordis' {
  interface Context {
    /** Browser service for non-aggregating Blob and byte-stream uploads. */
    fileUpload: import('./contract.ts').FileUploadService
  }
}

/** This transport service has no Cordis dependencies. */
export const inject: string[] = []

/** Browser upload scheduling configurable from the file-upload plugin entry. */
export interface Config {
  /** Positive safe integer; defaults to the pinned two-upload scheduling limit. */
  maxConcurrentUploads?: number
}

/**
 * Provide the browser background-upload service.
 * @param ctx - Client plugin context.
 * @param config - upload scheduling settings validated before service registration.
 */
export function apply(ctx: Context, config: Config = {}): void {
  ctx.plugin(FileUploadRuntime, config)
}
