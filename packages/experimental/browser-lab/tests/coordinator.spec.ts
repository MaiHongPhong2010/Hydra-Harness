/** Real parent/child loops with scripted model output and a private CEF transport fixture. */
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Context } from '@hydraharness/cordis'
import type { Agent } from '@hydraharness/harness-agent'
import AgentLoop from '@hydraharness/harness-agent-loop'
import { mountAgentLoopTestDependencies } from '@hydraharness/harness-agent-loop-testkit'
import { CallId, createUserMessage, ReasoningEffortId, type GenerateOptions } from '@hydraharness/harness-llm'
import { SessionId } from '@hydraharness/harness-session'
import { scopeOf } from '@hydraharness/harness-scope'
import { SettingsProvider, type SettingsNamespace } from '@hydraharness/harness-settings'
import BrowserSessionService, * as browserProvider from '@hydraharness/harness-browser-runtime'
import type { BrowserChild } from '@hydraharness/harness-browser-runtime'
import AttachmentStore, { AttachmentId } from '@hydraharness/harness-attachment'
import type { ImageAttachmentLimits, ImageAttachmentRef, SaveImageAttachment, StoredImageAttachment } from '@hydraharness/harness-attachment'
import SubagentRuntime from '@hydraharness/harness-subagent'
import * as Spawn from '@hydraharness/harness-subagent-spawn-in-process'
import { MockAdapter, textResponse, toolCallResponse } from '../../../core/agent-loop/tests/mock-adapter.ts'
import * as BrowserLab from '../src/index.ts'
import type { Observation } from '../src/observation.ts'
import type { ToolDispatchExecution } from '@hydraharness/harness-tools'

type Script = ConstructorParameters<typeof MockAdapter>[0]
type FixtureOptions = { images?: boolean; reasoning?: boolean; cwd?: string; manualProvider?: boolean }
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC', 'base64')
const UPLOAD = fileURLToPath(new URL('../../../browser/browser-runtime/tests/fixtures/form.html', import.meta.url))

class Images extends AttachmentStore {
  readonly stored = new Map<string, StoredImageAttachment>()
  get imageLimits(): ImageAttachmentLimits { return { maxImageBytes: 1000000, maxImagesPerMessage: 4,
    maxMessageImageBytes: 4000000, maxImagePixels: 4000000, maxImageDimension: 2000, mediaTypes: ['image/png'] } }
  validateImage(_input: SaveImageAttachment): Promise<void> { return Promise.resolve() }
  saveImage(input: SaveImageAttachment): Promise<ImageAttachmentRef> {
    const ref = { attachmentId: AttachmentId(`image-${this.stored.size + 1}`), mediaType: input.mediaType,
      bytes: input.data.length, width: 1, height: 1, ...input.name === undefined ? {} : { name: input.name } }
    this.stored.set(ref.attachmentId, { ref, data: input.data })
    return Promise.resolve(ref)
  }
  readImage(ref: ImageAttachmentRef): Promise<StoredImageAttachment> {
    const image = this.stored.get(ref.attachmentId)
    if (image === undefined) throw new Error('Fixture image is missing')
    return Promise.resolve(image)
  }
}

class MemorySettings extends SettingsProvider {
  private values: Record<string, unknown> = {}
  get writable(): boolean { return true }
  protected load() { return Promise.resolve(this.values) }
  protected persist(namespace: SettingsNamespace, section: Record<string, unknown>): Promise<void> {
    this.values = { ...this.values, [namespace]: structuredClone(section) }
    return Promise.resolve()
  }
}

function capture(tabId = 1, frame?: number) {
  return { tabId, document: 2, ...frame === undefined ? {} : { frame }, url: 'https://shop.test/orders', title: 'Orders',
    settled: true, nodes: [
      { nodeId: 'main', role: { value: 'main' }, name: { value: 'Order form' }, childIds: ['total', 'name', 'submit'] },
      { nodeId: 'total', role: { value: 'status' }, name: { value: 'Total is 17' } },
      { nodeId: 'name', backendDOMNodeId: 10, role: { value: 'textbox' }, name: { value: 'Customer' } },
      { nodeId: 'submit', backendDOMNodeId: 11, role: { value: 'button' }, name: { value: 'Submit order' } },
      { nodeId: 'frame', backendDOMNodeId: 12, role: { value: 'Iframe' }, name: { value: 'Embedded order' } },
    ] }
}

class CefConnection implements BrowserChild {
  readonly ended = Promise.withResolvers<undefined>()
  readonly closed = this.ended.promise
  readonly replies = new Map<string, unknown>()
  readonly handlers = new Map<string, (args: Record<string, unknown>, signal?: AbortSignal) => unknown>()
  readonly call = vi.fn<BrowserChild['call']>(async (method, args = {}, signal) => {
    const handler = this.handlers.get(method)
    if (handler) return await handler(args, signal)
    if (this.replies.has(method)) {
      const reply = this.replies.get(method)
      if (reply instanceof Error) throw reply
      return reply
    }
    if (method === 'lab_claim_tab') return args.tabId ?? 1
    if (method === 'lab_observe' || method === 'lab_find') return capture(1, args.frame as number | undefined)
    if (method === 'lab_open_frame') return 2
    if (method === 'lab_downloads') return { tabId: 1, downloads: [] }
    if (method === 'navigate') return { success: true, tabId: 1 }
    if (method === 'lab_page_metrics') return { tabId: 1, metrics: { width: 640, height: 480 } }
    if (method === 'lab_screenshot') return { mediaType: 'image/png', data: PNG.toString('base64'), bytes: PNG.length,
      width: 1, height: 1, tabId: 1, mode: 'viewport', url: 'https://shop.test/orders', title: 'Orders',
      capturedAt: '2026-12-07T00:00:00.000Z', visualToken: '17' }
    if (method === 'get_upload_target') return { tabId: 1, origin: 'https://shop.test', uploadTicket: '17',
      ...args.frame === undefined ? {} : { frame: args.frame } }
    return { success: true, message: 'Action accepted.' }
  })
  readonly close = vi.fn(async () => { this.ended.resolve(undefined) })
}

let cleanup: { ctx: Context; folder: string } | undefined
afterEach(async () => {
  try { await cleanup?.ctx.fiber.dispose() }
  finally {
    try { if (cleanup) await rm(cleanup.folder, { recursive: true, force: true }) }
    finally { cleanup = undefined; vi.restoreAllMocks(); vi.unstubAllEnvs() }
  }
})

function lastText(options: GenerateOptions): string {
  const content = options.messages.at(-1)?.content.flatMap(block => block.type === 'tool-result' ? block.content : [block]) ?? []
  return content.filter(block => block.type === 'text').map(block => block.text).join('')
}

function reference(options: GenerateOptions, text: string): string {
  const observation = JSON.parse(lastText(options)) as Observation
  const ref = observation.regions.flatMap(region => region.text).find(entry => entry.text === text)?.ref
  if (ref === undefined) throw new Error(`Missing fixture reference: ${text}`)
  return ref
}

function blockedReport() {
  return toolCallResponse('report', 'structured_output', { status: 'blocked', summary: 'The input was rejected.', blocker: 'Blocked by the browser.', evidenceIds: [] })
}

