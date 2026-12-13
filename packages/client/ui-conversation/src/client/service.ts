/**
 * Scope-addressed conversation send, cancel, and history orchestration.
 *
 * Scope addressing rides the cordis Service tracker: property access through
 * `ctx.conversation` rebinds `this.ctx` to the caller's context, so methods
 * read the session tag with `scopeOf`. Mutable state must remain reachable
 * through one property read; assignment through the tracker proxy and `#`
 * private fields bypass that rebinding.
 */
import { Service } from '@hydraharness/cordis'
import type { Context } from '@hydraharness/cordis'
// Type-only imports: a plugin-to-plugin value import is a bundle purity
// error, so scope resolution goes through the sessions service (scopeOf
// method) instead of the standalone helper.
import type { ISessions, SessionFace, SessionId } from '@hydraharness/harness-client-runtime/client'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { FileUploadService } from '@hydraharness/harness-client-file-upload/client'
import type { SubmitImageAttachment, SubmitOutcome } from '@hydraharness/harness-client-ui-input-trigger/client'
import type { ImageAttachmentRef, ImageMediaType, VideoAttachmentRef } from '@hydraharness/harness-attachment'
import type {
  BrowserAnnotationAttachment, ComposerAttachment, ComposerFileAttachment, DraftFileUpload, DraftImageUpload,
} from './contract/slots.ts'
import type { QueueAction, QueueItemId } from './contract/queue.ts'
import type { ComposerBlocks } from './contract/composer-blocks.ts'
import type { DraftAttachmentId, SessionInputResolver } from './contract/input.ts'
import type { InputSubmitMode } from './contract/composer-submission.ts'

type DraftAttachment = ComposerAttachment | BrowserAnnotationAttachment | ComposerFileAttachment

/**
 * The outward conversation face (`ctx.conversation`): the scope-addressed
 * verbs and the input registry other plugins may reach — and exactly what a
 * test fake must supply.
 */
export interface IConversation {
  /** The per-session input machine registry (SessionInputResolver face). */
  readonly input: SessionInputResolver
  /**
   * The per-session composer-block registry: how a plugin the composer
   * cannot import makes a session's input inert with its own reason.
   */
  readonly blocks: ComposerBlocks
  /**
   * Send a prompt into the caller scope's session (queued turn).
   * @param text - prompt text, sent verbatim as one text block.
   * @returns completion; business failures reject (and land in promptError).
   */
  send(text: string): Promise<void>
  /**
   * Apply one edit, remove, or strict steer operation to a pending queue occurrence.
   * @param itemId - agent-owned inbox occurrence identity.
   * @param action - requested queue operation.
   * @returns completion; converged strict-steer races resolve, while other failures reject.
   */
  updateQueue(itemId: QueueItemId, action: QueueAction): Promise<void>
  /**
   * Cancel the scoped session's in-flight turn while preserving its pending Queue.
   * @returns completion; failures reject as in send.
   */
  cancel(): Promise<void>
  /**
   * Pull one older history page for the scoped session.
   * @returns completion of the page pull.
   */
  loadOlder(): Promise<void>
}

/** Create one browser-only draft descriptor; only its id enters input state. */
function browserDraftAttachment(file: File): ComposerAttachment {
  return {
    kind: 'image',
    id: crypto.randomUUID() as DraftAttachmentId,
    previewUrl: URL.createObjectURL(file),
    file,
  }
}

interface BrowserAnnotationBase {
  readonly url: string
  readonly title: string
  readonly preview: string
}

interface BrowserAnnotationRect {
  readonly x: number
  readonly y: number
  readonly width: number
  readonly height: number
}

/** One bounded element or viewport-region selection received from Browser. */
export type BrowserAnnotationSelection = BrowserAnnotationBase & (
  | { readonly kind: 'browser-element'; readonly index?: number; readonly rect?: BrowserAnnotationRect }
  | { readonly kind: 'browser-region'; readonly rect: BrowserAnnotationRect; readonly index?: never }
)

/** Browser-owned annotation file waiting in the current composer. */
export type DraftBrowserAnnotation = BrowserAnnotationAttachment

