import { afterEach, expect, it, vi } from 'vitest'
import { HarnessClient } from '../src/client.ts'
import { HydraHarness } from '../src/api.ts'
import type { HarnessNotification } from '../src/types.ts'

afterEach(() => { vi.restoreAllMocks() })

it('sends the optional zone verbatim and omits the field when not selected', async () => {
  const client = new HarnessClient({ command: process.execPath })
  const send = vi.spyOn(client, 'request').mockResolvedValue({ messageId: 'queued-message' })
  for (const timeZone of ['UTC', 'US/Eastern', undefined]) {
    const content = [{ type: 'text' as const, text: 'Review tomorrow' }]
    expect(await client.prompt('session-1', content, timeZone === undefined ? undefined : { timeZone })).toBe('queued-message')
    expect(send).toHaveBeenLastCalledWith('session/prompt', {
      sessionId: 'session-1', contentBlocks: content, ...(timeZone === undefined ? {} : { timeZone }),
    })
  }
})

it('forwards the high-level zone while preserving receipt-to-idle collection', async () => {
  const harness = new HydraHarness({ launch: { command: process.execPath } })
  vi.spyOn(harness, 'start').mockResolvedValue()
  const send = vi.spyOn(harness.client, 'request').mockResolvedValue({ messageId: 'queued-message' })
  const frames: HarnessNotification[] = [
    { method: 'session.event', params: { sessionId: 'session-1', event: { seq: 0, time: 0,
      type: 'agent/inbox/spliced', data: { target: 'next-turn', start: 0, inserted: [{ id: 'queued-message' }] } } } },
    { method: 'session.status', params: { sessionId: 'session-1', status: 'idle' } },
  ]
  const close = vi.fn()
  vi.spyOn(harness.client, 'subscribeSessionTree').mockReturnValue({
    async next() { const frame = frames.shift(); if (frame === undefined) throw new Error('no frame'); return frame },
    tryNext: () => undefined, close,
    async *[Symbol.asyncIterator]() { for (const frame of frames) yield frame },
  })
  const result = await harness.run('Review tomorrow', { sessionId: 'session-1', timeZone: 'Asia/Tokyo' })
  expect(send).toHaveBeenCalledWith('session/prompt', {
    sessionId: 'session-1', contentBlocks: [{ type: 'text', text: 'Review tomorrow' }], timeZone: 'Asia/Tokyo',
  })
  expect(result.sessionId).toBe('session-1')
  expect(result.notifications).toHaveLength(2)
  expect(result.finishReason).toBeNull()
  expect(close).toHaveBeenCalledOnce()
})
