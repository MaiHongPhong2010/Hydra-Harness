// @vitest-environment jsdom
// apply inject factories exercised end to end against the terminal thin
// API: the strict session API (views triple, draft mirror), the
// provide-channel input face (machine-sink submit choreography incl.
// transactional clear + failure retention), the resident API (selectWorkspace
// draft carrying), the composer-bar stop face, openDetails = select action +
// layout orchestration, and the closeDetails details API. Complements
// chat-apply.spec.tsx (registration) and selection-survival.spec.tsx (store
// axis). History opening is NOT an inject concern — the runtime sessions
// service opens on watch (sessions-service.spec.ts owns that behavior).
//
// The inject APIs are read off the ledger entries deliberately (typed at
// this spec's own contract): these cases pin factory choreography the UI
// guards would mask. Rendering-path acceptance lives in
// chat-toolview-slot.spec.tsx.

import { describe, expect, it, vi } from 'vitest'
import { SlotTestRuntime, usePinnedBrowserLanguages, stubSettingsScope } from '@hydraharness/harness-client-test-runtime'
import type { SessionBehaviorOverrides } from '@hydraharness/harness-client-test-runtime'
import { LocaleRuntime } from '@hydraharness/harness-client-locale/client'
import type { ISession, SessionId, UserMessageNode } from '@hydraharness/harness-client-runtime/client'
import type { DraftAttachmentId } from '@hydraharness/harness-client-ui-conversation/client'
import { AttachmentId } from '@hydraharness/harness-attachment'
import type { FileUploadResult, FileUploadService, ImageUploadResult } from '@hydraharness/harness-client-file-upload/client'
import { apply, inject } from '@hydraharness/harness-client-ui-conversation/client'
import type {
  ChatViewInjected, ComposerBarInjected, ConversationInjected, ConversationSessionHeaderInjected,
  ConversationSessionInjected, DetailsInjected,
} from '@hydraharness/harness-client-ui-conversation/client'
import type { createChatStore } from '../src/client/stores.ts'
import type { ConversationController } from '../src/client/service.ts'

// The service reads its initial locale from the browser, so these specs state
// the browser language they assume.
usePinnedBrowserLanguages('en-US')

const ROOT = 'root-1' as SessionId

type BrowserAnnotation = {
  kind: 'browser-element' | 'browser-region'
  url: string
  title: string
  preview: string
  sessionId?: SessionId
  index?: number
  rect?: { x: number; y: number; width: number; height: number }
  screenshot?: { mediaType: string; data: string }
}

type ChatInstance = ReturnType<ReturnType<typeof createChatStore>['create']>
type ChatActions = ChatInstance['actions']

/** ISession verb mocks, typed against the production face (['prompt'] etc. keep vitest mock ergonomics). */
function sessionFakeFor() {
  return {
    open: vi.fn(() => Promise.resolve()),
    loadOlder: vi.fn<ISession['loadOlder']>(() => Promise.resolve()),
    prompt: vi.fn<ISession['prompt']>(() => Promise.resolve({ ok: true, value: { accepted: true } })),
    cancel: vi.fn<ISession['cancel']>(() => Promise.resolve({ ok: true, value: { accepted: true } })),
  } satisfies SessionBehaviorOverrides
}

