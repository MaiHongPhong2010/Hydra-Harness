import { EventEmitter } from 'node:events'
import { spawn } from 'node:child_process'
import { createRequire } from 'node:module'
import { createInterface } from 'node:readline'
import { PassThrough } from 'node:stream'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { BrowserError, launchBrowser, resolveElectronPath } from '@hydraharness/harness-browser-electron'
import type { BrowserChild, BrowserChildProcess } from '@hydraharness/harness-browser-electron'
import { launchManagedBrowser } from '@hydraharness/harness-browser-runtime'

vi.mock('node:child_process', async importOriginal => ({
  ...await importOriginal<typeof import('node:child_process')>(), spawn: vi.fn(),
}))
vi.mock('node:module', async (importOriginal) => {
  const original = await importOriginal<typeof import('node:module')>()
  return { createRequire: vi.fn(original.createRequire) }
})
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllEnvs(); vi.useRealTimers() })

interface Request {
  id: number
  method: string
  args: Record<string, unknown>
}

/** Stand-in for the Electron child: real streams, scripted replies. */
class FakeElectron extends EventEmitter implements BrowserChildProcess {
  readonly stdin = new PassThrough()
  readonly stdout = new PassThrough()
  readonly stderr = new PassThrough()
  killed = false
  /** Exit when the parent closes stdin, as the real main process does. */
  exitOnStdinEnd = true

  private readonly arrived: Request[] = []
  private readonly waiting: ((request: Request) => void)[] = []

  constructor() {
    super()
    createInterface({ input: this.stdin }).on('line', (line: string) => {
      const request = JSON.parse(line) as Request
      const waiter = this.waiting.shift()
      if (waiter === undefined) this.arrived.push(request)
      else waiter(request)
    })
    this.stdin.on('finish', () => {
      if (this.exitOnStdinEnd) this.emit('exit')
    })
  }

  kill(): void {
    this.killed = true
    this.emit('exit')
  }

  /** Await the next request the parent sends. */
  next(): Promise<Request> {
    const queued = this.arrived.shift()
    if (queued !== undefined) return Promise.resolve(queued)
    return new Promise<Request>(resolve => this.waiting.push(resolve))
  }

  say(message: unknown): void {
    this.stdout.write(`${JSON.stringify(message)}\n`)
  }
}

/** Utility-process parent port used by the unified desktop shell. */
class FakeParentPort extends EventEmitter {
  readonly sent: unknown[] = []
  activeConnectionId?: string | undefined

  postMessage(message: unknown): void {
    this.sent.push(message)
    if (typeof message !== 'object' || message === null || !('type' in message) || !('connectionId' in message)) return
    const connectionId = message.connectionId as string
    if (message.type === 'hydra-browser-connect') {
      if (this.activeConnectionId !== undefined && this.activeConnectionId !== connectionId) {
        const previousId = this.activeConnectionId
        queueMicrotask(() => {
          this.emit('message', { data: { type: 'hydra-browser-close', connectionId: previousId } })
        })
      }
      this.activeConnectionId = connectionId
      queueMicrotask(() => {
        this.emit('message', { data: { type: 'hydra-browser-line', connectionId, line: JSON.stringify({ event: 'ready' }) } })
      })
    } else if (message.type === 'hydra-browser-disconnect') {
      if (this.activeConnectionId === connectionId) this.activeConnectionId = undefined
    } else if (message.type === 'hydra-browser-line' && 'line' in message && typeof message.line === 'string') {
      const request = JSON.parse(message.line) as Request
      queueMicrotask(() => {
        this.emit('message', {
          data: { type: 'hydra-browser-line', connectionId, line: JSON.stringify({ id: request.id, ok: true, result: request.args }) },
        })
      })
    }
  }
}

const options = (fake: FakeElectron, overrides: Record<string, unknown> = {}) => ({
  userDataDir: '/tmp/profile',
  width: 800,
  height: 600,
  show: false,
  startupTimeoutMs: 1_000,
  actionTimeoutMs: 1_000,
  readinessTimeoutMs: 750,
  experimentalScriptExecution: false,
  electronPath: '/fake/electron',
  spawnChild: () => fake,
  ...overrides,
})

/** Start a fake child that reports ready straight away. */
async function started(overrides: Record<string, unknown> = {}): Promise<{ fake: FakeElectron; child: BrowserChild }> {
  const fake = new FakeElectron()
  const launching = launchBrowser(options(fake, overrides))
  fake.say({ event: 'ready' })
  return { fake, child: await launching }
}

