/** Real common-policy settings gate Native and Code Mode through the tool registry. */
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Context } from '@hydraharness/cordis'
import { CodeRuntime, type CodeRunRequest } from '@hydraharness/harness-code-runtime'
import { CallId } from '@hydraharness/harness-llm'
import OptionalPlugins from '@hydraharness/harness-optional-plugins'
import { settingsNamespace } from '@hydraharness/harness-settings'
import FileSettings from '@hydraharness/harness-settings-file'
import SystemPrompt from '@hydraharness/harness-system-prompt'
import ToolRuntime, { defineTool, RUN_CODE_NAME } from '../src/index.ts'

class InspectBindings extends CodeRuntime {
  readonly language = 'typescript'
  readonly isolation = 'fixture'
  run(request: CodeRunRequest) {
    return Promise.resolve({ logs: [], value: Object.keys(request.bindings[0]!.functions).length })
  }
}
const fixtures: { ctx: Context; folder: string }[] = []
afterEach(async () => {
  for (const { ctx, folder } of fixtures.splice(0)) {
    try { await ctx.fiber.dispose() } finally { await rm(folder, { recursive: true, force: true }) }
  }
})

describe('common optional-tool policy', () => {
  it.each(['native', 'both'] as const)('gates existing schemas and new dispatches in %s mode', async (mode) => {
    const folder = await mkdtemp(join(tmpdir(), 'hydra-tools-policy-'))
    const ctx = new Context()
    fixtures.push({ ctx, folder })
    await ctx.plugin(SystemPrompt)
    await ctx.plugin(FileSettings, { path: join(folder, 'settings.json'), watch: false })
    await ctx.plugin(OptionalPlugins)
    await ctx.plugin(ToolRuntime, { mode })
    if (mode === 'both') await ctx.plugin(InspectBindings)
    const calls = vi.fn(async () => 'Executed')
    ctx.tools.register(defineTool({ name: 'echo', description: 'Echo fixture.', parameters: {},
      output: { schema: { type: 'string' }, render: (_args, value) => [{ type: 'text', text: value }] }, execute: calls }))
    const execute = (name: string) => ctx.tools.execute({ name, callId: CallId('policy'), signal: new AbortController().signal,
      arguments: name === RUN_CODE_NAME ? { code: 'return Object.keys(tools)', description: 'Inspect current tool bindings' } : {} })
    const names = () => ctx.tools.schemas().map(tool => tool.name)
    expect(names()).toEqual(mode === 'native' ? ['echo'] : ['echo', RUN_CODE_NAME])
    expect((await execute('echo')).isError).toBe(false)
    expect(calls).toHaveBeenCalledOnce()
    await ctx.settings.update(settingsNamespace('optional-plugins'), { enabled: false })
    expect(names()).toEqual(mode === 'native' ? [] : [RUN_CODE_NAME])
    const denied = await execute('echo')
    expect(denied.isError).toBe(true)
    expect(denied.content).toEqual([{ type: 'text', text: 'Error: Optional plugins are disabled' }])
    expect(calls).toHaveBeenCalledOnce()
    if (mode === 'both') {
      const result = await execute(RUN_CODE_NAME)
      expect(result.isError).toBe(false)
      expect(result.content).toEqual([{ type: 'text', text: '0' }])
    }
    await ctx.settings.update(settingsNamespace('optional-plugins'), { enabled: true })
    expect(names()).toEqual(mode === 'native' ? ['echo'] : ['echo', RUN_CODE_NAME])
    expect((await execute('echo')).isError).toBe(false)
    expect(calls).toHaveBeenCalledTimes(2)
    if (mode === 'both') expect((await execute(RUN_CODE_NAME)).content).toEqual([{ type: 'text', text: '1' }])
  })
})
