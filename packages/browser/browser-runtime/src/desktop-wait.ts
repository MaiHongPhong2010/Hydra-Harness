/** Cancellable waits that keep the Desktop event thread free for takeover. */
import { setTimeout } from 'node:timers/promises'
import type { BrowserAction, BrowserState } from '@hydraharness/harness-browser'
import type { BrowserChild } from './child.ts'

const PAGE_POLL_MS = 200

/**
 * Read a Windows Browser snapshot after native document loading settles.
 * @param child - owning Desktop connection.
 * @param args - validated snapshot options with readiness requested.
 * @param timeoutMs - configured readiness deadline in milliseconds.
 * @param signal - cancels the read or retry delay.
 * @param checkPermission - checks current Browser settings before every retry.
 * @returns the settled snapshot or transient metadata when the deadline expires.
 */
export async function readReadyDesktopState(
  child: BrowserChild,
  args: Record<string, unknown>,
  timeoutMs: number,
  signal: AbortSignal | undefined,
  checkPermission: () => void,
): Promise<BrowserState> {
  const deadline = performance.now() + timeoutMs
  let tabId = args.tabId
  while (true) {
    signal?.throwIfAborted()
    checkPermission()
    const { documentPending, ...state } = await child.call('get_browser_state', {
      ...args, ...tabId === undefined ? {} : { tabId },
    }, signal) as BrowserState & { documentPending?: boolean }
    if (tabId !== undefined && state.tabId !== tabId) throw new Error('Agent Browser tab has closed')
    const remaining = deadline - performance.now()
    if (documentPending !== true || remaining <= 0) return state
    if (!Number.isSafeInteger(state.tabId) || state.tabId < 1) throw new Error('Agent Browser tab has closed')
    tabId = state.tabId
    await setTimeout(Math.min(PAGE_POLL_MS, remaining), undefined, { signal })
    if (performance.now() >= deadline) {
      signal?.throwIfAborted()
      checkPermission()
      return state
    }
  }
}

/**
 * Poll only the captured Agent tab; each read rechecks native ownership and takeover.
 * @param child - owning Desktop connection.
 * @param action - bounded time and optional page-text predicates.
 * @param signal - cancels the delay and any page read.
 * @param checkPermission - checks current Browser settings before every read.
 * @returns the captured tab and a success or timeout report.
 */
export async function waitForDesktopPage(
  child: BrowserChild,
  action: Extract<BrowserAction, { method: 'wait' | 'wait_for' }>,
  signal: AbortSignal | undefined,
  checkPermission: () => void,
): Promise<{ tabId: number; action: { success: boolean; message: string } }> {
  if (!Number.isFinite(action.seconds) || action.seconds <= 0 || action.seconds > 10) {
    throw new Error('wait time must be greater than zero and at most 10 seconds')
  }
  const text = action.method === 'wait_for' ? action.text : undefined
  const textGone = action.method === 'wait_for' ? action.textGone : undefined
  const hasText = text !== undefined || textGone !== undefined
  checkPermission()
  const identity = await child.call('get_page_identity', {
    ...action.tabId === undefined ? {} : { tabId: action.tabId },
  }, signal) as { tabId?: unknown }
  if (!Number.isSafeInteger(identity.tabId) || Number(identity.tabId) < 1) throw new Error('Agent Browser tab has closed')
  const tabId = Number(identity.tabId)
  const deadline = performance.now() + action.seconds * 1000
  while (true) {
    signal?.throwIfAborted()
    checkPermission()
    const state = await child.call('get_browser_state', { tabId, metadataOnly: !hasText }, signal) as BrowserState
    if (state.tabId !== tabId) throw new Error('Agent Browser tab has closed')
    const content = `${state.header}\n${state.content}\n${state.footer}`
    const ready = state.settled && (text === undefined || content.includes(text))
      && (textGone === undefined || !content.includes(textGone))
    const remaining = deadline - performance.now()
    if (ready && (hasText || remaining <= 0)) return { tabId, action: { success: true, message: 'Wait completed' } }
    if (remaining <= 0) return { tabId, action: { success: false, message: 'Timed out waiting for the page condition. Observe the page again.' } }
    // Limit native observation traffic to five reads per second.
    await setTimeout(Math.min(PAGE_POLL_MS, remaining), undefined, { signal })
  }
}
