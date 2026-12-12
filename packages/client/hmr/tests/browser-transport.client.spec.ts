/** Native event delivery shares the HMR lifetime and preserves ordinary SSE boot. */
import { Context } from '@hydraharness/cordis'
import type { Loader } from '@hydraharness/cordis-plugin-loader'
import type { ClientModuleSystem } from '@hydraharness/harness-client-modules/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { apply } from '../src/client/index.ts'

class Socket {
  static opened: Socket[] = []
  onmessage: ((event: MessageEvent<unknown>) => void) | null = null
  onclose: (() => void) | null = null
  closed = false

  constructor(readonly url: URL) { Socket.opened.push(this) }
  message(frame: unknown): void { this.onmessage?.({ data: JSON.stringify(frame) } as MessageEvent<unknown>) }
  close(): void { this.closed = true; this.onclose?.() }
}

class Source {
  static opened: Source[] = []
  listener: ((event: MessageEvent<string>) => void) | undefined
  closed = false

  constructor(readonly url: string) { Source.opened.push(this) }
  addEventListener(_name: string, listener: (event: MessageEvent<string>) => void): void { this.listener = listener }
  close(): void { this.closed = true }
}

async function mount() {
  const updateGraph = vi.fn((graph: unknown) => graph)
  const modules = {
    manifest: { plugins: [], modules: [] },
    updateGraph,
  } as unknown as ClientModuleSystem
  const loader = { entries: () => [] } as unknown as Loader
  const ctx = new Context()
  ctx.provide('modules', modules)
  ctx.provide('loader', loader)
  const fiber = ctx.plugin({ apply })
  await fiber.await()
  return { updateGraph, dispose: async () => { await fiber.dispose(); await fiber.await() } }
}

interface Version {
  id: string
  rev: string
  url: string
}

interface FixtureEntry {
  options: { name: string }
  fiber: { runtime: { callback: () => void }; await: () => Promise<void> } | undefined
  ctx: { registry: { delete: ReturnType<typeof vi.fn> } }
  update: ReturnType<typeof vi.fn<(options: { disabled: boolean | null }) => Promise<void>>>
  refresh: ReturnType<typeof vi.fn<() => Promise<void>>>
}

function version(id: string, rev: string): Version {
  return { id, rev, url: `/plugins/${id}/client.js?rev=${rev}` }
}

async function mountVersions(initial: Version[]) {
  const entries = new Map<string, FixtureEntry>()
  const freshFiber = () => ({ runtime: { callback: () => {} }, await: async () => {} })
  const create = (id: string) => {
    const entry: FixtureEntry = {
      options: { name: id }, fiber: freshFiber(),
      ctx: { registry: { delete: vi.fn() } },
      update: vi.fn<(options: { disabled: boolean | null }) => Promise<void>>(),
      refresh: vi.fn<() => Promise<void>>(),
    }
    entry.update.mockImplementation(async ({ disabled }: { disabled: boolean | null }) => {
      entry.fiber = disabled ? undefined : freshFiber()
    })
    entry.refresh.mockImplementation(async () => { entry.fiber = freshFiber() })
    entries.set(id, entry)
    return entry
  }
  initial.forEach(row => create(row.id))
  const manifest = { modules: initial, plugins: initial.map(row => ({ id: row.id })) }
  const updateGraph = vi.fn((graph: { entries: Version[] }) => {
    Object.assign(manifest, { modules: graph.entries, plugins: graph.entries.map(row => ({ id: row.id })) })
    return manifest
  })
  const prefetch = vi.fn(async (_id: string) => {})
  const invalidate = vi.fn()
  const modules = { manifest, updateGraph, prefetch, invalidate } as unknown as ClientModuleSystem
  const loader = {
    entries: () => entries.values(),
    create: vi.fn(async ({ name }: { name: string }) => { create(name) }),
  }
  const ctx = new Context()
  ctx.provide('modules', modules)
  ctx.provide('loader', loader as unknown as Loader)
  const fiber = ctx.plugin({ apply })
  await fiber.await()
  return { entries, prefetch, invalidate, loader, dispose: async () => { await fiber.dispose(); await fiber.await() } }
}

beforeEach(() => {
  vi.useFakeTimers()
  Socket.opened = []
  Source.opened = []
  vi.stubGlobal('WebSocket', Socket)
  vi.stubGlobal('EventSource', Source)
  vi.stubGlobal('location', { href: 'http://127.0.0.1:54321/' })
})