async function bench(withBrowserAnnotation = false, readAttachment?: ISession['readAttachment']) {
  const desktop = globalThis as typeof globalThis & {
    hydraDesktop?: {
      browser?: {
        onAnnotation?: (listener: (annotation: BrowserAnnotation) => void) => () => void
      }
    }
  }
  delete desktop.hydraDesktop
  let browserAnnotation: ((annotation: BrowserAnnotation) => void) | undefined
  if (withBrowserAnnotation) {
    desktop.hydraDesktop = {
      browser: {
        onAnnotation: (listener) => {
          browserAnnotation = listener
          return () => { browserAnnotation = undefined }
        },
      },
    }
  }
  const runtime = await SlotTestRuntime.create()
  runtime.provide('connection', { api: { settings: {} }, isLoopback: false })
  // The plugin injects both; these specs exercise no settings path.
  runtime.provide('remote', { $on: () => () => {} })
  runtime.provide('settingsScope', { bind: () => stubSettingsScope().scope } as never)
  const sessionFake = sessionFakeFor()
  await runtime.sessions.add({
    id: ROOT,
    summary: { title: 'R', displayTitle: 'R', cwd: '/proj' },
    session: { ...sessionFake, ...(readAttachment === undefined ? {} : { readAttachment }) },
  })
  const layoutFake = { openDetails: vi.fn(), closeDetails: vi.fn() }
  runtime.provide('layout', layoutFake)
  const locale = new LocaleRuntime(runtime.ctx)
  runtime.provide('locale', locale)
  runtime.slots.installLocale(locale)

  // The AppFrame role: the conversation-package slots must be declared by a
  // live entry before apply can contribute into them.
  await runtime.root.declare({
    'conversation': { kind: 'single', scope: 'session-maybe' },
    'details': { kind: 'single', scope: 'session' },
  }, (_p: { renderSlot?: unknown }) => null)

  const feature = await runtime.mount({ inject: [...inject], apply })

  // The host face (store resolution) exists only inside the installed
  // renderer, so materialize it the way the shell does.
  runtime.renderRoot()
  const entryOf = (key: 'conversation' | 'conversation.session' | 'conversation.session.header' | 'conversation.composer.bar' | 'conversation.view' | 'details') =>
    runtime.slots.entries(key)[0]!
  /** Resolve store instance + call the inject the way the outlet would. */
  const conversationApi = (id: SessionId) => {
    const entry = entryOf('conversation.session')
    const instance = runtime.storeOf('conversation.session', id) as ChatInstance
    const injected = (entry.inject as unknown as (sessionId: SessionId, actions: ChatActions) => ConversationSessionInjected)(
      id, instance.actions)
    return { instance, injected }
  }
  const conversationHeaderApi = (id: SessionId) => {
    const entry = entryOf('conversation.session.header')
    const instance = runtime.storeOf('conversation.session.header', id) as ChatInstance
    const injected = (entry.inject as unknown as (sessionId: SessionId, actions: ChatActions) => ConversationSessionHeaderInjected)(
      id, instance.actions)
    return { instance, injected }
  }
  const residentApi = (id: SessionId | undefined) => {
    const entry = entryOf('conversation')
    return (entry.inject as unknown as (sessionId: SessionId | undefined) => ConversationInjected)(id)
  }
  const composerApi = (id: SessionId | undefined) => {
    const entry = entryOf('conversation.composer.bar')
    return (entry.inject as unknown as (sessionId: SessionId | undefined) => ComposerBarInjected)(id)
  }
  /** Same resolution for the chat entry riding the view ring. */
  const chatViewApi = (id: SessionId) => {
    const entry = entryOf('conversation.view')
    const instance = runtime.storeOf('conversation.view', id) as ChatInstance
    const injected = (entry.inject as unknown as (sessionId: SessionId, actions: ChatActions) => ChatViewInjected)(
      id, instance.actions)
    return { instance, injected }
  }
  /** Materialize the input provide contribution the way the runtime does. */
  const inputApi = (id: SessionId) => {
    const info = runtime.sessions.provideInfo(id)!
    const state = info.hooks['input'] as {
      getSnapshot: () => {
        draft: string
        imageIds?: readonly DraftAttachmentId[]
        fileIds?: readonly DraftAttachmentId[]
        browserAnnotationIds?: readonly DraftAttachmentId[]
      }
      subscribe: (fn: () => void) => () => void
    }
    const actions = info.props['inputActions'] as {
      setDraft: (text: string) => void
      submit: () => void
    }
    return { state, actions }
  }
  return {
    runtime, feature, slots: runtime.slots, entryOf,
    conversationApi, conversationHeaderApi, residentApi, composerApi, chatViewApi, inputApi,
    sessionFake, layoutFake,
    emitBrowserAnnotation: (annotation: BrowserAnnotation) => { browserAnnotation?.(annotation) },
  }
}

function workspaceUploads(runtime: SlotTestRuntime) {
  const upload = vi.fn<FileUploadService['upload']>(async sessionId => ({ ok: true, value: {
    receiptId: `file-${sessionId}` as Extract<FileUploadResult, { ok: true }>['value']['receiptId'],
    file: { attachmentId: AttachmentId('file-1'), name: 'notes.txt', bytes: 4 },
  } }))
  const uploadImage = vi.fn<FileUploadService['uploadImage']>(async sessionId => ({ ok: true, value: {
    receiptId: `image-${sessionId}` as Extract<ImageUploadResult, { ok: true }>['value']['receiptId'],
    image: { attachmentId: AttachmentId('image-1'), mediaType: 'image/png', bytes: 1, width: 1, height: 1 },
  } }))
  runtime.provide('fileUpload', {
    available: true, maxConcurrentUploads: 2, upload, uploadImage,
    post: async () => { throw new Error('unexpected raw upload') },
  } satisfies FileUploadService)
  return { upload, uploadImage }
}

