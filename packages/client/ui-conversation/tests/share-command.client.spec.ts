// @vitest-environment jsdom
import { Blob as NodeBlob } from 'node:buffer'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { SlotTestRuntime } from '@hydraharness/harness-client-test-runtime'
import { LocaleRuntime } from '@hydraharness/harness-client-locale/client'
import { EMPTY_CHAT_SNAPSHOT } from '@hydraharness/harness-client-runtime/client'
import type { ChatConversationViewNode, SessionFace, SessionId } from '@hydraharness/harness-client-runtime/client'
import type { CommandContribution } from '@hydraharness/harness-client-ui-input-trigger/client'
import { registerShareCommand } from '../src/client/share-command.ts'
import { en, NS } from '../src/client/locales.ts'

const SESSION = 'private-local-session-id' as SessionId
const session = { sessionId: SESSION }
const runtimes: SlotTestRuntime[] = []

afterEach(async () => {
  await Promise.all(runtimes.splice(0).map(runtime => runtime.dispose()))
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

function node(kind: string, data: unknown, visibility: 'visible' | 'hidden' = 'visible'): ChatConversationViewNode {
  return { key: `${kind}-${visibility}`, id: 'private-node-id', kind, data, visibility,
    target: 'chat', anchorSeq: 12, location: { kind: 'session' } }
}

function messages(): ChatConversationViewNode[] {
  return [
    node('user', { content: [{ type: 'text', text: 'Hello **world**' }, { type: 'image', attachment: 'PRIVATE_ATTACHMENT' }] }),
    node('steering', { content: [{ type: 'text', text: 'One more thing.' }] }),
    node('context', { content: [{ type: 'text', text: 'PRIVATE_CONTEXT' }] }),
    node('tool-call', { root: { result: 'PRIVATE_TOOL_OUTPUT', argsRaw: 'PRIVATE_TOOL_ARGS' } }),
    node('assistant-step', { status: 'settled', blocks: [
      { kind: 'reasoning', text: 'PRIVATE_REASONING' },
      { kind: 'text', text: 'A final answer.' },
      { kind: 'tool-call', argsRaw: 'PRIVATE_CALL_ARGS' },
    ] }),
    { ...node('assistant-step', { status: 'running', blocks: [{ kind: 'text', text: 'PRIVATE_UNFINISHED' }] }), key: 'running' },
    node('assistant-step', { status: 'settled', blocks: [{ kind: 'text', text: 'PRIVATE_HIDDEN' }] }, 'hidden'),
    { ...node('user', { content: [{ type: 'text', text: '  ' }] }), key: 'blank' },
  ]
}

async function bench(rows = messages()) {
  const browser = navigator as Partial<Pick<Navigator, 'clipboard' | 'share'>>
  vi.stubGlobal('navigator', { language: 'en-US', clipboard: browser.clipboard, share: browser.share })
  const runtime = await SlotTestRuntime.create()
  runtimes.push(runtime)
  const locale = new LocaleRuntime(runtime.ctx)
  runtime.provide('locale', locale)
  locale.register(NS, { en })
  const registered: CommandContribution[] = []
  const removed = vi.fn()
  runtime.provide('commandUi', { register: (command: CommandContribution) => {
    registered.push(command)
    return removed
  } })
  await runtime.sessions.add({ id: SESSION, summary: { title: 'PRIVATE_TITLE', cwd: '/PRIVATE_WORKSPACE' },
    snapshot: { hasMore: false, chat: { ...EMPTY_CHAT_SNAPSHOT,
      order: [...rows.map(row => row.key), 'missing'],
      nodes: { get: key => rows.find(row => row.key === key), values: () => rows },
    } } })
  const feature = await runtime.mount({ apply: registerShareCommand })
  const command = registered[0]!
  const ui = command.ui
  if (ui.kind !== 'popupSelect') throw new Error('share must use the privacy confirmation picker')
  const options = (signal = new AbortController().signal) => ui.options(session, signal)
  const select = (id: string) => ui.onSelect({ id, label: id }, session)
  const source: SessionFace = runtime.sessions.binding(SESSION)!.session
  return { runtime, feature, command, ui, source, options, select, removed }
}

describe('/share', () => {
  it('registers for an available chat and removes its registration on disposal', async () => {
    const b = await bench()
    expect(b.command.name).toBe('share')
    expect(b.command.description).toBe(en['share.description'])
    expect(b.command.available(session)).toBe(true)
    expect(b.command.available({ sessionId: 'missing' as SessionId })).toBe(false)
    await b.feature.dispose()
    expect(b.removed).toHaveBeenCalledOnce()
  })

  it('requires privacy acknowledgement for every offered method and never exports while opening options', async () => {
    const writeText = vi.fn()
    const share = vi.fn()
    vi.stubGlobal('navigator', { clipboard: { writeText }, share })
    vi.stubGlobal('isSecureContext', true)
    const b = await bench()
    const options = await b.options()
    expect(options.map(option => option.id)).toEqual(['copy', 'download', 'system'])
    for (const option of options) {
      expect(option.confirmation).toEqual({ title: en['share.title'], description: en['share.privacy'],
        acknowledgeLabel: en['share.acknowledge'], cancelLabel: en['share.cancel'], confirmLabel: en['share.confirm'] })
      expect(option.detail).toBe(en['share.scope'])
    }
    expect(writeText).not.toHaveBeenCalled()
    expect(share).not.toHaveBeenCalled()
  })

  it('copies only visible user and finished assistant text from the addressed chat', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    vi.stubGlobal('navigator', { clipboard: { writeText } })
    vi.stubGlobal('isSecureContext', false)
    const b = await bench()
    await b.runtime.sessions.add({ id: 'different-chat', snapshot: { chat: EMPTY_CHAT_SNAPSHOT } })
    await b.options()
    await b.select('copy')
    const text = writeText.mock.calls[0]![0] as string
    expect(text).toBe(`# Chat transcript\n\n> ${en['share.scope']}\n\n## User\n\nHello **world**\n\n---\n\n## User\n\nOne more thing.\n\n---\n\n## Assistant\n\nA final answer.\n`)
    expect(text).not.toContain('PRIVATE')
    expect(text).not.toContain(SESSION)
    expect((await b.options()).map(option => option.id)).toEqual(['copy', 'download'])
  })

  it('downloads a Markdown file without a private title, workspace path or chat identifier', async () => {
    vi.useFakeTimers()
    const createObjectURL = vi.fn<(blob: Blob) => string>(() => 'blob:local-export')
    const revokeObjectURL = vi.fn()
    vi.stubGlobal('Blob', NodeBlob)
    vi.stubGlobal('URL', { createObjectURL, revokeObjectURL })
    vi.stubGlobal('navigator', {})
    vi.stubGlobal('isSecureContext', true)
    const click = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
      expect(this.download).toBe('chat.md')
      expect(this.href).toBe('blob:local-export')
    })
    const b = await bench()
    expect((await b.options()).map(option => option.id)).toEqual(['download'])
    await b.select('download')
    expect(click).toHaveBeenCalledOnce()
    const file = createObjectURL.mock.calls[0]![0]
    expect(file.type).toBe('text/markdown;charset=utf-8')
    expect(await file.text()).toContain('A final answer.')
    await vi.runAllTimersAsync()
    expect(revokeObjectURL).toHaveBeenCalledWith('blob:local-export')
  })

  it('opens the system share sheet only after selection with text and a generic title', async () => {
    const share = vi.fn().mockResolvedValue(undefined)
    vi.stubGlobal('navigator', { share })
    vi.stubGlobal('isSecureContext', true)
    const b = await bench()
    await b.options()
    await b.select('system')
    const shared = share.mock.calls[0]![0] as { title: string; text: string }
    expect(shared.title).toBe(en['share.title'])
    expect(shared.text).toContain('A final answer.')
    expect(Object.keys(shared).sort()).toEqual(['text', 'title'])
    await b.options()
    vi.stubGlobal('isSecureContext', false)
    await expect(b.select('system')).rejects.toThrow(en['share.unavailable'])
  })

  it('keeps clipboard and system-share failures available for the popup to report and retry', async () => {
    vi.stubGlobal('navigator', { clipboard: { writeText: vi.fn().mockRejectedValue(new Error('Clipboard denied')) },
      share: vi.fn().mockRejectedValue(new DOMException('Cancelled', 'AbortError')) })
    vi.stubGlobal('isSecureContext', true)
    const b = await bench()
    await b.options()
    await expect(b.select('copy')).rejects.toThrow('Clipboard denied')
    await expect(b.select('system')).rejects.toThrow('Cancelled')
    vi.stubGlobal('navigator', {})
    await expect(b.select('copy')).rejects.toThrow(en['share.unavailable'])
    await expect(b.select('system')).rejects.toThrow(en['share.unavailable'])
    await expect(b.select('unknown')).rejects.toThrow(en['share.unavailable'])
    await expect(b.ui.onSelect({ id: 'download', label: '' }, { sessionId: 'missing' as SessionId }))
      .rejects.toThrow(en['share.unavailable'])
  })

  it('refuses exports containing only private or unfinished data', async () => {
    const b = await bench([node('context', { content: [{ type: 'text', text: 'PRIVATE' }] })])
    await expect(b.options()).rejects.toThrow(en['share.empty'])
  })

  it('prepares all older history before confirmation and invokes clipboard immediately from selection', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined)
    vi.stubGlobal('navigator', { clipboard: { writeText } })
    const b = await bench()
    await b.runtime.sessions.updateSnapshot(SESSION, (draft) => { draft.hasMore = true })
    const older = { ...node('user', { content: [{ type: 'text', text: 'First page.' }] }), key: 'oldest' }
    const loadAllHistory = vi.fn(async (signal: AbortSignal) => {
      signal.throwIfAborted()
      const rows = [older, ...messages()]
      await b.runtime.sessions.updateSnapshot(SESSION, (draft) => {
        draft.hasMore = false
        draft.chat = { ...EMPTY_CHAT_SNAPSHOT, order: rows.map(row => row.key),
          nodes: { get: key => rows.find(row => row.key === key), values: () => rows } }
      })
    })
    b.source.loadAllHistory = loadAllHistory
    const options = await b.options()
    expect(options.every(option => option.confirmation?.description === en['share.privacy'])).toBe(true)
    await b.runtime.sessions.updateSnapshot(SESSION, (draft) => { draft.chat = EMPTY_CHAT_SNAPSHOT })
    const exported = b.select('copy')
    expect(writeText).toHaveBeenCalledOnce()
    await exported
    const text = writeText.mock.calls[0]![0] as string
    expect(text).toContain('First page.')
    expect(text.indexOf('First page.')).toBeLessThan(text.indexOf('Hello **world**'))
    expect(text).toContain('A final answer.')
    expect(loadAllHistory).toHaveBeenCalledOnce()
    expect(writeText).not.toHaveBeenCalledWith(expect.stringContaining('PRIVATE'))
  })

  it('reports unsupported or failed full history and never keeps a previous export ready', async () => {
    const b = await bench()
    await b.options()
    await b.runtime.sessions.updateSnapshot(SESSION, (draft) => { draft.hasMore = true })
    await expect(b.options()).rejects.toThrow(en['share.historyUnavailable'])
    await expect(b.select('download')).rejects.toThrow(en['share.unavailable'])
    b.source.loadAllHistory = vi.fn().mockRejectedValue(new Error('PRIVATE_SERVER_FAILURE'))
    await expect(b.options()).rejects.toThrow(en['share.historyFailed'])
    await expect(b.ui.options({ sessionId: 'missing' as SessionId }, new AbortController().signal))
      .rejects.toThrow(en['share.unavailable'])
  })

  it('clears cancelled, replaced and disposed preparations without exporting late results', async () => {
    const b = await bench()
    const cancelled = new AbortController()
    cancelled.abort()
    await expect(b.options(cancelled.signal)).rejects.toThrow()
    const first = Promise.withResolvers<undefined>()
    b.source.loadAllHistory = () => first.promise
    const controller = new AbortController()
    const preparing = b.options(controller.signal)
    controller.abort()
    first.resolve(undefined)
    await expect(preparing).rejects.toThrow(en['share.cancelled'])
    const late = Promise.withResolvers<undefined>()
    b.source.loadAllHistory = () => late.promise
    const old = b.options()
    b.source.loadAllHistory = () => Promise.resolve()
    await b.options()
    late.resolve(undefined)
    await expect(old).rejects.toThrow(en['share.cancelled'])
    await b.feature.dispose()
    await expect(b.select('download')).rejects.toThrow(en['share.unavailable'])
  })

  it('reports aborting transport and rejects a removed or replaced source before preparation or export', async () => {
    const b = await bench()
    const controller = new AbortController()
    b.source.loadAllHistory = () => {
      controller.abort()
      return Promise.reject(new DOMException('Cancelled', 'AbortError'))
    }
    await expect(b.options(controller.signal)).rejects.toThrow(en['share.cancelled'])
    b.source.loadAllHistory = () => {
      vi.spyOn(b.runtime.sessions, 'binding').mockReturnValue(undefined)
      return Promise.resolve()
    }
    await expect(b.options()).rejects.toThrow(en['share.unavailable'])
    vi.restoreAllMocks()
    b.source.loadAllHistory = () => Promise.resolve()
    await b.options()
    const dispose = new AbortController()
    await b.options(dispose.signal)
    dispose.abort()
    await expect(b.select('download')).rejects.toThrow(en['share.unavailable'])
    await b.options()
    await b.runtime.sessions.updateSnapshot(SESSION, (draft) => { draft.removed = true })
    await expect(b.select('download')).rejects.toThrow(en['share.unavailable'])
    await b.runtime.sessions.updateSnapshot(SESSION, (draft) => { draft.removed = false; draft.openState = 'error' })
    await expect(b.select('download')).rejects.toThrow(en['share.unavailable'])
    await b.runtime.sessions.updateSnapshot(SESSION, (draft) => { draft.openState = 'open' })
    vi.spyOn(b.runtime.sessions, 'binding').mockReturnValue(undefined)
    await expect(b.select('download')).rejects.toThrow(en['share.unavailable'])
  })
})
