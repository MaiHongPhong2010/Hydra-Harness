import { describe, expect, it, vi } from 'vitest'
import { parseHookOutput, runHookGroups } from '@hydraharness/harness-hook-protocol'

describe('runHookGroups', () => {
  it.each(['claude-code', 'codex'] as const)('matches with %s rules and keeps command order without a policy', async (mode) => {
    const commands: string[] = []
    const matcher = mode === 'codex' ? '^read$' : 'read'
    const result = await runHookGroups([
      { matcher: 'other', hooks: [{ command: 'skipped' }] },
      { matcher, hooks: [{ command: 'first' }, { command: 'second' }] },
    ], 'read', mode, new AbortController().signal, () => undefined, async (hook, selected) => {
      expect(selected).toBe(matcher)
      commands.push(hook.command)
      const output = parseHookOutput(0, '', '')
      output.additionalContext = hook.command
      return output
    })
    expect(commands).toEqual(['first', 'second'])
    expect(result.additionalContext).toEqual(['first', 'second'])
  })

  it('keeps completed output and releases its lease when policy disables the next command', async () => {
    let enabled = true
    const release = vi.fn()
    const acquire = vi.fn(() => release)
    const invoke = vi.fn(async () => {
      enabled = false
      const output = parseHookOutput(0, '', '')
      output.additionalContext = 'completed'
      return output
    })
    const result = await runHookGroups([{ hooks: [{ command: 'first' }, { command: 'second' }] }], '',
      'claude-code', new AbortController().signal, () => ({ get enabled() { return enabled }, acquire }), invoke)
    expect(result.additionalContext).toEqual(['completed'])
    expect(invoke).toHaveBeenCalledTimes(1)
    expect(acquire).toHaveBeenCalledTimes(1)
    expect(release).toHaveBeenCalledTimes(1)
  })

  it('stops an aborted point before acquiring optional work', async () => {
    const policy = vi.fn()
    const invoke = vi.fn()
    await runHookGroups([{ hooks: [{ command: 'skipped' }] }], '', 'codex', AbortSignal.abort(), policy, invoke)
    expect(policy).not.toHaveBeenCalled()
    expect(invoke).not.toHaveBeenCalled()
  })

  it('propagates a command failure and releases admitted work', async () => {
    const failure = new Error('hook failed')
    const release = vi.fn()
    const invoke = vi.fn(async () => { throw failure })
    await expect(runHookGroups([{ hooks: [{ command: 'fails' }, { command: 'skipped' }] }], '',
      'claude-code', new AbortController().signal, () => ({ enabled: true, acquire: () => release }), invoke))
      .rejects.toBe(failure)
    expect(invoke).toHaveBeenCalledTimes(1)
    expect(release).toHaveBeenCalledTimes(1)
  })
})