describe('launchBrowser startup', () => {
  it('cancels a home-page question and exits even while its startup deadline is paused', async () => {
    vi.useFakeTimers()
    try {
      const fake = new FakeElectron()
      const controller = new AbortController()
      const answer = Promise.withResolvers<'always'>()
      let questionSignal: AbortSignal | undefined
      const launching = launchBrowser(options(fake, {
        signal: controller.signal,
        onPermission: (_request: unknown, signal: AbortSignal) => {
          questionSignal = signal
          return answer.promise
        },
      }))
      const rejected = expect(launching).rejects.toThrow('stopped')
      fake.say({ event: 'browser:permission', id: 1, request: { kind: 'navigation', origin: 'https://example.test' } })
      await vi.advanceTimersByTimeAsync(10_000)
      expect(fake.killed).toBe(false)
      expect(questionSignal?.aborted).toBe(false)
      controller.abort(new Error('stopped'))
      await rejected
      expect(questionSignal?.aborted).toBe(true)
      expect(fake.stdin.writableEnded).toBe(true)
      answer.resolve('always')
      await vi.runAllTimersAsync()
    } finally { vi.useRealTimers() }
  })

  it('passes the window settings to the child and waits for its ready line', async () => {
    const fake = new FakeElectron()
    const seen: { command: string; args: string[] } = { command: '', args: [] }
    const launching = launchBrowser(options(fake, {
      homeUrl: 'https://example.test', persistSessionCookies: true,
      spawnChild: (command: string, args: string[]) => {
        seen.command = command
        seen.args = args
        return fake
      },
    }))
    // Electron writes its own noise to stdout before the app is up.
    fake.stdout.write('\r\n')
    fake.say({ event: 'ready' })
    await launching
    expect(seen.command).toBe('/fake/electron')
    expect(seen.args[0]).toMatch(/main\.cjs$/)
    expect(JSON.parse(seen.args[1] ?? '')).toEqual({
      userDataDir: '/tmp/profile',
      homeUrl: 'https://example.test', persistSessionCookies: true,
      width: 800,
      height: 600,
      show: false,
      readinessTimeoutMs: 750,
      experimentalScriptExecution: false,
    })
  })

  it('reports a launch failure with the child stderr when it never becomes ready', async () => {
    const fake = new FakeElectron()
    const launching = launchBrowser(options(fake, { startupTimeoutMs: 20 }))
    fake.stderr.write('libgbm.so.1: cannot open shared object file')
    await expect(launching).rejects.toMatchObject({ code: 'BROWSER_LAUNCH_FAILED' })
    await expect(launching).rejects.toThrow(/libgbm/)
    expect(fake.killed).toBe(true)
  })

  it('reports a launch failure when the child exits before it is ready', async () => {
    const fake = new FakeElectron()
    const launching = launchBrowser(options(fake))
    fake.emit('exit')
    await expect(launching).rejects.toMatchObject({ code: 'BROWSER_LAUNCH_FAILED' })
  })

  it('reports a launch failure when the process cannot be spawned at all', async () => {
    const fake = new FakeElectron()
    const launching = launchBrowser(options(fake))
    fake.emit('error', new Error('ENOENT'))
    await expect(launching).rejects.toMatchObject({ code: 'BROWSER_LAUNCH_FAILED' })
    await expect(launching).rejects.toThrow(/ENOENT/)
  })

  it('keeps only the first failure', async () => {
    const fake = new FakeElectron()
    const launching = launchBrowser(options(fake))
    fake.emit('error', new Error('first'))
    fake.emit('exit')
    await expect(launching).rejects.toThrow(/first/)
  })

  it('reuses the desktop utility-process bridge without spawning Electron', async () => {
    const port = new FakeParentPort()
    const previousBridge = process.env.HYDRA_DESKTOP_BROWSER_BRIDGE
    const previousPort = Object.getOwnPropertyDescriptor(process, 'parentPort')
    process.env.HYDRA_DESKTOP_BROWSER_BRIDGE = 'parent-port'
    Object.defineProperty(process, 'parentPort', { configurable: true, value: port })
    try {
      const fake = new FakeElectron()
      const child = await launchBrowser(options(fake, {
        spawnChild: undefined,
        electronPath: undefined,
      }))
      for (const message of [null, 'noise', {}, { connectionId: 'another' },
        { connectionId: port.activeConnectionId },
        { type: 'hydra-browser-error', connectionId: port.activeConnectionId },
        { type: 'hydra-browser-error', connectionId: port.activeConnectionId, error: 2 },
        { type: 'hydra-browser-error', connectionId: port.activeConnectionId, error: 'desktop stderr' },
        { type: 'hydra-browser-line', connectionId: port.activeConnectionId, line: '{}' },
      ]) port.emit('message', message)
      await expect(child.call('navigate', { url: 'https://example.test' }))
        .resolves.toEqual({ url: 'https://example.test' })
      await child.close()
      expect(port.sent).toEqual(expect.arrayContaining([
        expect.objectContaining({ type: 'hydra-browser-connect' }),
        expect.objectContaining({ type: 'hydra-browser-disconnect' }),
      ]))
    } finally {
      if (previousBridge === undefined) Reflect.deleteProperty(process.env, 'HYDRA_DESKTOP_BROWSER_BRIDGE')
      else process.env.HYDRA_DESKTOP_BROWSER_BRIDGE = previousBridge
      if (previousPort === undefined) Reflect.deleteProperty(process, 'parentPort')
      else Object.defineProperty(process, 'parentPort', previousPort)
    }
  })

  it('preempts earlier desktop browser connection when another agent connects', async () => {
    const port = new FakeParentPort()
    const previousBridge = process.env.HYDRA_DESKTOP_BROWSER_BRIDGE
    const previousPort = Object.getOwnPropertyDescriptor(process, 'parentPort')
    process.env.HYDRA_DESKTOP_BROWSER_BRIDGE = 'parent-port'
    Object.defineProperty(process, 'parentPort', { configurable: true, value: port })
    try {
      const fake = new FakeElectron()
      const firstChild = await launchBrowser(options(fake, {
        spawnChild: undefined,
        electronPath: undefined,
      }))
      await expect(firstChild.call('navigate', { url: 'https://first.test' }))
        .resolves.toEqual({ url: 'https://first.test' })

      const secondChild = await launchBrowser(options(fake, {
        spawnChild: undefined,
        electronPath: undefined,
      }))
      await expect(secondChild.call('navigate', { url: 'https://second.test' }))
        .resolves.toEqual({ url: 'https://second.test' })

      await expect(firstChild.closed).resolves.toBeUndefined()
      await secondChild.close()
    } finally {
      if (previousBridge === undefined) Reflect.deleteProperty(process.env, 'HYDRA_DESKTOP_BROWSER_BRIDGE')
      else process.env.HYDRA_DESKTOP_BROWSER_BRIDGE = previousBridge
      if (previousPort === undefined) Reflect.deleteProperty(process, 'parentPort')
      else Object.defineProperty(process, 'parentPort', previousPort)
    }
  })
})