afterEach(() => {
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

describe('browser HMR transport', () => {
  it('uses native WebSocket frames and disposes the active socket', async () => {
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    const mounted = await mount()
    expect(Source.opened).toHaveLength(0)
    expect(Socket.opened.map(socket => socket.url.href)).toEqual(['ws://127.0.0.1:54321/plugins/events'])
    const graph = { plugins: [], rev: 'current' }
    Socket.opened[0]!.message({ type: 'graph', graph })
    await vi.advanceTimersByTimeAsync(0)
    expect(mounted.updateGraph).toHaveBeenCalledExactlyOnceWith(graph)
    await mounted.dispose()
    expect(Socket.opened[0]!.closed).toBe(true)
    Socket.opened[0]!.message({ type: 'graph', graph: { plugins: [], rev: 'late' } })
    await vi.advanceTimersByTimeAsync(10_000)
    expect(mounted.updateGraph).toHaveBeenCalledTimes(1)
    expect(Socket.opened).toHaveLength(1)
  })

  it('reconnects with bounded delays and cancels a scheduled reconnect on unload', async () => {
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    const mounted = await mount()
    Socket.opened[0]!.close()
    await vi.advanceTimersByTimeAsync(499)
    expect(Socket.opened).toHaveLength(1)
    await vi.advanceTimersByTimeAsync(1)
    expect(Socket.opened).toHaveLength(2)
    Socket.opened[1]!.close()
    await vi.advanceTimersByTimeAsync(999)
    expect(Socket.opened).toHaveLength(2)
    await vi.advanceTimersByTimeAsync(1)
    expect(Socket.opened).toHaveLength(3)
    for (const delay of [2000, 4000, 5000, 5000]) {
      const count = Socket.opened.length
      Socket.opened[count - 1]!.close()
      await vi.advanceTimersByTimeAsync(delay - 1)
      expect(Socket.opened).toHaveLength(count)
      await vi.advanceTimersByTimeAsync(1)
      expect(Socket.opened).toHaveLength(count + 1)
    }
    Socket.opened.at(-1)!.message({ type: 'graph', graph: { plugins: [], rev: 'restored' } })
    await vi.advanceTimersByTimeAsync(0)
    const restoredCount = Socket.opened.length
    Socket.opened.at(-1)!.close()
    await vi.advanceTimersByTimeAsync(500)
    expect(Socket.opened).toHaveLength(restoredCount + 1)
    Socket.opened.at(-1)!.close()
    await mounted.dispose()
    await vi.advanceTimersByTimeAsync(20_000)
    expect(Socket.opened).toHaveLength(restoredCount + 1)
    expect(Source.opened).toHaveLength(0)
  })

  it('keeps EventSource delivery for the Node boot graph', async () => {
    vi.stubGlobal('__HYDRA_BOOT__', { rev: 'node', entries: [] })
    const mounted = await mount()
    expect(Socket.opened).toHaveLength(0)
    expect(Source.opened[0]!.url).toBe('/plugins/events')
    const graph = { plugins: [], rev: 'node-updated' }
    Source.opened[0]!.listener?.({ data: JSON.stringify({ type: 'graph', graph }) } as MessageEvent<string>)
    await vi.advanceTimersByTimeAsync(0)
    expect(mounted.updateGraph).toHaveBeenCalledExactlyOnceWith(graph)
    await mounted.dispose()
    expect(Source.opened[0]!.closed).toBe(true)
  })

  it('retries failed socket construction and selects secure sockets for HTTPS', async () => {
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    vi.stubGlobal('location', { href: 'https://localhost:54321/' })
    const create = vi.fn().mockImplementationOnce(function () { throw new Error('temporary setup failure') })
      .mockImplementation(function (this: Socket, url: URL) { return new Socket(url) })
    vi.stubGlobal('WebSocket', create)
    const mounted = await mount()
    expect(Socket.opened).toHaveLength(0)
    await vi.advanceTimersByTimeAsync(500)
    expect(Socket.opened[0]!.url.href).toBe('wss://localhost:54321/plugins/events')
    await mounted.dispose()
  })

  it('loads changed retained versions once across native snapshots, reconnect and adjacent hints', async () => {
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    vi.stubGlobal('document', { querySelectorAll: () => [] })
    const first = version('@fixture/widget', 'first')
    const mounted = await mountVersions([first])
    const entry = mounted.entries.get(first.id)!
    const send = (row: Version) => { Socket.opened.at(-1)!.message({ type: 'graph', graph: { entries: [row] } }) }
    const next = version(first.id, 'second')
    send(next)
    Socket.opened.at(-1)!.message({ type: 'rebuilt', id: first.id, rev: next.rev })
    send(next)
    await vi.advanceTimersByTimeAsync(0)
    expect(entry.refresh).toHaveBeenCalledTimes(1)
    expect(entry.ctx.registry.delete).toHaveBeenCalledTimes(1)
    expect(mounted.invalidate).toHaveBeenCalledExactlyOnceWith(first.id)
    Socket.opened.at(-1)!.close()
    await vi.advanceTimersByTimeAsync(500)
    send(version(first.id, 'third'))
    await vi.advanceTimersByTimeAsync(0)
    expect(entry.refresh).toHaveBeenCalledTimes(2)
    send({ ...version(first.id, 'third'), url: '/plugins/relocated/client.js?rev=third' })
    await vi.advanceTimersByTimeAsync(0)
    expect(entry.refresh).toHaveBeenCalledTimes(3)
    expect(mounted.loader.create).not.toHaveBeenCalled()
    await mounted.dispose()
  })

  it('invalidates a removed plugin before activating its newer returning version', async () => {
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    const first = version('@fixture/optional', 'first')
    const mounted = await mountVersions([first])
    const entry = mounted.entries.get(first.id)!
    Socket.opened[0]!.message({ type: 'graph', graph: { entries: [] } })
    Socket.opened[0]!.message({ type: 'graph', graph: { entries: [version(first.id, 'second')] } })
    Socket.opened[0]!.message({ type: 'rebuilt', id: first.id, rev: 'second' })
    await vi.advanceTimersByTimeAsync(0)
    expect(entry.update.mock.calls).toEqual([[{ disabled: true }], [{ disabled: null }]])
    expect(mounted.invalidate).toHaveBeenCalledExactlyOnceWith(first.id)
    expect(mounted.prefetch).toHaveBeenCalledExactlyOnceWith(first.id)
    expect(mounted.invalidate.mock.invocationCallOrder[0]).toBeLessThan(mounted.prefetch.mock.invocationCallOrder[0]!)
    expect(entry.refresh).not.toHaveBeenCalled()
    await mounted.dispose()
  })

  it.each([true, false])('cleans removed Creator modules only on native graphs: %s', async (native) => {
    vi.stubGlobal('__HYDRA_BOOT__', native ? { pluginEventsTransport: 'websocket' } : { rev: 'node', entries: [] })
    const creator = version('@dsh-local/optional', 'reviewed')
    const packaged = version('@hydraharness/harness-client-optional', 'first')
    const retained = version('@hydraharness/harness-client-retained', 'first')
    const styles = [creator, packaged].map(row => ({ getAttribute: () => row.id, remove: vi.fn() }))
    vi.stubGlobal('document', { querySelectorAll: () => styles })
    const mounted = await mountVersions([creator, packaged, retained])
    const entry = mounted.entries.get(creator.id)!
    let finishDispose: (() => void) | undefined
    entry.update.mockImplementationOnce(() => new Promise<void>((resolve) => { finishDispose = resolve }))
    const send = (entries: Version[]) => {
      const frame = { type: 'graph', graph: { entries } }
      if (native) Socket.opened[0]!.message(frame)
      else Source.opened[0]!.listener?.({ data: JSON.stringify(frame) } as MessageEvent<string>)
    }
    send([retained])
    await vi.advanceTimersByTimeAsync(0)
    expect(finishDispose).toBeDefined()
    expect(mounted.invalidate).not.toHaveBeenCalled()
    expect(styles[0]!.remove).not.toHaveBeenCalled()
    finishDispose!()
    await vi.advanceTimersByTimeAsync(0)
    if (native) {
      expect(mounted.invalidate).toHaveBeenCalledExactlyOnceWith(creator.id)
      expect(styles[0]!.remove).toHaveBeenCalledTimes(1)
    } else {
      expect(mounted.invalidate).not.toHaveBeenCalled()
      expect(styles[0]!.remove).not.toHaveBeenCalled()
    }
    expect(styles[1]!.remove).not.toHaveBeenCalled()
    expect(mounted.entries.get(packaged.id)!.update).toHaveBeenCalledExactlyOnceWith({ disabled: true })
    expect(mounted.entries.get(retained.id)!.update).not.toHaveBeenCalled()
    expect(mounted.prefetch).not.toHaveBeenCalled()
    send([retained, creator])
    send([retained, creator])
    await vi.advanceTimersByTimeAsync(0)
    expect(mounted.prefetch).toHaveBeenCalledExactlyOnceWith(creator.id)
    expect(entry.update.mock.calls).toEqual([[{ disabled: true }], [{ disabled: null }]])
    expect(entry.refresh).not.toHaveBeenCalled()
    expect(mounted.loader.create).not.toHaveBeenCalled()
    await mounted.dispose()
  })

  it('retries a failed native reload on a later current snapshot', async () => {
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    vi.stubGlobal('document', { querySelectorAll: () => [] })
    const first = version('@fixture/retry', 'first')
    const mounted = await mountVersions([first])
    const entry = mounted.entries.get(first.id)!
    mounted.prefetch.mockRejectedValueOnce(new Error('temporary bundle failure'))
    const frame = { type: 'graph', graph: { entries: [version(first.id, 'second')] } }
    Socket.opened[0]!.message(frame)
    await vi.advanceTimersByTimeAsync(0)
    expect(entry.refresh).not.toHaveBeenCalled()
    Socket.opened[0]!.message(frame)
    await vi.advanceTimersByTimeAsync(0)
    expect(mounted.prefetch).toHaveBeenCalledTimes(2)
    expect(entry.refresh).toHaveBeenCalledTimes(1)
    await mounted.dispose()
  })

  it('keeps explicit Node rebuild hints effective when graph revisions are unchanged', async () => {
    vi.stubGlobal('__HYDRA_BOOT__', { rev: 'node', entries: [] })
    vi.stubGlobal('document', { querySelectorAll: () => [] })
    const first = version('@fixture/node', 'first')
    const mounted = await mountVersions([first])
    Source.opened[0]!.listener?.({ data: JSON.stringify({ type: 'graph', graph: { entries: [version(first.id, 'second')] } }) } as MessageEvent<string>)
    await vi.advanceTimersByTimeAsync(0)
    expect(mounted.entries.get(first.id)!.refresh).not.toHaveBeenCalled()
    Source.opened[0]!.listener?.({ data: JSON.stringify({ type: 'rebuilt', id: first.id, rev: 'second' }) } as MessageEvent<string>)
    await vi.advanceTimersByTimeAsync(0)
    expect(mounted.entries.get(first.id)!.refresh).toHaveBeenCalledTimes(1)
    await mounted.dispose()
  })

  it('keeps the native module-table bootstrap until a new page while updating ordinary runtime plugins', async () => {
    vi.stubGlobal('__HYDRA_BOOT__', { pluginEventsTransport: 'websocket' })
    vi.stubGlobal('document', { querySelectorAll: () => [] })
    const bootstrap = version('@hydraharness/harness-client-modules', 'first')
    const runtime = version('@hydraharness/harness-client-runtime', 'first')
    const mounted = await mountVersions([bootstrap, runtime])
    const next = [version(bootstrap.id, 'second'), version(runtime.id, 'second')]
    Socket.opened[0]!.message({ type: 'graph', graph: { entries: next } })
    Socket.opened[0]!.message({ type: 'rebuilt', id: bootstrap.id, rev: 'second' })
    Socket.opened[0]!.message({ type: 'rebuilt', id: runtime.id, rev: 'second' })
    Socket.opened[0]!.message({ type: 'graph', graph: { entries: next } })
    await vi.advanceTimersByTimeAsync(0)
    expect(mounted.entries.get(bootstrap.id)!.refresh).not.toHaveBeenCalled()
    expect(mounted.invalidate).not.toHaveBeenCalledWith(bootstrap.id)
    expect(mounted.prefetch).not.toHaveBeenCalledWith(bootstrap.id)
    expect(mounted.entries.get(runtime.id)!.refresh).toHaveBeenCalledTimes(1)
    expect(mounted.invalidate).toHaveBeenCalledExactlyOnceWith(runtime.id)
    await mounted.dispose()
  })
})
