/** Upload policy crosses the owned Browser connection before native file selection is available. */
import { EventEmitter } from 'node:events'
import { PassThrough } from 'node:stream'
import { afterEach, expect, it, vi } from 'vitest'
import { launchManagedBrowser, type BrowserChildProcess } from '../../../packages/browser/browser-runtime/src/child.ts'

class FixtureChild extends EventEmitter implements BrowserChildProcess {
  readonly stdin = new PassThrough()
  readonly stdout = new PassThrough()
  readonly stderr = new PassThrough()

  constructor() {
    super()
    this.stdin.on('finish', () => {
      this.stdout.end()
      this.stderr.end()
      this.emit('exit')
    })
  }

  kill(): void {
    this.emit('exit')
  }
}

afterEach(() => { vi.unstubAllEnvs() })

it.each(['allow', 'ask', 'block'] as const)('passes the Host Uploads policy %s to the Browser connection', async (uploadPolicy) => {
  vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
  const process = new FixtureChild()
  let settings: Record<string, unknown> | undefined
  const child = await launchManagedBrowser({
    userDataDir: '/tmp/hydra-upload-fixture',
    width: 600, height: 400, show: false,
    startupTimeoutMs: 1_000, actionTimeoutMs: 1_000, readinessTimeoutMs: 1_000,
    experimentalScriptExecution: false,
    uploadPolicy,
  }, (value) => {
    settings = value
    queueMicrotask(() => { process.stdout.write(JSON.stringify({ event: 'ready' }) + '\n') })
    return process
  })
  try {
    expect(settings).toMatchObject({ uploadPolicy })
  } finally {
    await child.close()
  }
})
