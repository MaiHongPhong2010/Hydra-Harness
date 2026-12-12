import { Context } from '@hydraharness/cordis'
import { afterEach, expect, it, vi } from 'vitest'
import * as plugin from '../src/client/index.ts'
import * as hostPlugin from '../src/index.ts'

afterEach(() => vi.unstubAllGlobals())

it('mounts the Host projection and reports current browser details through the client service', async () => {
  vi.stubGlobal('location', new URL('http://localhost:3080/'))
  const getClientInfo = vi.fn(() => ({ source: 'browser', platform: 'Linux', evidence: {}, missing: {} }))
  const methods: string[] = []
  vi.stubGlobal('fetch', vi.fn(async (url: URL) => {
    const method = url.pathname.split('/').at(-1)!
    methods.push(method)
    if (method === 'bind') return Response.json({ hostId: 'host', token: 'credential' })
    if (method === 'presence') return new Response('{"hostId":"host","recognition":null}\n')
    if (method === 'list') return Response.json({ hostId: 'host', currentDeviceId: null, devices: [], pollIntervalMs: 2000 })
    return new Response(null, { status: 204 })
  }))
  const ctx = new Context()
  await ctx.plugin(hostPlugin).await()
  expect(ctx.get('deviceHub')).toBeUndefined()
  ctx.provide('deviceInfo', { getClientInfo })
  const fiber = ctx.plugin(plugin)
  await fiber.await()
  await vi.waitFor(() => { expect(methods).toContain('reportBrowserDetails') })
  expect(getClientInfo).toHaveBeenCalledOnce()
  await ctx.fiber.dispose()
})

it('shares the root service with child scopes and removes it when the plugin unloads', async () => {
  vi.stubGlobal('location', undefined)
  const ctx = new Context()
  ctx.provide('deviceInfo', { getClientInfo: () => ({ source: 'browser', evidence: {}, missing: {} }) })
  const fiber = ctx.plugin(plugin)
  await fiber.await()
  const scoped = ctx.extend({})
  expect(scoped.deviceHub).toBe(ctx.deviceHub)
  expect(ctx.deviceHub.available).toBe(false)
  await fiber.dispose()
  expect(ctx.get('deviceHub')).toBeUndefined()
  await ctx.fiber.dispose()
})
