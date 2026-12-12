import { afterEach, describe, expect, it, vi } from 'vitest'
import { createController, isObject, request, type Request } from '../src/client/api.ts'
import { createDraft, draftError, isDirty, patchOf, reviewDraft, timingOf } from '../src/client/draft.ts'
import type { Task, TimingKind } from '../src/client/types.ts'

const task: Task = { id: 'task-1', title: 'Morning review', prompt: 'Inspect the diff', kind: 'daily',
  scheduledAt: '2030-01-01T02:00:00.123Z', time: '09:00:00.123', timeZone: 'Asia/Ho_Chi_Minh',
  target: { kind: 'session', sessionId: 'session-1' }, status: 'active', updatedAt: '2029-12-01T00:00:00.000Z' }

afterEach(() => { vi.unstubAllGlobals() })

function requestBody(init: RequestInit): Record<string, unknown> {
  if (typeof init.body !== 'string') throw new Error('expected a JSON request body')
  const body: unknown = JSON.parse(init.body)
  if (!isObject(body)) throw new Error('expected a request envelope')
  return body
}

describe('native Schedule editor', () => {
  it('preserves exact stored timing and destination for a content-only edit', () => {
    const draft = createDraft(task)
    expect(isDirty(draft)).toBe(false)
    draft.prompt = 'Review the final diff'
    expect(patchOf(draft)).toEqual({ prompt: 'Review the final diff' })
    expect(draft.baseline?.scheduledAt).toBe(task.scheduledAt)
  })

  it('resolves all seven timing controls and three destinations', () => {
    const draft = createDraft(null)
    Object.assign(draft, { title: 'Reminder', prompt: 'Review', at: '2030-01-01T09:00:00', seconds: '3600',
      zone: 'UTC', time: '09:00:00', expression: '0 9 * * *', rule: 'DTSTART:20300101T090000Z\nRRULE:FREQ=DAILY' })
    for (const kind of ['after', 'at', 'every', 'daily', 'weekly', 'cron', 'rrule'] as TimingKind[]) {
      draft.kind = kind
      expect(draftError(draft)).toBeNull()
      expect(timingOf(draft).kind).toBe(kind)
    }
    for (const destination of ['new_once', 'new'] as const) {
      draft.destination = destination
      expect(patchOf(draft).target).toEqual({ kind: destination, create: {} })
    }
    Object.assign(draft, { destination: 'session', sessionId: 'session-1' })
    expect(patchOf(draft).target).toEqual(task.target)
  })

  it('retains incomplete forms and validates only changed timing', () => {
    const draft = createDraft(task)
    draft.prompt = 'Another instruction'
    draft.baseline = { ...task, scheduledAt: '2020-01-01T00:00:00Z' }
    draft.at = createDraft(draft.baseline).at
    expect(draftError(draft)).toBeNull()
    const fresh = createDraft(null)
    Object.assign(fresh, { title: 'Reminder', prompt: 'Review', at: '' })
    expect(isDirty(fresh)).toBe(true)
    expect(draftError(fresh)).toContain('future')
    fresh.kind = 'every'; fresh.seconds = '59'
    expect(draftError(fresh)).toContain('60 seconds')
    fresh.kind = 'weekly'; fresh.weekdays = []
    expect(draftError(fresh)).toContain('weekday')
  })

  it('reviews only edited groups against the newest CAS baseline', () => {
    const draft = createDraft(task)
    draft.prompt = 'My retained changes'
    const latest = { ...task, title: 'Renamed elsewhere', time: '10:00:00.000', updatedAt: '2029-12-02T00:00:00.000Z' }
    const reviewed = reviewDraft(draft, latest)
    expect(reviewed.title).toBe(latest.title)
    expect(reviewed.time).toBe(latest.time)
    expect(reviewed.baseline?.updatedAt).toBe(latest.updatedAt)
    expect(patchOf(reviewed)).toEqual({ prompt: 'My retained changes' })
  })
})

describe('native Schedule HTTP and catalog', () => {
  it('hides unsupported Hosts and can recover on a later connection', async () => {
    const send: Request = vi.fn().mockRejectedValueOnce(new Error('unknown method')).mockResolvedValueOnce({ newSessionMinIntervalMs: 60000 })
    const controller = createController(send)
    expect(await controller.probe()).toBe(false)
    expect(controller.source.getSnapshot().available).toBe(false)
    expect(controller.source.getSnapshot().error).toBeNull()
    expect(await controller.probe()).toBe(true)
    expect(controller.source.getSnapshot().available).toBe(true)
  })
  it('uses the correlated native route and unwraps Host acknowledgments', async () => {
    const transport = vi.fn(async (url: string, init: RequestInit) => {
      expect(url).toBe('/api/schedule.catalog')
      const body = requestBody(init)
      expect(body).toMatchObject({ type: 'client-request', method: 'schedule.catalog', payload: {} })
      return { ok: true, json: async () => ({ type: 'server-response', rpcId: body.rpcId, result: { ok: true, value: [task] } }) }
    })
    vi.stubGlobal('fetch', transport)
    expect(await request('catalog', {})).toEqual([task])
  })

  it('rejects mismatched responses and preserves Host failure messages', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ({ ok: true, json: async () => ({ type: 'server-response', rpcId: 'wrong', result: { ok: true, value: [] } }) })))
    await expect(request('catalog', {})).rejects.toThrow('Invalid Schedule response')
    vi.stubGlobal('fetch', vi.fn(async (_url: string, init: RequestInit) => ({ ok: true,
      json: async () => ({ type: 'server-response', rpcId: requestBody(init).rpcId,
        result: { ok: false, error: { message: 'stale task revision' } } }) })))
    await expect(request('edit', {})).rejects.toThrow('stale task revision')
  })

  it('prevents an older read replacing a post-mutation catalog and keeps readback failures separate', async () => {
    let resolveOld!: (value: unknown) => void
    const send: Request = vi.fn().mockImplementationOnce(() => new Promise((resolve) => { resolveOld = resolve }))
      .mockResolvedValueOnce({ ...task, prompt: 'saved' })
      .mockResolvedValueOnce([{ ...task, prompt: 'saved' }])
      .mockResolvedValueOnce(task).mockRejectedValueOnce(new Error('catalog disconnected'))
    const controller = createController(send)
    const first = controller.refresh()
    await controller.mutate('edit', {})
    resolveOld([task]); await first
    expect(controller.source.getSnapshot().tasks[0]?.prompt).toBe('saved')
    await expect(controller.mutate('edit', {})).resolves.toEqual(task)
    expect(controller.source.getSnapshot().error).toBe('catalog disconnected')
    expect(controller.source.getSnapshot().tasks[0]?.prompt).toBe('saved')
  })

  it('retains the last valid catalog after malformed boundary data', async () => {
    const send: Request = vi.fn().mockResolvedValueOnce([task]).mockResolvedValueOnce([{ ...task, scheduledAt: 'invalid' }])
    const controller = createController(send)
    await controller.refresh(); await controller.refresh()
    expect(controller.source.getSnapshot().tasks).toEqual([task])
    expect(controller.source.getSnapshot().error).toBe('Invalid Schedule catalog.')
  })
})
