/** One browser admission credential and cancellable presence connection. */
import type { BrowserDeviceInfo } from '@hydraharness/harness-client-ui-device-info/types'
import type { DeviceHubService, DeviceList, DeviceLogoutResult } from './types.ts'
import { browserProfileKey } from './profile.ts'

const ROOT = '/api/deviceHub/'
const FIELDS = ['platform', 'browserName', 'browserVersion', 'osVersion', 'formFactor', 'model'] as const
const DEFAULT_POLL_INTERVAL = 2000
const MAX_FRAME_BYTES = 64 * 1024

class Unavailable extends Error {}

/** The browser plugin's single connection owner. */
export class BrowserHub implements DeviceHubService {
  private readonly lifetime = new AbortController()
  private task: Promise<void> | undefined
  private token: string | null | undefined
  private retryMs = DEFAULT_POLL_INTERVAL
  private profile: Promise<string | undefined> | undefined

  constructor(private readonly describe: () => BrowserDeviceInfo) {}

  get available(): boolean { return this.token !== undefined && !this.lifetime.signal.aborted }

  /** Start one presence connection on a supported local or authenticated origin. */
  start(): void {
    if (!this.task && typeof location !== 'undefined' && (localOrigin(location) || cookieOrigin(location))) {
      this.task = this.run()
    }
  }

  /** Cancel presence, clear the admission token and wait for the connection to settle. */
  async dispose(): Promise<void> {
    this.lifetime.abort()
    this.token = undefined
    await this.task
  }

  async list(): Promise<DeviceList> {
    const value = await this.call('list', {})
    if (!record(value) || typeof value.hostId !== 'string'
      || (value.currentDeviceId !== null && typeof value.currentDeviceId !== 'string')
      || !Array.isArray(value.devices) || !value.devices.every(deviceRecord)
      || !Number.isSafeInteger(value.pollIntervalMs) || Number(value.pollIntervalMs) < 1) {
      throw new Error('The Host returned an invalid device directory.')
    }
    this.retryMs = Number(value.pollIntervalMs)
    return value as unknown as DeviceList
  }

  async requestLogout(deviceId: string): Promise<DeviceLogoutResult> {
    const value = await this.call('requestLogout', { deviceId })
    if (!record(value) || typeof value.status !== 'string'
      || (value.reason !== undefined && typeof value.reason !== 'string')
      || (value.issuers !== undefined && (!Array.isArray(value.issuers)
        || !value.issuers.every(issuer => record(issuer) && typeof issuer.issuer === 'string' && issuer.state === 'revoked')))) {
      throw new Error('The Host returned an invalid device logout result.')
    }
    return value as unknown as DeviceLogoutResult
  }

  async signOut(): Promise<void> {
    try { await this.call('signOut', {}) }
    finally { await this.dispose() }
  }

  private async run(): Promise<void> {
    while (!this.lifetime.signal.aborted) {
      try {
        if (this.token === undefined) {
          const admitted = await this.request('bind', {})
          const value: unknown = await admitted.json()
          if (!record(value) || typeof value.hostId !== 'string'
            || !(typeof value.token === 'string' && value.token || value.token === null && cookieOrigin(location))) {
            throw new Unavailable('Device admission is unavailable.')
          }
          this.token = value.token
        }
        await this.presence()
      } catch (error) {
        if (error instanceof Unavailable) {
          this.token = undefined
          this.lifetime.abort()
          return
        }
      }
      await this.delay()
    }
  }

