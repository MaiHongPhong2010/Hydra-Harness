/** Suggestions run through real maintenance, model preparation, filesystem and session logging. */
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Context } from '@hydraharness/cordis'
import AgentLoop from '@hydraharness/harness-agent-loop'
import { mountAgentLoopTestDependencies } from '@hydraharness/harness-agent-loop-testkit'
import LocalFileSystem from '@hydraharness/harness-fs-local'
import OptionalPlugins from '@hydraharness/harness-optional-plugins'
import { createScope, scopeOf } from '@hydraharness/harness-scope'
import { SessionId } from '@hydraharness/harness-session'
import { settingsNamespace, SettingsProvider, type SettingsNamespace } from '@hydraharness/harness-settings'
import { createUserMessage } from '@hydraharness/harness-llm'
import { MockAdapter, maxTokensResponse, textResponse } from '../../../core/agent-loop/tests/mock-adapter.ts'
import SuggestedPrompts, { type Config } from '../src/index.ts'

class MemorySettings extends SettingsProvider {
  private values: Record<string, unknown> = {}
  get writable(): boolean { return true }
  protected load() { return Promise.resolve(this.values) }
  protected persist(namespace: SettingsNamespace, value: Record<string, unknown>) {
    this.values = { ...this.values, [namespace]: value }
    return Promise.resolve()
  }
}

const contexts: Context[] = []
const folders: string[] = []
afterEach(async () => {
  try { await Promise.all(contexts.splice(0).map(ctx => ctx.fiber.dispose())) }
  finally {
    for (const folder of folders.splice(0)) await rm(folder, { recursive: true, force: true })
    vi.restoreAllMocks()
  }
})

async function setup(config: Config = {}, options: { cwd?: boolean; optional?: boolean; route?: boolean; isolatedFs?: boolean } = {},
  script: ConstructorParameters<typeof MockAdapter>[0] = [textResponse('["Explain the project"]')]) {
  const folder = await mkdtemp(join(tmpdir(), 'hydra-suggestions-'))
  folders.push(folder)
  const ctx = new Context()
  contexts.push(ctx)
  const loopOwner = options.isolatedFs ? ctx.isolate('fs') : ctx
  await mountAgentLoopTestDependencies(loopOwner)
  await loopOwner.plugin(AgentLoop, { agents: [] })
  await ctx.plugin(MemorySettings)
  await ctx.plugin(LocalFileSystem, { cwd: folder })
  if (options.optional) await ctx.plugin(OptionalPlugins)
  await ctx.plugin(SuggestedPrompts, config)
  const adapter = new MockAdapter(script)
  ctx.llm.registerAdapter(['mock'], adapter)
  const factory = loopOwner.get('agents')!
  const agent = (await factory.create({ sessionId: SessionId('empty'), meta: options.cwd === false ? {} : { cwd: folder },
    agentOptions: options.route === false ? {} : { provider: 'mock', model: 'mock' } })).agent
  const enabled = (value: boolean) => ctx.settings.update(settingsNamespace('suggested-prompts'), { enabled: value })
  await enabled(true)
  return { ctx, folder, agent, adapter, enabled, batch: (refresh = false) => ctx.suggestedPrompts.batch(agent, refresh) }
}

