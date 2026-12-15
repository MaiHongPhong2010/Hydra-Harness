import { afterEach, describe, expect, it, vi } from 'vitest'
import { Context } from '@hydraharness/cordis'
import LlmRuntime, { LlmAdapter, CallId, type GenerateOptions, type StreamChunk,
  type LlmModelInfo, type LlmResolvedModelInfo } from '@hydraharness/harness-llm'
import { Session, SessionId } from '@hydraharness/harness-session'
import type { ToolDefinition, ToolExecution } from '@hydraharness/harness-tools'
import { SettingsProvider, settingsNamespace, type SettingsNamespace } from '@hydraharness/harness-settings'
import { apply, Config } from '../src/index.ts'

let context: Context | undefined
const args = { state: 'Task has two available actions.', question: 'Which action?', choices: ['read', 'stop'] }

class MemorySettings extends SettingsProvider {
  doc: Record<string, unknown> = {}
  get writable(): boolean { return true }
  protected load(): Promise<Record<string, unknown>> { return Promise.resolve(structuredClone(this.doc)) }
  protected persist(ns: SettingsNamespace, section: Record<string, unknown>): Promise<void> {
    this.doc = { ...this.doc, [ns]: structuredClone(section) }
    return Promise.resolve()
  }
}

class Adapter extends LlmAdapter {
  requests: GenerateOptions[] = []
  answer = '{"choice":"read","confidence":0.8}'
  finish: 'stop' | 'max-tokens' = 'stop'
  extra: StreamChunk[] = []
  catalog: LlmModelInfo[] = [{ provider: 'route', id: 'model', name: 'Model' }]
  info: LlmResolvedModelInfo = { provider: 'route', id: 'model', name: 'Model', defaultMaxTokens: 128,
    context: { contextWindow: 2048 } }
  failure: Error | undefined
  wait = false
  noFinish = false
  override listModels(): Promise<LlmModelInfo[]> { return Promise.resolve(this.catalog) }
  override resolveModel(provider: string, model: string): Promise<LlmResolvedModelInfo> {
    return Promise.resolve({ ...this.info, provider, id: model })
  }
  async *stream(options: GenerateOptions): AsyncIterable<StreamChunk> {
    this.requests.push(options)
    if (this.wait) await new Promise<void>((_resolve, reject) => {
      options.signal!.addEventListener('abort', () => { reject(new Error('private provider detail')) }, { once: true })
    })
    if (this.failure !== undefined) throw this.failure
    yield { type: 'text-delta', index: 0, text: this.answer }
    yield* this.extra
    if (!this.noFinish) yield { type: 'finish', reason: { kind: this.finish } }
  }
}

async function mount(config: Config = { enabled: true }): Promise<{
  adapter: Adapter
  tools: Map<string, ToolDefinition>
  session: Session
  execution: ToolExecution
}> {
  context = new Context()
  await context.plugin(MemorySettings).await()
  await context.plugin(LlmRuntime).await()
  const adapter = new Adapter()
  context.llm.registerAdapter(['route', 'other', 'jev'], adapter)
  const tools = new Map<string, ToolDefinition>()
  context.reflect.provide('tools', { register: (definition: ToolDefinition) => {
    tools.set(definition.name, definition)
    return context!.effect(() => () => { tools.delete(definition.name) })
  } })
  await context.plugin({ inject: ['tools'], apply }, config).await()
  const session = Session.create(SessionId('decision-owner'))
  const execution = { callId: CallId('decision-call'), signal: new AbortController().signal,
    agent: { session, options: { provider: 'route', model: 'model' }, ctx: context },
  } as ToolExecution
  return { adapter, tools, session, execution }
}

afterEach(async () => { await context?.fiber.dispose(); context = undefined })

