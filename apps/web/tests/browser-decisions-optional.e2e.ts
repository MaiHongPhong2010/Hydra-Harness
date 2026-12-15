// Assembled Web coverage for browser-decisions without the optional Jev row.
import { fileURLToPath } from 'node:url'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'
import { CallId, createUserMessage, LlmAdapter, type GenerateOptions, type LlmModelInfo, type LlmResolvedModelInfo, type StreamChunk } from '@hydraharness/harness-llm'
import { SessionId } from '@hydraharness/harness-session'
import { settingsNamespace } from '@hydraharness/harness-settings'
import type { PluginInventoryGateway } from '@hydraharness/harness-host-plugin-inventory'
import { compareOrRefreshGolden, launchWebScaffold, webSnapshotMode, type WebScaffold } from './scaffold.ts'

const OVERLAY = fileURLToPath(new URL('./browser-decisions.overlay.yml', import.meta.url))
const TURN_EXPECTED = fileURLToPath(new URL('./snapshots/browser-decisions/turn.expected.md', import.meta.url))

describe('web e2e: browser decisions without Jev', () => {
  let scaffold: WebScaffold

  beforeAll(async () => {
    scaffold = await launchWebScaffold({ extraOverlayPath: OVERLAY })
  }, 120_000)

  afterAll(async () => {
    await scaffold?.close()
  })

  it('keeps the advisory tool callable and abstains when Jev is absent', async () => {
    const tool = scaffold.ctx.tools.get('browser_decide')
    expect(tool).toBeDefined()
    expect(tool?.description).toContain('advice only')
    const result = await tool!.execute({
      state: 'button is visible', question: 'what next?', choices: ['click', 'stop'],
    }, { callId: 'browser-decisions-e2e', signal: new AbortController().signal } as never)
    expect(result).toEqual({ available: false, reason: 'Jev provider is disabled or unavailable.' })
  })

  it('finishes an agent turn after an unavailable decision', async () => {
    class DecisionAdapter extends LlmAdapter {
      requests: GenerateOptions[] = []
      override async *stream(request: GenerateOptions): AsyncIterable<StreamChunk> {
        this.requests.push(request)
        if (this.requests.length === 1) {
          yield { type: 'tool-call-delta', index: 0, id: CallId('optional-jev'), name: 'browser_decide',
            argumentsDelta: JSON.stringify({ state: 'Continue button visible', question: 'Next?', choices: ['continue', 'stop'] }) }
          yield { type: 'finish', reason: { kind: 'tool-calls' } }
        } else {
          yield { type: 'text-delta', index: 0, text: 'Agent continues without Jev.' }
          yield { type: 'finish', reason: { kind: 'stop' } }
        }
      }
    }
    const adapter = new DecisionAdapter()
    scaffold.ctx.llm.registerAdapter(['jev-fallback-test'], adapter)
    const handle = await scaffold.ctx.agents.create({ sessionId: SessionId('jev-fallback-turn'),
      meta: { cwd: scaffold.workspaceCwd }, agentOptions: { provider: 'jev-fallback-test', model: 'fixture' },
      setup: ctx => scaffold.ctx.agentPresets.mount(ctx).then(() => undefined),
    })
    try {
      const run = async (): Promise<void> => {
        handle.agent.followup(createUserMessage({ source: { kind: 'user' }, content: [{ type: 'text', text: 'Continue the task.' }] }))
        await handle.agent.whenIdle()
        await scaffold.ctx.sessions.flush(handle.agent.session)
        const end = handle.agent.session.events.findLast(event => event.type === 'turn/end')
        expect(end?.data.reason).toEqual({ kind: 'completed' })
      }
      await run()
      expect(adapter.requests).toHaveLength(2)
      expect(JSON.stringify(adapter.requests[1]?.messages)).toContain('Jev provider is disabled or unavailable')
      expect(handle.agent.session.events.some(event => event.type === 'tool/result')).toBe(true)
    } finally { await handle.dispose() }
  })

  it('returns a session-model decision to the initiating agent loop and persists its exact route', async () => {
    const provider = 'decision-loop-fixture'
    const model = 'shared-model-id'
    const args = { state: 'The test failed in the parser.', question: 'Which action should happen next?', choices: ['inspect parser', 'rerun all tests'] }
    class DecisionLoopAdapter extends LlmAdapter {
      requests: GenerateOptions[] = []

      override listModels(route: string): Promise<readonly LlmModelInfo[]> {
        return Promise.resolve([{ provider: route, id: model, name: 'Decision loop fixture' }])
      }

      override resolveModel(route: string, id: string): Promise<LlmResolvedModelInfo> {
        return Promise.resolve({ provider: route, id, name: 'Decision loop fixture', contextWindow: 128_000 })
      }

      override async *stream(request: GenerateOptions): AsyncIterable<StreamChunk> {
        this.requests.push(request)
        if (this.requests.length === 1) {
          expect(request.tools?.some(tool => tool.name === 'process_decide')).toBe(true)
          yield { type: 'tool-call-delta', index: 0, id: CallId('process-decision'), name: 'process_decide', argumentsDelta: JSON.stringify(args) }
          yield { type: 'finish', reason: { kind: 'tool-calls' } }
        } else if (this.requests.length === 2) {
          expect(request.provider).toBe(provider)
          expect(request.model).toBe(model)
          expect(request.tools).toEqual([])
          expect(request.messages).toHaveLength(1)
          expect(JSON.stringify(request.messages)).toContain(args.state)
          yield { type: 'text-delta', index: 0, text: JSON.stringify({ choice: 'inspect parser', confidence: 0.9 }) }
          yield { type: 'finish', reason: { kind: 'stop' } }
        } else {
          expect(JSON.stringify(request.messages)).toContain('Decision model chose inspect parser (90% confidence).')
          yield { type: 'text-delta', index: 0, text: 'I will inspect the parser.' }
          yield { type: 'finish', reason: { kind: 'stop' } }
        }
      }
    }
    const adapter = new DecisionLoopAdapter()
    const unregister = scaffold.ctx.llm.registerAdapter([provider], adapter)
    await scaffold.ctx.settings.update(settingsNamespace('browser-decisions'), { enabled: true, provider: '', model: '' })
    const handle = await scaffold.ctx.agents.create({ sessionId: SessionId('process-decision-turn'),
      meta: { cwd: scaffold.workspaceCwd }, agentOptions: { provider, model },
      setup: ctx => scaffold.ctx.agentPresets.mount(ctx).then(() => undefined),
    })
    try {
      handle.agent.followup(createUserMessage({ source: { kind: 'user' }, content: [{ type: 'text', text: 'Choose the next debugging action.' }] }))
      await handle.agent.whenIdle()
      await scaffold.ctx.sessions.flush(handle.agent.session)
      expect(adapter.requests).toHaveLength(3)
      const events = handle.agent.session.events
      const request = events.find(event => event.type === 'decision/request')
      expect(request?.data).toMatchObject({ callId: 'process-decision', config: { provider, model }, tools: [] })
      const result = events.find(event => event.type === 'tool/result' && event.data.message.source.callId === 'process-decision')
      expect(JSON.stringify(result?.data)).toContain('Decision model chose inspect parser (90% confidence).')
      expect(events.findLast(event => event.type === 'turn/end')?.data.reason).toEqual({ kind: 'completed' })
      await compareOrRefreshGolden(TURN_EXPECTED, JSON.stringify({
        route: { provider: adapter.requests[1]!.provider, model: adapter.requests[1]!.model },
        system: adapter.requests[1]!.system,
        tools: adapter.requests[1]!.tools,
        messages: adapter.requests[1]!.messages.map(message => ({ role: message.role, content: message.content })),
        result: result?.type === 'tool/result' ? result.data.message.content : undefined,
      }, null, 2), webSnapshotMode())
    } finally {
      await handle.dispose()
      unregister()
      await scaffold.ctx.settings.update(settingsNamespace('browser-decisions'), { enabled: true, provider: 'jev', model: '' })
    }
  })

  it('enables the independent Jev provider without changing the decision consumer', async () => {
    const inventory = scaffold.ctx.get('pluginInventory') as PluginInventoryGateway
    const entry = (await inventory.list()).entries.find(row => row.moduleName === '@hydraharness/harness-jev')!
    expect(entry).toMatchObject({ enabled: false, toggleable: true })
    expect(entry.relatedModules ?? []).toEqual([])
    const result = await inventory.setEnabled({ entryId: entry.entryId, enabled: true })
    expect(result.restartRequired).toBe(false)
    expect(scaffold.ctx.get('jev')).toBeDefined()
    expect(scaffold.ctx.settings.get(settingsNamespace('plugins'))).toMatchObject({
      enabled: { '@hydraharness/harness-jev': true },
    })
    const jevEntry = result.snapshot.entries.find(row => row.moduleName === '@hydraharness/harness-jev')
    expect(jevEntry).toMatchObject({ enabled: true, restartRequired: false })
    expect(jevEntry?.relatedModules ?? []).toEqual([])
    const disabled = await inventory.setEnabled({ entryId: entry.entryId, enabled: false })
    expect(disabled.restartRequired).toBe(false)
    expect(scaffold.ctx.get('jev')).toBeUndefined()
    expect(scaffold.ctx.tools.get('process_decide')).toBeDefined()
  })
})
