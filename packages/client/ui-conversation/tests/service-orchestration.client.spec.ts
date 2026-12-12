// @vitest-environment jsdom
// ConversationController scope addressing over the runtime's real scope tag:
// TestSessions mints tagged scopes through the production createScope, so the
// service's scopeOf/binding path runs against production resolution (no local
// tag probe).
import { Context } from '@hydraharness/cordis'
import { describe, expect, it, vi } from 'vitest'
import { AttachmentId } from '@hydraharness/harness-attachment'
import { makeTranslate, SlotTestRuntime } from '@hydraharness/harness-client-test-runtime'
import type { QueuedMessage, SessionFace } from '@hydraharness/harness-client-runtime/client'
import { ComposerBlockRegistry } from '../src/client/input/blocks.ts'
import { InputHub } from '../src/client/input/hub.ts'
import { ConversationController, UnsupportedImageMediaTypeError } from '../src/client/service.ts'
import { en } from '../src/client/locales.ts'
import type { FileUploadResult, FileUploadService, ImageUploadResult } from '@hydraharness/harness-client-file-upload/client'

function staged(receiptId = 'receipt-1'): FileUploadResult {
  return { ok: true, value: {
    receiptId: receiptId as Extract<FileUploadResult, { ok: true }>['value']['receiptId'],
    file: { attachmentId: AttachmentId('file-1'), name: 'report.bin', bytes: 3 },
  } }
}

function uploadedImage(receiptId = 'image-receipt'): ImageUploadResult {
  return { ok: true, value: {
    receiptId: receiptId as Extract<ImageUploadResult, { ok: true }>['value']['receiptId'],
    image: { attachmentId: AttachmentId('image-1'), mediaType: 'image/png', bytes: 3, width: 1, height: 1, name: 'image.png' },
  } }
}

function uploads(ctx: Context, upload: FileUploadService['upload'], concurrency = 2,
  uploadImage: FileUploadService['uploadImage'] = async () => { throw new Error('unexpected image upload') }): void {
  ctx.provide('fileUpload', {
    available: true, maxConcurrentUploads: concurrency, upload, uploadImage,
    post: async () => { throw new Error('unexpected raw post') },
  })
}

async function bench(readAttachment?: SessionFace['readAttachment']) {
  const runtime = await SlotTestRuntime.create()
  const prompt = vi.fn<(parts: unknown, queue: string, signal: AbortSignal) => Promise<{ ok: true; value: { accepted: true } }>>(
    () => Promise.resolve({ ok: true, value: { accepted: true } }),
  )
  const updateQueue = vi.fn(() => Promise.resolve({ ok: true as const, value: { accepted: true as const } }))
  const cancel = vi.fn(() => Promise.resolve({ ok: true as const, value: { accepted: true as const } }))
  const loadOlder = vi.fn(() => Promise.resolve())
  await runtime.sessions.add({
    id: 's1',
    session: { prompt, updateQueue, cancel, loadOlder, ...(readAttachment === undefined ? {} : { readAttachment }) },
  })
  // config.input is required (the apply shares its hub with the inject
  // factories); the bench passes its own instance explicitly.
  const hub = new InputHub(runtime.ctx, makeTranslate(en, {}))
  const fiber = runtime.ctx.plugin(ConversationController, {
    input: hub,
    blocks: new ComposerBlockRegistry(),
  })
  await fiber.await()
  const root = runtime.ctx.get('conversation') as ConversationController
  const scoped = runtime.sessions.scope('s1')!.get('conversation') as ConversationController
  const shell = hub.shellFor(runtime.sessions.binding('s1')!)
  return { runtime, fiber, root, scoped, hub, shell, prompt, updateQueue, cancel, loadOlder }
}

