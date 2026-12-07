/** The Desktop launch identifier is exposed only through its canonical loopback route. */
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { request, type IncomingMessage, type RequestOptions } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { Context } from '@hydraharness/cordis'
import WebServer from '@hydraharness/harness-host-webserver'
import { afterEach, expect, it, vi } from 'vitest'
import * as WebApp from '../src/index.ts'

const resolveDistIndex = WebApp.internals.resolveDistIndex
const fixtures: { ctx: Context; root: string }[] = []
afterEach(async () => {
  for (const { ctx, root } of fixtures.splice(0)) {
    try { await ctx.fiber.dispose() } finally { await rm(root, { recursive: true, force: true }) }
  }
  WebApp.internals.resolveDistIndex = resolveDistIndex
  vi.unstubAllEnvs()
})

async function mount(host: '127.0.0.1' | '0.0.0.0' = '127.0.0.1') {
  const root = await mkdtemp(join(tmpdir(), 'hydra-desktop-instance-'))
  const ctx = new Context()
  fixtures.push({ ctx, root })
  const index = join(root, 'index.html')
  await writeFile(index, '<head></head><body>Hydra fixture</body>')
  WebApp.internals.resolveDistIndex = () => index
  await ctx.plugin(WebServer, { host, port: 0 })
  const fiber = await ctx.plugin(WebApp, { openBrowser: false, printUrl: false, surfaceContext: false, trustedHosts: [] })
  return { ctx, fiber, url: `http://127.0.0.1:${String(ctx.webServer.port)}/_hydra/desktop-instance` }
}

// Fetch normalizes Host; use node:http to send the literal rejected authority.
function rawRequest(url: string, options: RequestOptions): Promise<IncomingMessage> {
  return new Promise((resolve, reject) => {
    const pending = request(url, options, (response) => {
      response.resume()
      response.on('end', () => { resolve(response) })
      response.on('error', reject)
    })
    pending.on('error', reject)
    pending.end()
  })
}

it('serves an uncacheable identifier only for canonical GET and removes the route on disposal', async () => {
  const instance = 'a'.repeat(32)
  vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
  vi.stubEnv('HYDRA_RUST_DESKTOP_INSTANCE', instance)
  const { ctx, fiber, url } = await mount()
  expect(process.env.HYDRA_RUST_DESKTOP_INSTANCE).toBeUndefined()
  const accepted = await fetch(url)
  expect(accepted.status).toBe(204)
  expect(accepted.headers.get('Cache-Control')).toBe('no-store')
  expect(accepted.headers.get('X-Hydra-Desktop-Instance')).toBe(instance)
  for (const init of [{ method: 'POST' }, { headers: { Host: `localhost:${String(ctx.webServer.port)}` } }]) {
    const refused = await rawRequest(url, init)
    expect(refused.statusCode).toBe(404)
    expect(refused.headers['x-hydra-desktop-instance']).toBeUndefined()
  }
  await fiber.dispose()
  expect((await fetch(url)).status).toBe(404)
})

it.each([
  { desktop: '0', host: '127.0.0.1' as const, instance: 'a'.repeat(32) },
  { desktop: '1', host: '0.0.0.0' as const, instance: 'a'.repeat(32) },
  { desktop: '1', host: '127.0.0.1' as const, instance: undefined },
  { desktop: '1', host: '127.0.0.1' as const, instance: 'invalid' },
])('does not disclose a launch identifier for $desktop / $host / $instance', async ({ desktop, host, instance }) => {
  vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', desktop)
  vi.stubEnv('HYDRA_RUST_DESKTOP_INSTANCE', instance)
  const { url } = await mount(host)
  const response = await fetch(url)
  expect(response.headers.get('X-Hydra-Desktop-Instance')).toBeNull()
  expect(process.env.HYDRA_RUST_DESKTOP_INSTANCE).toBeUndefined()
  await response.text()
})
