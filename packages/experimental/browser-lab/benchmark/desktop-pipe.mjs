/** Connects a trusted BrowserGym evaluator to the tab shown in the Desktop shell. */

import { timingSafeEqual } from 'node:crypto'
import { createServer } from 'node:net'

const MAX_BYTES = 48 * 1024

/** Start the lab-only private pipe.
 * @param options - Desktop browser supervisor and owned fixture identity.
 * @returns handle that closes the pipe and detaches its peers.
 */
export async function startBenchmarkPipe({ browser, hostOrigin, fixtureOrigin, finish }) {
  const pipe = process.env.HYDRA_CEF_LAB_PIPE
  const token = process.env.HYDRA_CEF_LAB_PIPE_TOKEN
  if (!/^\\\\\.\\pipe\\hydra-browser-lab-[\da-f]{32}$/u.test(pipe ?? '') || !/^[\da-f]{64}$/u.test(token ?? '')) {
    throw new Error('BrowserGym requires an owned Windows pipe and launch token')
  }
  const clients = new Set()
  const secret = Buffer.from(token)
  const server = createServer(socket => {
    if (clients.size >= 2) { socket.destroy(); return }
    clients.add(socket)
    socket.setTimeout(120_000, () => socket.destroy())
    socket.once('close', () => clients.delete(socket))
    socket.on('error', () => {})
    let buffer = Buffer.alloc(0)
    let active = false
    socket.on('data', (chunk) => {
      if (active || buffer.length + chunk.length > MAX_BYTES) { socket.destroy(); return }
      buffer = Buffer.concat([buffer, chunk])
      const end = buffer.indexOf(10)
      if (end < 0) return
      if (end !== buffer.length - 1) { socket.destroy(); return }
      active = true
      void Promise.resolve().then(() => evaluate(JSON.parse(buffer.toString('utf8').trim()))).then(value => {
        socket.end(`${JSON.stringify({ value })}\n`)
      }, error => { socket.end(`${JSON.stringify({ error: error.message })}\n`) })
    })
  })

  async function evaluate(frame) {
    const presented = typeof frame?.token === 'string' ? Buffer.from(frame.token) : Buffer.alloc(0)
    if (presented.length !== secret.length || !timingSafeEqual(presented, secret)) throw new Error('Invalid BrowserGym capability')
    if (frame.operation === 'host') return hostOrigin()
    if (frame.operation === 'finish') { setTimeout(finish, 100); return true }
    const url = typeof frame.url === 'string' ? URL.parse(frame.url) : null
    if (url?.origin !== fixtureOrigin) throw new Error('BrowserGym operation targets an unowned origin')
    if (process.env.HYDRA_CEF_LAB_LIFECYCLE_SMOKE === '1') {
      if (frame.operation === 'takeover') return await browser.fromRenderer('lab-stop')
      if (frame.operation === 'status') return await browser.fromRenderer('lab-status')
      if (frame.operation === 'crash' || frame.operation === 'worker-pid') return await browser.benchmark(frame.operation, {})
    }
    if (frame.operation === 'navigate') return await browser.fromRenderer('open-url', { url: url.href })
    if (frame.operation === 'surface') return await browser.benchmark('surface', {})
    if (frame.operation === 'viewport') return await browser.benchmark('viewport', { url: url.href, width: frame.width, height: frame.height })
    if (frame.operation === 'evaluate') return await browser.benchmark('evaluate', { url: url.href, source: frame.source })
    if (frame.operation === 'click' && typeof frame.name === 'string' && frame.name.length <= 240) {
      return await browser.benchmark('click', { name: frame.name })
    }
    throw new Error('Unsupported BrowserGym fixture operation')
  }

  await new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(pipe, () => { server.off('error', reject); resolve() })
  })
  return { close: () => new Promise(resolve => {
    for (const socket of clients) socket.destroy()
    server.close(resolve)
  }) }
}