async function setup(script: Script, config: Partial<BrowserLab.Config> = {}, options: FixtureOptions = {}) {
  const folder = await mkdtemp(join(tmpdir(), 'hydra-browser-coordinator-'))
  const ctx = new Context()
  cleanup = { ctx, folder }
  vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
  vi.stubEnv('HYDRA_DESKTOP_BROWSER_BACKEND', 'cef')
  const connection = new CefConnection()
  const launch = vi.spyOn(browserProvider, 'launchManagedBrowser').mockResolvedValue(connection)
  await mountAgentLoopTestDependencies(ctx)
  await ctx.plugin(MemorySettings)
  await ctx.plugin(AgentLoop, { agents: [] })
  await ctx.plugin(SubagentRuntime)
  if (!options.manualProvider) await ctx.plugin(Spawn)
  await ctx.plugin(BrowserSessionService, { userDataDir: folder, show: false,
    browserPermissions: { browsing: 'allow', downloads: 'allow', uploads: 'allow' } })
  if (options.images) await ctx.plugin(Images)
  const lab = await ctx.plugin(BrowserLab, { database: join(folder, 'memory.sqlite'), memory: false, ...config })
  const children: { agent: Agent; tab: ReturnType<typeof ctx.tools.get> }[] = []
  ctx.on('subagent/start', ({ id }) => {
    const agent = ctx.agents.get(id)
    if (agent !== undefined) children.push({ agent, tab: ctx.tools.get('browser_tab', scopeOf(agent.ctx)) })
  })
  const executions: ToolDispatchExecution[] = []
  const taskExecutions: ToolDispatchExecution[] = []
  ctx.on('tools/execute', (execution, next) => {
    if (execution.name === 'browser_tab') executions.push(execution)
    if (execution.name === 'browser_task') taskExecutions.push(execution)
    return next()
  })
  const failures: unknown[] = []
  const assertScript = () => {
    if (failures.length > 0) throw new AggregateError(failures.splice(0), 'Scripted model assertions failed')
  }
  const checked = script.map(entry => typeof entry === 'function' ? (request: GenerateOptions) => {
    try { return entry(request) } catch (error) { failures.push(error); throw error }
  } : entry)
  const adapter = new MockAdapter(checked, options.reasoning ? { efforts: [
    { id: ReasoningEffortId('high'), name: 'High' }, { id: ReasoningEffortId('max'), name: 'Max' },
  ], defaultEffort: ReasoningEffortId('high') } : undefined)
  ctx.llm.registerAdapter(['mock'], adapter)
  const parent = options.cwd === undefined ? ctx.agentLoop.create(SessionId('parent'), { provider: 'mock', model: 'mock' })
    : (await ctx.agents.create({ sessionId: SessionId('parent'), meta: { cwd: options.cwd }, agentOptions: { provider: 'mock', model: 'mock' } })).agent
  const run = async () => {
    parent.followup(createUserMessage({ content: [{ type: 'text', text: 'Read the order total' }], source: { kind: 'user' } }))
    await parent.whenIdle()
    assertScript()
  }
  const direct = async (args: Record<string, unknown>, owner: Agent | false = parent) => {
    const result = await ctx.tools.execute({
      name: 'browser_task', arguments: args, ...owner === false ? {} : { agent: owner }, callId: CallId('direct'), signal: new AbortController().signal,
    })
    assertScript()
    return result
  }
  return { ctx, connection, launch, lab, adapter, parent, run, direct, children, executions, taskExecutions }
}

const report = (evidenceIds: string[] = []) => toolCallResponse('report', 'structured_output', {
  status: 'completed', summary: 'Read the assigned order.', evidenceIds,
})

async function delegation(script: Script, config: Partial<BrowserLab.Config> = {}, args: Record<string, unknown> = { goal: 'Read total' },
  options: FixtureOptions = {}) {
  let result: { status: string; blocker?: string; evidence: unknown[]; summary: string } | undefined
  const fixture = await setup([
    toolCallResponse('delegate', 'browser_task', args), ...script,
    (options) => { result = JSON.parse(lastText(options)) as typeof result; return textResponse('Done.') },
  ], config, options)
  return { ...fixture, finish: async () => {
    await fixture.run()
    expect(result).toBeDefined()
    return result!
  } }
}

