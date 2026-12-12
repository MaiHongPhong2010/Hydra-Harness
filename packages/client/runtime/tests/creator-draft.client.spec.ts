import { Context } from '@hydraharness/cordis'
import { describe, expect, it, vi } from 'vitest'
import type { SessionId, WorkspaceId } from '@hydraharness/harness-api-remotes/client'
import { SessionRuntime } from '../src/client/sessions/service.ts'
import { WorkspaceRuntime } from '../src/client/workspaces/service.ts'
import { FakeApiClient, deferred, err, fakeRemote, ok } from './fake-api.client.ts'

const sid = (id: string) => id as SessionId
async function bench(blank = true, running = false) {
  const ctx = new Context()
  const api = new FakeApiClient()
  api.onList = () => Promise.resolve(ok({ items: [
    { sessionId: sid('standalone'), updatedAt: 1, blank, running },
  ] as never[] }))
  api.onCreate = () => Promise.resolve(ok({ sessionId: sid('created') }))
  const sessions = new SessionRuntime(ctx, api, fakeRemote())
  const workspaces = new WorkspaceRuntime(ctx, api, sessions)
  await Promise.all([sessions.refresh(), workspaces.refresh()])
  sessions.open(sid('standalone'))
  return { ctx, api, sessions, workspaces }
}

describe('Creator session drafts', () => {
  it('confirms the durable preset before appending to the current standalone blank without a model submit', async () => {
    const { ctx, api, sessions, workspaces } = await bench()
    const selected = deferred<Awaited<ReturnType<typeof api.agentPresets.select>>>()
    const select = vi.spyOn(api.agentPresets, 'select').mockReturnValue(selected.promise)
    const append = vi.fn(() => {
      expect(sessions.list.getSnapshot().byId[sid('standalone')]?.agentPreset).toBe('cordis')
      return true as const
    })
    ctx.on('workspaces/session-draft', append)
    const preparing = workspaces.prepareSessionDraft('Build a plugin')
    await Promise.resolve()
    expect(select).toHaveBeenCalledWith({ sessionId: 'standalone', agentPreset: 'cordis' })
    expect(append).not.toHaveBeenCalled()
    selected.resolve(ok({ agentPreset: 'cordis' }))
    await preparing
    expect(append).toHaveBeenCalledWith({ sessionId: 'standalone', prompt: 'Build a plugin' })
    expect(api.callsOf('session.create')).toEqual([])
    expect(api.callsOf('session.prompt')).toEqual([])
  })

  it('reuses the current project blank and navigates only after draft acceptance', async () => {
    const { ctx, api, sessions, workspaces } = await bench(false)
    const workspaceId = 'project' as WorkspaceId
    api.onWorkspaceList = () => Promise.resolve(ok({ items: [{
      workspaceId, path: '/project', title: 'Project', sessionIds: [sid('standalone'), sid('blank')],
      createdAt: '2026-01-01', updatedAt: '2026-01-01',
    }] as never[] }))
    api.onList = () => Promise.resolve(ok({ items: [
      { sessionId: sid('standalone'), updatedAt: 1, blank: false, running: false, cwd: '/project' },
      { sessionId: sid('blank'), updatedAt: 2, blank: true, running: false, cwd: '/project' },
    ] as never[] }))
    api.onCreate = () => Promise.resolve(ok({ sessionId: sid('blank') }))
    await Promise.all([sessions.refresh(), workspaces.refresh()])
    ctx.on('workspaces/session-draft', (request) => {
      expect(request.sessionId).toBe('blank')
      expect(sessions.list.getSnapshot().current).toBe('standalone')
      return true
    })
    await workspaces.prepareSessionDraft('Prompt')
    expect(api.callsOf('session.create')).toEqual([{ workspaceId, sessionId: 'blank', reuseWorkspaceBlank: true }])
    expect(sessions.list.getSnapshot().current).toBe('blank')
  })

  it.each([[false, false], [true, true]])('creates a standalone when the current session is not a writable blank (%s, %s)', async (blank, running) => {
    const { ctx, api, sessions, workspaces } = await bench(blank, running)
    ctx.on('workspaces/session-draft', () => true)
    await workspaces.prepareSessionDraft('Prompt')
    expect(api.callsOf('session.create')).toEqual([{ projectless: true }])
    expect(sessions.list.getSnapshot().current).toBe('created')
  })

  it('preserves navigation and draft on preset rejection, and reports an absent or refusing composer', async () => {
    const { ctx, api, sessions, workspaces } = await bench(false)
    const append = vi.fn(() => true as const)
    const off = ctx.on('workspaces/session-draft', append)
    const select = vi.spyOn(api.agentPresets, 'select').mockResolvedValue(err({ code: 'internal', message: 'Cannot compose', details: {} }))
    await expect(workspaces.prepareSessionDraft('Prompt')).rejects.toThrow('Cannot compose')
    expect(append).not.toHaveBeenCalled()
    expect(sessions.list.getSnapshot().current).toBe('standalone')
    select.mockResolvedValue(ok({ agentPreset: 'cordis' }))
    off()
    await expect(workspaces.prepareSessionDraft('Prompt')).rejects.toThrow('composer is not available')
    ctx.on('workspaces/session-draft', () => { throw new Error('Draft is busy') })
    await expect(workspaces.prepareSessionDraft('Prompt')).rejects.toThrow('Draft is busy')
    expect(sessions.list.getSnapshot().current).toBe('standalone')
    expect(api.callsOf('session.prompt')).toEqual([])
  })
})