describe('launchBrowser lifecycle edges', () => {
  it('resolves the separately installed Electron binary when no path was configured', async () => {
    const fake = new FakeElectron()
    const load = vi.fn(() => 'installed-electron')
    vi.mocked(createRequire).mockReturnValueOnce(load as unknown as NodeJS.Require)
    const spawnChild = vi.fn((_command: string, _args: string[]) => fake)
    const launching = launchBrowser(options(fake, { electronPath: undefined, spawnChild }))
    fake.say({ event: 'ready' })
    const child = await launching
    expect(load).toHaveBeenCalledWith('electron')
    expect(spawnChild.mock.calls[0]?.[0]).toBe('installed-electron')
    await child.close()
  })

  it('forwards the owner session through the runtime-selected desktop channel', async () => {
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'parent-port')
    const port = new FakeParentPort()
    const descriptor = Object.getOwnPropertyDescriptor(process, 'parentPort')
    Object.defineProperty(process, 'parentPort', { configurable: true, value: port })
    try {
      const child = await launchManagedBrowser(options(new FakeElectron(), { ownerSession: 'assigned-session' }))
      expect(port.sent[0]).toMatchObject({
        type: 'hydra-browser-connect', settings: { ownerSession: 'assigned-session' },
      })
      await child.close()
      expect(port.listenerCount('message')).toBe(0)
    } finally {
      if (descriptor === undefined) Reflect.deleteProperty(process, 'parentPort')
      else Object.defineProperty(process, 'parentPort', descriptor)
    }
  })

  it('requires a transport and supports an explicitly supplied managed child', async () => {
    const fake = new FakeElectron()
    const launching = launchManagedBrowser(options(fake))
    fake.say({ event: 'ready' })
    const child = await launching
    await child.close()
    await expect(launchManagedBrowser({ ...options(fake), spawnChild: undefined }))
      .rejects.toMatchObject({ code: 'BROWSER_UNAVAILABLE' })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'parent-port')
    await expect(launchManagedBrowser(options(fake), undefined, () => undefined))
      .rejects.toMatchObject({ code: 'BROWSER_LAUNCH_FAILED' })
  })

  it('uses the platform spawner for the configured legacy browser binary', async () => {
    const fake = new FakeElectron()
    vi.mocked(spawn).mockReturnValueOnce(fake as never)
    const executable = 'fixture-browser'
    const launching = launchBrowser(options(fake, { spawnChild: undefined, electronPath: executable }))
    fake.say({ event: 'ready' })
    const child = await launching
    expect(spawn).toHaveBeenCalledWith(executable, expect.any(Array))
    await child.close()
  })

  it('rejects a desktop bridge without a parent port', async () => {
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'parent-port')
    const descriptor = Object.getOwnPropertyDescriptor(process, 'parentPort')
    Object.defineProperty(process, 'parentPort', { configurable: true, value: undefined })
    try {
      await expect(launchBrowser(options(new FakeElectron()))).rejects.toThrow('desktop browser bridge is unavailable')
    } finally {
      if (descriptor === undefined) Reflect.deleteProperty(process, 'parentPort')
      else Object.defineProperty(process, 'parentPort', descriptor)
    }
  })

  it('disconnects a desktop bridge that never becomes ready', async () => {
    vi.useFakeTimers()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'parent-port')
    const port = new FakeParentPort()
    vi.spyOn(port, 'postMessage').mockImplementation((message) => { port.sent.push(message) })
    const descriptor = Object.getOwnPropertyDescriptor(process, 'parentPort')
    Object.defineProperty(process, 'parentPort', { configurable: true, value: port })
    try {
      const launching = launchBrowser(options(new FakeElectron()))
      const rejected = expect(launching).rejects.toMatchObject({ code: 'BROWSER_LAUNCH_FAILED' })
      await vi.advanceTimersByTimeAsync(1_000)
      await rejected
      expect(port.listenerCount('message')).toBe(0)
      expect(port.sent).toContainEqual(expect.objectContaining({ type: 'hydra-browser-disconnect' }))
    } finally {
      if (descriptor === undefined) Reflect.deleteProperty(process, 'parentPort')
      else Object.defineProperty(process, 'parentPort', descriptor)
    }
  })

  it('observes cancellation during process creation', async () => {
    const fake = new FakeElectron()
    const controller = new AbortController()
    await expect(launchBrowser(options(fake, { signal: controller.signal, spawnChild: () => {
      controller.abort(new Error('startup stopped'))
      return fake
    } }))).rejects.toThrow('startup stopped')
    expect(fake.stdin.writableEnded).toBe(true)
  })

  it('denies a rejected startup permission and resumes the startup deadline', async () => {
    vi.useFakeTimers()
    const fake = new FakeElectron()
    const launching = launchBrowser(options(fake, { onPermission: () => Promise.reject(new Error('unavailable')) }))
    const rejected = expect(launching).rejects.toMatchObject({ code: 'BROWSER_LAUNCH_FAILED' })
    fake.say({ event: 'browser:permission', id: 1, request: { kind: 'navigation', origin: 'https://example.test' } })
    expect((await fake.next()).args).toEqual({ id: 1 })
    await vi.advanceTimersByTimeAsync(1_000)
    await rejected
  })

  it('keeps deadlines paused until every permission is withdrawn', async () => {
    vi.useFakeTimers()
    const signals: AbortSignal[] = []
    const { fake, child } = await started({ onPermission: (_request: unknown, signal: AbortSignal) => {
      signals.push(signal)
      return new Promise(() => {})
    } })
    for (const id of [1, 2]) fake.say({ event: 'browser:permission', id, request: { kind: 'download', origin: 'https://example.test', filename: 'a.txt' } })
    const action = child.call('navigate', {})
    const rejected = expect(action).rejects.toMatchObject({ code: 'BROWSER_TIMEOUT' })
    const request = await fake.next()
    fake.say({ event: 'browser:permission-cancelled' })
    fake.say({ event: 'browser:permission-cancelled', id: 77 })
    fake.say({ event: 'browser:permission-cancelled', id: 1 })
    expect((await fake.next()).args).toEqual({ id: 1 })
    await vi.advanceTimersByTimeAsync(10_000)
    expect(signals.map(signal => signal.aborted)).toEqual([true, false])
    fake.say({ event: 'browser:permission-cancelled', id: 2 })
    expect((await fake.next()).args).toEqual({ id: 2 })
    await vi.advanceTimersByTimeAsync(1_000)
    expect(await fake.next()).toMatchObject({ method: 'cancel_browser_call', args: { id: request.id } })
    fake.say({ id: request.id, ok: false })
    await rejected
    await child.close()
  })

  it('aborts unanswered permissions when the process exits unexpectedly', async () => {
    const onPermission = vi.fn(() => new Promise(() => {}))
    const { fake, child } = await started({ onPermission })
    fake.say({ event: 'browser:permission', id: 1, request: { kind: 'media', origin: 'https://example.test' } })
    await vi.waitFor(() => { expect(onPermission).toHaveBeenCalledOnce() })
    fake.emit('exit')
    await child.closed
  })

  it.each([{}, { id: 1 }, { id: 1, tabId: 'x' }, { id: 1, tabId: 1.1 }, { id: 1, tabId: 1 }])(
    'rejects an unavailable or malformed PageAgent request %j', async (request) => {
      const { fake, child } = await started()
      fake.say({ event: 'page-agent:llm', ...request })
      expect((await fake.next()).args).toMatchObject({ ok: false, error: 'PageAgent model bridge is unavailable' })
      await child.close()
    },
  )

  it.each([new Error('model failed'), 'model failed'])('reports PageAgent rejection %s', async (error) => {
    // oxlint-disable-next-line typescript/prefer-promise-reject-errors -- External bridge callbacks can reject with non-Error payloads.
    const { fake, child } = await started({ onPageAgentLlm: () => Promise.reject(error) })
    fake.say({ event: 'page-agent:llm', id: 1, tabId: 1 })
    expect((await fake.next()).args).toEqual({ callId: 1, ok: false, error: 'model failed' })
    await child.close()
  })

  it('discards a model response after the child exits', async () => {
    const response = Promise.withResolvers<unknown>()
    const { fake, child } = await started({ onPageAgentLlm: () => response.promise })
    fake.say({ event: 'page-agent:llm', id: 1, tabId: 1 })
    await child.close()
    const write = vi.spyOn(fake.stdin, 'write')
    response.resolve({ choices: [] })
    await Promise.resolve()
    expect(write).not.toHaveBeenCalled()
  })

  it.each([true, false])('settles a cancelled action after native completion=%s', async (reply) => {
    vi.useFakeTimers()
    const { fake, child } = await started()
    const controller = new AbortController()
    const action = child.call('navigate', {}, controller.signal)
    const rejected = expect(action).rejects.toThrow('browser action cancelled')
    const request = await fake.next()
    controller.abort('stopped')
    expect((await fake.next()).method).toBe('cancel_browser_call')
    if (reply) fake.say({ id: request.id, ok: true, result: 'late result' })
    else await vi.advanceTimersByTimeAsync(1_000)
    await rejected
    await child.close()
  })

  it('ignores a second cancellation after the action deadline', async () => {
    vi.useFakeTimers()
    const { fake, child } = await started()
    const controller = new AbortController()
    const action = child.call('navigate', {}, controller.signal)
    const rejected = expect(action).rejects.toMatchObject({ code: 'BROWSER_TIMEOUT' })
    const request = await fake.next()
    await vi.advanceTimersByTimeAsync(1_000)
    expect((await fake.next()).method).toBe('cancel_browser_call')
    controller.abort()
    fake.say({ id: request.id, ok: false })
    await rejected
    await child.close()
  })
})

