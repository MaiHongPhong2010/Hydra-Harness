/** MCP resource suggestions with a real receiving agent and scripted SDK replies. */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { Context } from '@hydraharness/cordis'
import AgentLoop from '@hydraharness/harness-agent-loop'
import { mountAgentLoopTestDependencies } from '@hydraharness/harness-agent-loop-testkit'
import { createScope } from '@hydraharness/harness-scope'
import { SessionId } from '@hydraharness/harness-session'
import type { PromptSuggestionSource } from '@hydraharness/harness-suggested-prompts'
import { apply, inject, type Config } from '../src/index.ts'

const sdk = vi.hoisted(() => ({
  capabilities: vi.fn<() => { resources?: object } | undefined>(),
  list: vi.fn<(...args: unknown[]) => Promise<{ resources: { name: string; uri: string }[] }>>(),
  read: vi.fn<(...args: unknown[]) => Promise<{ contents: Record<string, unknown>[] }>>(),
  close: vi.fn<() => Promise<void>>(),
}))
vi.mock('@modelcontextprotocol/sdk/client/index.js', () => ({ Client: class {
  onclose?: () => void
  connect() { return Promise.resolve() }
  request() { return Promise.resolve({ tools: [] }) }
  setNotificationHandler() {}
  getServerCapabilities = sdk.capabilities
  listResources = sdk.list
  readResource = sdk.read
  close() { this.onclose?.(); return sdk.close() }
} }))
vi.mock('@modelcontextprotocol/sdk/client/stdio.js', () => ({ StdioClientTransport: vi.fn() }))

const config: Config = { transport: 'stdio', serverName: 'docs', command: 'fixture', args: [], env: {}, cwd: '',
  toolCallTimeoutMs: 1000, failOnStartupError: true, reconnect: { enabled: false } }
const contexts: Context[] = []
beforeEach(() => {
  vi.resetAllMocks()
  sdk.capabilities.mockReturnValue({ resources: {} })
  sdk.list.mockResolvedValue({ resources: [{ name: 'Guide', uri: 'fixture:guide' }] })
  sdk.read.mockResolvedValue({ contents: [{ text: 'Readable context' }] })
  sdk.close.mockResolvedValue(undefined)
})
afterEach(async () => { await Promise.all(contexts.splice(0).map(ctx => ctx.fiber.dispose())) })

async function setup() {
  const ctx = new Context()
  contexts.push(ctx)
  await mountAgentLoopTestDependencies(ctx)
  await ctx.plugin(AgentLoop, { agents: [] })
  const agent = (await ctx.agents.create({ sessionId: SessionId('resource-reader') })).agent
  let source: PromptSuggestionSource | undefined
  const removed = vi.fn(async () => {})
  ctx.provide('suggestedPrompts', { registerSource: (value: PromptSuggestionSource) => { source = value; return removed } })
  const key = {}
  const scope = createScope(ctx, key)
  const fiber = await scope.ctx.plugin({ name: 'resource-client-fixture', inject, apply }, config)
  if (source === undefined) throw new Error('MCP source did not register')
  const reader = source
  const signal = new AbortController().signal
  return { ctx, fiber, source, key, signal, removed,
    read: (bytes = 1000, count = 3, requested = signal) => reader.read(agent, requested, bytes, count) }
}

describe('MCP resources for suggestions', () => {
  it('retains its owning scope and forwards cancellation and resource limits', async () => {
    const fixture = await setup()
    sdk.list.mockResolvedValue({ resources: [{ name: 'Guide', uri: 'fixture:guide' }, { name: 'Extra', uri: 'fixture:extra' }] })
    sdk.read.mockResolvedValue({ contents: [{ blob: 'AA==', mimeType: 'image/png' }, { text: 'é' }, { text: 17 }] })
    expect(fixture.source.scope).toBe(fixture.key)
    expect(await fixture.read(9, 1)).toBe('Guide:\né')
    expect(sdk.list).toHaveBeenCalledWith({}, { signal: fixture.signal })
    expect(sdk.read.mock.calls).toEqual([[{ uri: 'fixture:guide' }, { signal: fixture.signal }]])
    await fixture.fiber.dispose()
    expect(fixture.removed).toHaveBeenCalledOnce()
  })

  it.each([undefined, {}])('does not request resources without the advertised capability: %j', async (capabilities) => {
    const fixture = await setup()
    sdk.capabilities.mockReturnValue(capabilities)
    expect(await fixture.read()).toBe('')
    expect(sdk.list).not.toHaveBeenCalled()
  })

  it('makes a retained reader inert after its connection owner closes', async () => {
    const fixture = await setup()
    await fixture.fiber.dispose()
    expect(await fixture.read()).toBe('')
    expect(sdk.list).not.toHaveBeenCalled()
  })

  it('returns no context when discovery is empty', async () => {
    const fixture = await setup()
    sdk.list.mockResolvedValue({ resources: [] })
    expect(await fixture.read()).toBe('')
    expect(sdk.read).not.toHaveBeenCalled()
  })

  it('rejects a resource that exceeds the remaining UTF-8 budget', async () => {
    const fixture = await setup()
    sdk.read.mockResolvedValue({ contents: [{ text: 'é' }] })
    await expect(fixture.read(8)).rejects.toThrow('MCP resource exceeded the suggestion data budget')
  })

  it('counts separators between otherwise fitting resources', async () => {
    const fixture = await setup()
    sdk.list.mockResolvedValue({ resources: [{ name: 'a', uri: 'fixture:a' }, { name: 'b', uri: 'fixture:b' }] })
    sdk.read.mockResolvedValue({ contents: [{ text: 'x' }] })
    await expect(fixture.read(8)).rejects.toThrow('MCP resources exceeded the suggestion data budget')
    expect(await fixture.read(9)).toBe('a:\nx\nb:\nx')
  })

  it('checks cancellation before reading each discovered resource', async () => {
    const fixture = await setup()
    const controller = new AbortController()
    const reason = new Error('Read cancelled')
    controller.abort(reason)
    await expect(fixture.read(1000, 3, controller.signal)).rejects.toBe(reason)
    expect(sdk.read).not.toHaveBeenCalled()
  })
})
