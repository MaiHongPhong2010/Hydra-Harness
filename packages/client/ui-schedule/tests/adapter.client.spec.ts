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


it('validates incomplete timing and destination controls before save', () => {
  const base = () => ({ ...createDraft(null, 'root'), title: 'Task', prompt: 'Do this' })
  for (const patch of [{ title: '' }, { title: 'x'.repeat(121) }, { prompt: ' ' }, { sessionId: '' },
    { kind: 'after' as const, seconds: '0' }, { kind: 'after' as const, seconds: '1.5' },
    { kind: 'at' as const, at: '2000-01-01T00:00' }, { kind: 'daily' as const, time: '' },
    { kind: 'cron' as const, zone: '' }, { kind: 'cron' as const, expression: '0 9' },
    { kind: 'rrule' as const, rule: ' ' }]) expect(draftError({ ...base(), ...patch })).not.toBeNull()
  const draft = { ...createDraft(task), title: 'Mine', kind: 'weekly' as const, weekdays: [2, 5],
    destination: 'new' as const, cwd: ' /workspace ', preset: ' code ' }
  const next = reviewDraft(draft, { ...task, prompt: 'Remote instruction' })
  expect(patchOf(next)).toEqual({ title: 'Mine', timing: { kind: 'weekly', weekly: {
    time: task.time, time_zone: task.timeZone, weekdays: [2, 5],
  } }, target: { kind: 'new', create: { cwd: '/workspace', agentPreset: 'code' } } })
  expect(next.prompt).toBe('Remote instruction')
  expect(createDraft({ ...task, target: { kind: 'new_once', create: { cwd: '/x', agentPreset: 'minimal' } } }))
    .toMatchObject({ cwd: '/x', preset: 'minimal', destination: 'new_once' })
})

it('retains valid catalog after each malformed timing, identity, and destination field', async () => {
  const invalid: unknown[] = [null, {}, [null], [{ ...task, title: 4 }], [{ ...task, kind: 'bogus' }],
    [{ ...task, status: 'bogus' }], [{ ...task, updatedAt: 4 }], [{ ...task, weekdays: {} }],
    [{ ...task, weekdays: [0] }], [{ ...task, weekdays: [8] }], [{ ...task, weekdays: [1.5] }],
    [{ ...task, target: null }], [{ ...task, target: { kind: 'bad' } }],
    [{ ...task, target: { kind: 'session', sessionId: '' } }],
    [{ ...task, target: { kind: 'new', create: 3 } }],
    [{ ...task, target: { kind: 'new', create: { agentPreset: false } } }], [task, task]]
  let value: unknown = [task]
  const controller = createController(async () => value)
  await controller.refresh()
  for (value of invalid) {
    await controller.refresh()
    expect(controller.source.getSnapshot().tasks).toEqual([task])
    expect(controller.source.getSnapshot().error).not.toBeNull()
  }
  for (const target of [{ kind: 'new' }, { kind: 'new_once', create: {} },
    { kind: 'new', create: { cwd: '/work', agentPreset: 'code' } }]) {
    value = [{ ...task, target, weekdays: [1, 7] }]
    await controller.refresh()
    expect(controller.source.getSnapshot().error).toBeNull()
  }
})

it('drops stale failures, disposed subscriptions and obsolete capability probes', async () => {
  const pending: { resolve: (value: unknown) => void; reject: (reason: unknown) => void }[] = []
  const controller = createController(() => new Promise((resolve, reject) => { pending.push({ resolve, reject }) }))
  const listener = vi.fn()
  const unsubscribe = controller.source.subscribe(listener)
  const one = controller.refresh(); const two = controller.refresh()
  pending[1]?.resolve([task]); await two
  pending[0]?.reject(new Error('older error')); await one
  expect(controller.source.getSnapshot().error).toBeNull()
  const p1 = controller.probe(); const p2 = controller.probe()
  pending[3]?.resolve({}); await p2
  pending[2]?.resolve(null); await p1
  expect(controller.source.getSnapshot().available).toBe(true)
  unsubscribe()
  const failure = controller.refresh(); pending[4]?.reject('offline'); await failure
  expect(controller.source.getSnapshot().error).toBe('Unable to load tasks.')
  const write = controller.mutate('create', {})
  const refused = expect(write).rejects.toThrow('write denied')
  pending[5]?.reject(new Error('write denied'))
  await vi.waitFor(() => { expect(pending).toHaveLength(7) })
  pending[6]?.resolve([task])
  await refused
  const late = controller.refresh(); const probe = controller.probe()
  controller.dispose()
  const observed = listener.mock.calls.length
  pending[7]?.resolve([]); pending[8]?.resolve({}); await late; await probe
  expect(listener).toHaveBeenCalledTimes(observed)
  expect(controller.source.getSnapshot().tasks).toEqual([task])
})

it('rejects HTTP failures and malformed envelopes without leaking response bodies', async () => {
  vi.stubGlobal('fetch', vi.fn(async () => ({ ok: false, status: 503 })))
  await expect(request('catalog', {})).rejects.toThrow('Schedule request failed (503)')
  for (const result of [null, { ok: false }, { ok: false, error: { message: 7 } }]) {
    vi.stubGlobal('fetch', vi.fn(async (_url: string, init: RequestInit) => ({ ok: true,
      json: async () => ({ type: 'server-response', rpcId: requestBody(init).rpcId, result }) })))
    await expect(request('catalog', {})).rejects.toThrow(result === null ? 'Invalid Schedule response' : 'Schedule request was rejected')
  }
})