describe('provider-neutral advisory decisions', () => {
  it('logs the exact isolated request and uses the caller model without changing its header', async () => {
    const { tools, adapter, session, execution } = await mount()
    session.append('request/header', { header: { config: { provider: 'other', model: 'model' },
      system: 'Private conversation', tools: [{ name: 'ordinary', description: 'Ordinary tool', parameters: {} }] }, reason: 'initial' })
    adapter.catalog = [{ provider: 'other', id: 'model', name: 'Same model id on another route' }]
    const header = session.requestHeader()
    const result = await tools.get('process_decide')!.execute(args, execution as never)
    expect(result).toEqual({ available: true, decision: 'read', confidence: 0.8, provider: 'other', model: 'model' })
    expect(adapter.requests).toHaveLength(1)
    const request = adapter.requests[0]!
    expect(request).toMatchObject({ provider: 'other', model: 'model', maxTokens: 128, tools: [], sessionId: session.id })
    expect(request.system).not.toContain('Private conversation')
    expect(request.messages).toHaveLength(1)
    expect(request.messages[0]?.content).toEqual([{ type: 'text', text: JSON.stringify(args) }])
    expect(session.events.find(event => event.type === 'decision/request')?.data).toEqual({
      callId: execution.callId, config: { provider: 'other', model: 'model', maxTokens: 128 },
      messages: request.messages, system: request.system, tools: [],
    })
    expect(session.requestHeader()).toEqual(header)
    expect(tools.get('process_decide')!.output.render(args, result as never)).toEqual([
      { type: 'text', text: 'Decision model chose read (80% confidence).' },
    ])
  })

  it('selects an explicit route and treats a chat route named jev as an ordinary adapter', async () => {
    const { tools, adapter, execution } = await mount({ enabled: true, provider: 'jev', model: 'model', maxOutputTokens: 64 })
    adapter.catalog = [{ provider: 'jev', id: 'model', name: 'Chat model' }]
    adapter.answer = '{"choice":"stop"}'
    await expect(tools.get('browser_decide')!.execute(args, execution as never)).resolves.toEqual({
      available: true, decision: 'stop', provider: 'jev', model: 'model',
    })
    expect(adapter.requests[0]).toMatchObject({ provider: 'jev', model: 'model', maxTokens: 64, tools: [] })
    expect(tools.get('process_decide')!.presentCall?.(args)).toMatchObject({ title: 'Ask for a process decision' })
    expect(tools.get('browser_decide')!.output.render(args, { available: true, decision: 'stop', provider: 'jev', model: 'model' }))
      .toEqual([{ type: 'text', text: 'Decision model chose stop.' }])
  })

  it.each([
    { catalog: [] },
    { catalog: [{ provider: 'route', id: 'model', name: 'Image model', endpoints: ['images/generations'] }] },
  ])('rejects an absent or media-only catalog model without a request', async ({ catalog }) => {
    const { tools, adapter, session, execution } = await mount()
    adapter.catalog = catalog
    await expect(tools.get('process_decide')!.execute(args, execution as never)).resolves.toMatchObject({ available: false })
    expect(adapter.requests).toEqual([])
    expect(session.events.filter(event => event.type === 'decision/request')).toEqual([])
  })

  it.each([
    'null', '[]', '{"choice":"other"}', '{"choice":"read","confidence":-0.1}',
    '{"choice":"read","confidence":1.1}', '{"choice":"read","confidence":"certain"}',
    '{"choice":"read","execute":true}', 'read',
  ])('abstains from an invalid model response %s', async (answer) => {
    const { tools, adapter, execution } = await mount()
    adapter.answer = answer
    await expect(tools.get('process_decide')!.execute(args, execution as never)).resolves.toMatchObject({ available: false })
  })

  it('rejects tool calls and incomplete completions', async () => {
    const { tools, adapter, execution } = await mount()
    adapter.extra = [{ type: 'tool-call-delta', index: 1, id: CallId('unexpected'), name: 'shell', argumentsDelta: '{}' }]
    await expect(tools.get('process_decide')!.execute(args, execution as never)).resolves.toMatchObject({ available: false })
    adapter.extra = []
    adapter.finish = 'max-tokens'
    await expect(tools.get('process_decide')!.execute(args, execution as never)).resolves.toMatchObject({ available: false })
    adapter.noFinish = true
    await expect(tools.get('process_decide')!.execute(args, execution as never)).resolves.toMatchObject({ available: false })
  })

  it('excludes inferred media families and permits ordinary text when capacities are unknown', async () => {
    const { tools, adapter, execution } = await mount({ enabled: true, provider: 'route', model: 'sora-2' })
    adapter.catalog = [{ provider: 'route', id: 'sora-2', name: 'Video' }]
    await expect(tools.get('process_decide')!.execute(args, execution as never)).resolves.toMatchObject({ available: false })
    expect(adapter.requests).toEqual([])
    await context!.settings.update(settingsNamespace('browser-decisions'), { model: 'model' })
    adapter.catalog = [{ provider: 'route', id: 'model', name: 'Conversation', endpoints: ['responses'] }]
    adapter.info = { provider: 'route', id: 'model', name: 'Conversation' }
    adapter.extra = [{ type: 'reasoning-delta', index: 1, text: 'Private reasoning.' }]
    await expect(tools.get('process_decide')!.execute(args, execution as never)).resolves.toMatchObject({ available: true })
    expect(adapter.requests[0]).toMatchObject({ maxTokens: 512 })
  })

  it('refuses an unavailable model service or an agent without a selected route', async () => {
    const { tools, execution } = await mount()
    const absent = new Context()
    try {
      await expect(tools.get('process_decide')!.execute(args, {
        ...execution, agent: { ...execution.agent, ctx: absent },
      } as never)).resolves.toEqual({ available: false, reason: 'Decision model provider is unavailable.' })
    } finally { await absent.fiber.dispose() }
    await expect(tools.get('process_decide')!.execute(args, {
      ...execution, agent: { ...execution.agent, options: {} },
    } as never)).resolves.toEqual({ available: false, reason: 'Decision model is not selected.' })
  })

  it('contains raw provider failures and refuses missing initiating agents', async () => {
    const { tools, adapter, execution } = await mount()
    adapter.failure = new Error('private token in provider detail')
    const result = await tools.get('process_decide')!.execute(args, execution as never)
    expect(result).toMatchObject({ available: false })
    expect(JSON.stringify(result)).not.toContain('private token')
    await expect(tools.get('process_decide')!.execute(args, { ...execution, agent: undefined } as never))
      .resolves.toEqual({ available: false, reason: 'Decision requires an initiating agent.' })
  })

  it('cancels an auxiliary call with its parent and removes both tools on Off', async () => {
    const { tools, adapter, execution } = await mount()
    const controller = new AbortController()
    adapter.wait = true
    const tool = tools.get('process_decide')!
    const pending = tool.execute(args, { ...execution, signal: controller.signal } as never)
    await vi.waitFor(() => { expect(adapter.requests).toHaveLength(1) })
    await context!.settings.update(settingsNamespace('browser-decisions'), { enabled: false })
    expect([...tools.keys()]).toEqual([])
    expect(adapter.requests[0]?.signal?.aborted).toBe(false)
    await expect(tool.execute(args, execution as never)).resolves.toEqual({ available: false, reason: 'Decision model is Off.' })
    controller.abort()
    await expect(pending).resolves.toEqual({ available: false, reason: 'Decision request was cancelled.' })
    await context!.settings.update(settingsNamespace('browser-decisions'), { enabled: true })
    expect([...tools.keys()]).toEqual(['browser_decide', 'process_decide'])
    await context!.fiber.dispose()
    expect([...tools.keys()]).toEqual([])
  })

  it('releases a waiting agent when catalog discovery stalls and ignores late models', async () => {
    const { tools, adapter, session, execution } = await mount({ enabled: true, timeoutMs: 50 })
    const catalog = Promise.withResolvers<LlmModelInfo[]>()
    vi.spyOn(adapter, 'listModels').mockReturnValueOnce(catalog.promise)
    await expect(tools.get('process_decide')!.execute(args, execution as never))
      .resolves.toEqual({ available: false, reason: 'Decision request timed out.' })
    catalog.resolve(adapter.catalog)
    await new Promise<void>(resolve => setImmediate(resolve))
    expect(adapter.requests).toHaveLength(0)
    expect(session.events.some(event => event.type === 'decision/request')).toBe(false)
  })

  it('times out an auxiliary model request and drains on plugin disposal', async () => {
    const { tools, adapter, execution } = await mount({ enabled: true, timeoutMs: 100 })
    adapter.wait = true
    await expect(tools.get('process_decide')!.execute(args, execution as never))
      .resolves.toEqual({ available: false, reason: 'Decision request timed out.' })
    await context!.settings.update(settingsNamespace('browser-decisions'), { timeoutMs: 30000 })
    const pending = tools.get('process_decide')!.execute(args, execution as never)
    await vi.waitFor(() => { expect(adapter.requests).toHaveLength(2) })
    await context!.fiber.dispose()
    await expect(pending).resolves.toEqual({ available: false, reason: 'Decision request was cancelled.' })
  })

  it.each([{ model: 'model' }, { provider: 'route' }, { provider: ' route', model: 'model' }, { provider: 'route', model: ' model' }])(
    'rejects an unusable configured route %j', async (invalid) => {
      await mount({})
      expect(() => { apply(context!, { enabled: true, ...invalid }) }).toThrow('select both an exact provider and model')
      await expect(context!.settings.update(settingsNamespace('browser-decisions'), invalid)).rejects.toThrow()
    },
  )

  it('starts Off without advertising advisory tools', async () => {
    const { tools } = await mount({})
    expect([...tools.keys()]).toEqual([])
    expect(Config({})).toMatchObject({ enabled: false, provider: '', model: '', timeoutMs: 30000, maxOutputTokens: 512 })
  })
})