describe('ConversationController', () => {
  it('restages moved file and image drafts under the destination while preserving inline images and ids', async () => {
    const b = await bench()
    const upload = vi.fn<FileUploadService['upload']>(async sessionId => staged(`${sessionId}-file`))
    const uploadImage = vi.fn<FileUploadService['uploadImage']>(async sessionId => uploadedImage(`${sessionId}-image`))
    uploads(b.runtime.ctx, upload, 2, uploadImage)
    const created = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:move-image')
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockReturnValue(undefined)
    try {
      const source = b.runtime.sessions.binding('s1')!.session
      await b.runtime.sessions.add({ id: 's2', session: { prompt: b.prompt } })
      const target = b.runtime.sessions.binding('s2')!.session
      const [file] = b.root.createDraftFiles(source.sessionId, [new File(['f'], 'f.txt')])
      const [image] = b.root.createDraftImages([new File(['i'], 'i.png', { type: 'image/png' })], source.sessionId)
      const [inline] = b.root.createDraftImages([new File(['p'], 'paired.png', { type: 'image/png' })])
      if (file === undefined || image === undefined || inline === undefined) throw new Error('missing drafts')
      await vi.waitFor(() => {
        expect(b.root.fileUploads.getSnapshot()[file.id]?.status).toBe('ready')
        expect(b.root.imageUploads.getSnapshot()[image.id]?.status).toBe('ready')
      })
      b.root.rebindDraftUploads(source.sessionId, target.sessionId, [file.id], [image.id, inline.id])
      await vi.waitFor(() => {
        expect(upload).toHaveBeenCalledTimes(2)
        expect(uploadImage).toHaveBeenCalledTimes(2)
        expect(b.root.imageUploads.getSnapshot()[image.id]?.status).toBe('ready')
      })
      expect(upload.mock.calls[1]?.[0]).toBe('s2')
      expect(uploadImage.mock.calls[1]?.[0]).toBe('s2')
      expect(b.root.draftFiles([file.id])).toEqual([file])
      expect(b.root.draftImages([image.id, inline.id])).toEqual([image, inline])
      expect(b.root.imageUploads.getSnapshot()[inline.id]).toBeUndefined()
      expect(created).toHaveBeenCalledTimes(2)
      await expect(b.root.sendSession(source, '', [image.id], 'queue', undefined, [], [file.id]))
        .rejects.toThrow('not finished uploading to this conversation')
      await b.root.sendSession(target, '', [image.id], 'queue', undefined, [], [file.id])
      expect(b.prompt).toHaveBeenCalledWith([
        { type: 'file', receiptId: 's2-image' }, { type: 'file', receiptId: 's2-file' },
      ], 'queue', undefined)
    } finally {
      await b.runtime.dispose()
      created.mockRestore()
      revoked.mockRestore()
    }
  })

  it('preserves original upload authority when workspace move preflight fails', async () => {
    const b = await bench()
    const upload = vi.fn<FileUploadService['upload']>().mockResolvedValue(staged())
    uploads(b.runtime.ctx, upload)
    const source = b.runtime.sessions.binding('s1')!.session
    const [file] = b.root.createDraftFiles(source.sessionId, [new File(['x'], 'x')])
    if (file === undefined) throw new Error('missing draft')
    await vi.waitFor(() => { expect(b.root.fileUploads.getSnapshot()[file.id]?.status).toBe('ready') })
    const ready = b.root.fileUploads.getSnapshot()[file.id]
    expect(() => {
      b.root.rebindDraftUploads(source.sessionId, 's2' as typeof source.sessionId, [file.id, 'missing' as typeof file.id], [])
    }).toThrow('no longer available')
    expect(b.root.fileUploads.getSnapshot()[file.id]).toBe(ready)
    expect(upload).toHaveBeenCalledOnce()
    await b.root.sendSession(source, '', [], 'queue', undefined, [], [file.id])
    expect(b.prompt).toHaveBeenCalledWith([{ type: 'file', receiptId: 'receipt-1' }], 'queue', undefined)
    await b.runtime.dispose()
  })

  it('aborts old in-flight authority during move and ignores its late image receipt', async () => {
    const b = await bench()
    let finishOld!: (value: ImageUploadResult) => void
    let oldSignal: AbortSignal | undefined
    const uploadImage = vi.fn<FileUploadService['uploadImage']>()
      .mockImplementationOnce((_session, _body, _mime, _name, signal) => {
        oldSignal = signal
        return new Promise((resolve) => { finishOld = resolve })
      }).mockResolvedValue(uploadedImage('fresh'))
    uploads(b.runtime.ctx, vi.fn<FileUploadService['upload']>(), 1, uploadImage)
    const created = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:move-pending')
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockReturnValue(undefined)
    try {
      const source = b.runtime.sessions.binding('s1')!.sessionId
      const [image] = b.root.createDraftImages([new File(['i'], 'i.png', { type: 'image/png' })], source)
      if (image === undefined) throw new Error('missing image')
      b.root.rebindDraftUploads(source, 's2' as typeof source, [], [image.id])
      expect(oldSignal?.aborted).toBe(true)
      expect(uploadImage).toHaveBeenCalledOnce()
      finishOld(uploadedImage('obsolete'))
      await vi.waitFor(() => { expect(uploadImage).toHaveBeenCalledTimes(2) })
      await vi.waitFor(() => { expect(b.root.imageUploads.getSnapshot()[image.id]?.status).toBe('ready') })
      expect(b.root.imageUploads.getSnapshot()[image.id]).toMatchObject({ status: 'ready', receiptId: 'fresh' })
    } finally {
      await b.runtime.dispose()
      created.mockRestore()
      revoked.mockRestore()
    }
  })
  it('keeps one configured upload scheduler across independent plugin callers', async () => {
    const b = await bench()
    let finish!: (value: FileUploadResult) => void
    const upload = vi.fn<FileUploadService['upload']>(() => new Promise((resolve) => { finish = resolve }))
    const uploadImage = vi.fn<FileUploadService['uploadImage']>().mockResolvedValue(uploadedImage())
    await b.runtime.ctx.plugin({ apply(ctx) { uploads(ctx, upload, 1, uploadImage) } })
    const created = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:shared-scheduler')
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockReturnValue(undefined)
    try {
      const sessionId = b.runtime.sessions.binding('s1')!.sessionId
      await b.runtime.ctx.plugin({ apply(ctx) {
        ;(ctx.get('conversation') as ConversationController).createDraftFiles(sessionId, [new File(['x'], 'x.txt')])
      } })
      await b.runtime.ctx.plugin({ apply(ctx) {
        ;(ctx.get('conversation') as ConversationController).createDraftImages([new File(['i'], 'i.png', { type: 'image/png' })], sessionId)
      } })
      expect(upload).toHaveBeenCalledOnce()
      expect(uploadImage).not.toHaveBeenCalled()
      finish(staged())
      await vi.waitFor(() => { expect(uploadImage).toHaveBeenCalledOnce() })
    } finally {
      finish(staged())
      await b.runtime.dispose()
      created.mockRestore()
      revoked.mockRestore()
    }
  })
  it('stages selected images as raw bodies and submits receipt order while slash serialization stays inline', async () => {
    const b = await bench()
    const uploadImage = vi.fn<FileUploadService['uploadImage']>()
      .mockResolvedValueOnce(uploadedImage('first-image')).mockResolvedValueOnce(uploadedImage('second-image'))
    uploads(b.runtime.ctx, vi.fn<FileUploadService['upload']>(), 2, uploadImage)
    const arrayBuffer = vi.fn(async () => new Uint8Array([1, 2, 3]).buffer)
    const files = [new File(['first'], 'a.png', { type: 'image/png' }), new File(['second'], 'b.png', { type: 'image/png' })]
    for (const file of files) Object.defineProperty(file, 'arrayBuffer', { value: arrayBuffer })
    const created = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:staged-image')
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockReturnValue(undefined)
    try {
      const session = b.runtime.sessions.binding('s1')!.session
      const drafts = b.root.createDraftImages(files, session.sessionId)
      await vi.waitFor(() => { expect(drafts.every(draft => b.root.imageUploads.getSnapshot()[draft.id]?.status === 'ready')).toBe(true) })
      expect(uploadImage.mock.calls[0]?.slice(0, 4)).toEqual(['s1', files[0], 'image/png', 'a.png'])
      const ids = drafts.map(draft => draft.id).reverse()
      expect(await b.root.serializeDraftImages(ids)).toEqual([
        { mediaType: 'image/png', data: 'AQID', name: 'b.png' }, { mediaType: 'image/png', data: 'AQID', name: 'a.png' },
      ])
      arrayBuffer.mockClear()
      await b.root.sendSession(session, 'image prompt', ids, 'queue')
      expect(arrayBuffer).not.toHaveBeenCalled()
      expect(b.prompt).toHaveBeenCalledWith([
        { type: 'file', receiptId: 'second-image' }, { type: 'file', receiptId: 'first-image' },
        { type: 'text', text: 'image prompt' },
      ], 'queue', undefined)
      expect(b.root.imageUploads.getSnapshot()).toEqual({})
    } finally {
      await b.runtime.dispose()
      created.mockRestore()
      revoked.mockRestore()
    }
  })

  it('shares file backpressure with images and aborts a removed queued image without touching inline images', async () => {
    const b = await bench()
    let completeFile!: (result: FileUploadResult) => void
    const upload = vi.fn<FileUploadService['upload']>(() => new Promise((resolve) => { completeFile = resolve }))
    const uploadImage = vi.fn<FileUploadService['uploadImage']>().mockResolvedValue(uploadedImage())
    uploads(b.runtime.ctx, upload, 1, uploadImage)
    const created = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:queued-image')
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockReturnValue(undefined)
    try {
      const session = b.runtime.sessions.binding('s1')!.session
      b.root.createDraftFiles(session.sessionId, [new File(['x'], 'x.txt')])
      const [image] = b.root.createDraftImages([new File(['x'], 'x.png', { type: 'image/png' })], session.sessionId)
      const [inline] = b.root.createDraftImages([new File(['i'], 'inline.png', { type: 'image/png' })])
      if (image === undefined || inline === undefined) throw new Error('missing image')
      expect(b.root.imageUploads.getSnapshot()[image.id]?.status).toBe('uploading')
      expect(b.root.imageUploads.getSnapshot()[inline.id]).toBeUndefined()
      expect(uploadImage).not.toHaveBeenCalled()
      b.root.releaseDraftImage(image.id)
      completeFile(staged())
      await vi.waitFor(() => { expect(b.root.fileUploads.getSnapshot()[Object.keys(b.root.fileUploads.getSnapshot())[0]!]?.status).toBe('ready') })
      expect(uploadImage).not.toHaveBeenCalled()
      expect(b.root.imageUploads.getSnapshot()[image.id]).toBeUndefined()
      expect(b.root.draftImages([inline.id])).toEqual([inline])
    } finally {
      await b.runtime.dispose()
      created.mockRestore()
      revoked.mockRestore()
    }
  })

  it('retains staged image failures for explicit retry and enforces receiving session ownership', async () => {
    const b = await bench()
    const uploadImage = vi.fn<FileUploadService['uploadImage']>()
      .mockResolvedValueOnce({ ok: false, error: { code: 'attachment-error', message: 'bad image', details: { reason: 'INVALID_IMAGE' } } })
      .mockResolvedValue(uploadedImage())
    uploads(b.runtime.ctx, vi.fn<FileUploadService['upload']>(), 2, uploadImage)
    const created = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:retry-image')
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockReturnValue(undefined)
    try {
      const session = b.runtime.sessions.binding('s1')!.session
      const [image] = b.root.createDraftImages([new File(['x'], 'x.png', { type: 'image/png' })], session.sessionId)
      if (image === undefined) throw new Error('missing image')
      await vi.waitFor(() => { expect(b.root.imageUploads.getSnapshot()[image.id]?.status).toBe('error') })
      await expect(b.root.sendSession(session, '', [image.id], 'queue')).rejects.toThrow('not finished uploading')
      expect(uploadImage).toHaveBeenCalledOnce()
      b.root.retryImageUpload(session.sessionId, image.id)
      await vi.waitFor(() => { expect(b.root.imageUploads.getSnapshot()[image.id]?.status).toBe('ready') })
      await b.runtime.sessions.add({ id: 's2', session: { prompt: b.prompt } })
      await expect(b.root.sendSession(b.runtime.sessions.binding('s2')!.session, '', [image.id], 'queue'))
        .rejects.toThrow('not finished uploading to this conversation')
      b.prompt.mockResolvedValueOnce({ ok: false, error: {
        code: 'attachment-error', message: 'expired', details: { reason: 'FILE_NOT_STAGED' },
      } } as never)
      await b.root.sendSession(session, '', [image.id], 'queue')
      expect(b.root.imageUploads.getSnapshot()[image.id]).toEqual({
        status: 'error', message: 'Upload this image again before sending.', reason: 'FILE_NOT_STAGED',
      })
      expect(uploadImage).toHaveBeenCalledTimes(2)
    } finally {
      await b.runtime.dispose()
      created.mockRestore()
      revoked.mockRestore()
    }
  })
  it('uploads through an optional sibling service acquired from a consumer plugin scope', async () => {
    const b = await bench()
    const upload = vi.fn<FileUploadService['upload']>().mockResolvedValue(staged())
    const provider = b.runtime.ctx.plugin({ apply(ctx) { uploads(ctx, upload) } })
    await provider
    let id: ReturnType<ConversationController['createDraftFiles']>[number]['id'] | undefined
    const consumer = b.runtime.ctx.plugin({
      apply(ctx) {
        expect(() => ctx.fileUpload).toThrow('cannot get property "fileUpload" without inject')
        const conversation = ctx.get('conversation') as ConversationController
        id = conversation.createDraftFiles(b.runtime.sessions.binding('s1')!.sessionId, [new File(['x'], 'x.txt')])[0]?.id
      },
    })
    await consumer
    if (id === undefined) throw new Error('missing draft')
    await vi.waitFor(() => { expect(b.root.fileUploads.getSnapshot()[id!]?.status).toBe('ready') })
    expect(upload).toHaveBeenCalledOnce()
    await b.runtime.dispose()
  })
  it('keeps legacy image and text compositions usable without the optional upload service', async () => {
    const b = await bench()
    expect(() => b.root.createDraftFiles(b.runtime.sessions.binding('s1')!.sessionId, [new File(['x'], 'x.txt')]))
      .toThrow('File uploads are unavailable in this conversation.')
    expect(b.root.fileUploads.getSnapshot()).toEqual({})
    await b.scoped.send('plain')
    expect(b.prompt).toHaveBeenCalledWith([{ type: 'text', text: 'plain' }], 'queue')
    await b.runtime.dispose()
  })

  it('preserves the supplied image id order without any upload provider', async () => {
    const b = await bench()
    const created = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:image-order')
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockReturnValue(undefined)
    try {
      const files = [new File(['a'], 'a.png', { type: 'image/png' }), new File(['b'], 'b.png', { type: 'image/png' })]
      files.forEach((file, index) => {
        Object.defineProperty(file, 'arrayBuffer', { value: async () => new Uint8Array([index + 1]).buffer })
      })
      const drafts = b.root.createDraftImages(files)
      await b.root.sendSession(b.runtime.sessions.binding('s1')!.session, '', drafts.map(draft => draft.id).reverse(), 'queue')
      expect(b.prompt).toHaveBeenCalledWith([
        { type: 'image', mediaType: 'image/png', data: 'Ag==', name: 'b.png' },
        { type: 'image', mediaType: 'image/png', data: 'AQ==', name: 'a.png' },
      ], 'queue', undefined)
    } finally {
      await b.runtime.dispose()
      created.mockRestore()
      revoked.mockRestore()
    }
  })

  it('ignores late progress and receipts after removal and joins a carrier that settles after cancellation', async () => {
    const b = await bench()
    let progress: Parameters<FileUploadService['upload']>[4]
    let signal: AbortSignal | undefined
    let finish!: (result: FileUploadResult) => void
    uploads(b.runtime.ctx, (_session, _body, _name, cancel, notify) => {
      signal = cancel
      progress = notify
      return new Promise((resolve) => { finish = resolve })
    })
    const [draft] = b.root.createDraftFiles(b.runtime.sessions.binding('s1')!.sessionId, [new File(['x'], 'x')])
    if (draft === undefined) throw new Error('missing draft')
    b.root.releaseDraftFile(draft.id)
    expect(signal?.aborted).toBe(true)
    progress?.({ loaded: 1, total: 1 })
    expect(b.root.fileUploads.getSnapshot()[draft.id]).toBeUndefined()
    let disposed = false
    const disposing = b.fiber.dispose().then(() => { disposed = true })
    await Promise.resolve()
    expect(disposed).toBe(false)
    finish(staged('late'))
    await disposing
    expect(b.root.fileUploads.getSnapshot()).toEqual({})
    expect(b.root.draftFiles([draft.id])).toEqual([])
    await b.runtime.dispose()
  })
  it('stages files immediately, gates unfinished drafts, preserves failed sends and consumes accepted receipts', async () => {
    const b = await bench()
    let complete!: (result: FileUploadResult) => void
    const upload = vi.fn<FileUploadService['upload']>((_session, _body, _name, _signal, progress) => {
      progress?.({ loaded: 1, total: 3 })
      return new Promise((resolve) => { complete = resolve })
    })
    uploads(b.runtime.ctx, upload)
    const file = new File([new Uint8Array([0, 255, 2])], 'report.bin')
    const [draft] = b.root.createDraftFiles(b.runtime.sessions.binding('s1')!.sessionId, [file])
    if (draft === undefined) throw new Error('missing draft')
    expect(b.shell.addFiles([draft.id])).toBe(true)
    expect(b.root.fileUploads.getSnapshot()[draft.id]).toEqual({ status: 'uploading', loaded: 1, total: 3 })
    b.shell.submit()
    await vi.waitFor(() => { expect(b.shell.notices.getSnapshot()?.text).toContain('not finished uploading') })
    expect(b.prompt).not.toHaveBeenCalled()
    complete(staged())
    await vi.waitFor(() => { expect(b.root.fileUploads.getSnapshot()[draft.id]?.status).toBe('ready') })
    b.prompt.mockResolvedValueOnce({ ok: false, error: { code: 'agent-busy', message: 'busy', details: {} } } as never)
    b.shell.submit()
    await vi.waitFor(() => { expect(b.prompt).toHaveBeenCalledTimes(1) })
    expect(b.root.draftFiles([draft.id])).toEqual([draft])
    expect(b.shell.snapshot.fileIds).toEqual([draft.id])
    b.shell.submit()
    await vi.waitFor(() => { expect(b.shell.snapshot.fileIds).toBeUndefined() })
    expect(b.prompt).toHaveBeenLastCalledWith([{ type: 'file', receiptId: 'receipt-1' }], 'queue', expect.any(AbortSignal))
    expect(b.root.draftFiles([draft.id])).toEqual([])
    expect(b.root.fileUploads.getSnapshot()[draft.id]).toBeUndefined()
    expect(upload).toHaveBeenCalledOnce()
    await b.runtime.dispose()
  })

  it('preserves caller file order and makes explicitly expired receipts retryable without auto-resending', async () => {
    const b = await bench()
    const upload = vi.fn<FileUploadService['upload']>().mockResolvedValueOnce(staged('first')).mockResolvedValueOnce(staged('second'))
      .mockResolvedValue(staged('replacement'))
    uploads(b.runtime.ctx, upload)
    const session = b.runtime.sessions.binding('s1')!.session
    const drafts = b.root.createDraftFiles(session.sessionId, [new File(['a'], 'a.txt'), new File(['b'], 'b.txt')])
    await vi.waitFor(() => { expect(drafts.every(draft => b.root.fileUploads.getSnapshot()[draft.id]?.status === 'ready')).toBe(true) })
    const reversed = drafts.map(draft => draft.id).reverse()
    b.prompt.mockResolvedValueOnce({ ok: false, error: {
      code: 'attachment-error', message: 'expired', details: { reason: 'FILE_NOT_STAGED' },
    } } as never)
    await b.root.sendSession(session, 'hello', [], 'queue', undefined, [], reversed)
    expect(b.prompt).toHaveBeenLastCalledWith([
      { type: 'file', receiptId: 'second' }, { type: 'file', receiptId: 'first' }, { type: 'text', text: 'hello' },
    ], 'queue', undefined)
    expect(upload).toHaveBeenCalledTimes(2)
    for (const draft of drafts) expect(b.root.fileUploads.getSnapshot()[draft.id]).toEqual({
      status: 'error', message: 'Upload this file again before sending.', reason: 'FILE_NOT_STAGED',
    })
    const first = drafts[0]!
    b.root.retryFileUpload('another-session' as typeof session.sessionId, first.id)
    expect(upload).toHaveBeenCalledTimes(2)
    b.root.retryFileUpload(session.sessionId, first.id)
    await vi.waitFor(() => { expect(b.root.fileUploads.getSnapshot()[first.id]?.status).toBe('ready') })
    expect(upload).toHaveBeenCalledTimes(3)
    await b.runtime.dispose()
  })

  it('honors configured concurrency, aborts removal and joins queued uploads on disposal', async () => {
    const b = await bench()
    const pending: Array<{ signal: AbortSignal; resolve: (value: FileUploadResult) => void }> = []
    const upload = vi.fn<FileUploadService['upload']>((_session, _body, _name, signal) => new Promise((resolve, reject) => {
      pending.push({ signal: signal!, resolve })
      signal!.addEventListener('abort', () => { reject(new DOMException('aborted', 'AbortError')) }, { once: true })
    }))
    uploads(b.runtime.ctx, upload, 1)
    const sessionId = b.runtime.sessions.binding('s1')!.sessionId
    const drafts = b.root.createDraftFiles(sessionId, [new File(['a'], 'a'), new File(['b'], 'b'), new File(['c'], 'c')])
    expect(upload).toHaveBeenCalledOnce()
    b.root.releaseDraftFile(drafts[0]!.id)
    await vi.waitFor(() => { expect(upload).toHaveBeenCalledTimes(2) })
    expect(pending[0]?.signal.aborted).toBe(true)
    pending[0]?.resolve(staged('late'))
    expect(b.root.fileUploads.getSnapshot()[drafts[0]!.id]).toBeUndefined()
    await b.fiber.dispose()
    expect(pending[1]?.signal.aborted).toBe(true)
    expect(upload).toHaveBeenCalledTimes(2)
    expect(b.root.fileUploads.getSnapshot()).toEqual({})
    await b.runtime.dispose()
  })

  it('rejects receipts in another session and releases files with the owning input scope', async () => {
    const b = await bench()
    uploads(b.runtime.ctx, vi.fn<FileUploadService['upload']>().mockResolvedValue(staged()))
    const session = b.runtime.sessions.binding('s1')!.session
    const [draft] = b.root.createDraftFiles(session.sessionId, [new File(['x'], 'x.txt')])
    if (draft === undefined) throw new Error('missing draft')
    b.shell.addFiles([draft.id])
    await vi.waitFor(() => { expect(b.root.fileUploads.getSnapshot()[draft.id]?.status).toBe('ready') })
    await b.runtime.sessions.add({ id: 's2', session: { prompt: b.prompt } })
    const foreign = b.runtime.sessions.binding('s2')!.session
    await expect(b.root.sendSession(foreign,
      '', [], 'queue', undefined, [], [draft.id])).rejects.toThrow('not finished uploading to this conversation')
    await b.runtime.sessions.remove('s1')
    expect(b.root.draftFiles([draft.id])).toEqual([])
    await b.runtime.dispose()
  })
  it('routes operations through the public Session binding', async () => {
    const b = await bench()
    await b.scoped.send('hello')
    await b.scoped.updateQueue('item-1' as never, { kind: 'remove' })
    await b.scoped.cancel()
    await b.scoped.loadOlder()
    expect(b.prompt).toHaveBeenCalledWith([{ type: 'text', text: 'hello' }], 'queue')
    expect(b.updateQueue).toHaveBeenCalledWith('item-1', { kind: 'remove' })
    expect(b.cancel).toHaveBeenCalledOnce()
    expect(b.loadOlder).toHaveBeenCalledOnce()
    await b.runtime.dispose()
  })

  it('folds Session business failures into callback rejections', async () => {
    const b = await bench()
    b.prompt.mockResolvedValueOnce({ ok: false, error: { code: 'agent-busy', message: 'busy', details: {} } } as never)
    await expect(b.scoped.send('x')).rejects.toThrow('conversation.send failed: agent-busy: busy')
    b.cancel.mockResolvedValueOnce({ ok: false, error: { code: 'internal', message: 'nope', details: {} } } as never)
    await expect(b.scoped.cancel()).rejects.toThrow('conversation.cancel failed: internal: nope')
    b.updateQueue.mockResolvedValueOnce({
      ok: false, error: { code: 'internal', message: 'broken', details: {} },
    } as never)
    await expect(b.scoped.updateQueue('item-1' as never, { kind: 'steer' }))
      .rejects.toThrow('conversation.updateQueue failed: internal: broken')
    await b.runtime.dispose()
  })

  it('treats strict-steer races as converged Queue delivery', async () => {
    const b = await bench()
    b.updateQueue.mockResolvedValueOnce({
      ok: false, error: { code: 'steer-unavailable', message: 'closed', details: {} },
    } as never)
    await expect(b.scoped.updateQueue('item-1' as never, { kind: 'steer' })).resolves.toBeUndefined()
    b.updateQueue.mockResolvedValueOnce({
      ok: false, error: { code: 'queue-item-not-found', message: 'claimed', details: {} },
    } as never)
    await expect(b.scoped.updateQueue('item-2' as never, { kind: 'steer' })).resolves.toBeUndefined()
    b.updateQueue.mockResolvedValueOnce({
      ok: false, error: { code: 'queue-item-not-found', message: 'claimed', details: {} },
    } as never)
    await expect(b.scoped.updateQueue('item-3' as never, { kind: 'remove' }))
      .rejects.toThrow('conversation.updateQueue failed: queue-item-not-found: claimed')
    await b.runtime.dispose()
  })

  it('releases draft previews when their session scope is disposed', async () => {
    const b = await bench()
    const created = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:draft-1')
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockReturnValue(undefined)
    try {
      const [attachment] = b.root.createDraftImages([
        new File([new Uint8Array(4)], 'a.png', { type: 'image/png' }),
      ])
      if (attachment === undefined) throw new Error('draft attachment missing')
      b.root.input.for(b.runtime.sessions.scope('s1')!).addImages([attachment.id])
      await b.runtime.sessions.remove('s1')
      expect(b.root.draftImages([attachment.id])).toEqual([])
      expect(revoked).toHaveBeenCalledWith('blob:draft-1')
    } finally {
      created.mockRestore()
      revoked.mockRestore()
    }
    await b.runtime.dispose()
  })

  it('sends browser annotations as text files and clears them after acceptance', async () => {
    const b = await bench()
    const attachment = b.root.createDraftBrowserAnnotation({
      kind: 'browser-element',
      url: 'https://example.test/page',
      title: 'Example',
      preview: '<button id="save">Save</button>',
      index: 7,
    })
    expect(attachment.file.type).toBe('text/plain')
    expect(attachment.file.name).toBe('browser-annotation.html.txt')
    expect(b.shell.addBrowserAnnotations([attachment.id])).toBe(true)
    b.shell.updateBrowserAnnotationComment(attachment.id, 'Click this control')

    b.shell.submit()
    await vi.waitFor(() => { expect(b.prompt).toHaveBeenCalledOnce() })
    expect(b.prompt).toHaveBeenCalledTimes(1)
    const [promptParts] = b.prompt.mock.calls[0] ?? []
    expect(promptParts).toEqual([expect.objectContaining({ type: 'text' })])
    expect(String((promptParts as { text?: unknown }[] | undefined)?.[0]?.text)).toContain('Comment: Click this control')
    expect(b.prompt).toHaveBeenCalledWith(expect.anything(), 'queue', expect.any(AbortSignal))
    await vi.waitFor(() => { expect(b.shell.snapshot.browserAnnotationIds).toBeUndefined() })
    expect(b.root.draftBrowserAnnotations([attachment.id])).toEqual([])
    await b.runtime.dispose()
  })

  it('validates every MIME type before allocating previews', async () => {
    const b = await bench()
    const created = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:preview')
    expect(() => b.root.createDraftImages([
      new File([Uint8Array.of(1)], 'valid.png', { type: 'image/png' }),
      new File([Uint8Array.of(2)], 'invalid.svg', { type: 'image/svg+xml' }),
    ])).toThrow(UnsupportedImageMediaTypeError)
    expect(created).not.toHaveBeenCalled()
    created.mockRestore()
    await b.runtime.dispose()
  })

  it('invalidates pending historical image loads when the rendered session is released', async () => {
    const read = Promise.withResolvers<Awaited<ReturnType<SessionFace['readAttachment']>>>()
    const b = await bench(() => read.promise)
    const sessionId = b.runtime.sessions.behavior('s1').sessionId
    const attachment = {
      attachmentId: AttachmentId('image-1'), mediaType: 'image/png', bytes: 1, width: 1, height: 1,
    } as const
    const pending = b.root.resolveMedia(sessionId, attachment)
    b.root.releaseSessionImages(sessionId)
    read.resolve({ ok: true, value: { attachment, data: Uint8Array.of(1) } })
    await expect(pending).rejects.toThrow('historical image scope was released')
    await b.runtime.dispose()
  })

  it('fails loudly from the root scope, on an unbound session, or without SessionRuntime', async () => {
    const b = await bench()
    await expect(b.root.send('x')).rejects.toThrow(/requires a session scope/)
    await b.runtime.sessions.remove('s1')
    await expect(b.scoped.send('x')).rejects.toThrow(/resolved no binding/)
    await b.runtime.dispose()
    // No SessionRuntime at all: a bare context (the runtime always provides one).
    const bare = new Context()
    await bare.plugin(ConversationController, {
      input: new InputHub(bare, makeTranslate(en, {})),
      blocks: new ComposerBlockRegistry(),
    }).await()
    const orphan = bare.get('conversation') as ConversationController
    await expect(orphan.send('x')).rejects.toThrow(/sessions service unavailable/)
  })
})

