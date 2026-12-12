import { afterEach, describe, expect, it, vi } from 'vitest'
import type { DeepSeekAccountNotification as Notice, DeepSeekAccountNotificationBatch as Batch } from '@hydraharness/harness-api-remotes/client'
import type { NotificationControllerOptions } from '../src/client/account-notices/controller.ts'
import { createNotificationController } from '../src/client/account-notices/controller.ts'

afterEach(() => { vi.useRealTimers() })
const notice = (id: string, fields: Partial<Notice> = {}): Notice => ({ id: id as Notice['id'], title: id, body: 'Body', createdAt: '2026-12-11T00:00:00Z', displayUntil: null, actions: [], ...fields })
function bench(read = vi.fn(async (): Promise<Batch | null> => ({ notifications: [], nextPollAfterSeconds: 2 }))) {
  const publish = vi.fn<NotificationControllerOptions['publish']>()
  const reportEvent = vi.fn(async (_id: Notice['id'], _event: Parameters<NotificationControllerOptions['reportEvent']>[1]) => true)
  const readContent = vi.fn(async (id: Notice['id'], locale: string) => notice(id, { title: locale }))
  const controller = createNotificationController({ read, publish, reportEvent, readContent, locale: 'en', pollIntervalMs: () => 500 })
  return { controller, publish, reportEvent, readContent, read }
}

describe('account notification lifecycle', () => {
  it('starts the next server delay only after the current read settles', async () => {
    vi.useFakeTimers()
    let resolve: (batch: Batch) => void = () => {}
    const b = bench(vi.fn(() => new Promise<Batch>((done) => { resolve = done })))
    b.controller.begin()
    await vi.advanceTimersByTimeAsync(5000)
    expect(b.read).toHaveBeenCalledOnce()
    resolve({ notifications: [], nextPollAfterSeconds: 2 })
    await vi.advanceTimersByTimeAsync(1999)
    expect(b.read).toHaveBeenCalledOnce()
    await vi.advanceTimersByTimeAsync(1)
    expect(b.read).toHaveBeenCalledTimes(2)
    b.controller.end()
  })

  it('reports display once, CTA independently, and explicit dismissal even when unacknowledged', async () => {
    const first = notice('a'), second = notice('b')
    const b = bench(vi.fn(async () => ({ notifications: [first, second], nextPollAfterSeconds: 2 })))
    b.reportEvent.mockResolvedValue(false)
    b.controller.begin()
    await Promise.resolve()
    b.controller.shown(first.id)
    b.controller.shown(first.id)
    b.controller.ctaClicked(first.id)
    expect(b.publish.mock.lastCall?.[0]).toEqual([first, second])
    b.controller.dismiss(first.id)
    expect(b.reportEvent.mock.calls.map(call => call.slice(0, 2))).toEqual([
      [first.id, 'displayed'], [first.id, 'cta_clicked'], [first.id, 'dismissed'],
    ])
    expect(b.publish.mock.lastCall?.[0]).toEqual([second])
    b.controller.end()
  })

  it('prunes expiry without reporting display or dismissal', async () => {
    vi.useFakeTimers()
    const first = notice('a', { displayUntil: new Date(Date.now() + 1000).toISOString() })
    const b = bench(vi.fn(async () => ({ notifications: [first], nextPollAfterSeconds: 10 })))
    b.controller.begin()
    await vi.advanceTimersByTimeAsync(1001)
    b.controller.shown(first.id)
    expect(b.publish.mock.lastCall?.[0]).toEqual([])
    expect(b.reportEvent).not.toHaveBeenCalled()
    b.controller.end()
  })

  it('retains a displayed foreground card while the server advances its unconsumed queue', async () => {
    const first = notice('a'), second = notice('b')
    const read = vi.fn(async () => ({ notifications: [first], nextPollAfterSeconds: 2 }))
    const b = bench(read)
    b.controller.begin()
    await Promise.resolve()
    b.controller.shown(first.id)
    read.mockResolvedValueOnce({ notifications: [second], nextPollAfterSeconds: 2 })
    await b.controller.refresh()
    expect(b.publish.mock.lastCall?.[0]).toEqual([first, second])
    b.controller.end()
  })

  it('changes localized copy without changing IDs, order, or display reporting', async () => {
    const first = notice('a'), second = notice('b')
    const b = bench(vi.fn(async () => ({ notifications: [first, second], nextPollAfterSeconds: 2 })))
    b.controller.begin()
    await Promise.resolve()
    b.controller.shown(first.id)
    await b.controller.setLocale('vi')
    expect(b.publish.mock.lastCall?.[0].map((item: Notice) => [item.id, item.title])).toEqual([['a', 'vi'], ['b', 'vi']])
    b.controller.shown(first.id)
    expect(b.reportEvent).toHaveBeenCalledTimes(1)
    b.controller.end()
  })

  it('ignores a read that finishes after sign-out and schedules no further work', async () => {
    vi.useFakeTimers()
    let resolve: (batch: Batch) => void = () => {}
    const b = bench(vi.fn(() => new Promise<Batch>((done) => { resolve = done })))
    b.controller.begin()
    b.controller.end()
    resolve({ notifications: [notice('late')], nextPollAfterSeconds: 1 })
    await vi.advanceTimersByTimeAsync(10000)
    expect(b.publish).not.toHaveBeenCalled()
    expect(b.read).toHaveBeenCalledOnce()
  })
})