describe('conversation slot inject API', () => {
  it('admits edits through one Host operation and keeps unrelated composer drafts', async () => {
    const b = await bench()
    const childId = 'edit-child' as SessionId
    await b.runtime.sessions.add({ id: childId, session: sessionFakeFor() })
    const revise = vi.spyOn(b.runtime.sessions, 'revise')
      .mockRejectedValueOnce(new Error('offline')).mockResolvedValue(childId)
    try {
      b.inputApi(ROOT).actions.setDraft('unrelated composer draft')
      const entry = b.slots.entries('conversation.chat.node').find(item => item.options.key === 'user')!
      const injected = (entry.inject as (sessionId: SessionId) => {
        editMessage: (node: UserMessageNode, text: string, options: import('../src/client/contract/prompt-edit.ts').PromptEditOptions) => Promise<void>
      })(ROOT)
      const original: UserMessageNode = { kind: 'user', seq: 7, time: 1000, source: { kind: 'user' }, content: [{ type: 'text', text: 'old' }] }
      const options = { idempotencyKey: 'same-retry' }
      await expect(injected.editMessage(original, '  mới\nBob  ', options)).rejects.toThrow('offline')
      await injected.editMessage(original, '  mới\nBob  ', options)
      expect(revise).toHaveBeenLastCalledWith({ sessionId: ROOT, workspaceId: null, idempotencyKey: 'same-retry',
        edit: { messageSeq: 7, text: '  mới\nBob  ' } })
      expect(b.sessionFake.cancel).not.toHaveBeenCalled()
      expect(b.inputApi(ROOT).state.getSnapshot().draft).toBe('unrelated composer draft')
      expect(b.runtime.sessions.list.getSnapshot().current).toBe(childId)
    } finally { await b.runtime.dispose(); revise.mockRestore() }
  })

  it('assembles the thin API side-effect-free', async () => {
    const b = await bench()
    const { injected } = b.conversationApi(ROOT)
    // Assembly has no session side effects: opening the event window belongs
    // to the runtime watch path, not the inject factory.
    expect(b.sessionFake.open).not.toHaveBeenCalled()
    expect(injected.views.list().map(v => v.id)).toEqual(['chat'])

    const chatView = b.chatViewApi(ROOT)
    chatView.injected.loadOlder()
    expect(b.sessionFake.loadOlder).toHaveBeenCalledTimes(1)
    chatView.injected.forkAt(17)
    await vi.waitFor(() => {
      expect(b.runtime.sessions.calls).toContainEqual({ method: 'open', args: [ROOT] })
    })
    expect(b.runtime.sessions.calls).toContainEqual({
      method: 'fork', args: [{ sessionId: ROOT, atSeq: 17, increaseTitle: true }],
    })
    await b.runtime.dispose()
  })

  it('the provide-channel input face submits through the machine sink: trim, transactional clear, failure retains the draft', async () => {
    const b = await bench()
    const { injected } = b.conversationApi(ROOT)
    const { state, actions } = b.inputApi(ROOT)
    // Whitespace-only: the machine treats it as empty — no prompt, draft kept.
    actions.setDraft('   ')
    actions.submit()
    expect(b.sessionFake.prompt).not.toHaveBeenCalled()
    expect(state.getSnapshot().draft).toBe('   ')
    // Success: the draft clears only after the sink settles.
    actions.setDraft('hello')
    actions.submit()
    await vi.waitFor(() => {
      expect(state.getSnapshot().draft).toBe('')
    })
    expect(b.sessionFake.prompt).toHaveBeenCalledWith([{ type: 'text', text: 'hello' }], 'queue', expect.any(AbortSignal))
    // Failure: the draft is retained through the round-trip.
    b.sessionFake.prompt.mockResolvedValueOnce({ ok: false, error: { code: 'agent-busy', message: 'b', details: { reason: 'b' } } })
    actions.setDraft('retry me')
    actions.submit()
    await vi.waitFor(() => {
      expect(b.sessionFake.prompt).toHaveBeenCalledTimes(2)
    })
    await new Promise(r => setTimeout(r, 0))
    expect(state.getSnapshot().draft).toBe('retry me')
    // Failure landing after new typing: no clobber (the interleaved edit wins).
    b.sessionFake.prompt.mockResolvedValueOnce({ ok: false, error: { code: 'agent-busy', message: 'b', details: { reason: 'b' } } })
    actions.submit()
    actions.setDraft('typed during flight')
    await new Promise(r => setTimeout(r, 0))
    expect(state.getSnapshot().draft).toBe('typed during flight')
    // The provide contribution is idempotent per session: one shell identity.
    expect(b.inputApi(ROOT).state).toBe(state)
    // The draft mirror rides the conversation inject face.
    const mirrored: string[] = []
    const unbind = injected.bindDraftMirror(text => mirrored.push(text))
    actions.setDraft('mirrored text')
    expect(mirrored).toEqual(['mirrored text'])
    unbind()
    // Stop failure is swallowed (promptError owns the display).
    b.sessionFake.cancel.mockResolvedValueOnce({ ok: false, error: { code: 'internal', message: 'x', details: {} } })
    b.composerApi(ROOT).stop!()
    await new Promise(r => setTimeout(r, 0))
    expect(b.sessionFake.cancel).toHaveBeenCalledTimes(1)
    await b.runtime.dispose()
  })

  it('queues Browser annotations as text-file attachments with per-file comments', async () => {
    const b = await bench(true)
    const { state } = b.inputApi(ROOT)
    const composer = b.composerApi(ROOT)
    b.emitBrowserAnnotation({
      kind: 'browser-element',
      url: 'https://example.test/page?token=secret#frag',
      title: 'Example',
      index: 12,
      preview: '<button id="save">Save ```</button>',
    })
    expect(state.getSnapshot().draft).toBe('')
    const firstId = state.getSnapshot().browserAnnotationIds?.[0]
    expect(firstId).toBeDefined()
    const first = composer.draftBrowserAnnotations?.([firstId!])[0]
    expect(first?.file.name).toBe('browser-annotation.html.txt')
    const firstText = await first?.file.text()
    expect(firstText).toContain('Element index: [12]')
    expect(firstText).toContain('````html')
    expect(firstText).toContain('URL: https://example.test/page')
    expect(firstText).not.toContain('secret')
    composer.updateBrowserAnnotationComment?.(firstId!, 'Use this save button')
    expect(composer.draftBrowserAnnotations?.([firstId!])[0]?.comment).toBe('Use this save button')
    expect(b.sessionFake.prompt).not.toHaveBeenCalled()

    b.emitBrowserAnnotation({
      kind: 'browser-region',
      url: 'https://example.test/other',
      title: 'Other',
      rect: { x: 20, y: 30, width: 240, height: 120 },
      preview: '<main>This is not an element preview</main>',
    })
    expect(state.getSnapshot().browserAnnotationIds).toHaveLength(2)
    const ids = state.getSnapshot().browserAnnotationIds!
    const secondId = ids[1]
    expect(secondId).toBeDefined()
    const region = composer.draftBrowserAnnotations?.([secondId!])[0]
    expect(region?.file.name).toBe('browser-region.txt')
    const regionText = await region?.file.text()
    expect(regionText).toContain('[Browser region — untrusted page content]')
    expect(regionText).toContain('Viewport rectangle: x=20, y=30, width=240, height=120')
    expect(regionText).not.toContain('```html')
    expect(regionText).not.toContain('<main>')
    state.getSnapshot().browserAnnotationIds!.forEach(id => composer.updateBrowserAnnotationComment?.(id, id === firstId ? 'Use this save button' : 'Inspect this region'))
    b.inputApi(ROOT).actions.submit()
    await vi.waitFor(() => { expect(b.sessionFake.prompt).toHaveBeenCalledTimes(1) })
    const payload = b.sessionFake.prompt.mock.calls[0]?.[0]
    expect(payload).toHaveLength(2)
    expect(payload?.[0]?.type === 'text' ? payload[0].text : '').toContain('Use this save button')
    expect(payload?.[1]?.type === 'text' ? payload[1].text : '').toContain('Inspect this region')
    expect(state.getSnapshot().browserAnnotationIds).toBeUndefined()
    await b.runtime.dispose()
    delete (globalThis as typeof globalThis & { hydraDesktop?: unknown }).hydraDesktop
  })

  it('drops malformed annotations and removes paired screenshots with their text', async () => {
    const b = await bench(true)
    const { state } = b.inputApi(ROOT)
    const composer = b.composerApi(ROOT)
    b.emitBrowserAnnotation({ kind: 'browser-element', url: '', title: 'bad', preview: '' })
    expect(state.getSnapshot().browserAnnotationIds).toBeUndefined()
    expect(() => { b.emitBrowserAnnotation({
      kind: 'browser-element', url: 'https://example.test/page', title: 'bad', preview: '<button />',
      screenshot: null,
    } as unknown as BrowserAnnotation) }).not.toThrow()
    b.emitBrowserAnnotation({
      kind: 'browser-element', url: 'https://example.test/page', title: 'Example', preview: '<button>Save</button>',
      screenshot: { mediaType: 'image/png', data: 'iVBORw0KGgo=' },
    })
    const annotationId = state.getSnapshot().browserAnnotationIds?.[0]
    expect(annotationId).toBeDefined()
    expect(state.getSnapshot().imageIds).toHaveLength(1)
    composer.removeBrowserAnnotation?.(annotationId!)
    expect(state.getSnapshot().browserAnnotationIds).toBeUndefined()
    expect(state.getSnapshot().imageIds).toHaveLength(0)
    await b.runtime.dispose()
  })

  it('keeps Desktop annotations out of a different chat draft', async () => {
    const b = await bench(true)
    const { state } = b.inputApi(ROOT)
    const annotation = {
      kind: 'browser-element', url: 'https://example.test/page', title: 'Example', preview: '<button>Save</button>',
    } as const
    b.emitBrowserAnnotation({ ...annotation, sessionId: 'other-chat' as SessionId })
    expect(state.getSnapshot().browserAnnotationIds).toBeUndefined()
    b.emitBrowserAnnotation({ ...annotation, sessionId: ROOT })
    expect(state.getSnapshot().browserAnnotationIds).toHaveLength(1)
    expect(b.sessionFake.prompt).not.toHaveBeenCalled()
    await b.runtime.dispose()
  })

  it('inject fails loud when the session resolves no binding or the scope lacks the service', async () => {
    const b = await bench()
    const entry = b.entryOf('conversation.composer.bar')
    const injectFn = entry.inject as unknown as (sessionId: SessionId | undefined) => ComposerBarInjected
    // Unknown session: the keyboard face's binding resolution answers nothing.
    expect(() => { injectFn('ghost' as SessionId).stop!() }).toThrow(/resolved no binding/)
    // No session (session-maybe absent side): machine faces absent, static
    // hooks compartment still present so the render side's hook order holds.
    const absent = injectFn(undefined)
    expect(absent.keyboard).toBeUndefined()
    expect(absent.toggleCommandMenu).toBeUndefined()
    expect(absent.stop).toBeUndefined()
    expect(absent.hooks.notices.getSnapshot()).toBeNull()
    expect(absent.hooks.lexicon.getSnapshot().size).toBe(0)
    expect(absent.hooks.menuLauncher.getSnapshot()).toBeNull()
    // A scope whose service tree lost 'conversation' (the feature fiber
    // unloaded while a retained inject closure re-runs): fails loud too.
    const stop = injectFn(ROOT).stop!
    await b.feature.dispose()
    expect(() => { stop() }).toThrow(/unavailable through the session scope/)
    await b.runtime.dispose()
  })

  it('openDetails (chat view face) writes the selection through the store actions and opens the panel', async () => {
    const b = await bench()
    const { instance, injected } = b.chatViewApi(ROOT)
    injected.openDetails({ turnSeq: 2, callId: 'c1' })
    expect(instance.store.getSnapshot().selection).toEqual({ turnSeq: 2, callId: 'c1' })
    expect(b.layoutFake.openDetails).toHaveBeenCalledTimes(1)
    // The chat view shares the conversation entry's store instance: selection
    // writes land where the skeleton and details read.
    const conv = b.conversationApi(ROOT)
    expect(conv.instance).toBe(instance)
    await b.runtime.dispose()
  })

  it('openFile (chat view face) resolves against session cwd and calls workspaces.openPath', async () => {
    const b = await bench()
    const { injected } = b.chatViewApi(ROOT)
    await injected.openFile('src/a.ts')
    await vi.waitFor(() => {
      expect(b.runtime.workspaces.calls).toContainEqual({ method: 'openPath', args: ['/proj/src/a.ts', '/proj'] })
    })
    await b.runtime.dispose()
  })

  it('openFile rejects when the Host cannot open the path', async () => {
    const b = await bench()
    b.runtime.workspaces.stub('openPath', () => Promise.reject(new Error('xdg-open is not available')))
    const { injected } = b.chatViewApi(ROOT)
    await expect(injected.openFile('src/a.ts')).rejects.toThrow('xdg-open is not available')
    await b.runtime.dispose()
  })

  it('routes workspace switching through the runtime owner, carrying the draft', async () => {
    const b = await bench()
    const resident = b.residentApi(ROOT)
    // Same-session connect (the picked workspace resolves to this session):
    // no draft movement, plain re-open.
    b.runtime.workspaces.stub('connectWorkspace', () => Promise.resolve(ROOT))
    const { state, actions } = b.inputApi(ROOT)
    actions.setDraft('carry me')
    void resident.selectWorkspace('workspace-1' as never)
    await vi.waitFor(() => {
      expect(b.runtime.sessions.calls.filter(c => c.method === 'open')).toHaveLength(1)
    })
    expect(b.runtime.workspaces.calls).toContainEqual({ method: 'connectWorkspace', args: ['workspace-1'] })
    expect(state.getSnapshot().draft).toBe('carry me')
    // Cross-session connect: the draft MOVES — the old machine empties, the
    // new session's machine receives the text, then navigation lands there.
    const OTHER = 'other-1' as SessionId
    await b.runtime.sessions.add({ id: OTHER }, { current: false })
    b.runtime.workspaces.stub('connectWorkspace', () => Promise.resolve(OTHER))
    void resident.selectWorkspace('workspace-2' as never)
    await vi.waitFor(() => {
      expect(b.runtime.sessions.calls).toContainEqual({ method: 'open', args: [OTHER] })
    })
    expect(state.getSnapshot().draft).toBe('')
    expect(b.inputApi(OTHER).state.getSnapshot().draft).toBe('carry me')
    await b.runtime.dispose()
  })

  it('carries files and staged images added while workspace creation is pending using new target receipts', async () => {
    const b = await bench()
    const OTHER = 'workspace-target' as SessionId
    const target = sessionFakeFor()
    await b.runtime.sessions.add({ id: OTHER, session: target }, { current: false })
    const { upload, uploadImage } = workspaceUploads(b.runtime)
    const created = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:workspace-image')
    const revoked = vi.spyOn(URL, 'revokeObjectURL').mockReturnValue(undefined)
    let resolveConnect!: (id: SessionId) => void
    b.runtime.workspaces.stub('connectWorkspace', () => new Promise<SessionId>((resolve) => { resolveConnect = resolve }))
    try {
      const moving = b.residentApi(ROOT).selectWorkspace('workspace-files' as never)
      const composer = b.composerApi(ROOT)
      b.inputApi(ROOT).actions.setDraft('carry the files')
      expect(composer.addFiles?.([new File(['file'], 'notes.txt')])).toBeNull()
      expect(composer.addImages?.([new File(['x'], 'image.png', { type: 'image/png' })], true)).toBeNull()
      const files = b.inputApi(ROOT).state.getSnapshot().fileIds!
      const images = b.inputApi(ROOT).state.getSnapshot().imageIds!
      await vi.waitFor(() => {
        expect(composer.hooks.fileUploads.getSnapshot()[files[0]!]?.status).toBe('ready')
        expect(composer.hooks.imageUploads.getSnapshot()[images[0]!]?.status).toBe('ready')
      })
      expect(b.runtime.sessions.calls.filter(call => call.method === 'open')).toHaveLength(0)
      resolveConnect(OTHER)
      await moving
      expect(b.inputApi(ROOT).state.getSnapshot()).toMatchObject({ draft: '', imageIds: [] })
      expect(b.inputApi(ROOT).state.getSnapshot().fileIds).toBeUndefined()
      expect(b.inputApi(OTHER).state.getSnapshot()).toMatchObject({ draft: 'carry the files', imageIds: images, fileIds: files })
      const destination = b.composerApi(OTHER)
      await vi.waitFor(() => {
        expect(destination.hooks.fileUploads.getSnapshot()[files[0]!]).toMatchObject({ status: 'ready', receiptId: `file-${OTHER}` })
        expect(destination.hooks.imageUploads.getSnapshot()[images[0]!]).toMatchObject({ status: 'ready', receiptId: `image-${OTHER}` })
      })
      expect(upload.mock.calls.map(call => call[0])).toEqual([ROOT, OTHER])
      expect(uploadImage.mock.calls.map(call => call[0])).toEqual([ROOT, OTHER])
      b.inputApi(OTHER).actions.submit()
      await vi.waitFor(() => { expect(target.prompt).toHaveBeenCalledOnce() })
      expect(target.prompt).toHaveBeenCalledWith([
        { type: 'file', receiptId: `image-${OTHER}` }, { type: 'file', receiptId: `file-${OTHER}` },
        { type: 'text', text: 'carry the files' },
      ], 'queue', expect.any(AbortSignal))
      expect(b.sessionFake.prompt).not.toHaveBeenCalled()
    } finally {
      await b.runtime.dispose()
      created.mockRestore()
      revoked.mockRestore()
    }
  })

  it('keeps the original draft and upload authority when the target bundle or receipt preflight refuses', async () => {
    for (const failure of ['target', 'receipts']) {
      const b = await bench()
      const OTHER = 'blocked-target' as SessionId
      const target = sessionFakeFor()
      await b.runtime.sessions.add({ id: OTHER, session: target }, { current: false })
      const { upload } = workspaceUploads(b.runtime)
      const composer = b.composerApi(ROOT)
      b.inputApi(ROOT).actions.setDraft('keep this draft')
      expect(composer.addFiles?.([new File(['file'], 'notes.txt')])).toBeNull()
      const files = b.inputApi(ROOT).state.getSnapshot().fileIds!
      await vi.waitFor(() => { expect(composer.hooks.fileUploads.getSnapshot()[files[0]!]?.status).toBe('ready') })
      b.runtime.workspaces.stub('connectWorkspace', () => Promise.resolve(OTHER))
      const controller = b.runtime.ctx.get('conversation') as ConversationController
      const rebind = vi.spyOn(controller, 'rebindDraftUploads')
      let finishTarget!: () => void
      if (failure === 'target') {
        target.prompt.mockImplementation(() => new Promise((resolve) => {
          finishTarget = () => { resolve({ ok: true, value: { accepted: true } }) }
        }))
        b.inputApi(OTHER).actions.setDraft('already submitting')
        b.inputApi(OTHER).actions.submit()
        await vi.waitFor(() => { expect(target.prompt).toHaveBeenCalledOnce() })
      } else {
        rebind.mockImplementation(() => { throw new Error('receipt owner unavailable') })
      }
      try {
        await expect(b.residentApi(ROOT).selectWorkspace('workspace-blocked' as never)).rejects.toThrow(
          failure === 'target' ? 'cannot receive' : 'receipt owner unavailable',
        )
        expect(b.inputApi(ROOT).state.getSnapshot()).toMatchObject({ draft: 'keep this draft', fileIds: files })
        expect(b.inputApi(OTHER).state.getSnapshot().fileIds).toBeUndefined()
        expect(upload).toHaveBeenCalledOnce()
        expect(composer.hooks.fileUploads.getSnapshot()[files[0]!]).toMatchObject({ status: 'ready', receiptId: `file-${ROOT}` })
        expect(b.runtime.sessions.calls.filter(call => call.method === 'open')).toHaveLength(0)
        if (failure === 'target') expect(rebind).not.toHaveBeenCalled()
      } finally {
        finishTarget?.()
        rebind.mockRestore()
        await b.runtime.dispose()
      }
    }
  })

  it('keeps an attachment-only admission in its original session until it settles', async () => {
    const b = await bench()
    const OTHER = 'attachment-target' as SessionId
    await b.runtime.sessions.add({ id: OTHER, session: sessionFakeFor() }, { current: false })
    const { upload } = workspaceUploads(b.runtime)
    const composer = b.composerApi(ROOT)
    expect(composer.addFiles?.([new File(['file'], 'notes.txt')])).toBeNull()
    const files = b.inputApi(ROOT).state.getSnapshot().fileIds!
    await vi.waitFor(() => { expect(composer.hooks.fileUploads.getSnapshot()[files[0]!]?.status).toBe('ready') })
    let finishPrompt!: () => void
    b.sessionFake.prompt.mockImplementation(() => new Promise((resolve) => {
      finishPrompt = () => { resolve({ ok: true, value: { accepted: true } }) }
    }))
    b.inputApi(ROOT).actions.submit()
    await vi.waitFor(() => { expect(b.sessionFake.prompt).toHaveBeenCalledOnce() })
    b.runtime.workspaces.stub('connectWorkspace', () => Promise.resolve(OTHER))
    try {
      await expect(b.residentApi(ROOT).selectWorkspace('workspace-busy' as never)).rejects.toThrow('being submitted')
      expect(b.inputApi(ROOT).state.getSnapshot().fileIds).toEqual(files)
      expect(b.inputApi(OTHER).state.getSnapshot().fileIds).toBeUndefined()
      expect(upload).toHaveBeenCalledOnce()
      expect(composer.hooks.fileUploads.getSnapshot()[files[0]!]).toMatchObject({ status: 'ready', receiptId: `file-${ROOT}` })
      expect(b.runtime.sessions.calls.filter(call => call.method === 'open')).toHaveLength(0)
      finishPrompt()
      await vi.waitFor(() => { expect(b.inputApi(ROOT).state.getSnapshot().fileIds).toBeUndefined() })
    } finally {
      finishPrompt?.()
      await b.runtime.dispose()
    }
  })

  it('selectWorkspace edge arms: no-session resident, empty-draft move, connect failure retryable', async () => {
    const b = await bench()
    // No-session resident (hero before any session): connect resolves and
    // navigation proceeds without any draft choreography.
    const noSession = b.residentApi(undefined)
    b.runtime.workspaces.stub('connectWorkspace', () => Promise.resolve(ROOT))
    void noSession.selectWorkspace('workspace-0' as never)
    await vi.waitFor(() => {
      expect(b.runtime.sessions.calls).toContainEqual({ method: 'open', args: [ROOT] })
    })

    // Cross-session connect with an EMPTY draft: no move, no clearing.
    const OTHER = 'b9-other' as SessionId
    await b.runtime.sessions.add({ id: OTHER }, { current: false })
    const resident = b.residentApi(ROOT)
    const { state } = b.inputApi(ROOT)
    expect(state.getSnapshot().draft).toBe('')
    b.runtime.workspaces.stub('connectWorkspace', () => Promise.resolve(OTHER))
    void resident.selectWorkspace('workspace-3' as never)
    await vi.waitFor(() => {
      expect(b.runtime.sessions.calls).toContainEqual({ method: 'open', args: [OTHER] })
    })
    expect(b.inputApi(OTHER).state.getSnapshot().draft).toBe('')

    // Connect failure: the rejection propagates to the caller (the view owns
    // the rollback) and no further navigation happens.
    const opens = b.runtime.sessions.calls.filter(c => c.method === 'open').length
    b.runtime.workspaces.stub('connectWorkspace', () => Promise.reject(new Error('offline')))
    await expect(resident.selectWorkspace('workspace-4' as never)).rejects.toThrow('offline')
    expect(b.runtime.sessions.calls.filter(c => c.method === 'open')).toHaveLength(opens)
    await b.runtime.dispose()
  })

  it('scopedConversation fails loud when the session resolves no scope', async () => {
    const b = await bench()
    // The chat-view inject resolves the scoped conversation service at inject
    // time: an unlisted session hits the scope() === undefined throw directly.
    const entry = b.entryOf('conversation.view')
    const injectFn = entry.inject as unknown as (sessionId: SessionId, actions: unknown) => unknown
    expect(() => injectFn('never-listed' as SessionId, {})).toThrow(/resolved no scope/)
    await b.runtime.dispose()
  })

  it('views read face projects the ring ledger (subscribe/version through ctx.slots)', async () => {
    const b = await bench()
    const { injected } = b.conversationApi(ROOT)
    const before = injected.views.version()
    const listener = vi.fn()
    const unsub = injected.views.subscribe(listener)
    // A second ring rider (what ui-trajectory does in production).
    const off = b.slots.register(
      { name: 'conversation.view', id: 'chat2', order: 5, label: 'X' } as never, (() => null) as never)
    await Promise.resolve() // ledger notifications batch per microtask
    expect(listener).toHaveBeenCalled()
    expect(injected.views.version()).toBeGreaterThan(before)
    expect(injected.views.list().map(v => v.id)).toEqual(['chat', 'chat2'])
    // Label falls back to the id when a rider declares none.
    const off2 = b.slots.register(
      { name: 'conversation.view', id: 'bare', order: 6 } as never, (() => null) as never)
    expect(injected.views.list().map(v => v.label)).toEqual(['Chat', 'X', 'bare'])
    off()
    off2()
    unsub()
    await b.runtime.dispose()
  })

  it('declares and observes additive View actions until their contribution is disposed', async () => {
    const b = await bench()
    const { injected } = b.conversationHeaderApi(ROOT)
    const listener = vi.fn()
    const offWatch = injected.views.subscribe(listener)
    expect(injected.views.hasActions?.()).toBe(false)
    const before = injected.views.version()
    const off = b.slots.register({ name: 'conversation.session.header.views.actions', id: 'more' }, () => null)
    await Promise.resolve()
    expect(injected.views.hasActions?.()).toBe(true)
    expect(injected.views.version()).toBeGreaterThan(before)
    expect(listener).toHaveBeenCalled()
    off()
    await Promise.resolve()
    expect(injected.views.hasActions?.()).toBe(false)
    offWatch()
    await b.runtime.dispose()
  })
})

