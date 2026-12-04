import { expect, it, vi } from 'vitest'
import { waitForDesktopPage } from '../../../packages/browser/browser-runtime/src/desktop-wait.ts'
import type { BrowserChild } from '../../../packages/browser/browser-runtime/src/child.ts'

function fixture(read: () => { settled: boolean; header?: string }) {
  const call = vi.fn(async (method: string) => method === 'get_page_identity' ? { tabId: 7 }
    : { tabId: 7, header: '', content: '', footer: '', ...read() })
  const child: BrowserChild = { call, close: async () => {}, closed: new Promise(() => {}) }
  return { call, child }
}

it('pins an implicit wait to the captured tab and requires both text predicates', async () => {
  let reads = 0
  const { child, call } = fixture(() => ({ settled: true, header: ++reads < 2 ? 'Pending' : 'Completed' }))
  const permission = vi.fn()
  const result = await waitForDesktopPage(child, { method: 'wait_for', seconds: 1, text: 'Completed', textGone: 'Pending' }, undefined, permission)
  expect(result).toEqual({ tabId: 7, action: { success: true, message: 'Wait completed' } })
  expect(call.mock.calls.slice(1)).toEqual([['get_browser_state', { tabId: 7, metadataOnly: false }, undefined], ['get_browser_state', { tabId: 7, metadataOnly: false }, undefined]])
  expect(permission).toHaveBeenCalledTimes(3)
})

it('reports timeout for loading pages and absent text', async () => {
  for (const settled of [true, false]) {
    const { child } = fixture(() => ({ settled, header: 'Pending' }))
    const result = await waitForDesktopPage(child, { method: 'wait_for', seconds: .01, text: 'Completed' }, undefined, () => {})
    expect(result.action.success).toBe(false)
    expect(result.action.message).toContain('Timed out')
  }
})

it('cancels a pending wait without issuing another native read', async () => {
  const { child, call } = fixture(() => ({ settled: true }))
  const controller = new AbortController()
  const result = waitForDesktopPage(child, { method: 'wait', seconds: 10, tabId: 7 }, controller.signal, () => {})
  await vi.waitFor(() => { expect(call).toHaveBeenCalledTimes(2) })
  controller.abort()
  await expect(result).rejects.toThrow()
  expect(call).toHaveBeenCalledTimes(2)
})

it('propagates takeover and changed permission instead of completing the wait', async () => {
  const { child, call } = fixture(() => ({ settled: false }))
  call.mockRejectedValueOnce(new Error('The user took over this Browser.'))
  await expect(waitForDesktopPage(child, { method: 'wait', seconds: 1 }, undefined, () => {})).rejects.toThrow('took over')
  const permission = vi.fn().mockImplementationOnce(() => {}).mockImplementation(() => { throw new Error('blocked') })
  await expect(waitForDesktopPage(child, { method: 'wait', seconds: 1 }, undefined, permission)).rejects.toThrow('blocked')
})
