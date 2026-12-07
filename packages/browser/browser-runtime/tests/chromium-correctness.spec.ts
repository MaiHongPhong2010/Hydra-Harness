/** Standalone Browser operations against the installed, unmodified Chromium binary. */
import { createServer, type Server } from 'node:http'
import type { AddressInfo } from 'node:net'
import { tmpdir } from 'node:os'
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest'
import type { BrowserScreenshot, BrowserState } from '@hydraharness/harness-browser'
import { launchChromium } from '../src/chromium.ts'
import type { BrowserChild } from '../src/child.ts'

describe('standalone Browser against real Chromium', () => {
  let server: Server
  let child: BrowserChild
  let origin: string
  const state = (tabId?: number) => child.call('get_browser_state', { tabId }) as Promise<BrowserState>

  beforeAll(async () => {
    server = createServer((_request, response) => {
      response.setHeader('content-type', 'text/html; charset=utf-8')
      response.end(`<!doctype html><title>Browser correctness</title>
        <label>Name<input id="name" aria-label="Name"></label>
        <input type="password" aria-label="Password"><input type="file" aria-label="File">
        <button onclick="document.querySelector('output').textContent='Saved '+document.querySelector('#name').value">Save</button>
        <button onclick="location.href='/next'">Next document</button><output>Ready</output>`)
    })
    await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve))
    origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`
    child = await launchChromium({
      userDataDir: tmpdir(), width: 1000, height: 720, show: false, startupTimeoutMs: 30_000,
      actionTimeoutMs: 10_000, readinessTimeoutMs: 10_000, experimentalScriptExecution: false,
    })
  }, 45_000)

  beforeEach(async () => { await child.call('open_new_tab', { url: origin }) }, 15_000)
  afterEach(async () => {
    for (const tab of (await state()).tabs) await child.call('close_tab', { tabId: tab.id })
  })

  afterAll(async () => {
    await child?.close()
    await new Promise<void>((resolve, reject) => {
      server.close((error) => {
        if (error) reject(error)
        else resolve()
      })
    })
  })

  it('fills and clicks the assigned tab while another user tab is active', async () => {
    const assigned = await state()
    await child.call('open_new_tab', { url: `${origin}/user` })
    const user = await state()
    expect(user.tabId).not.toBe(assigned.tabId)
    await child.call('input_text', { tabId: assigned.tabId, target: '#name', text: 'Hydra' })
    await child.call('click_element', { tabId: assigned.tabId, target: 'button:first-of-type' })
    const observed = await state(assigned.tabId)
    expect(observed.header).toContain('Saved Hydra')
    expect(observed.activeTabId).toBe(user.tabId)
    expect((await state(user.tabId)).header).toContain('Ready')
  }, 30_000)

  it('rejects document refs after navigation', async () => {
    const before = await state()
    const index = Number(/\[(\d+)\]<input> Name/u.exec(before.content)?.[1])
    expect(Number.isSafeInteger(index)).toBe(true)
    await child.call('navigate', { tabId: before.tabId, url: `${origin}/next` })
    await expect(child.call('input_text', { tabId: before.tabId, index, text: 'stale' }))
      .rejects.toThrow('current element')
  })

  it('blocks secret entry and file inputs through ordinary actions', async () => {
    const { tabId } = await state()
    await expect(child.call('input_text', { tabId, target: 'input[type=password]', text: 'secret' }))
      .rejects.toThrow('unavailable')
    await expect(child.call('click_element', { tabId, target: 'input[type=file]' }))
      .rejects.toThrow('unavailable')
  })

  it('captures the selected viewport and retires a closed tab', async () => {
    const { tabId } = await state()
    const capture = await child.call('browser_screenshot', { tabId }) as BrowserScreenshot
    expect(capture).toMatchObject({ tabId, width: 1000, height: 720, mode: 'viewport', mediaType: 'image/png' })
    expect(Buffer.from(capture.data, 'base64').readUInt32BE(16)).toBe(1000)
    await child.call('close_tab', { tabId })
    await expect(child.call('get_browser_state', { tabId })).rejects.toMatchObject({ code: 'BROWSER_GONE' })
  })

  it('rejects Host navigation before creating a tab', async () => {
    const isolated = await launchChromium({
      userDataDir: tmpdir(), width: 1000, height: 720, show: false, startupTimeoutMs: 30_000,
      actionTimeoutMs: 10_000, readinessTimeoutMs: 10_000, experimentalScriptExecution: false,
    }, (server.address() as AddressInfo).port)
    try {
      await expect(isolated.call('open_new_tab', { url: origin })).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
      expect((await isolated.call('get_browser_state', {}) as BrowserState).tabs).toEqual([])
    } finally {
      await isolated.close()
    }
  }, 45_000)
})
