import { describe, expect, it, vi } from 'vitest'
import type { ClientContext, SessionId } from '@hydraharness/harness-client-runtime/client'
import type { CommandContribution } from '@hydraharness/harness-client-ui-input-trigger/client'
import { registerInitCommand } from '../src/client/init-command.ts'
import { en } from '../src/client/locales.ts'

const session = { sessionId: 'selected' as SessionId }
function fixture(cwd?: string, attached = false) {
  const send = vi.fn(async (_text: string) => {})
  const scope = vi.fn((_id: SessionId): { get(): { send: typeof send } } | undefined => ({ get: () => ({ send }) }))
  const remove = vi.fn()
  const register = vi.fn((_command: CommandContribution) => remove)
  const ctx = {
    get: () => ({ register }),
    effect: (install: () => () => void) => install(),
    locale: { bind: () => (key: keyof typeof en) => en[key] },
    sessions: {
      subagentAddress: (id: string) => id === 'child' ? { parent: 'selected' } : undefined,
      scope,
      list: { getSnapshot: () => ({ byId: { selected: { cwd } } }) },
    },
    workspaces: { list: { getSnapshot: () => ({ items: [{ sessionIds: attached ? ['selected'] : ['unrelated'] }] }) } },
  }
  registerInitCommand(ctx as unknown as ClientContext)
  const command = register.mock.calls[0]![0]
  if (command.ui.kind !== 'action') throw new Error('Expected /init action')
  return { command, action: command.ui, send, scope }
}

describe('/init', () => {
  it('queues a workspace inspection request on the submitting session and protects existing guidance', async () => {
    const { command, action, send, scope } = fixture('/work')
    expect(command.name).toBe('init')
    expect(command.available(session)).toBe(true)
    expect(command.available({ sessionId: 'child' as SessionId })).toBe(false)
    await action.run(session, '')
    expect(scope).toHaveBeenCalledWith(session.sessionId)
    expect(send).toHaveBeenCalledExactlyOnceWith(expect.stringContaining('Create AGENTS.md'))
    expect(send.mock.calls[0]![0]).toContain('Do not overwrite')
  })
  it('accepts a bound workspace before cwd is published, and propagates queue refusal', async () => {
    const { action, send } = fixture(undefined, true)
    send.mockRejectedValueOnce(new Error('queue refused'))
    await expect(action.run(session, '')).rejects.toThrow('queue refused')
  })
  it('refuses missing scope and projectless sessions without sending', async () => {
    const { action, scope, send } = fixture()
    await expect(action.run(session, '')).rejects.toThrow(en['init.workspaceMissing'])
    scope.mockReturnValue(undefined)
    await expect(action.run(session, '')).rejects.toThrow(en['init.sessionMissing'])
    expect(send).not.toHaveBeenCalled()
  })
})
