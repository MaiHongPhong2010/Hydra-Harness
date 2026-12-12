import { expect, it, vi } from 'vitest'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import { createController, createRequest } from '../src/client/api.ts'

const root = 'root' as SessionId
const value = (hasUsedModel = false) => ({ enabled: false, tasks: [], hasUsedModel })

it('stores capability metadata once without mirroring projection values', async () => {
  const send = vi.fn(async () => value(true))
  const controller = createController(root, send)
  expect(await controller.probe()).toBe(true)
  expect(controller.source.getSnapshot()).toEqual({ available: true, hasUsedModel: true })
  await controller.select(false)
  expect(send.mock.calls).toEqual([['get', { sessionId: root }], ['setEnabled', { sessionId: root, enabled: false }]])
  expect(Object.keys(controller.source.getSnapshot()).sort()).toEqual(['available', 'hasUsedModel'])
})

it('hides unsupported hosts and refuses malformed capability results', async () => {
  for (const send of [async () => { throw new Error('method-not-found') }, async () => ({ enabled: false, tasks: [] })]) {
    const controller = createController(root, send)
    expect(await controller.probe()).toBeNull()
    expect(controller.source.getSnapshot()).toEqual({ available: false, hasUsedModel: null })
  }
})

it('does not republish stale or disposed probe results', async () => {
  let resolve!: (value: unknown) => void
  const controller = createController(root, () => new Promise((done) => { resolve = done }))
  const pending = controller.probe()
  controller.dispose()
  resolve(value(true))
  await pending
  expect(controller.source.getSnapshot()).toEqual({ available: null, hasUsedModel: null })
})

it('uses the shared carrier and surfaces its rejected writes', async () => {
  const call = vi.fn(async () => ({ ok: true as const, value: value() }))
  const send = createRequest({ call })
  expect(await send('get', { sessionId: root })).toEqual(value())
  expect(call).toHaveBeenCalledWith('/api', 'agentTeams.get', { sessionId: root })
  const refused = createRequest({ call: async () => ({ ok: false, error: { code: 'bad-request', message: 'Team unavailable', details: { issues: [] } } }) })
  await expect(refused('setEnabled', { sessionId: root, enabled: true })).rejects.toThrow('Team unavailable')
})


it('ignores obsolete failures and mode acknowledgments after root disposal', async () => {
  const pending: { resolve: (value: unknown) => void; reject: (reason: unknown) => void }[] = []
  const controller = createController(root, () => new Promise((resolve, reject) => { pending.push({ resolve, reject }) }))
  const one = controller.probe(); const two = controller.probe()
  pending[1]?.resolve(value(true)); await two
  pending[0]?.reject(new Error('obsolete read')); await one
  expect(controller.source.getSnapshot()).toEqual({ available: true, hasUsedModel: true })
  const saving = controller.select(false)
  controller.dispose()
  pending[2]?.resolve(value(false)); await saving
  expect(controller.source.getSnapshot()).toEqual({ available: true, hasUsedModel: true })
})