  private async presence(): Promise<void> {
    const response = await this.request('presence', {})
    if (!response.body) throw new Error('Device presence has no response stream.')
    const reader = response.body.getReader()
    const decoder = new TextDecoder('utf-8', { fatal: true })
    const signal = this.lifetime.signal
    const aborted = (): void => { void reader.cancel().catch(() => {}) }
    signal.addEventListener('abort', aborted, { once: true })
    let pending = ''
    let reported = false
    try {
      while (!signal.aborted) {
        const chunk = await reader.read()
        pending += decoder.decode(chunk.value, { stream: !chunk.done })
        const frames = pending.split('\n')
        // split always leaves the partial frame, including an empty one after a newline.
        pending = frames.pop() as string
        for (const raw of frames) {
          const line = raw.trim()
          if (!line) continue
          if (new TextEncoder().encode(line).length > MAX_FRAME_BYTES) throw new Error('Device presence frame exceeds its limit.')
          const frame: unknown = JSON.parse(line)
          if (!record(frame) || typeof frame.hostId !== 'string'
            || (frame.recognition !== null && typeof frame.recognition !== 'string')) {
            throw new Error('The Host returned an invalid presence frame.')
          }
          if (!reported) {
            await this.reportDetails()
            await this.list()
            reported = true
          }
          if (frame.recognition === 'browser-profile') await this.recognize()
        }
        if (new TextEncoder().encode(pending).length > MAX_FRAME_BYTES) throw new Error('Device presence frame exceeds its limit.')
        if (chunk.done) return
      }
    } finally {
      signal.removeEventListener('abort', aborted)
      await reader.cancel().catch(() => {})
      reader.releaseLock()
    }
  }

  private async reportDetails(): Promise<void> {
    const details = this.describe()
    const fields = Object.fromEntries(FIELDS.flatMap(field => details[field] === undefined ? [] : [[field, details[field]]]))
    await this.call('reportBrowserDetails', fields)
  }

  private async recognize(): Promise<void> {
    this.profile ??= browserProfileKey(this.lifetime.signal)
    const evidence = await this.profile
    if (evidence === undefined) this.profile = undefined
    if (evidence !== undefined && !this.lifetime.signal.aborted) {
      await this.call('reportRecognition', { source: 'browser-profile', evidence })
    }
  }

  private async call(method: string, body: unknown): Promise<unknown> {
    if (!this.available) throw new Unavailable('Device Hub is unavailable for this connection.')
    const response = await this.request(method, body)
    return response.status === 204 ? undefined : response.json()
  }

  private async request(method: string, body: unknown): Promise<Response> {
    const headers: Record<string, string> = { 'Content-Type': 'application/json' }
    if (this.token) headers.Authorization = `Bearer ${this.token}`
    const response = await fetch(new URL(ROOT + method, location.href), {
      method: 'POST', headers, body: JSON.stringify(body), credentials: 'same-origin',
      cache: 'no-store', redirect: 'error', signal: this.lifetime.signal,
    })
    const admission = method === 'bind' || method === 'presence'
    if (response.status === 401 || (admission && [403, 404, 405, 501].includes(response.status))) {
      this.token = undefined
      this.lifetime.abort()
      throw new Unavailable('Device Hub is unavailable for this connection.')
    }
    if (!response.ok) throw new Error(`Device Hub request failed (${response.status}).`)
    return response
  }

  private async delay(): Promise<void> {
    const signal = this.lifetime.signal
    if (signal.aborted) return
    await new Promise<void>((resolve) => {
      const finish = (): void => {
        clearTimeout(timer)
        signal.removeEventListener('abort', finish)
        resolve()
      }
      const timer = setTimeout(finish, this.retryMs)
      signal.addEventListener('abort', finish, { once: true })
    })
  }
}

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
}

function localOrigin(url: Location): boolean {
  if (!/^https?:$/.test(url.protocol)) return false
  const host = url.hostname.toLowerCase()
  return host === 'localhost' || host === '[::1]' || /^127(?:\.\d{1,3}){3}$/.test(host)
}

function cookieOrigin(url: Location): boolean {
  const boot = (globalThis as { __HYDRA_BOOT__?: unknown }).__HYDRA_BOOT__
  return url.protocol === 'https:' && boot !== null && typeof boot === 'object'
    && 'pluginEventsTransport' in boot && boot.pluginEventsTransport === 'websocket'
}

function deviceRecord(value: unknown): boolean {
  return record(value) && typeof value.id === 'string' && typeof value.kind === 'string'
    && typeof value.secure === 'boolean' && Array.isArray(value.states)
    && value.states.every(state => record(state) && typeof state.source === 'string' && typeof state.status === 'string')
}