describe('launchBrowser requests', () => {
  it('matches replies to requests by id', async () => {
    const { fake, child } = await started()
    const first = child.call('navigate', { url: 'https://example.test' })
    const second = child.call('click_element', { index: 3 })
    const a = await fake.next()
    const b = await fake.next()
    expect([a.method, b.method]).toEqual(['navigate', 'click_element'])
    // Answered out of order on purpose: only the id may decide the pairing.
    fake.say({ id: b.id, ok: true, result: { success: true, message: 'clicked' } })
    fake.say({ id: a.id, ok: true, result: { success: true, message: 'navigated' } })
    expect(await second).toEqual({ success: true, message: 'clicked' })
    expect(await first).toEqual({ success: true, message: 'navigated' })
  })

  it('surfaces a failure reported by the child', async () => {
    const { fake, child } = await started()
    const call = child.call('click_element', { index: 99 })
    const request = await fake.next()
    fake.say({ id: request.id, ok: false, error: 'no element with index 99' })
    await expect(call).rejects.toThrow('no element with index 99')
  })

  it('still fails when the child reports neither a result nor a reason', async () => {
    const { fake, child } = await started()
    const call = child.call('back', {})
    const request = await fake.next()
    fake.say({ id: request.id, ok: false })
    await expect(call).rejects.toThrow(/unknown failure/)
  })

  it('ignores unparseable output and replies to calls it never made', async () => {
    const { fake, child } = await started()
    fake.stdout.write('not json at all\n')
    fake.say({ id: 4_242, ok: true, result: null })
    fake.say({ ok: true, result: 'no id at all' })
    const call = child.call('get_browser_state', {})
    const request = await fake.next()
    fake.say({ id: request.id, ok: true, result: { url: 'about:blank' } })
    expect(await call).toEqual({ url: 'about:blank' })
  })

  it('awaits cancellation of a timed-out request before reusing the child', async () => {
    const { fake, child } = await started({ actionTimeoutMs: 20 })
    const call = child.call('get_browser_state', {})
    const request = await fake.next()
    const rejected = expect(call).rejects.toMatchObject({ code: 'BROWSER_TIMEOUT' })
    expect(await fake.next()).toMatchObject({ method: 'cancel_browser_call', args: { id: request.id } })
    fake.say({ id: request.id, ok: false, error: 'cancelled' })
    await rejected
    fake.say({ id: 1, ok: true, result: 'late' })
    const next = child.call('back', {})
    const nextRequest = await fake.next()
    fake.say({ id: nextRequest.id, ok: true, result: 'fine' })
    expect(await next).toBe('fine')
  })

  it('stops an unresponsive child before rejecting its timed-out request', async () => {
    vi.useFakeTimers()
    try {
      const { fake, child } = await started({ actionTimeoutMs: 20 })
      fake.exitOnStdinEnd = false
      const call = child.call('click_element', {})
      const rejected = expect(call).rejects.toMatchObject({ code: 'BROWSER_TIMEOUT' })
      const request = await fake.next()
      await vi.advanceTimersByTimeAsync(20)
      expect(await fake.next()).toMatchObject({ method: 'cancel_browser_call', args: { id: request.id } })
      expect(fake.killed).toBe(false)
      await vi.advanceTimersByTimeAsync(10_000)
      await rejected
      expect(fake.killed).toBe(true)
      await expect(child.call('get_browser_state', {})).rejects.toMatchObject({ code: 'BROWSER_GONE' })
    } finally {
      vi.useRealTimers()
    }
  })

  it('routes an upstream PageAgent model request through the host callback', async () => {
    const onPageAgentLlm = vi.fn(async () => ({ choices: [] }))
    const { fake, child } = await started({ onPageAgentLlm })
    fake.say({ event: 'page-agent:llm', id: 71, tabId: 3, request: { messages: [] } })
    const response = await fake.next()
    expect(onPageAgentLlm).toHaveBeenCalledWith({ tabId: 3, request: { messages: [] } }, expect.any(AbortSignal))
    expect(response).toEqual({
      method: 'page_agent_llm_response',
      args: { callId: 71, ok: true, result: { choices: [] } },
    })
    await child.close()
  })

  it('preserves captured model selection and returns string model failures on the owning call', async () => {
    const onPageAgentLlm = vi.fn(() => Promise.reject(new Error('model failed')))
    const { fake, child } = await started({ onPageAgentLlm })
    const modelSelection = { provider: 'start-provider', model: 'start-model' }
    fake.say({ event: 'page-agent:llm', id: 72, tabId: 3, request: { messages: [] }, modelSelection })
    expect((await fake.next()).args).toEqual({ callId: 72, ok: false, error: 'model failed' })
    expect(onPageAgentLlm).toHaveBeenCalledWith({ tabId: 3, request: { messages: [] }, modelSelection }, expect.any(AbortSignal))
    await child.close()
  })

  it.each([null, [], 42])('ignores a non-object protocol reply: %j', async (reply) => {
    const { fake, child } = await started()
    try {
      expect(() => { fake.say(reply) }).not.toThrow()
    } finally {
      await child.close()
    }
  })

  it.each(['closing', 'closed'])('does not admit model calls or permission questions from a %s transport', async (phase) => {
    const onPermission = vi.fn(async () => 'once' as const)
    const onPageAgentLlm = vi.fn(async () => ({ choices: [] }))
    const { fake, child } = await started({ onPermission, onPageAgentLlm })
    fake.exitOnStdinEnd = phase === 'closed'
    const closing = child.close()
    if (phase === 'closed') await closing
    try {
      fake.say({ event: 'browser:permission', id: 102, request: { kind: 'media', origin: 'https://example.test' } })
      fake.say({ event: 'page-agent:llm', id: 74, tabId: 3, request: { messages: [] } })
      await Promise.resolve()
      expect(onPermission).not.toHaveBeenCalled()
      expect(onPageAgentLlm).not.toHaveBeenCalled()
    } finally {
      if (phase === 'closing') fake.emit('exit')
      await closing
    }
  })

  it('preserves cancellation ownership when a duplicate model call arrives', async () => {
    const answer = Promise.withResolvers<unknown>()
    const signals: AbortSignal[] = []
    const onPageAgentLlm = vi.fn((_request: unknown, signal: AbortSignal) => {
      signals.push(signal)
      return answer.promise
    })
    const { fake, child } = await started({ onPageAgentLlm })
    const request = { event: 'page-agent:llm', id: 75, tabId: 3, request: { messages: [] } }
    try {
      fake.say(request)
      fake.say(request)
      fake.say({ event: 'page-agent:llm-cancelled', id: 75 })
      expect(onPageAgentLlm).toHaveBeenCalledOnce()
      expect(signals[0]?.aborted).toBe(true)
    } finally {
      await child.close()
      answer.resolve({ choices: [] })
      await answer.promise
    }
  })

  it('forwards site permission scope and discards model failures received after shutdown', async () => {
    const answer = Promise.withResolvers<unknown>()
    const onPageAgentLlm = vi.fn(() => answer.promise)
    const onPermission = vi.fn(async () => 'always' as const)
    const { fake, child } = await started({ onPageAgentLlm, onPermission })
    fake.say({ event: 'browser:permission', id: 101,
      request: { kind: 'geolocation', origin: 'https://example.test', scope: 'site' } })
    expect((await fake.next()).args).toEqual({ id: 101, choice: 'always' })
    expect(onPermission).toHaveBeenCalledWith({ kind: 'geolocation', origin: 'https://example.test', scope: 'site' }, expect.any(AbortSignal))
    fake.say({ event: 'page-agent:llm', id: 73, tabId: 3, request: { messages: [] } })
    expect(onPageAgentLlm).toHaveBeenCalledOnce()
    const writes = vi.spyOn(fake.stdin, 'write')
    await child.close()
    answer.reject('late provider failure')
    await answer.promise.catch(() => undefined)
    expect(writes).not.toHaveBeenCalled()
  })

  it('aborts a stopped PageAgent model request and drops its late response', async () => {
    const answer = Promise.withResolvers<{ choices: [] }>()
    const startedRequest = Promise.withResolvers<AbortSignal>()
    const { fake, child } = await started({ onPageAgentLlm: (_request: unknown, signal: AbortSignal) => {
      startedRequest.resolve(signal)
      return answer.promise
    } })
    const writes = vi.spyOn(fake.stdin, 'write')
    fake.say({ event: 'page-agent:llm', id: 71, tabId: 3, request: { messages: [] } })
    const signal = await startedRequest.promise
    fake.say({ event: 'page-agent:llm-cancelled', id: 71 })
    await vi.waitFor(() => { expect(signal.aborted).toBe(true) })
    answer.resolve({ choices: [] })
    await answer.promise
    expect(writes).not.toHaveBeenCalled()
    await child.close()
  })

  it('keeps the browser call alive while chat answers and resumes its deadline', async () => {
    vi.useFakeTimers()
    try {
      const answer = Promise.withResolvers<'once'>()
      const onPermission = vi.fn(() => answer.promise)
      const { fake, child } = await started({ onPermission })
      const action = child.call('navigate', {})
      const request = await fake.next()
      fake.say({ event: 'browser:permission', id: 91, request: { kind: 'navigation', origin: 'https://example.test' } })
      await vi.advanceTimersByTimeAsync(10_000)
      expect(onPermission).toHaveBeenCalledOnce()
      answer.resolve('once')
      expect(await fake.next()).toEqual({ method: 'browser_permission_response', args: { id: 91, choice: 'once' } })
      fake.say({ id: request.id, ok: true, result: 'loaded' })
      await expect(action).resolves.toBe('loaded')
      await child.close()
    } finally { vi.useRealTimers() }
  })

  it('denies missing or malformed permission bridges and cancels outstanding questions on exit', async () => {
    const { fake, child } = await started()
    fake.say({ event: 'browser:permission', id: 90, request: { kind: 'navigation', origin: 'https://example.test' } })
    expect((await fake.next()).args).toEqual({ id: 90 })
    await child.close()
    let signal: AbortSignal | undefined
    const answer = Promise.withResolvers<'always'>()
    const bridge = await started({ onPermission: (_request: unknown, pending: AbortSignal) => {
      signal = pending
      return answer.promise
    } })
    bridge.fake.say({ event: 'browser:permission', id: 91, request: { kind: 'navigation', origin: 'file:///secret' } })
    expect((await bridge.fake.next()).args).toEqual({ id: 91 })
    bridge.fake.say({ event: 'browser:permission', id: 92, request: { kind: 'media', origin: 'https://example.test' } })
    await vi.waitFor(() => { expect(signal).toBeDefined() })
    await bridge.child.close()
    expect(signal?.aborted).toBe(true)
    answer.resolve('always')
  })

  it('withdraws chat permissions when the calling action is cancelled', async () => {
    const answer = Promise.withResolvers<'always'>()
    const { fake, child } = await started({ onPermission: () => answer.promise })
    const controller = new AbortController()
    const action = child.call('navigate', {}, controller.signal)
    const rejected = expect(action).rejects.toThrow('stopped')
    const request = await fake.next()
    fake.say({ event: 'browser:permission', id: 1, request: { kind: 'navigation', origin: 'https://example.test' } })
    controller.abort(new Error('stopped'))
    expect(await fake.next()).toMatchObject({ method: 'cancel_browser_call', args: { id: request.id } })
    answer.resolve('always')
    expect((await fake.next()).args).toEqual({ id: 1 })
    fake.say({ id: request.id, ok: false, error: 'cancelled' })
    await rejected
    await child.close()
  })

  it('routes PageAgent navigation questions with their assigned tab', async () => {
    const onPermission = vi.fn(async () => 'once')
    const { fake, child } = await started({ onPermission })
    const request = { kind: 'navigation', origin: 'https://example.test', scope: 'page-agent' }
    fake.say({ event: 'browser:permission', id: 93, request })
    expect((await fake.next()).args).toEqual({ id: 93 })
    expect(onPermission).not.toHaveBeenCalled()

    fake.say({ event: 'browser:permission', id: 94, tabId: 3, request })
    expect((await fake.next()).args).toEqual({ id: 94, choice: 'once' })
    expect(onPermission).toHaveBeenCalledWith({ ...request, tabId: 3 }, expect.any(AbortSignal))
    await child.close()
  })

  it('fails outstanding and later calls once the child is gone', async () => {
    const { fake, child } = await started()
    const outstanding = child.call('get_browser_state', {})
    await fake.next()
    fake.emit('exit')
    await expect(outstanding).rejects.toMatchObject({ code: 'BROWSER_GONE' })
    await expect(child.call('back', {})).rejects.toMatchObject({ code: 'BROWSER_GONE' })
    await child.closed
  })
})

describe('launchBrowser shutdown', () => {
  it('closes by ending the child stdin', async () => {
    const { fake, child } = await started()
    await child.close()
    expect(fake.killed).toBe(false)
  })

  it('kills a child that will not exit on its own', async () => {
    vi.useFakeTimers()
    try {
      const { fake, child } = await started()
      fake.exitOnStdinEnd = false
      const closing = child.close()
      await vi.advanceTimersByTimeAsync(5_000)
      await closing
      expect(fake.killed).toBe(true)
    } finally {
      vi.useRealTimers()
    }
  })
})

describe('resolveElectronPath', () => {
  it('returns whatever the electron package resolves to', () => {
    expect(resolveElectronPath((() => '/somewhere/electron') as unknown as NodeJS.Require)).toBe('/somewhere/electron')
  })

  it('explains that the embedded browser is optional when electron is absent', () => {
    const missing = (() => {
      throw new Error('Cannot find module')
    }) as unknown as NodeJS.Require
    expect(() => resolveElectronPath(missing)).toThrow(BrowserError)
    expect(() => resolveElectronPath(missing)).toThrow(/separately installed `electron` package/)
  })
})