describe('empty-chat suggestion batches', () => {
  it('logs the exact bounded model context, deduplicates drafts and reuses a batch until refresh', async () => {
    const fixture = await setup({}, {}, [textResponse('["Explain", " Explain ", "Test"]'), textResponse('["Refresh"]')])
    await writeFile(join(fixture.folder, 'README.md'), 'A readable project')
    await writeFile(join(fixture.folder, 'package.json'), '{"name":"fixture"}')
    const first = await fixture.batch()
    expect(first).toEqual({ items: ['Explain', 'Test'] })
    expect(await fixture.batch()).toBe(first)
    expect(fixture.adapter.requests).toHaveLength(1)
    const request = fixture.adapter.requests[0]!
    const logged = fixture.agent.session.events.find(event => event.type === 'suggestions/request')!
    expect(logged.data).toMatchObject({ config: { provider: 'mock', model: 'mock', maxTokens: 256 },
      system: request.system, context: 'README.md:\nA readable project\n\npackage.json:\n{"name":"fixture"}' })
    expect(request.messages[0]?.content).toEqual([{ type: 'text', text: (logged.data as { context: string }).context }])
    expect(fixture.agent.session.events.some(event => event.type === 'user/message')).toBe(false)
    expect(await fixture.batch(true)).toEqual({ items: ['Refresh'] })
    expect(fixture.adapter.requests).toHaveLength(2)
    await fixture.enabled(false)
    expect(await fixture.batch()).toEqual({ items: [] })
  })

  it('reads only sources belonging to the receiving scope and removes them with their owner', async () => {
    const fixture = await setup({}, { cwd: false, optional: true }, [textResponse('["First"]'), textResponse('["Second"]')])
    const foreignKey = {}
    const foreign = createScope(fixture.ctx, foreignKey)
    const denied = vi.fn(async () => 'Foreign private data')
    fixture.ctx.suggestedPrompts.registerSource({ name: 'Other workspace', scope: foreignKey, read: denied })
    const allowed = vi.fn(async () => 'Permitted resource')
    const remove = fixture.ctx.suggestedPrompts.registerSource({ name: 'Resource', scope: scopeOf(fixture.agent.ctx), read: allowed })
    expect(await fixture.batch()).toEqual({ items: ['First'] })
    expect(allowed).toHaveBeenCalledWith(fixture.agent, expect.any(AbortSignal), 5990, 3)
    expect(denied).not.toHaveBeenCalled()
    await remove()
    expect(await fixture.batch(true)).toEqual({ items: [] })
    expect(fixture.adapter.requests).toHaveLength(1)
    await fixture.ctx.settings.update(settingsNamespace('optional-plugins'), { enabled: false })
    expect(await fixture.batch(true)).toEqual({ items: [] })
    await foreign.dispose()
  })

  it.each([new Error('Source unavailable'), 'Source unavailable'])('logs a failed source batch: %s', async (error) => {
    const fixture = await setup({}, { cwd: false })
    fixture.ctx.suggestedPrompts.registerSource({ name: 'Resource', read: async () => { throw error } })
    expect(await fixture.batch()).toEqual({ items: [], error: 'Source unavailable' })
    expect(fixture.agent.session.events.at(-1)).toMatchObject({ type: 'suggestions/result', data: { items: [], error: 'Source unavailable' } })
    expect(fixture.adapter.requests).toHaveLength(0)
  })

  it.each(['not-json', '[""]', '["x","y","z","extra"]', '"not an array"'])('keeps malformed model output out of the composer: %s', async (output) => {
    const fixture = await setup({}, { cwd: false }, [textResponse(output)])
    fixture.ctx.suggestedPrompts.registerSource({ name: 'Resource', read: async () => 'Data' })
    const result = await fixture.batch()
    expect(result.items).toEqual([])
    expect(typeof result.error).toBe('string')
  })

  it('rejects a cut-off model result', async () => {
    const fixture = await setup({}, { cwd: false }, [maxTokensResponse('["Partial"]')])
    fixture.ctx.suggestedPrompts.registerSource({ name: 'Resource', read: async () => 'Data' })
    expect(await fixture.batch()).toEqual({ items: [], error: 'Could not generate suggestions' })
  })

  it('does not read sources after a real conversation starts', async () => {
    const fixture = await setup()
    fixture.agent.followup(createUserMessage({ content: [{ type: 'text', text: 'Begin' }], source: { kind: 'user' } }))
    await fixture.agent.whenIdle()
    expect(await fixture.batch()).toEqual({ items: [] })
    expect(fixture.agent.session.events.some(event => event.type === 'suggestions/request')).toBe(false)
  })

  it('shares concurrent cached reads and drains the admitted batch before optional-plugin removal', async () => {
    const fixture = await setup({}, { cwd: false, optional: true })
    const release = Promise.withResolvers<string>()
    const read = vi.fn(() => release.promise)
    fixture.ctx.suggestedPrompts.registerSource({ name: 'Resource', read })
    const pending = fixture.batch()
    try {
      await vi.waitFor(() => { expect(read).toHaveBeenCalledOnce() })
      expect(fixture.batch()).toBe(pending)
      await fixture.ctx.settings.update(settingsNamespace('optional-plugins'), { enabled: false })
      let drained = false
      const draining = fixture.ctx.optionalPlugins.drain().then(() => { drained = true })
      await Promise.resolve()
      expect(drained).toBe(false)
      release.resolve('Allowed source')
      expect(await pending).toEqual({ items: ['Explain the project'] })
      await draining
    } finally { release.resolve('Allowed source'); await pending }
  })

  it('reports a cooperative deadline failure and releases the optional-plugin lease', async () => {
    const fixture = await setup({ timeoutMs: 10 }, { cwd: false, optional: true })
    fixture.ctx.suggestedPrompts.registerSource({ name: 'Resource', read: async (_agent, signal) => {
      await new Promise((_resolve, reject) => {
        signal.addEventListener('abort', () => { reject(new Error('Source deadline')) }, { once: true })
      })
      return 'Unreachable'
    } })
    expect(await fixture.batch()).toEqual({ items: [], error: 'Source deadline' })
    await fixture.ctx.settings.update(settingsNamespace('optional-plugins'), { enabled: false })
    await fixture.ctx.optionalPlugins.drain()
  })

  it('rejects oversized resources and skips a source that cannot fit its heading', async () => {
    const fixture = await setup({ maxInputBytes: 12 }, { cwd: false })
    const skipped = vi.fn(async () => 'Data')
    fixture.ctx.suggestedPrompts.registerSource({ name: 'Heading longer than budget', read: skipped })
    fixture.ctx.suggestedPrompts.registerSource({ name: 'Short', read: async () => 'Oversized data' })
    expect(await fixture.batch()).toEqual({ items: [], error: 'Suggestion source exceeded its data budget' })
    expect(skipped).not.toHaveBeenCalled()
  })

  it('does not generate from empty resources', async () => {
    const fixture = await setup({}, { cwd: false })
    fixture.ctx.suggestedPrompts.registerSource({ name: 'Empty', read: async () => '' })
    expect(await fixture.batch()).toEqual({ items: [] })
    expect(fixture.adapter.requests).toHaveLength(0)
  })

  it('falls back to the Host filesystem for a scoped chat without a filesystem contribution', async () => {
    const fixture = await setup({}, { isolatedFs: true })
    expect(fixture.agent.ctx.get('fs')).toBeUndefined()
    await writeFile(join(fixture.folder, 'README.md'), 'Host-readable context')
    expect(await fixture.batch()).toEqual({ items: ['Explain the project'] })
  })

  it('reports a missing model route without sending a provider request', async () => {
    const fixture = await setup({}, { route: false })
    await writeFile(join(fixture.folder, 'README.md'), 'Readable project')
    const result = await fixture.batch()
    expect(result.items).toEqual([])
    expect(typeof result.error).toBe('string')
    expect(fixture.adapter.requests).toHaveLength(0)
  })

  it('counts separators and skips a project heading that cannot fit the remaining bytes', async () => {
    const fixture = await setup({ maxInputBytes: 20, projectFiles: ['a', 'long-file-name'] })
    await writeFile(join(fixture.folder, 'a'), 'é')
    await writeFile(join(fixture.folder, 'long-file-name'), 'Skipped')
    fixture.ctx.suggestedPrompts.registerSource({ name: 'R', read: async () => '1234567890' })
    expect(await fixture.batch()).toEqual({ items: ['Explain the project'] })
    expect(fixture.adapter.requests[0]?.messages[0]?.content).toEqual([{ type: 'text', text: 'a:\né\n\nR:\n1234567890' }])
  })

  it('leaves room for resource separators and stops when source bytes exhaust the batch', async () => {
    const fixture = await setup({ maxInputBytes: 12, projectFiles: ['a', 'b'] })
    await writeFile(join(fixture.folder, 'a'), '123456789')
    await writeFile(join(fixture.folder, 'b'), 'Not read')
    const skipped = vi.fn(async () => 'Resource')
    fixture.ctx.suggestedPrompts.registerSource({ name: 'Resource', read: skipped })
    expect(await fixture.batch()).toEqual({ items: ['Explain the project'] })
    expect(skipped).not.toHaveBeenCalled()
    expect(fixture.adapter.requests[0]?.messages[0]?.content).toEqual([{ type: 'text', text: 'a:\n123456789' }])
  })

  it('omits missing, escaped, undecodable and unreadable project files without losing other readable context', async () => {
    const fixture = await setup({ projectFiles: ['../outside', 'missing', 'bad', 'denied', 'good'] })
    await writeFile(join(fixture.folder, 'bad'), Buffer.from([255]))
    await writeFile(join(fixture.folder, 'denied'), 'Unreadable')
    await writeFile(join(fixture.folder, 'good'), 'Readable')
    const original = fixture.ctx.fs.readBytes.bind(fixture.ctx.fs)
    vi.spyOn(fixture.ctx.fs, 'readBytes').mockImplementation((target, signal, limit) => {
      if (target.displayPath.endsWith('denied')) return Promise.reject(new Error('Access denied'))
      return original(target, signal, limit)
    })
    expect(await fixture.batch()).toEqual({ items: ['Explain the project'] })
    expect(fixture.adapter.requests[0]?.messages[0]?.content).toEqual([{ type: 'text', text: 'good:\nReadable' }])
  })
})
