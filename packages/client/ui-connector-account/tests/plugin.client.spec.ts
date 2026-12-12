// @vitest-environment jsdom
import { Context } from '@hydraharness/cordis'
import { SlotRegistry } from '@hydraharness/harness-client-runtime/client'
import { LocaleRuntime } from '@hydraharness/harness-client-locale/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { waitFor } from '@testing-library/react'
import { apply, inject } from '../src/client/index.ts'
import * as hostPlugin from '../src/index.ts'
import type { AccountsInjected } from '../src/client/AccountsTab.tsx'

afterEach(() => { vi.unstubAllGlobals() })

function rpcId(init: RequestInit): string {
  if (typeof init.body !== 'string') throw new Error('Expected a JSON request')
  return (JSON.parse(init.body) as { rpcId: string }).rpcId
}

async function context(local: boolean) {
  const ctx = new Context()
  await ctx.plugin(SlotRegistry).await()
  ctx.provide('locale', new LocaleRuntime(ctx))
  ctx.provide('connection', { isLoopback: local } as never)
  const slots = ctx.get('slots') as SlotRegistry
  slots.register({ name: 'root', children: { 'settings.plugins.tab': { kind: 'list', scope: 'root' } } } as never, () => null)
  return { ctx, slots }
}

describe('connector tab registration', () => {
  it('mounts the Host projection and binds advertised account operations to the slot face', async () => {
    const snapshot = { id: 'vendor', packageName: '@acme/vendor', title: 'Vendor', hint: '', state: 'connected', operations: [{ id: 'check', label: 'Check' }] }
    let accounts: object[] = [snapshot]
    const send = vi.fn(async (url: URL, init: RequestInit) => {
      if (url.pathname.endsWith('/watch')) return new Response(null, { status: 404 })
      if (url.pathname.endsWith('/start')) accounts = [{ ...snapshot, active: { id: 'run', operation: 'check', phase: 'running', cancellable: true } }]
      if (url.pathname.endsWith('/cancel')) accounts = [snapshot]
      return Response.json({ type: 'server-response', rpcId: rpcId(init), result: { ok: true, value: { accounts } } })
    })
    vi.stubGlobal('fetch', send)
    const openExternal = vi.fn(async () => {})
    vi.stubGlobal('hydraDesktop', { openExternal })
    const { ctx, slots } = await context(true)
    await ctx.plugin(hostPlugin).await()
    const fiber = ctx.plugin({ inject, apply })
    await fiber.await()
    await waitFor(() => { expect(slots.entries('settings.plugins.tab')).toHaveLength(1) })
    const entry = slots.entries('settings.plugins.tab')[0]!
    expect((entry.options.label as () => string)()).toBe('Connector accounts')
    const face = entry.inject?.() as unknown as AccountsInjected
    expect(face.openExternal).toBe(openExternal)
    await face.refresh()
    face.setVisible(false)
    await face.start('vendor', 'check', false)
    await face.cancel('vendor', 'run')
    expect(send.mock.calls.map(([url]) => url.pathname)).toContain('/api/connectorAccounts/start')
    expect(send.mock.calls.map(([url]) => url.pathname)).toContain('/api/connectorAccounts/cancel')
    await ctx.fiber.dispose()
  })
  it('registers one account tab after discovery and withdraws on unload', async () => {
    let frames!: ReadableStreamDefaultController<Uint8Array>
    const cancelled = vi.fn()
    const stream = new ReadableStream<Uint8Array>({ start(controller) { frames = controller }, cancel: cancelled })
    const push = (accounts: object[]): void => { frames.enqueue(new TextEncoder().encode(JSON.stringify({ accounts }) + '\n')) }
    const view = { id: 'vendor', packageName: '@acme/vendor', title: 'Vendor', hint: '', state: 'unchecked', operations: [{ id: 'check', label: 'Check' }] }
    const send = vi.fn(async () => new Response(stream, { headers: { 'content-type': 'application/x-ndjson' } }))
    vi.stubGlobal('fetch', send)
    const { ctx, slots } = await context(true)
    const plugin = ctx.plugin({ inject, apply })
    await plugin.await()
    push([])
    await Promise.resolve()
    expect(slots.entries('settings.plugins.tab')).toHaveLength(0)
    push([view])
    await waitFor(() => { expect(slots.entries('settings.plugins.tab')).toHaveLength(1) })
    expect(slots.entries('settings.plugins.tab')[0]?.options.id).toBe('connector-accounts')
    expect(send).toHaveBeenCalledOnce()
    push([])
    await waitFor(() => { expect(slots.entries('settings.plugins.tab')).toHaveLength(0) })
    push([view])
    await waitFor(() => { expect(slots.entries('settings.plugins.tab')).toHaveLength(1) })
    await plugin.dispose()
    await waitFor(() => { expect(cancelled).toHaveBeenCalledOnce() })
    expect(slots.entries('settings.plugins.tab')).toHaveLength(0)
    await ctx.fiber.dispose()
  })

  it('leaves an empty account roster and remote connection without controls', async () => {
    const send = vi.fn(async () => new Response('{"accounts":[]}\n', { headers: { 'content-type': 'application/x-ndjson' } }))
    vi.stubGlobal('fetch', send)
    const local = await context(true)
    await local.ctx.plugin({ inject, apply }).await()
    await new Promise(resolve => setTimeout(resolve, 10))
    expect(local.slots.entries('settings.plugins.tab')).toHaveLength(0)
    await local.ctx.fiber.dispose()
    send.mockClear()
    const remote = await context(false)
    await remote.ctx.plugin({ inject, apply }).await()
    expect(remote.slots.entries('settings.plugins.tab')).toHaveLength(0)
    expect(send).not.toHaveBeenCalled()
    await remote.ctx.fiber.dispose()
  })

  it('discovers the first MCP account through fallback polling after an edit races the initial read', async () => {
    let finishFirst!: () => void
    let reads = 0
    const send = vi.fn((url: URL, init: RequestInit): Promise<Response> => {
      if (url.pathname.endsWith('/watch')) return Promise.resolve(new Response(null, { status: 404 }))
      const id = rpcId(init)
      if (++reads === 1) return new Promise((resolve) => {
        finishFirst = () => { resolve(Response.json({ type: 'server-response', rpcId: id, result: { ok: true, value: { accounts: [] } } })) }
      })
      return Promise.resolve(Response.json({ type: 'server-response', rpcId: id, result: { ok: true, value: { accounts: [
        { id: 'mcp:work_docs', packageName: 'mcp:work_docs', title: 'work_docs', hint: '', state: 'signed-out', operations: [{ id: 'connect', label: 'Connect' }] },
      ] } } }))
    })
    vi.stubGlobal('fetch', send)
    const openExternal = vi.fn(async () => {})
    vi.stubGlobal('hydraOpenExternal', openExternal)
    const { ctx, slots } = await context(true)
    const plugin = ctx.plugin({ inject, apply })
    await plugin.await()
    await waitFor(() => { expect(finishFirst).toBeTypeOf('function') })
    expect(slots.entries('settings.plugins.tab')).toHaveLength(0)
    window.dispatchEvent(new Event('hydra:connector-accounts-changed'))
    finishFirst()
    await waitFor(() => { expect(slots.entries('settings.plugins.tab')).toHaveLength(1) })
    const face = slots.entries('settings.plugins.tab')[0]?.inject?.() as { openExternal?: (url: string) => Promise<void> }
    expect(face.openExternal).toBe(openExternal)
    expect(openExternal).not.toHaveBeenCalled()
    expect(send).toHaveBeenCalledTimes(3)
    await plugin.dispose()
    window.dispatchEvent(new Event('hydra:connector-accounts-changed'))
    await Promise.resolve()
    expect(send).toHaveBeenCalledTimes(3)
    expect(slots.entries('settings.plugins.tab')).toHaveLength(0)
    await ctx.fiber.dispose()
  })
})