describe('InputHub queue steering (empty-draft accelerated Enter)', () => {
  const row = (id: string): QueuedMessage => ({
    id: id as never,
    messageId: `message-${id}` as never,
    placement: 'queued',
    content: [{ type: 'text', text: id }],
    preview: id,
    text: id,
  })

  it('steers every queued row in FIFO order and leaves steering rows alone', async () => {
    const b = await bench()
    await b.runtime.sessions.updateSnapshot('s1', (draft) => {
      draft.queue = [row('q-1'), { ...row('q-2'), placement: 'steering' }, row('q-3')]
    })
    b.shell.steerQueue()
    await vi.waitFor(() => {
      expect(b.updateQueue).toHaveBeenCalledTimes(2)
    })
    expect(b.updateQueue).toHaveBeenNthCalledWith(1, 'q-1', { kind: 'steer' })
    expect(b.updateQueue).toHaveBeenNthCalledWith(2, 'q-3', { kind: 'steer' })
    expect(b.shell.notices.getSnapshot()).toBeNull()
    await b.runtime.dispose()
  })

  it('converges silently when the turn closes or a row is claimed mid-steer', async () => {
    const b = await bench()
    await b.runtime.sessions.updateSnapshot('s1', (draft) => {
      draft.queue = [row('q-1'), row('q-2')]
    })
    // The turn closes before the second row: the flush stops, silently.
    b.updateQueue.mockResolvedValueOnce({
      ok: false, error: { code: 'steer-unavailable', message: 'closed', details: {} },
    } as never)
    b.shell.steerQueue()
    await vi.waitFor(() => { expect(b.updateQueue).toHaveBeenCalledTimes(1) })
    expect(b.shell.notices.getSnapshot()).toBeNull()

    // A row the host already claimed (e.g. a repeated empty-draft chord):
    // the duplicate strict steer is a silent no-op.
    await b.runtime.sessions.updateSnapshot('s1', (draft) => {
      draft.queue = [row('q-3')]
    })
    b.updateQueue.mockResolvedValueOnce({
      ok: false, error: { code: 'queue-item-not-found', message: 'claimed', details: {} },
    } as never)
    b.shell.steerQueue()
    await vi.waitFor(() => { expect(b.updateQueue).toHaveBeenCalledTimes(2) })
    expect(b.shell.notices.getSnapshot()).toBeNull()
    await b.runtime.dispose()
  })

  it('surfaces one notice on a genuine steer failure and stops', async () => {
    const b = await bench()
    await b.runtime.sessions.updateSnapshot('s1', (draft) => {
      draft.queue = [row('q-1'), row('q-2')]
    })
    b.updateQueue.mockResolvedValueOnce({
      ok: false, error: { code: 'internal', message: 'broken', details: {} },
    } as never)
    b.shell.steerQueue()
    await vi.waitFor(() => {
      expect(b.shell.notices.getSnapshot()).toEqual(
        expect.objectContaining({ level: 'error', text: 'Steering failed. Try again.' }),
      )
    })
    expect(b.updateQueue).toHaveBeenCalledTimes(1)
    await b.runtime.dispose()
  })

  it('no-ops without queued rows', async () => {
    const b = await bench()
    b.shell.steerQueue()
    expect(b.updateQueue).not.toHaveBeenCalled()
    await b.runtime.dispose()
  })
})