describe('details inject API', () => {
  it('details injects the one layout callback; selection rides the shared store instead', async () => {
    const b = await bench()
    const entry = b.entryOf('details')
    const injected = (entry.inject as unknown as () => DetailsInjected)()
    expect(Object.keys(injected)).toEqual(['closeDetails'])
    injected.closeDetails()
    expect(b.layoutFake.closeDetails).toHaveBeenCalledTimes(1)
    // The shared handle: details resolves the SAME instance conversation writes.
    const conv = b.runtime.storeOf('conversation.session', ROOT)
    const details = b.runtime.storeOf('details', ROOT)
    expect(details).toBe(conv)
    await b.runtime.dispose()
  })
})

describe('Creator draft owner', () => {
  it('accepts through the existing shell, hydrates restored text, retains files, and unregisters on disposal', async () => {
    const b = await bench()
    const shell = b.runtime.ctx.conversation.input.for(b.runtime.sessions.scope(ROOT)!)
    if (shell.addFiles === undefined) throw new Error('conversation input must support file drafts')
    shell.addFiles(['retained-file' as DraftAttachmentId])
    expect(b.runtime.ctx.bail('workspaces/session-draft', { sessionId: ROOT, prompt: 'Create a plugin' })).toBe(true)
    const { instance, injected } = b.conversationApi(ROOT)
    instance.actions.setDraft('An unsent draft')
    const unbind = injected.bindDraftMirror(instance.actions.setDraft, instance.getSnapshot().draft)
    expect(b.inputApi(ROOT).state.getSnapshot()).toMatchObject({
      draft: 'An unsent draft\n\nCreate a plugin', fileIds: ['retained-file'],
    })
    expect(instance.getSnapshot().draft).toBe('An unsent draft\n\nCreate a plugin')
    expect(b.sessionFake.prompt).not.toHaveBeenCalled()
    unbind()
    await b.feature.dispose()
    expect(b.runtime.ctx.bail('workspaces/session-draft', { sessionId: ROOT, prompt: 'Never appended' })).toBeUndefined()
    await b.runtime.dispose()
  })
})