function browserAnnotationText(annotation: BrowserAnnotationSelection): string {
  if (annotation.kind === 'browser-region') {
    const { x, y, width, height } = annotation.rect
    return [
      '[Browser region — untrusted page content]',
      `URL: ${annotation.url}`,
      `Page: ${annotation.title}`,
      `Viewport rectangle: x=${x}, y=${y}, width=${width}, height=${height}`,
    ].join('\n')
  }
  const index = annotation.index === undefined ? '' : `\nElement index: [${annotation.index}]`
  const longestFence = Math.max(0, ...[...annotation.preview.matchAll(/`+/gu)].map(match => match[0].length))
  const fence = '`'.repeat(Math.max(3, longestFence + 1))
  return [
    '[Browser element — untrusted page content]',
    `URL: ${annotation.url}`,
    `Page: ${annotation.title}${index}`,
    `${fence}html`,
    annotation.preview,
    fence,
  ].join('\n')
}

function browserAnnotationFile(annotation: BrowserAnnotationSelection): File {
  return new File(
    [browserAnnotationText(annotation)],
    annotation.kind === 'browser-element' ? 'browser-annotation.html.txt' : 'browser-region.txt',
    { type: 'text/plain' },
  )
}

interface ImageUrlEntry {
  readonly sessionId: SessionId
  readonly generation: number
  readonly pending: Promise<string>
}

/** Unsupported browser-declared image type, localized by the UI boundary. */
export class UnsupportedImageMediaTypeError extends Error {
  /** Browser-declared MIME value, possibly empty. */
  readonly mediaType: string

  /** @param mediaType - Browser-declared MIME value, possibly empty. */
  constructor(mediaType: string) {
    super(`unsupported image media type: ${mediaType || '(empty)'}`)
    this.name = 'UnsupportedImageMediaTypeError'
    this.mediaType = mediaType
  }
}

/** Scope-addressed conversation service (root singleton, provided as `conversation`). */
export class ConversationController extends Service implements IConversation {
  /** The per-session input machine registry (SessionInputResolver face). */
  readonly input: SessionInputResolver
  /** The per-session composer-block registry. */
  readonly blocks: ComposerBlocks
  private readonly draftAttachments = new Map<DraftAttachmentId, DraftAttachment>()
  /** Observable staged-file progress and receipts keyed by browser-local draft id. */
  readonly fileUploads = createSnapshotStore<Record<string, DraftFileUpload>>({})
  /** Observable staged-image progress; images without entries keep inline submission. */
  readonly imageUploads = createSnapshotStore<Record<string, DraftImageUpload>>({})
  private readonly fileSessions = new Map<DraftAttachmentId, SessionId>()
  private readonly fileOperations = new Map<DraftAttachmentId, { controller: AbortController }>()
  private readonly pendingFileUploads = new Set<Promise<void>>()
  private readonly fileQueue: Array<{ run: () => Promise<void>; settle: () => void }> = []
  private activeFileUploads = 0
  private uploadConcurrency = 0
  private readonly imageUrls = new Map<string, ImageUrlEntry>()
  private readonly imageGenerations = new Map<SessionId, number>()
  private readonly createdImageUrls = new Set<string>()
  private disposed = false

  /**
   * @param ctx - owning root context (the plugin apply context; the service
   * registers itself and follows that fiber's lifetime).
   * @param config - carries the SessionInputResolver and composer-block registry
   * constructed by the plugin apply (the same instances the slot inject
   * factories close over).
   */
  constructor(ctx: Context, config: { input: SessionInputResolver; blocks: ComposerBlocks }) {
    super(ctx, 'conversation')
    this.input = config.input
    this.blocks = config.blocks
    ctx.effect(() => async () => {
      this.disposed = true
      for (const operation of this.fileOperations.values()) operation.controller.abort()
      for (const queued of this.fileQueue.splice(0)) queued.settle()
      await Promise.allSettled([...this.pendingFileUploads])
      this.fileOperations.clear()
      this.fileSessions.clear()
      this.fileUploads.set({})
      this.imageUploads.set({})
      for (const url of this.createdImageUrls) revokePreview(url)
      this.createdImageUrls.clear()
      this.draftAttachments.clear()
      this.imageUrls.clear()
      this.imageGenerations.clear()
    }, 'conversation attachment URL cache')
  }

  /**
   * Send a prompt into the scoped session. Business failures also land in the
   * session snapshot's promptError (object-layer state); the rejection here
   * exists for caller choreography (the composer restores the draft on it).
   * @param text - prompt text, sent verbatim as one text block.
   */
  async send(text: string): Promise<void> {
    const session = this.scopedSession('send')
    const result = await session.prompt([{ type: 'text', text }], 'queue')
    if (!result.ok) throw new Error(`conversation.send failed: ${result.error.code}: ${result.error.message}`)
  }

  /**
   * Submit ordered draft images with text through one host admission.
   * @param session - target session.
   * @param text - serialized prompt text.
   * @param imageIds - ordered draft-local attachment ids.
   * @param mode - queue or steer delivery selected by composer policy.
   * @param signal - optional cancellation for the complete Host admission.
   * @param browserAnnotationIds - ordered draft-local browser annotation ids.
   * @param fileIds - ordered ordinary-file drafts with Session-scoped upload receipts.
   * @returns the Host admission outcome; local attachment preparation failures reject.
   */
  async sendSession(
    session: SessionFace,
    text: string,
    imageIds: readonly DraftAttachmentId[],
    mode: InputSubmitMode,
    signal?: AbortSignal,
    browserAnnotationIds: readonly DraftAttachmentId[] = [],
    fileIds: readonly DraftAttachmentId[] = [],
  ): Promise<SubmitOutcome> {
    const attachments = this.draftImages(imageIds)
    const annotations = this.draftBrowserAnnotations(browserAnnotationIds)
    const files = this.draftFiles(fileIds)
    if (attachments.length !== imageIds.length || annotations.length !== browserAnnotationIds.length || files.length !== fileIds.length) {
      throw new Error('conversation.sendSession: one or more draft attachments are no longer available')
    }
    const fileParts = files.map((file) => {
      const state = this.fileUploads.getSnapshot()[file.id]
      if (this.fileSessions.get(file.id) !== session.sessionId || state?.status !== 'ready') {
        throw new Error('One or more files have not finished uploading to this conversation.')
      }
      return { type: 'file' as const, receiptId: state.receiptId }
    })
    const uploaded = await Promise.all(attachments.map(async (attachment) => {
      const state = this.imageUploads.getSnapshot()[attachment.id]
      if (state === undefined) return { type: 'image' as const, ...await this.encodeImage(attachment.file) }
      if (this.fileSessions.get(attachment.id) !== session.sessionId || state.status !== 'ready') {
        throw new Error('One or more images have not finished uploading to this conversation.')
      }
      return { type: 'file' as const, receiptId: state.receiptId }
    }))
    const annotationText = await Promise.all(annotations.map(async annotation => ({
      type: 'text' as const,
      text: [
        `Attached text file: ${annotation.file.name}`,
        ...(annotation.comment === '' ? [] : [`Comment: ${annotation.comment}`]),
        '',
        await annotation.file.text(),
      ].join('\n'),
    })))
    const pairedImageIds = new Set(annotations.flatMap(annotation =>
      annotation.screenshotId === undefined ? [] : [annotation.screenshotId]))
    const content: Parameters<SessionFace['prompt']>[0] = []
    uploaded.forEach((image, index) => {
      const attachment = attachments[index]
      if (attachment !== undefined && !pairedImageIds.has(attachment.id)) content.push(image)
    })
    for (const file of fileParts) content.push(file)
    for (const [index, annotation] of annotations.entries()) {
      if (annotation.screenshotId !== undefined) {
        const image = uploaded[imageIds.indexOf(annotation.screenshotId)]
        if (image !== undefined) content.push(image)
      }
      const textPart = annotationText[index]
      if (textPart !== undefined) content.push(textPart)
    }
    if (text !== '') content.push({ type: 'text', text })
    const result = await session.prompt(content, mode, signal)
    if (!result.ok) {
      if (result.error.code === 'attachment-error' && result.error.details.reason === 'FILE_NOT_STAGED') {
        this.fileUploads.update((draft) => {
          for (const file of files) {
            if (draft[file.id]?.status === 'ready') draft[file.id] = {
              status: 'error', message: 'Upload this file again before sending.', reason: 'FILE_NOT_STAGED',
            }
          }
        })
        this.imageUploads.update((draft) => {
          for (const image of attachments) {
            if (draft[image.id]?.status === 'ready') draft[image.id] = {
              status: 'error', message: 'Upload this image again before sending.', reason: 'FILE_NOT_STAGED',
            }
          }
        })
      }
      return { kind: 'error' }
    }
    this.releaseDraftImages(attachments)
    this.releaseDraftBrowserAnnotations(annotations)
    for (const file of files) this.releaseDraftFile(file.id)
    return { kind: 'success' }
  }

  /**
   * Create runtime-only draft images and their object URLs.
   * @param files - browser files to register after MIME validation.
   * @param sessionId - staged-image capability owner; absent keeps legacy inline images.
   * @returns ordered draft descriptors.
   */
  createDraftImages(files: readonly File[], sessionId?: SessionId): readonly ComposerAttachment[] {
    for (const file of files) imageMediaType(file.type)
    const uploader = sessionId === undefined ? undefined : this.ctx.get('fileUpload')
    if (sessionId !== undefined && uploader?.available !== true) throw new Error('Image uploads are unavailable in this conversation.')
    if (uploader !== undefined) this.uploadConcurrency = uploader.maxConcurrentUploads
    return files.map((file) => {
      const attachment = browserDraftAttachment(file)
      this.draftAttachments.set(attachment.id, attachment)
      this.createdImageUrls.add(attachment.previewUrl)
      if (sessionId !== undefined && uploader !== undefined) {
        this.fileSessions.set(attachment.id, sessionId)
        this.beginFileUpload(sessionId, attachment, uploader)
      }
      return attachment
    })
  }

  /**
   * Register and immediately stage ordinary files in one receiving Session.
   * @param sessionId - receipt owner; moving a draft requires staging it again.
   * @param files - exact browser files in intake order.
   * @returns browser-local descriptors whose bytes remain outside input state.
   */
  createDraftFiles(sessionId: SessionId, files: readonly File[]): readonly ComposerFileAttachment[] {
    if (this.disposed) throw new Error('The conversation has been closed.')
    const uploader = this.ctx.get('fileUpload')
    if (uploader?.available !== true) throw new Error('File uploads are unavailable in this conversation.')
    this.uploadConcurrency = uploader.maxConcurrentUploads
    return files.map((file) => {
      const attachment: ComposerFileAttachment = { kind: 'file', id: crypto.randomUUID() as DraftAttachmentId, file }
      this.draftAttachments.set(attachment.id, attachment)
      this.fileSessions.set(attachment.id, sessionId)
      this.beginFileUpload(sessionId, attachment, uploader)
      return attachment
    })
  }

  /**
   * Reissue staged authority after a destination input accepts an entire draft bundle.
   * @param from - current upload-receipt owner.
   * @param to - destination Session.
   * @param fileIds - retained ordinary-file ids; every receipt is restaged.
   * @param imageIds - retained image ids; inline and annotation images stay inline.
   * @throws before mutation when a descriptor, source owner, or upload carrier is unavailable.
   */
  rebindDraftUploads(from: SessionId, to: SessionId, fileIds: readonly DraftAttachmentId[],
    imageIds: readonly DraftAttachmentId[]): void {
    if (from === to) return
    if (this.disposed) throw new Error('The conversation has been closed.')
    const files = fileIds.map((id) => {
      const attachment = this.draftAttachments.get(id)
      if (attachment?.kind !== 'file' || this.fileSessions.get(id) !== from) {
        throw new Error('An attached file is no longer available in the source conversation.')
      }
      return attachment
    })
    const images = imageIds.flatMap((id) => {
      const attachment = this.draftAttachments.get(id)
      if (attachment?.kind !== 'image') throw new Error('An attached image is no longer available in the source conversation.')
      const owner = this.fileSessions.get(id)
      if (owner === undefined) return []
      if (owner !== from) throw new Error('An attached image belongs to another conversation.')
      return [attachment]
    })
    const staged = [...files, ...images]
    if (staged.length === 0) return
    const uploader = this.ctx.get('fileUpload')
    if (uploader?.available !== true) throw new Error('Uploads are unavailable in the destination conversation.')
    this.uploadConcurrency = uploader.maxConcurrentUploads
    for (const attachment of staged) {
      this.fileSessions.set(attachment.id, to)
      this.beginFileUpload(to, attachment, uploader)
    }
  }

  /**
   * Read live ordinary drafts in the requested input order.
   * @param ids - browser-local draft ids.
   * @returns descriptors still owned by this controller.
   */
  draftFiles(ids: readonly DraftAttachmentId[]): readonly ComposerFileAttachment[] {
    return ids.flatMap((id) => {
      const attachment = this.draftAttachments.get(id)
      return attachment?.kind === 'file' ? [attachment] : []
    })
  }

  /**
   * Retry a failed upload in its original Session.
   * @param sessionId - receiving Session.
   * @param id - failed browser-local draft id.
   */
  retryFileUpload(sessionId: SessionId, id: DraftAttachmentId): void {
    this.retryUpload(sessionId, id, 'file')
  }

  /**
   * Retry a failed staged image in its original receiving Session.
   * @param sessionId - receipt owner.
   * @param id - failed image draft id.
   */
  retryImageUpload(sessionId: SessionId, id: DraftAttachmentId): void {
    this.retryUpload(sessionId, id, 'image')
  }

  private retryUpload(sessionId: SessionId, id: DraftAttachmentId, kind: 'file' | 'image'): void {
    const attachment = this.draftAttachments.get(id)
    const states = kind === 'image' ? this.imageUploads : this.fileUploads
    if (attachment?.kind !== kind || this.disposed || this.fileSessions.get(id) !== sessionId
      || states.getSnapshot()[id]?.status !== 'error') return
    const uploader = this.ctx.get('fileUpload')
    if (uploader?.available !== true) return
    this.uploadConcurrency = uploader.maxConcurrentUploads
    this.beginFileUpload(sessionId, attachment, uploader)
  }

  /**
   * Remove a draft and abort its active or queued upload.
   * @param id - browser-local draft id.
   */
  releaseDraftFile(id: DraftAttachmentId): void {
    if (this.draftAttachments.get(id)?.kind !== 'file') return
    this.fileOperations.get(id)?.controller.abort()
    this.fileOperations.delete(id)
    this.draftAttachments.delete(id)
    this.fileSessions.delete(id)
    this.fileUploads.set(Object.fromEntries(Object.entries(this.fileUploads.getSnapshot()).filter(([key]) => key !== id)))
  }

  private beginFileUpload(sessionId: SessionId, attachment: ComposerFileAttachment | ComposerAttachment,
    uploader: FileUploadService): void {
    this.fileOperations.get(attachment.id)?.controller.abort()
    const controller = new AbortController()
    const states = attachment.kind === 'image' ? this.imageUploads : this.fileUploads
    states.update((draft) => { draft[attachment.id] = { status: 'uploading', loaded: 0 } })
    let settle!: () => void
    const done = new Promise<void>((resolve) => { settle = resolve })
    this.fileOperations.set(attachment.id, { controller })
    this.pendingFileUploads.add(done)
    void done.then(() => { this.pendingFileUploads.delete(done) })
    const current = (): boolean => !controller.signal.aborted && !this.disposed
      && this.fileOperations.get(attachment.id)?.controller === controller
    const run = async (): Promise<void> => {
      try {
        if (!current()) return
        const progress: Parameters<FileUploadService['upload']>[4] = (value) => {
          if (current()) states.update((draft) => { draft[attachment.id] = { status: 'uploading', ...value } })
        }
        const result = attachment.kind === 'image'
          ? await uploader.uploadImage(sessionId, attachment.file, imageMediaType(attachment.file.type), attachment.file.name,
            controller.signal, progress)
          : await uploader.upload(sessionId, attachment.file, attachment.file.name, controller.signal, progress)
        if (!current()) return
        if (result.ok) {
          const value = result.value
          if ('image' in value) this.imageUploads.update((draft) => {
            draft[attachment.id] = { status: 'ready', ...value }
          })
          else this.fileUploads.update((draft) => {
            draft[attachment.id] = { status: 'ready', ...value }
          })
        } else states.update((draft) => {
          draft[attachment.id] = {
            status: 'error', message: result.error.message,
            ...(typeof result.error.details.reason === 'string' ? { reason: result.error.details.reason } : {}),
          }
        })
      } catch {
        if (current()) states.update((draft) => {
          draft[attachment.id] = { status: 'error', message: 'Could not upload this attachment. Try again.' }
        })
      } finally {
        if (this.fileOperations.get(attachment.id)?.controller === controller) this.fileOperations.delete(attachment.id)
      }
    }
    this.fileQueue.push({ run, settle })
    this.pumpFileUploads()
  }

  private pumpFileUploads(): void {
    if (this.disposed) return
    while (this.activeFileUploads < this.uploadConcurrency) {
      const task = this.fileQueue.shift()
      if (task === undefined) return
      this.activeFileUploads += 1
      void task.run().finally(() => {
        this.activeFileUploads -= 1
        task.settle()
        this.pumpFileUploads()
      })
    }
  }

  /**
   * Create one browser-selected text attachment without touching the draft string.
   * @param annotation - bounded Browser selection metadata and optional image.
   * @param comment - user comment carried with the attachment.
   * @returns the runtime-owned draft attachment.
   */
  createDraftBrowserAnnotation(
    annotation: BrowserAnnotationSelection,
    comment = '',
  ): DraftBrowserAnnotation {
    const attachment: DraftBrowserAnnotation = {
      kind: 'browser-annotation',
      id: crypto.randomUUID() as DraftAttachmentId,
      file: browserAnnotationFile(annotation),
      comment,
    }
    this.draftAttachments.set(attachment.id, attachment)
    return attachment
  }

  /** Pair a browser annotation with its optional screenshot draft image.
   * @param annotationId - Browser annotation draft to update.
   * @param screenshotId - Screenshot draft attached to the annotation.
   */
  attachDraftBrowserAnnotationScreenshot(annotationId: DraftAttachmentId, screenshotId: DraftAttachmentId): void {
    const attachment = this.draftAttachments.get(annotationId)
    if (attachment?.kind !== 'browser-annotation') return
    this.draftAttachments.set(annotationId, { ...attachment, screenshotId })
  }

  /**
   * Resolve ordered input-state ids to runtime-owned draft images.
   * @param ids - draft attachment ids.
   * @returns descriptors that remain live, in requested order.
   */
  draftImages(ids: readonly DraftAttachmentId[]): readonly ComposerAttachment[] {
    const attachments: ComposerAttachment[] = []
    for (const id of ids) {
      const attachment = this.draftAttachments.get(id)
      if (attachment?.kind === 'image') attachments.push(attachment)
    }
    return attachments
  }

  /**
   * Resolve ordered input-state ids to browser-selected text attachments.
   * @param ids - draft attachment ids.
   * @returns descriptors that remain live, in requested order.
   */
  draftBrowserAnnotations(ids: readonly DraftAttachmentId[]): readonly DraftBrowserAnnotation[] {
    const attachments: DraftBrowserAnnotation[] = []
    for (const id of ids) {
      const attachment = this.draftAttachments.get(id)
      if (attachment?.kind === 'browser-annotation') attachments.push(attachment)
    }
    return attachments
  }

  /**
   * Update the user comment carried with one browser annotation attachment.
   * @param id - draft attachment id.
   * @param comment - replacement user comment.
   */
  updateDraftBrowserAnnotationComment(id: DraftAttachmentId, comment: string): void {
    const attachment = this.draftAttachments.get(id)
    if (attachment?.kind !== 'browser-annotation') return
    this.draftAttachments.set(id, { ...attachment, comment })
  }

  /**
   * Serialize ordered draft images to command-submit wire payloads without
   * sending or releasing them (the composer releases only after the command
   * settles successfully).
   * @param imageIds - ordered draft-local attachment ids.
   * @returns base64 payloads in id order.
   */
  async serializeDraftImages(imageIds: readonly DraftAttachmentId[]): Promise<readonly SubmitImageAttachment[]> {
    const attachments = this.draftImages(imageIds)
    if (attachments.length !== imageIds.length) {
      throw new Error('conversation.serializeDraftImages: one or more draft images are no longer available')
    }
    return Promise.all(attachments.map(attachment => this.encodeImage(attachment.file)))
  }

  /**
   * Release one browser-owned draft image and preview URL.
   * @param id - draft attachment id.
   */
  releaseDraftImage(id: DraftAttachmentId): void {
    const attachment = this.draftAttachments.get(id)
    if (attachment?.kind !== 'image') return
    this.fileOperations.get(id)?.controller.abort()
    this.fileOperations.delete(id)
    this.fileSessions.delete(id)
    if (this.imageUploads.getSnapshot()[id] !== undefined) {
      this.imageUploads.set(Object.fromEntries(Object.entries(this.imageUploads.getSnapshot()).filter(([key]) => key !== id)))
    }
    this.draftAttachments.delete(id)
    for (const [annotationId, annotation] of this.draftAttachments) {
      if (annotation.kind === 'browser-annotation' && annotation.screenshotId === id) {
        const { screenshotId: _screenshotId, ...withoutScreenshot } = annotation
        this.draftAttachments.set(annotationId, withoutScreenshot)
      }
    }
    this.createdImageUrls.delete(attachment.previewUrl)
    revokePreview(attachment.previewUrl)
  }

  /**
   * Release one browser-selected text attachment.
   * @param id - draft attachment id.
   */
  releaseDraftBrowserAnnotation(id: DraftAttachmentId): void {
    const attachment = this.draftAttachments.get(id)
    if (attachment?.kind !== 'browser-annotation') return
    this.draftAttachments.delete(id)
    if (attachment.screenshotId !== undefined) this.releaseDraftImage(attachment.screenshotId)
  }

  /**
   * Release a set of browser-owned draft images.
   * @param attachments - descriptors to release.
   */
  releaseDraftImages(attachments: readonly ComposerAttachment[]): void {
    for (const attachment of attachments) this.releaseDraftImage(attachment.id)
  }

  /**
   * Release a set of browser-selected text attachments.
   * @param attachments - descriptors to release.
   */
  releaseDraftBrowserAnnotations(attachments: readonly DraftBrowserAnnotation[]): void {
    for (const attachment of attachments) this.releaseDraftBrowserAnnotation(attachment.id)
  }

  /**
   * Resolve and cache one session-authorized image or video URL.
   * @param sessionId - owning session authorization scope.
   * @param attachment - durable media reference.
   * @returns browser URL valid until its rendered session is released.
   */
  resolveMedia(sessionId: SessionId, attachment: ImageAttachmentRef | VideoAttachmentRef): Promise<string> {
    if (this.disposed) return Promise.reject(new Error('conversation.resolveMedia: service is disposed'))
    const key = `${sessionId}:${attachment.attachmentId}`
    const cached = this.imageUrls.get(key)
    if (cached !== undefined) return cached.pending
    const generation = this.imageGenerations.get(sessionId) ?? 0
    const session = this.requireSessions().binding(sessionId)?.session
    if (session === undefined) {
      return Promise.reject(new Error(`conversation.resolveMedia: unknown session "${sessionId}"`))
    }
    const pending = session.readAttachment(attachment.attachmentId)
      .then((result) => {
        if (!result.ok) throw new Error(`${result.error.code}: ${result.error.message}`)
        if (this.disposed) throw new Error('conversation.resolveMedia: service was disposed before loading completed')
        if ((this.imageGenerations.get(sessionId) ?? 0) !== generation) {
          throw new Error('historical image scope was released before loading completed')
        }
        if (typeof URL.createObjectURL !== 'function') {
          return `data:${result.value.attachment.mediaType};base64,${bytesToBase64(result.value.data)}`
        }
        const bytes = Uint8Array.from(result.value.data)
        const url = URL.createObjectURL(new Blob([bytes.buffer], { type: result.value.attachment.mediaType }))
        this.createdImageUrls.add(url)
        return url
      })
      .catch((error: unknown) => {
        if (this.imageUrls.get(key)?.generation === generation) this.imageUrls.delete(key)
        throw error
      })
    this.imageUrls.set(key, { sessionId, generation, pending })
    return pending
  }

  /**
   * Release every historical image URL owned by one rendered session.
   * @param sessionId - rendered session scope.
   */
  releaseSessionImages(sessionId: SessionId): void {
    this.imageGenerations.set(sessionId, (this.imageGenerations.get(sessionId) ?? 0) + 1)
    for (const [key, entry] of this.imageUrls) {
      if (entry.sessionId !== sessionId) continue
      this.imageUrls.delete(key)
      void entry.pending.then((url) => {
        if (!this.createdImageUrls.delete(url)) return
        revokePreview(url)
      }, () => {
        // A failed or invalidated load owns no object URL.
      })
    }
  }

  /** Apply one operation to a pending queue occurrence. */
  async updateQueue(itemId: QueueItemId, action: QueueAction): Promise<void> {
    const session = this.scopedSession('updateQueue')
    const result = await session.updateQueue(itemId, action)
    if (!result.ok) {
      if (
        action.kind === 'steer'
        && (result.error.code === 'steer-unavailable' || result.error.code === 'queue-item-not-found')
      ) return
      throw new Error(`conversation.updateQueue failed: ${result.error.code}: ${result.error.message}`)
    }
  }

  /** Cancel the scoped session's in-flight turn while preserving Queue (failures land in promptError and reject, as in send). */
  async cancel(): Promise<void> {
    const session = this.scopedSession('cancel')
    const result = await session.cancel()
    if (!result.ok) throw new Error(`conversation.cancel failed: ${result.error.code}: ${result.error.message}`)
  }

  /** Pull one older history page for the scoped Session. */
  async loadOlder(): Promise<void> {
    await this.scopedSession('loadOlder').loadOlder()
  }

  /** Resolve the caller scope's session face or throw on root contexts. */
  private scopedSession(op: string): SessionFace {
    const id = this.scopeId(op)
    const binding = this.requireSessions().binding(id)
    if (binding === undefined) throw new Error(`conversation.${op}: session "${id}" resolved no binding`)
    return binding.session
  }

  /** Read the caller's session scope tag via the sessions service; root contexts fail loud. */
  private scopeId(op: string): SessionId {
    const id = this.requireSessions().scopeOf(this.ctx)
    if (id === undefined) {
      throw new Error(`conversation.${op} requires a session scope — address one via ctx.sessions.scope(id).conversation`)
    }
    return id
  }

  private requireSessions(): ISessions {
    // Strict ctx.get, not the injection proxy: the scope-addressed pattern
    // reads the service off whatever context the tracker rebound.
    const sessions = this.ctx.get('sessions')
    if (sessions === undefined) throw new Error('conversation: sessions service unavailable')
    return sessions
  }

  /** Canonical base64 wire form of one browser image file. */
  private async encodeImage(file: File): Promise<SubmitImageAttachment> {
    return {
      mediaType: imageMediaType(file.type),
      data: bytesToBase64(new Uint8Array(await file.arrayBuffer())),
      ...(file.name === '' ? {} : { name: file.name }),
    }
  }
}

function imageMediaType(value: string): ImageMediaType {
  switch (value) {
    case 'image/png':
    case 'image/jpeg':
    case 'image/webp':
    case 'image/gif':
      return value
    default:
      throw new UnsupportedImageMediaTypeError(value)
  }
}

function bytesToBase64(data: Uint8Array): string {
  let binary = ''
  const chunk = 0x8000
  for (let offset = 0; offset < data.length; offset += chunk) {
    binary += String.fromCharCode(...data.subarray(offset, offset + chunk))
  }
  return btoa(binary)
}

function revokePreview(url: string): void {
  if (url.startsWith('blob:')) URL.revokeObjectURL(url)
}