describe('Browser task coordinator', () => {
  it.each(['accept_dialog', 'inspect_frame', 'select_text', 'drag', 'drop', 'upload', 'download', 'click'])
  ('rejects a missing current reference for %s', async (operation) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      toolCallResponse('missing', 'browser_tab', { operation, filePath: UPLOAD }),
      (options) => { expect(lastText(options)).toContain('expired'); return blockedReport() },
    ])
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it('requires a current destination reference for drag', async () => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('drag', 'browser_tab', { operation: 'drag', ref: reference(options, 'Customer') }),
      (options) => { expect(lastText(options)).toContain('expired'); return blockedReport() },
    ])
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it.each(['fill', 'drag', 'drop', 'scroll', 'upload', 'resize'])('preserves an unsuccessful %s acknowledgement', async (operation) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('action', 'browser_tab', { operation, ref: reference(options, 'Customer'),
        targetRef: reference(options, 'Submit order'), value: 'down', data: { 'text/plain': 'Invoice' }, filePath: UPLOAD,
        width: 800, height: 600, fields: [{ ref: reference(options, 'Customer'), value: 'Ada' }] }),
      (options) => { expect(JSON.parse(lastText(options))).toHaveProperty('action.success', false); return blockedReport() },
    ])
    fixture.connection.replies.set(operation === 'upload' ? 'upload_file' : operation === 'resize' ? 'resize' : 'lab_act',
      { success: false, message: 'The page rejected the action.', dialogOpen: false })
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it('preserves a failed visual click without recording a successful input', async () => {
    const fixture = await delegation([
      toolCallResponse('screenshot', 'browser_tab', { operation: 'screenshot' }),
      toolCallResponse('click', 'browser_tab', { operation: 'click_at', screenshotId: 's1', x: 0, y: 0 }),
      (options) => { expect(JSON.parse(lastText(options))).toHaveProperty('action.success', false); return blockedReport() },
    ], {}, undefined, { images: true })
    fixture.connection.replies.set('lab_visual_click', { success: false, message: 'The page rejected the click.' })
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it('uses the default console severity and preserves a short diagnostic', async () => {
    const fixture = await delegation([
      toolCallResponse('console', 'browser_tab', { operation: 'console_messages' }),
      (options) => { expect(JSON.parse(lastText(options))).toEqual({ success: true, message: 'Action accepted.' }); return report() },
    ])
    expect((await fixture.finish()).status).toBe('completed')
    expect(fixture.connection.call.mock.calls.find(call => call[0] === 'console_messages')?.[1]).toHaveProperty('level', 'error')
  })

  it('accepts a stored PNG reference without an optional display name', async () => {
    const fixture = await delegation([
      toolCallResponse('screenshot', 'browser_tab', { operation: 'screenshot' }),
      (options) => { expect(JSON.parse(lastText(options))).toHaveProperty('id', 's1'); return report() },
    ], {}, undefined, { images: true })
    vi.spyOn(fixture.ctx.attachments, 'saveImages').mockResolvedValue([{ attachmentId: AttachmentId('unnamed'),
      mediaType: 'image/png', width: 1, height: 1, bytes: PNG.length }])
    expect((await fixture.finish()).status).toBe('completed')
  })

  it('cancels admission while the CEF connection is still starting', async () => {
    const fixture = await setup([])
    fixture.launch.mockImplementationOnce(options => new Promise((_resolve, reject) => {
      options.signal?.addEventListener('abort', () => { reject(new Error('Startup aborted')) }, { once: true })
    }))
    const pending = fixture.direct({ goal: 'Read total' })
    await vi.waitFor(() => { expect(fixture.launch).toHaveBeenCalledOnce() })
    await fixture.lab.dispose()
    expect((await pending).value).toMatchObject({ status: 'cancelled', blocker: 'Browser task stopped.' })
  })

  it.each([{ settled: false }, { truncated: true }, { nodes: [] }, { url: 'about:blank' }])
  ('refuses incomplete evidence %j', async (change) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('evidence', 'browser_tab', { operation: 'evidence', region: (JSON.parse(lastText(options)) as Observation).regions[0]!.key }),
      (options) => { expect(lastText(options)).toContain('Observe a complete region'); return blockedReport() },
    ])
    let reads = 0
    fixture.connection.handlers.set('lab_observe', () => ++reads === 1 ? capture() : { ...capture(), ...change })
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it('caps retained task evidence and stops recall when that allowance is exhausted', async () => {
    let region = ''
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      ...Array.from({ length: 12 }, (_, index) => (options: GenerateOptions) => {
        if (index === 0) region = (JSON.parse(lastText(options)) as Observation).regions[0]!.key
        return toolCallResponse(`evidence-${index}`, 'browser_tab', { operation: 'evidence', region })
      }),
      (options) => { expect(JSON.parse(lastText(options))).toHaveProperty('id', 'e12'); return toolCallResponse('recall', 'browser_tab', { operation: 'recall' }) },
      (options) => { expect(JSON.parse(lastText(options))).toEqual([]); return toolCallResponse('overflow', 'browser_tab', { operation: 'evidence', region }) },
      (options) => { expect(lastText(options)).toContain('Observe a complete region'); return blockedReport() },
    ], { memory: true })
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it('returns cancellation when only the child loop is cancelled', async () => {
    const fixture = await delegation(['hang'])
    const ending = fixture.finish()
    await vi.waitFor(() => { expect(fixture.adapter.requests).toHaveLength(2) })
    fixture.children[0]!.agent.cancel({ kind: 'parent' })
    expect((await ending).status).toBe('cancelled')
  })

  it('reports a transport startup failure even when it is not an Error object', async () => {
    const fixture = await delegation([])
    fixture.launch.mockRejectedValueOnce('CEF startup failed')
    expect(await fixture.finish()).toMatchObject({ status: 'blocked', blocker: 'CEF startup failed' })
  })

  it.each(['dispose', 'close'])('releases admission when %s fails during teardown', async (failure) => {
    const fixture = await setup([report(), report()])
    const nextConnection = new CefConnection()
    fixture.launch.mockResolvedValueOnce(fixture.connection).mockResolvedValueOnce(nextConnection)
    if (failure === 'dispose') {
      const start = fixture.ctx.subagents.start.bind(fixture.ctx.subagents)
      vi.spyOn(fixture.ctx.subagents, 'start').mockImplementationOnce(async (...args) => {
        const run = await start(...args)
        return { ...run, dispose: async () => { await run.dispose(); throw new Error('Teardown failed') } }
      })
    } else fixture.connection.close.mockRejectedValueOnce(new Error('Teardown failed'))
    expect((await fixture.direct({ goal: 'Read total' })).isError).toBe(true)
    expect((await fixture.direct({ goal: 'Retry total' })).value).toHaveProperty('status', 'completed')
    expect(fixture.connection.close).toHaveBeenCalledOnce()
    expect(nextConnection.close).toHaveBeenCalledOnce()
  })

  it.each(['provider', 'model', 'llm'])('denies vision before an external provider starts model work when %s is unavailable', async (missing) => {
    const fixture = await setup([], {}, { manualProvider: true })
    let denial = ''
    if (missing === 'llm') vi.spyOn(fixture.lab.ctx, 'get').mockReturnValue(undefined)
    fixture.ctx.subagents.registerProvider({ name: 'spawn', inheritsParentContext: false,
      capabilities: { depthLimit: true, persona: true, toolFilter: true, outputSchema: true },
      async start(request) {
        const handle = await fixture.ctx.agents.create({ sessionId: SessionId('unconfigured-child'),
          meta: { parentSession: request.parent.id }, agentOptions: {
            ...missing === 'provider' ? {} : { provider: 'mock' }, ...missing === 'model' ? {} : { model: 'mock' },
          } })
        try {
          const result = await fixture.ctx.tools.execute({ name: 'browser_tab', agent: handle.agent,
            arguments: { operation: 'screenshot', includeImage: true }, callId: CallId('vision'), signal: request.signal })
          denial = result.content.filter(block => block.type === 'text').map(block => block.text).join('')
        } finally { await handle.dispose() }
        throw new Error('Provider did not begin model work')
      },
    })
    expect((await fixture.direct({ goal: 'Read total' })).value).toMatchObject({ status: 'blocked' })
    expect(denial).toContain('child model route is unavailable')
    expect(fixture.adapter.requests).toHaveLength(0)
    expect(fixture.connection.call.mock.calls.map(call => call[0])).not.toContain('lab_screenshot')
  })

  it('enforces finite coordinates and click counts inside the assigned executor', async () => {
    const fixture = await delegation([toolCallResponse('screenshot', 'browser_tab', { operation: 'screenshot' }), 'hang'], {}, undefined, { images: true })
    const ending = fixture.finish()
    await vi.waitFor(() => { expect(fixture.adapter.requests).toHaveLength(3) })
    try {
      const tab = fixture.children[0]!.tab!
      const execution = { ...fixture.executions[0]!, deferContext() {}, concludeTurn() {} }
      await expect(tab.execute({ operation: 'click_at', screenshotId: 's1', x: 0, y: 0, clickCount: 0 }, execution)).rejects.toThrow('invalid arguments')
      await expect(tab.execute({ operation: 'click_at', screenshotId: 's1', x: Number.NaN, y: 0 }, execution)).rejects.toThrow('invalid arguments')
    } finally {
      fixture.connection.ended.resolve(undefined)
      expect((await ending).status).toBe('cancelled')
    }
  })

  it('refuses retained delegation executors for nested callers and after disposal', async () => {
    const fixture = await setup([])
    const task = fixture.ctx.tools.get('browser_task')!
    await fixture.direct({ goal: '' })
    const caller = await fixture.ctx.agents.create({ sessionId: SessionId('nested'), meta: { parentSession: fixture.parent.id } })
    const execution = { ...fixture.taskExecutions[0]!, deferContext() {}, concludeTurn() {} }
    await expect(task.execute({ goal: 'Read total' }, { ...execution, agent: caller.agent })).rejects.toThrow('cannot delegate')
    await caller.dispose()
    await fixture.lab.dispose()
    await expect(task.execute({ goal: 'Read total' }, execution)).rejects.toThrow('cannot delegate')
  })

  it('preserves a pre-step rejection without invoking the child model', async () => {
    const fixture = await delegation([])
    fixture.ctx.on('agent/pre-step', ({ agent }, next) => agent === fixture.parent ? next() : Promise.resolve({ kind: 'reject' as const }))
    expect((await fixture.finish()).status).toBe('blocked')
    expect(fixture.adapter.requests).toHaveLength(2)
  })

  it.each([
    { operation: 'click_at', x: -1, y: 0 }, { operation: 'click_at', x: 0, y: 1 },
    { operation: 'click_at', y: 0 }, { operation: 'click_at', x: 0 },
    { operation: 'select_text', ref: 'unused', startX: 0, startY: 0, endX: 0.5, endY: 0.5 },
    { operation: 'select_text', startX: 0, startY: 0, endX: 0, endY: 0 },
  ])('rejects an invalid screenshot action %j', async (input) => {
    const fixture = await delegation([
      toolCallResponse('screenshot', 'browser_tab', { operation: 'screenshot' }),
      toolCallResponse('invalid', 'browser_tab', { screenshotId: 's1', ...input }),
      (options) => { expect(lastText(options)).toMatch(/coordinates within|Omit ref|distinct points/); return blockedReport() },
    ], {}, undefined, { images: true })
    expect((await fixture.finish()).status).toBe('blocked')
    expect(fixture.connection.call.mock.calls.map(call => call[0])).not.toContain('lab_visual_click')
  })

  it.each(['unsettled', 'url', 'no-store', 'unsupported-png', 'wrong-image'])('denies unusable screenshot evidence: %s', async (kind) => {
    const fixture = await delegation([
      toolCallResponse('screenshot', 'browser_tab', { operation: 'screenshot', clip: { x: 0, y: 0, width: 1, height: 1 } }),
      (options) => { expect(lastText(options)).toMatch(/PNG|settle/); return blockedReport() },
    ], {}, undefined, { images: kind !== 'no-store' })
    if (kind === 'unsettled' || kind === 'url') fixture.connection.replies.set('lab_observe', {
      ...capture(), ...kind === 'url' ? { url: 'about:blank' } : { settled: false },
    })
    if (kind === 'unsupported-png') vi.spyOn(fixture.ctx.attachments, 'imageLimits', 'get')
      .mockReturnValue({ ...fixture.ctx.attachments.imageLimits, mediaTypes: ['image/jpeg'] })
    if (kind === 'wrong-image') vi.spyOn(fixture.ctx.attachments, 'saveImages').mockResolvedValue([])
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it.each([
    { operation: 'accept_dialog', kind: 'prompt' }, { operation: 'dismiss_dialog', kind: 'prompt' }, { operation: 'accept_dialog', kind: 'confirm' },
  ])('responds to the currently observed $kind with $operation', async ({ operation, kind }) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('dialog', 'browser_tab', { operation, ref: (JSON.parse(lastText(options)) as Observation).dialog!.ref, value: 'Approved' }),
      (options) => { expect(JSON.parse(lastText(options))).toHaveProperty('status', 'full'); return report() },
    ])
    let open = true
    fixture.connection.handlers.set('lab_observe', () => ({ ...capture(), ...open ? {
      dialog: { id: 7, kind, origin: 'https://shop.test', message: 'Confirm?' },
    } : {} }))
    fixture.connection.handlers.set('handle_dialog', () => { open = false; return { success: true, message: 'Closed' } })
    expect((await fixture.finish()).status).toBe('completed')
    expect(fixture.connection.call.mock.calls.find(call => call[0] === 'handle_dialog')?.[1])
      .toEqual({ tabId: 1, dialogId: 7, accept: operation === 'accept_dialog',
        ...operation === 'accept_dialog' && kind === 'prompt' ? { promptText: 'Approved' } : {} })
  })

  it('requires responding to an open dialog before a control action', async () => {
    const fixture = await delegation([
      toolCallResponse('action', 'browser_tab', { operation: 'reload' }),
      (options) => { expect(lastText(options)).toContain('Respond to the open Browser dialog'); return blockedReport() },
    ])
    fixture.connection.replies.set('lab_observe', { ...capture(), dialog: { id: 1, kind: 'confirm', message: 'Confirm?' } })
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it.each(['download', 'select_text'])('returns the dialog opened by %s as an observation', async (operation) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('action', 'browser_tab', { operation, ref: reference(options, 'Customer') }),
      (options) => { expect(JSON.parse(lastText(options))).toHaveProperty('status', 'dialog'); return report() },
    ])
    let open = false
    fixture.connection.handlers.set('lab_act', () => { open = true; return { success: true, message: 'Opened dialog', dialogOpen: true } })
    fixture.connection.handlers.set('lab_observe', () => ({ ...capture(), ...open ? { dialog: { id: 1, kind: 'alert', message: 'Done?' } } : {} }))
    expect((await fixture.finish()).status).toBe('completed')
  })

  it('rejects a selection acknowledgement without selected text', async () => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('select', 'browser_tab', { operation: 'select_text', ref: reference(options, 'Customer') }),
      (options) => { expect(lastText(options)).toContain('invalid text selection'); return blockedReport() },
    ])
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it('refuses duplicate drag endpoints and iframe IDs that were not observed', async () => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('drag', 'browser_tab', { operation: 'drag', ref: reference(options, 'Customer'), targetRef: reference(options, 'Customer') }),
      (options) => {
        expect(lastText(options)).toContain('distinct source and destination')
        return toolCallResponse('frame', 'browser_tab', { operation: 'observe', frame: 99 })
      },
      (options) => { expect(lastText(options)).toContain('iframe reference expired'); return blockedReport() },
    ])
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it.each([0, 1.5, '2'])('rejects an invalid iframe handle %s', async (handle) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('frame', 'browser_tab', { operation: 'inspect_frame', ref: reference(options, 'Embedded order') }),
      (options) => { expect(lastText(options)).toContain('invalid iframe view'); return blockedReport() },
    ])
    fixture.connection.replies.set('lab_open_frame', handle)
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it('requires an iframe control when opening a frame view', async () => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('frame', 'browser_tab', { operation: 'inspect_frame', ref: reference(options, 'Customer') }),
      (options) => { expect(lastText(options)).toContain('Use an iframe reference'); return blockedReport() },
    ])
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it('keeps tab-wide operations and local file drops out of iframe views', async () => {
    let frameRef: string
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('frame', 'browser_tab', { operation: 'inspect_frame', ref: reference(options, 'Embedded order') }),
      (options) => {
        frameRef = reference(options, 'Customer')
        return toolCallResponse('resize', 'browser_tab', { operation: 'resize', frame: 2, width: 800, height: 600 })
      },
      (options) => {
        expect(lastText(options)).toContain('Omit frame for a tab-wide operation')
        return toolCallResponse('drop', 'browser_tab', { operation: 'drop', frame: 2, ref: frameRef, filePaths: [UPLOAD] })
      },
      (options) => { expect(lastText(options)).toContain('File drops require a target in the main document'); return blockedReport() },
    ])
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it.each([{ tabId: 2 }, { frame: 3 }])('rejects a page returned for a different tab or frame %j', async (address) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      (options) => { expect(lastText(options)).toContain('different tab or iframe'); return blockedReport() },
    ])
    fixture.connection.replies.set('lab_observe', { ...capture(), ...address })
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it.each(['explicit', 'default', 'override'])('captures the child model and derives reasoning correctly: %s', async (mode) => {
    const fixture = await delegation([report()], mode === 'override' ? { model: 'other' } : {}, undefined, { reasoning: true })
    if (mode !== 'default') fixture.ctx.on('agent/request', async ({ agent }, next) => {
      const config = await next()
      return agent === fixture.parent ? { ...config, reasoningEffort: ReasoningEffortId('max') } : config
    })
    expect((await fixture.finish()).status).toBe('completed')
    expect(fixture.adapter.requests[1]).toMatchObject({ model: mode === 'override' ? 'other' : 'mock',
      reasoningEffort: mode === 'explicit' ? 'max' : 'high' })
    const header = fixture.children[0]?.agent.session.requestHeader()
    expect(header?.adapterDefaults?.reasoningEffort).toBe(mode === 'explicit' ? undefined : true)
  })

  it('keeps consecutive child conversations separate and filters runtime messages from the child', async () => {
    const fixture = await setup([
      toolCallResponse('first', 'browser_task', { goal: 'First private goal' }),
      (options) => { expect(JSON.stringify(options.messages)).not.toContain('Runtime context marker'); return report() },
      toolCallResponse('second', 'browser_task', { goal: 'Second private goal' }),
      (options) => {
        const messages = JSON.stringify(options.messages)
        expect(messages).toContain('Second private goal')
        expect(messages).not.toMatch(/First private goal|Runtime context marker/)
        return report()
      },
      textResponse('Done.'),
    ])
    fixture.launch.mockResolvedValueOnce(fixture.connection).mockResolvedValueOnce(new CefConnection())
    fixture.ctx.on('agent/pre-step', async (_step, next) => {
      const decision = await next()
      return decision.kind === 'reject' ? decision : { kind: 'enter', messages: [...decision.messages,
        createUserMessage({ content: [{ type: 'text', text: 'Runtime context marker' }], source: { kind: 'plugin', plugin: 'fixture' } })] }
    })
    const literal = vi.fn()
    fixture.ctx.provide('sessionReferenceResolver', { keepDirectMessagesLiteral: literal } as never)
    await fixture.run()
    expect(fixture.adapter.requests).toHaveLength(5)
    expect(fixture.children).toHaveLength(2)
    expect(fixture.children[0]?.agent.id).not.toBe(fixture.children[1]?.agent.id)
    expect(literal).toHaveBeenCalledTimes(2)
  })

  it('revalidates evidence and a bounded successful route in a second fresh child', async () => {
    const fixture = await setup([
      toolCallResponse('first', 'browser_task', { goal: 'Read total' }),
      ...Array.from({ length: 7 }, (_, index) => toolCallResponse(`navigate-${index}`, 'browser_tab', {
        operation: 'navigate', url: `https://shop.test/orders?step=${index}`,
      })),
      toolCallResponse('drop-target', 'browser_tab', { operation: 'find', query: 'Customer' }),
      options => toolCallResponse('drop', 'browser_tab', { operation: 'drop', ref: reference(options, 'Customer'), data: { 'text/plain': 'Invoice' } }),
      toolCallResponse('observe', 'browser_tab', { operation: 'find', query: 'Total' }),
      options => toolCallResponse('evidence', 'browser_tab', { operation: 'evidence',
        region: (JSON.parse(lastText(options)) as Observation).regions.find(region => region.label === 'Total is 17')!.key }),
      options => report([(JSON.parse(lastText(options)) as { id: string }).id]),
      toolCallResponse('second', 'browser_task', { goal: 'Recall total' }),
      toolCallResponse('recall', 'browser_tab', { operation: 'recall' }),
      (options) => {
        const rows = JSON.parse(lastText(options)) as { id: string; excerpt: string; steps: string[] }[]
        expect(rows).toHaveLength(1)
        expect(rows[0]?.excerpt).toContain('Total is 17')
        expect(rows[0]?.steps).toEqual(Array.from({ length: 6 }, () => 'Opened a URL in the assigned browser tab'))
        return report(rows.map(row => row.id))
      },
      textResponse('Done.'),
    ], { memory: true }, { cwd: process.cwd() })
    fixture.launch.mockResolvedValueOnce(fixture.connection).mockResolvedValueOnce(new CefConnection())
    await fixture.run()
    expect(fixture.adapter.requests).toHaveLength(17)
    expect(fixture.children).toHaveLength(2)
  })

  it('keeps recall disabled when the lab memory is disabled', async () => {
    const fixture = await delegation([
      toolCallResponse('recall', 'browser_tab', { operation: 'recall', value: 'total' }),
      (options) => { expect(JSON.parse(lastText(options))).toEqual([]); return report() },
    ])
    expect((await fixture.finish()).status).toBe('completed')
  })

  it.each(['unknown-evidence', 'unknown-screenshot', 'too-many-screenshots'])('rejects an invalid reported receipt: %s', async (kind) => {
    const fixture = await delegation([toolCallResponse('report', 'structured_output', { status: 'completed', summary: 'Done',
      evidenceIds: kind === 'unknown-evidence' ? ['missing'] : [],
      screenshotIds: kind === 'unknown-screenshot' ? ['missing'] : kind === 'too-many-screenshots' ? ['s1', 's2', 's3', 's4', 's5'] : [],
    })])
    const result = await fixture.finish()
    expect(result.status).toBe('blocked')
    expect(result.blocker).toContain(kind === 'too-many-screenshots' ? 'at most four' : 'unknown')
  })

  it.each([
    { settled: false }, { truncated: true }, { url: 'https://shop.test/another' }, { document: 3 }, { nodes: [] },
    { nodes: capture().nodes.map(node => node.nodeId === 'name' ? { ...node, name: { value: 'Changed customer' } } : node) },
  ])('rejects evidence changed before the final verification %j', async (change) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('evidence', 'browser_tab', { operation: 'evidence',
        region: (JSON.parse(lastText(options)) as Observation).regions.find(region => region.label === 'Order form')!.key }),
      options => report([(JSON.parse(lastText(options)) as { id: string }).id]),
    ])
    let reads = 0
    fixture.connection.handlers.set('lab_observe', () => ++reads < 3 ? capture() : { ...capture(), ...change })
    expect(await fixture.finish()).toMatchObject({ status: 'blocked', evidence: [], blocker: 'The page changed before the subagent could verify its result.' })
  })

  it('includes an explicitly requested screenshot only for an image-capable child route', async () => {
    const fixture = await delegation([
      toolCallResponse('screenshot', 'browser_tab', { operation: 'screenshot', includeImage: true }),
      (options) => {
        expect(lastText(options)).toContain('s1')
        const result = options.messages.at(-1)?.content.find(block => block.type === 'tool-result')
        expect(result?.content.some(block => block.type === 'image')).toBe(true)
        return report()
      },
    ], {}, undefined, { images: true })
    vi.spyOn(fixture.ctx.llm, 'resolveModelInfo').mockResolvedValue({ provider: 'mock', id: 'mock', name: 'Mock', inputModalities: ['text', 'image'] })
    expect((await fixture.finish()).status).toBe('completed')
  })

  it('denies an image request when the child model lacks image support', async () => {
    const fixture = await delegation([
      toolCallResponse('screenshot', 'browser_tab', { operation: 'screenshot', includeImage: true }),
      (options) => { expect(lastText(options)).toContain('does not accept images'); return blockedReport() },
    ], {}, undefined, { images: true })
    expect((await fixture.finish()).status).toBe('blocked')
    expect(fixture.connection.call.mock.calls.map(call => call[0])).not.toContain('lab_screenshot')
  })

  it('rejects delegation without an initiating Agent', async () => {
    const fixture = await setup([])
    const result = await fixture.direct({ goal: 'Read total' }, false)
    expect(result.isError).toBe(true)
    expect(fixture.launch).not.toHaveBeenCalled()
  })

  it('denies unrelated children access to Browser delegation and tab tools', async () => {
    const fixture = await setup([])
    const child = await fixture.ctx.agents.create({ sessionId: SessionId('foreign-child'),
      meta: { parentSession: fixture.parent.id }, agentOptions: { provider: 'mock', model: 'mock' } })
    expect((await fixture.direct({ goal: 'Read total' }, child.agent)).isError).toBe(true)
    expect(fixture.children[0]?.tab).toBeUndefined()
    expect(fixture.launch).not.toHaveBeenCalled()
    await child.dispose()
  })

  it('reserves admission while a connection starts and allows a root session without a prior model request', async () => {
    const fixture = await setup([report()])
    const ready = Promise.withResolvers<BrowserChild>()
    fixture.launch.mockReturnValueOnce(ready.promise)
    const first = fixture.direct({ goal: 'Read total' })
    await vi.waitFor(() => { expect(fixture.launch).toHaveBeenCalledOnce() })
    expect((await fixture.direct({ goal: 'Another task' })).isError).toBe(true)
    ready.resolve(fixture.connection)
    expect((await first).value).toMatchObject({ status: 'completed', tabId: 1 })
    expect(fixture.adapter.requests).toHaveLength(1)
  })

  it.each(['busy', 'dispose'])('revokes or refuses work while a child is active: %s', async (change) => {
    const fixture = await delegation(['hang'])
    const ending = fixture.finish()
    await vi.waitFor(() => { expect(fixture.adapter.requests).toHaveLength(2) })
    if (change === 'busy') {
      expect((await fixture.direct({ goal: 'Another task' })).isError).toBe(true)
      fixture.connection.ended.resolve(undefined)
    } else await fixture.lab.dispose()
    expect((await ending).status).toBe('cancelled')
    expect(fixture.ctx.agents.list()).toHaveLength(1)
  })

  it('rejects a published run whose ID does not match the child that received the lease', async () => {
    const fixture = await setup([report()])
    const start = fixture.ctx.subagents.start.bind(fixture.ctx.subagents)
    vi.spyOn(fixture.ctx.subagents, 'start').mockImplementationOnce(async (...args) => {
      const run = await start(...args)
      return { ...run, id: fixture.parent.id }
    })
    expect((await fixture.direct({ goal: 'Read total' })).value)
      .toMatchObject({ status: 'blocked', blocker: 'The browser subagent did not receive its tab tools' })
  })

  it('rejects an executor retained after its task lease was released', async () => {
    const fixture = await delegation([toolCallResponse('observe', 'browser_tab', { operation: 'observe' }), report()])
    await fixture.finish()
    const child = fixture.children[0]!
    await expect(child.tab!.execute({ operation: 'observe' }, {
      ...fixture.executions[0]!, deferContext() {}, concludeTurn() {},
    })).rejects.toThrow('does not own the Browser tab')
  })

  it('fails before starting when its profile is invalid', async () => {
    const fixture = await setup([])
    expect(() => { BrowserLab.apply(fixture.ctx, { database: 'relative.sqlite' }) }).toThrow('absolute path')
    const wrong = new Context()
    wrong.provide('browsers', {} as never)
    try { expect(() => { BrowserLab.apply(wrong, { database: '/unused.sqlite' }) }).toThrow('preview Browser provider') }
    finally { await wrong.fiber.dispose() }
  })

  it('routes native permission requests through the parent session and denies withdrawn approvals', async () => {
    const fixture = await delegation(['hang'])
    const ending = fixture.finish()
    await vi.waitFor(() => { expect(fixture.adapter.requests).toHaveLength(2) })
    const browser = fixture.ctx.browsers as BrowserSessionService
    const media = vi.spyOn(browser, 'authorizeMedia').mockResolvedValue('always')
    const site = vi.spyOn(browser, 'authorizeSitePermission').mockResolvedValue('block')
    const download = vi.spyOn(browser, 'authorizeDownload').mockResolvedValue(undefined)
    const permission = fixture.launch.mock.calls[0]![0].onPermission!
    const signal = new AbortController().signal
    await expect(permission({ kind: 'media', origin: 'https://shop.test' }, signal)).resolves.toBe('always')
    for (const kind of ['geolocation', 'notifications'] as const) {
      await expect(permission({ kind, origin: 'https://shop.test' }, signal)).resolves.toBe('block')
    }
    await expect(permission({ kind: 'download', origin: 'https://shop.test', filename: 'invoice.pdf' }, signal)).resolves.toBe('once')
    await expect(permission({ kind: 'navigation', origin: 'https://shop.test' }, signal)).resolves.toBe('once')
    download.mockRejectedValueOnce(new Error('Denied'))
    await expect(permission({ kind: 'download', origin: 'https://shop.test' }, signal)).resolves.toBeUndefined()
    const browsing = vi.spyOn(browser, 'authorizeBrowsing').mockRejectedValueOnce(new Error('Denied'))
    await expect(permission({ kind: 'navigation', origin: 'https://shop.test' }, signal)).resolves.toBeUndefined()
    expect(media.mock.calls[0]?.[0]).toBe(fixture.parent)
    expect(site.mock.calls[1]?.slice(0, 3)).toEqual([fixture.parent, 'notifications', 'https://shop.test'])
    expect(download.mock.calls[0]?.slice(0, 3)).toEqual([fixture.parent, 'https://shop.test', 'invoice.pdf'])
    browsing.mockRestore()
    fixture.connection.ended.resolve(undefined)
    expect((await ending).status).toBe('cancelled')
  })

  it.each([
    null, {}, { tabId: 2, downloads: [] }, { tabId: 1, downloads: Array.from({ length: 9 }, () => ({})) },
    { tabId: 1, downloads: [null] }, { tabId: 1, downloads: [{ id: -1 }] },
    { tabId: 1, downloads: [{ id: 0, filename: 17 }] },
    { tabId: 1, downloads: [{ id: 0, filename: 'invoice', origin: 17 }] },
    { tabId: 1, downloads: [{ id: 0, filename: 'invoice', origin: 'https://shop.test', state: 'unknown' }] },
    { tabId: 1, downloads: [{ id: 0, filename: 'invoice', origin: 'https://shop.test', state: 'completed', path: 17 }] },
    { tabId: 1, downloads: [{ id: 0, filename: 'invoice', origin: 'https://shop.test', state: 'completed', path: 'a'.repeat(4097) }] },
  ])('rejects a malformed assigned-tab download ledger %j', async (reply) => {
    const fixture = await delegation([
      toolCallResponse('downloads', 'browser_tab', { operation: 'downloads' }),
      (options) => { expect(lastText(options)).toContain('invalid download'); return blockedReport() },
    ])
    fixture.connection.replies.set('lab_downloads', reply)
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it('waits for a newly triggered download and excludes earlier task receipts', async () => {
    const old = { id: 0, filename: 'old.pdf', origin: 'https://shop.test', state: 'completed' }
    const created = { id: 1, filename: 'invoice.pdf', origin: 'https://shop.test', state: 'completed', path: '/downloads/invoice.pdf' }
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('download', 'browser_tab', { operation: 'download', ref: reference(options, 'Submit order') }),
      (options) => { expect(JSON.parse(lastText(options))).toEqual({ tabId: 1, downloads: [created] }); return report() },
    ])
    let reads = 0
    fixture.connection.handlers.set('lab_downloads', () => ({ tabId: 1, downloads: ++reads === 1 ? [old] : [old, created] }))
    expect((await fixture.finish()).status).toBe('completed')
    expect(reads).toBe(2)
  })

  it('filters an immediate download read by receipt and handles a short timeout', async () => {
    const first = { id: 0, filename: 'old.pdf', origin: 'https://shop.test', state: 'completed' }
    const second = { id: 1, filename: 'invoice.pdf', origin: 'https://shop.test', state: 'interrupted' }
    const fixture = await delegation([
      toolCallResponse('downloads', 'browser_tab', { operation: 'downloads', downloadId: 1 }),
      (options) => {
        expect(JSON.parse(lastText(options))).toEqual({ tabId: 1, downloads: [second] })
        return toolCallResponse('timeout', 'browser_tab', { operation: 'downloads', downloadId: 2, seconds: 0.01 })
      },
      (options) => { expect(JSON.parse(lastText(options))).toEqual({ tabId: 1, downloads: [], timedOut: true }); return report() },
    ])
    fixture.connection.replies.set('lab_downloads', { tabId: 1, downloads: [first, second] })
    expect((await fixture.finish()).status).toBe('completed')
  })

  it('polls a progressing download until its completion', async () => {
    const receipt = { id: 1, filename: 'invoice.pdf', origin: 'https://shop.test', state: 'progressing' }
    const fixture = await delegation([
      toolCallResponse('downloads', 'browser_tab', { operation: 'downloads', seconds: 0.02 }),
      (options) => { expect(JSON.parse(lastText(options))).toHaveProperty('downloads.0.state', 'completed'); return report() },
    ])
    let reads = 0
    fixture.connection.handlers.set('lab_downloads', () => ({ tabId: 1, downloads: [{ ...receipt, state: ++reads === 1 ? 'progressing' : 'completed' }] }))
    expect((await fixture.finish()).status).toBe('completed')
    expect(reads).toBe(2)
  })

  it.each([
    { text: 'Selected text', success: true, truncated: false },
    { text: 'Selected text', success: false, truncated: false },
    { text: 'A'.repeat(1300), success: true, truncated: true },
    { text: 'A'.repeat(4100), success: true, truncated: true },
  ])('returns bounded selected text $success/$truncated', async ({ text, success, truncated }) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('select', 'browser_tab', { operation: 'select_text', ref: reference(options, 'Customer') }),
      (options) => {
        const reply = JSON.parse(lastText(options)) as { selectedText: string; truncated?: boolean; action: { message: string } }
        expect(reply.selectedText).toBe(text.slice(0, 1200))
        expect(reply.truncated).toBe(truncated ? true : undefined)
        expect(reply.action.message).toBe(success ? 'Selected text.' : 'Cannot select.')
        return report()
      },
    ])
    fixture.connection.replies.set('lab_act', { success, message: 'Cannot select.', selectedText: text })
    expect((await fixture.finish()).status).toBe('completed')
  })

  it('selects text by screenshot coordinates and consumes the screenshot authorization', async () => {
    const fixture = await delegation([
      toolCallResponse('capture', 'browser_tab', { operation: 'screenshot' }),
      toolCallResponse('select', 'browser_tab', { operation: 'select_text', screenshotId: 's1', startX: 0, startY: 0, endX: 0.5, endY: 0.5 }),
      (options) => {
        expect(JSON.parse(lastText(options))).toHaveProperty('selectedText', 'Invoice')
        return toolCallResponse('stale', 'browser_tab', { operation: 'click_at', screenshotId: 's1', x: 0, y: 0 })
      },
      (options) => { expect(lastText(options)).toContain('latest browser screenshot ID'); return report() },
    ], {}, undefined, { images: true })
    fixture.connection.replies.set('lab_visual_select', { success: true, message: 'Selected', selectedText: 'Invoice' })
    expect((await fixture.finish()).status).toBe('completed')
    expect(fixture.connection.call.mock.calls.find(call => call[0] === 'lab_visual_select')?.[1])
      .toEqual({ tabId: 1, visualToken: '17', startX: 0, startY: 0, endX: 0.5, endY: 0.5 })
  })

  it.each([
    { input: { operation: 'find' }, message: 'exactly one non-empty' },
    { input: { operation: 'find', query: ' ' }, message: 'exactly one non-empty' },
    { input: { operation: 'find', query: 'Total', regex: 'Total' }, message: 'exactly one non-empty' },
    { input: { operation: 'fill' }, message: '1 to 16 form fields' },
    { input: { operation: 'fill', fields: [] }, message: '1 to 16 form fields' },
    { input: { operation: 'fill', fields: Array.from({ length: 17 }, () => ({ ref: 'unused', value: 'Ada' })) }, message: '1 to 16 form fields' },
    { input: { operation: 'fill', fields: [{ ref: 'unused' }] }, message: 'either value or optionLabels' },
    { input: { operation: 'fill', fields: [{ ref: 'unused', value: 'Ada', optionLabels: ['Ada'] }] }, message: 'either value or optionLabels' },
    { input: { operation: 'drop' }, message: 'Provide local files or MIME-typed text' },
    { input: { operation: 'drop', data: { text: 'Invoice' } }, message: 'MIME types to text' },
    { input: { operation: 'drop', data: { 'text/plain': 17 } }, message: 'MIME types to text' },
    { input: { operation: 'drop', data: { 'text/plain': 'a'.repeat(65536) } }, message: 'exceeds 64 KiB' },
    { input: { operation: 'select_text', startX: 0 }, message: 'screenshot ID for coordinate selection' },
    { input: { operation: 'upload' }, message: 'absolute local file path' },
    { input: { operation: 'upload', filePath: 'relative.txt' }, message: 'absolute local file path' },
    { input: { operation: 'navigate' }, message: 'absolute HTTP(S) URL' },
    { input: { operation: 'navigate', url: 'https://example.test/' + 'x'.repeat(2048) }, message: 'absolute HTTP(S) URL' },
    { input: { operation: 'resize', width: 800 }, message: 'width and height' },
    { input: { operation: 'resize', height: 600 }, message: 'width and height' },
    { input: { operation: 'wait_for' }, message: 'Provide seconds, text or textGone' },
    { input: { operation: 'downloads', downloadId: -1 }, message: 'download ID from this task' },
    { input: { operation: 'downloads', seconds: 0 }, message: 'download wait' },
    { input: { operation: 'download', seconds: 11 }, message: 'download wait' },
  ])('rejects invalid child input $input.operation: $message', async ({ input, message }) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('invalid', 'browser_tab', { ref: reference(options, 'Customer'), ...input }),
      (options) => { expect(lastText(options)).toContain(message); return blockedReport() },
    ])
    expect(await fixture.finish()).toMatchObject({ status: 'blocked', blocker: 'Blocked by the browser.' })
    expect(fixture.connection.call.mock.calls.map(call => call[0])).not.toContain('lab_act')
  })

  it.each([null, 17, {}, { success: 1 }, { success: true }, { success: true, message: 17 }])
  ('rejects a malformed action acknowledgement %j', async (reply) => {
    const fixture = await delegation([
      toolCallResponse('action', 'browser_tab', { operation: 'reload' }),
      (options) => { expect(lastText(options)).toContain('invalid browser action result'); return blockedReport() },
    ])
    fixture.connection.replies.set('lab_act', reply)
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it.each([null, {}, { tabId: 2, metrics: {} }, { tabId: 1 }, { tabId: 1, metrics: null }, { tabId: 1, metrics: 17 }])
  ('rejects malformed tab metrics %j', async (reply) => {
    const fixture = await delegation([
      toolCallResponse('metrics', 'browser_tab', { operation: 'page_metrics' }),
      (options) => { expect(lastText(options)).toContain('metrics for the assigned tab'); return blockedReport() },
    ])
    fixture.connection.replies.set('lab_page_metrics', reply)
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it.each([null, 17, {}, { tabId: 2, success: true }, { tabId: 1, success: false }])
  ('rejects unconfirmed navigation %j', async (reply) => {
    const fixture = await delegation([
      toolCallResponse('navigate', 'browser_tab', { operation: 'navigate', url: 'https://shop.test/next' }),
      (options) => { expect(lastText(options)).toContain('confirm navigation in the assigned tab'); return blockedReport() },
    ])
    fixture.connection.replies.set('navigate', reply)
    expect((await fixture.finish()).status).toBe('blocked')
  })

  it.each([{ query: 'Total' }, { regex: 'Total.*17' }])('finds and rereads a projected region for %j', async (query) => {
    const fixture = await delegation([
      toolCallResponse('find', 'browser_tab', { operation: 'find', ...query }),
      options => toolCallResponse('region', 'browser_tab', { operation: 'observe', region: (JSON.parse(lastText(options)) as Observation).regions[0]!.key }),
      (options) => { expect(JSON.parse(lastText(options))).toHaveProperty('regions.0.label', 'Total is 17'); return report() },
    ], { observationMode: 'full' })
    expect((await fixture.finish()).status).toBe('completed')
    expect(fixture.connection.call.mock.calls.filter(call => call[0] === 'lab_find')).toHaveLength(2)
  })

  it('preserves iframe addresses for clicks, approved uploads and selected text', async () => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('frame', 'browser_tab', { operation: 'inspect_frame', ref: reference(options, 'Embedded order') }),
      options => toolCallResponse('click', 'browser_tab', { operation: 'click', frame: 2, ref: reference(options, 'Submit order') }),
      (options) => {
        expect(JSON.parse(lastText(options))).toMatchObject({ frame: 2, action: { success: true } })
        return toolCallResponse('upload', 'browser_tab', { operation: 'upload', frame: 2, ref: reference(options, 'Customer'), filePath: UPLOAD })
      },
      options => toolCallResponse('select', 'browser_tab', { operation: 'select_text', frame: 2, ref: reference(options, 'Customer') }),
      (options) => { expect(JSON.parse(lastText(options))).toMatchObject({ frame: 2, selectedText: 'Invoice' }); return report() },
    ], { observationMode: 'full' })
    fixture.connection.replies.set('lab_act', { success: true, message: 'Selected', selectedText: 'Invoice' })
    expect((await fixture.finish()).status).toBe('completed')
    expect(fixture.connection.call.mock.calls.find(call => call[0] === 'lab_open_frame')?.[1]).toMatchObject({ tabId: 1, document: 2, node: 12 })
    expect(fixture.connection.call.mock.calls.find(call => call[0] === 'lab_act')?.[1]).toMatchObject({ tabId: 1, document: 2, frame: 2, node: 11 })
    expect(fixture.connection.call.mock.calls.find(call => call[0] === 'get_upload_target')?.[1]).toMatchObject({ tabId: 1, frame: 2 })
  })

  it.each(['upload', 'drop'])('authorizes the assigned-document %s through the Browser service', async (operation) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      options => toolCallResponse('transfer', 'browser_tab', { operation, ref: reference(options, 'Customer'),
        ...operation === 'upload' ? { filePath: UPLOAD } : { filePaths: [UPLOAD] } }),
      (options) => { expect(JSON.parse(lastText(options))).toHaveProperty('action.success', true); return report() },
    ])
    expect((await fixture.finish()).status).toBe('completed')
    expect(fixture.connection.call.mock.calls.find(call => call[0] === 'get_upload_target')?.[1])
      .toMatchObject({ tabId: 1, document: 2, index: 10 })
    expect(fixture.connection.call.mock.calls.find(call => call[0] === (operation === 'upload' ? 'upload_file' : 'drop'))?.[1])
      .toMatchObject({ tabId: 1, expectedOrigin: 'https://shop.test', uploadTicket: '17' })
  })

  it.each([
    { operation: 'navigate', url: 'https://shop.test/next' },
    { operation: 'resize', width: 800, height: 600 },
    { operation: 'wait_for', seconds: 1 },
    { operation: 'wait_for', text: 'Total' },
  ])('returns a fresh observation for %j', async (args) => {
    const fixture = await delegation([
      toolCallResponse('action', 'browser_tab', args),
      (options) => { expect(JSON.parse(lastText(options))).toMatchObject({ tabId: 1, action: { success: true } }); return report() },
    ])
    expect((await fixture.finish()).status).toBe('completed')
  })

  it('uses the observation acknowledged by wait_for and returns tab metrics independently', async () => {
    const fixture = await delegation([
      toolCallResponse('wait', 'browser_tab', { operation: 'wait_for', textGone: 'Loading' }),
      (options) => {
        expect(JSON.parse(lastText(options))).toHaveProperty('action.success', true)
        return toolCallResponse('metrics', 'browser_tab', { operation: 'page_metrics' })
      },
      (options) => { expect(JSON.parse(lastText(options))).toEqual({ tabId: 1, metrics: { width: 640, height: 480 } }); return report() },
    ])
    fixture.connection.replies.set('lab_wait_for', { success: true, message: 'Ready', observation: capture() })
    expect((await fixture.finish()).status).toBe('completed')
    expect(fixture.connection.call.mock.calls.map(call => call[0])).not.toContain('lab_observe')
  })

  it.each(['console_messages', 'network_requests', 'network_request'])('bounds %s without reading the page', async (operation) => {
    const fixture = await delegation([
      toolCallResponse('diagnostics', 'browser_tab', { operation, level: 'debug', filter: '/api/i', includeStatic: true,
        index: 1, part: 'response-body' }),
      (options) => {
        const result = JSON.parse(lastText(options)) as { message: string; truncated: boolean }
        expect(result.message).toHaveLength(8000)
        expect(result.truncated).toBe(true)
        return report()
      },
    ])
    fixture.connection.replies.set(operation, { success: true, message: 'a'.repeat(8100) })
    expect((await fixture.finish()).status).toBe('completed')
    expect(fixture.connection.call.mock.calls.map(call => call[0])).not.toContain('lab_observe')
  })

  it('returns an image receipt, consumes its pointer token and reports screenshot metadata to the parent', async () => {
    const fixture = await delegation([
      toolCallResponse('capture', 'browser_tab', { operation: 'screenshot', fullPage: false }),
      (options) => {
        const receipt = JSON.parse(lastText(options)) as { id: string; width: number; height: number }
        expect(receipt).toMatchObject({ id: 's1', tabId: 1, width: 1, height: 1, bytes: PNG.length })
        return toolCallResponse('click', 'browser_tab', { operation: 'click_at', screenshotId: receipt.id, x: 0, y: 0, button: 'left', clickCount: 2 })
      },
      (options) => {
        expect(JSON.parse(lastText(options))).toHaveProperty('action.success', true)
        return toolCallResponse('report', 'structured_output', { status: 'completed', summary: 'Clicked the image.', evidenceIds: [], screenshotIds: ['s1', 's1'] })
      },
    ], {}, undefined, { images: true })
    expect(await fixture.finish()).toMatchObject({ status: 'completed', screenshots: [{ id: 's1', width: 1, height: 1, bytes: PNG.length }] })
    expect(fixture.connection.call.mock.calls.find(call => call[0] === 'lab_visual_click')?.[1])
      .toMatchObject({ tabId: 1, visualToken: '17', x: 0, y: 0, button: 'left', clickCount: 2 })
  })

  it('keeps a plain screenshot out of the model request while presenting its durable image', async () => {
    const fixture = await delegation([
      toolCallResponse('capture', 'browser_tab', { operation: 'screenshot' }),
      (options) => {
        expect(lastText(options)).toContain('s1')
        expect(JSON.stringify(options.messages)).not.toContain('data:image')
        return report()
      },
    ], {}, undefined, { images: true })
    expect((await fixture.finish()).status).toBe('completed')
    const output = fixture.ctx.tools.get('browser_task')!.output
    const value = { status: 'completed' as const, summary: '', evidence: [], screenshots: [{ id: 's1', tabId: 1,
      url: 'https://shop.test/orders', title: 'Orders', capturedAt: 'now', mode: 'viewport' as const,
      image: { attachmentId: AttachmentId('image-1'), mediaType: 'image/png' as const, width: 1, height: 1, bytes: PNG.length } }] }
    expect(output.presentationMeta?.({}, value)).toMatchObject({ kind: 'tool-images', images: [value.screenshots[0]!.image] })
    expect(output.presentationMeta?.({}, { status: 'completed', summary: '', evidence: [] })).toBeNull()
  })

  it.each([
    { operation: 'click', value: { button: 'right', clickCount: 2 }, action: 'click', node: 11 },
    { operation: 'hover', value: {}, action: 'hover', node: 11 },
    { operation: 'type', value: { value: 'Customer name' }, action: 'type', node: 11 },
    { operation: 'press', value: { value: 'Enter' }, action: 'press', node: 11 },
    { operation: 'scroll', value: { value: 'down', pixels: 300 }, action: 'scroll', node: 11 },
    { operation: 'drag', value: {}, action: 'drag' },
    { operation: 'fill', value: {}, action: 'fill' },
    { operation: 'drop', value: { data: { 'text/plain': 'Invoice' } }, action: 'drop' },
  ])('dispatches a referenced %s operation on the assigned document', async ({ operation, value, action, node }) => {
    const fixture = await delegation([
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      (options) => {
        const ref = reference(options, 'Submit order')
        const input = reference(options, 'Customer')
        return toolCallResponse('action', 'browser_tab', { operation, ...value,
          ...operation === 'fill' ? { fields: [{ ref: input, value: 'Ada' }, { ref, optionLabels: ['Approved'] }] }
            : operation === 'drag' ? { ref: input, targetRef: ref } : { ref } })
      },
      (options) => {
        expect(JSON.parse(lastText(options))).toMatchObject({ tabId: 1, action: { success: true, message: 'Action accepted.' } })
        return report()
      },
    ])
    expect((await fixture.finish()).status).toBe('completed')
    const args = fixture.connection.call.mock.calls.find(call => call[0] === 'lab_act')?.[1]
    expect(args).toMatchObject({ tabId: 1, document: 2, action, ...node === undefined ? {} : { node } })
    if (operation === 'drag') expect(args).toMatchObject({ startIndex: 10, endIndex: 11 })
    if (operation === 'fill') expect(args).toMatchObject({ fields: [{ node: 10, value: 'Ada' }, { node: 11, optionLabels: ['Approved'] }] })
  })

  it.each(['back', 'forward', 'reload', 'stop', 'press', 'scroll'])('dispatches tab-level %s without a control', async (operation) => {
    const fixture = await delegation([
      toolCallResponse('action', 'browser_tab', { operation, ...operation === 'press' ? { value: 'Escape' } : { value: 'up' } }),
      (options) => { expect(JSON.parse(lastText(options))).toHaveProperty('action.success', true); return report() },
    ])
    expect((await fixture.finish()).status).toBe('completed')
    expect(fixture.connection.call.mock.calls.find(call => call[0] === 'lab_act')?.[1]).toMatchObject({ tabId: 1, document: 2, action: operation })
  })

  it.each([{ goal: '' }, { goal: 'x'.repeat(4001) }])('rejects an invalid task goal before claiming a tab', async (args) => {
    const fixture = await setup([])
    const result = await fixture.direct(args)
    expect(result.isError).toBe(true)
    expect(result.content).toMatchObject([{ type: 'text', text: 'Error: Browser goals must contain 1 to 4,000 characters' }])
    expect(fixture.launch).not.toHaveBeenCalled()
  })

  it('requires the CEF Desktop bridge before opening a connection', async () => {
    const fixture = await setup([])
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    expect((await fixture.direct({ goal: 'Read total' })).isError).toBe(true)
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BACKEND', 'electron')
    expect((await fixture.direct({ goal: 'Read total' })).isError).toBe(true)
    expect(fixture.launch).not.toHaveBeenCalled()
  })

  it.each([null, 0, 1.5, 2])('rejects an unconfirmed assigned tab %s and closes its connection', async (tab) => {
    const fixture = await delegation([], {}, { goal: 'Read total', tabId: 1 })
    fixture.connection.replies.set('lab_claim_tab', tab)
    expect(await fixture.finish()).toMatchObject({ status: 'blocked', blocker: 'The browser did not confirm the requested tab assignment' })
    expect(fixture.connection.close).toHaveBeenCalledOnce()
  })

  it('cancels a child when the tab connection closes and releases its scoped tools', async () => {
    const fixture = await delegation(['hang'])
    const ending = fixture.finish()
    await vi.waitFor(() => { expect(fixture.adapter.requests).toHaveLength(2) })
    fixture.connection.ended.resolve(undefined)
    expect(await ending).toMatchObject({ status: 'cancelled', blocker: 'Browser task stopped.' })
    expect(fixture.ctx.agents.list()).toHaveLength(1)
    expect(fixture.ctx.tools.get('browser_tab')).toBeUndefined()
  })

  it('returns a blocked task when the child does not submit its structured report', async () => {
    const fixture = await delegation([textResponse('Unverified text')])
    expect(await fixture.finish()).toMatchObject({ status: 'blocked', evidence: [], blocker: 'The browser subagent did not produce a verified result.' })
  })

  it('runs a fresh scoped child on the assigned tab and returns only the verified report', async () => {
    let observation: { regions: { key: string; text: { text: string }[] }[] }
    const fixture = await setup([
      toolCallResponse('delegate', 'browser_task', { goal: 'Read total', tabId: 1 }),
      toolCallResponse('observe', 'browser_tab', { operation: 'observe' }),
      (options) => {
        observation = JSON.parse(lastText(options)) as typeof observation
        const region = observation.regions.find(region => region.text.some(entry => entry.text === 'Total is 17'))!
        return toolCallResponse('evidence', 'browser_tab', { operation: 'evidence', region: region.key })
      },
      options => report([(JSON.parse(lastText(options)) as { id: string }).id]),
      (options) => {
        expect(JSON.parse(lastText(options))).toMatchObject({ status: 'completed', tabId: 1,
          summary: 'Read the assigned order.', evidence: [{ excerpt: 'Total is 17 Total is 17' }] })
        return textResponse('The order total is 17.')
      },
    ])
    await fixture.run()
    expect(fixture.adapter.requests).toHaveLength(5)
    const childRequest = fixture.adapter.requests[1]!
    expect(childRequest.tools?.map(tool => tool.name).sort()).toEqual(['browser_tab', 'structured_output'])
    expect(JSON.stringify(childRequest.messages)).toContain('Assigned Browser tab: [1]')
    expect(fixture.connection.call.mock.calls[0]?.slice(0, 2)).toEqual(['lab_claim_tab', { tabId: 1 }])
    expect(fixture.connection.close).toHaveBeenCalledOnce()
    expect(fixture.ctx.agents.list()).toHaveLength(1)
    expect(fixture.ctx.tools.get('browser_tab')).toBeUndefined()
    await fixture.lab.dispose()
    expect(fixture.ctx.tools.get('browser_task')).toBeUndefined()
  })
})
