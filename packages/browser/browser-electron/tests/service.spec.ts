import { EventEmitter } from 'node:events'
import { realpathSync } from 'node:fs'
import { createInterface } from 'node:readline'
import { PassThrough } from 'node:stream'
import { fileURLToPath } from 'node:url'
import { describe, expect, it, vi } from 'vitest'
import { Context } from '@hydraharness/cordis'
import { CallId, createToolResultMessage, createUserMessage } from '@hydraharness/harness-llm'
import AgentRegistry, { Inbox } from '@hydraharness/harness-agent'
import type { Agent } from '@hydraharness/harness-agent'
import { Session, SessionId } from '@hydraharness/harness-session'
import { SettingsProvider } from '@hydraharness/harness-settings'
import type { SettingsNamespace } from '@hydraharness/harness-settings'
import ApprovalService from '@hydraharness/harness-user-approval'
import UserQuestionService from '@hydraharness/harness-user-questions'
import LlmRuntime, { LlmAdapter, type StreamChunk } from '@hydraharness/harness-llm'
import type { ApprovalOutcome, ApprovalRequest } from '@hydraharness/harness-user-approval'
import BrowserRuntime from '@hydraharness/harness-browser-runtime'
import BrowserSessionService, { BROWSER_SETTINGS_NAMESPACE } from '@hydraharness/harness-browser-electron'
import type { BrowserChildProcess, Config } from '@hydraharness/harness-browser-electron'

const agentScopeDisposers = new WeakMap<Agent, () => Promise<void>>()
const electronBrowser = (ctx: Context) => ctx.browsers as BrowserSessionService

const UPLOAD_FIXTURE = fileURLToPath(new URL('./fixtures/form.html', import.meta.url))
const PNG_1X1 = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC', 'base64')

function screenshot(label: string): Record<string, unknown> {
  return {
    mediaType: 'image/png',
    data: PNG_1X1.toString('base64'),
    bytes: PNG_1X1.length,
    width: 1,
    height: 1,
    tabId: 1,
    mode: 'viewport',
    url: `https://${label}.test`,
    title: label,
    capturedAt: '2026-08-27T00:00:00.000Z',
  }
}

class MemorySettings extends SettingsProvider {
  private stored: Record<string, unknown> = {}
  get writable(): boolean { return true }
  protected load(): Promise<Record<string, unknown>> { return Promise.resolve(structuredClone(this.stored)) }
  protected persist(ns: SettingsNamespace, section: Record<string, unknown>): Promise<void> {
    this.stored = { ...this.stored, [ns]: structuredClone(section) }
    return Promise.resolve()
  }
}

function stubAgent(ctx: Context, rawId: string): Agent {
  const id = SessionId(rawId)
  const scopeFiber = ctx.plugin(() => {})
  const session = Session.create(id)
  const agent: Agent = {
    id,
    options: {},
    session,
    inbox: new Inbox(session, { inserted: () => {}, discarded: () => {}, claimed: () => {} }),
    status: 'idle',
    ctx: scopeFiber.ctx,
    send: () => {},
    followup: () => {},
    steer: () => ({ outcome: Promise.resolve({ status: 'rejected' as const }) }),
    inject: () => {},
    cancel() {},
    runMaintenance: task => task(new AbortController().signal),
    whenIdle: () => Promise.resolve(),
  }
  agentScopeDisposers.set(agent, async () => { await scopeFiber.dispose() })
  return agent
}

async function disposeAgentScope(agent: Agent): Promise<void> {
  const dispose = agentScopeDisposers.get(agent)
  if (dispose === undefined) throw new Error('missing agent scope')
  await dispose()
}

function cdpEventPage(label: string, args: Record<string, unknown>) {
  const retained = [
    {
      sequence: 11,
      method: 'Runtime.consoleAPICalled',
      params: { type: 'log' },
      receivedAt: '2026-08-26T00:00:01.000Z',
    },
    {
      sequence: 12,
      method: 'Network.responseReceived',
      params: { requestId: label },
      receivedAt: '2026-08-26T00:00:02.000Z',
    },
  ]
  const afterSequence = typeof args.afterSequence === 'number' ? args.afterSequence : 0
  const limit = typeof args.limit === 'number' ? args.limit : 100
  const events = []
  let nextSequence = afterSequence
  for (const event of retained) {
    if (event.sequence <= afterSequence) continue
    nextSequence = event.sequence
    if (args.method !== undefined && event.method !== args.method) continue
    events.push(event)
    if (events.length === limit) return { events, nextSequence }
  }
  return { events, nextSequence: Math.max(nextSequence, 12) }
}

/**
 * A child that answers every request the way the Electron main process would:
 * `{success, message}` for actions, a state object for `get_browser_state`.
 */
class ScriptedChild extends EventEmitter implements BrowserChildProcess {
  readonly stdin = new PassThrough()
  readonly stdout = new PassThrough()
  readonly stderr = new PassThrough()
  readonly requests: { method: string; args: Record<string, unknown> }[] = []
  readonly responses = new Map<string, unknown>()
  killed = false

  /** Method names in arrival order. */
  get seen(): string[] {
    return this.requests.map(request => request.method)
  }

  constructor(
    readonly label: string,
    beforeReply: (method: string, args: Record<string, unknown>) => Promise<void> = () => Promise.resolve(),
    readonly screenshotResult: unknown = screenshot(label),
    ready = true,
    capabilities?: unknown,
  ) {
    super()
    createInterface({ input: this.stdin }).on('line', (line: string) => {
      const { id, method, args } = JSON.parse(line) as { id: number; method: string; args: Record<string, unknown> }
      this.requests.push({ method, args })
      const result = this.responses.has(method) ? this.responses.get(method) : method === 'get_browser_state'
        ? {
          url: `https://${label}.test`,
          title: label,
          header: 'h',
          content: 'c',
          footer: 'f',
          tabs: [{ id: 1, url: `https://${label}.test`, title: label, status: 'complete', active: true }],
          tabId: typeof args.tabId === 'number' ? args.tabId : 1,
          activeTabId: 1,
          settled: true,
          capturedAt: '2026-08-24T00:00:00.000Z',
        }
        : method === 'get_page_identity'
          ? {
            url: `https://${label}.test`,
            title: label,
            tabId: typeof args.tabId === 'number' ? args.tabId : 1,
            activeTabId: 1,
            settled: true,
          }
          : method === 'browser_screenshot'
            ? this.screenshotResult
            : method === 'get_upload_target'
              ? { origin: `https://${label}.test`, tabId: typeof args.tabId === 'number' ? args.tabId : 1 }
              : method === 'search_browser_history'
                ? [{ url: `https://${label}.test/history`, title: `History ${label}`, visitedAt: '2026-08-26T00:00:00.000Z' }]
                : method === 'get_cdp_target'
                  ? { origin: `https://${label}.test`, tabId: typeof args.tabId === 'number' ? args.tabId : 1 }
                  : method === 'cdp_command'
                    ? { echo: args.params }
                    : method === 'cdp_read_events'
                      ? cdpEventPage(label, args)
                      : { success: true, message: `${method} on ${label}` }
      void beforeReply(method, args).then(() => {
        this.stdout.write(`${JSON.stringify({ id, ok: true, result })}\n`)
      }, (error: unknown) => {
        this.stdout.write(`${JSON.stringify({
          id,
          ok: false,
          error: error instanceof Error ? error.message : String(error),
        })}\n`)
      })
    })
    this.stdin.on('finish', () => this.emit('exit'))
    if (ready) queueMicrotask(() => this.stdout.write(`${JSON.stringify({ event: 'ready', capabilities })}\n`))
  }

  kill(): void {
    this.killed = true
    this.emit('exit')
  }
}

interface HarnessOptions {
  approval?: ApprovalOutcome | false | ((request: ApprovalRequest) => Promise<ApprovalOutcome>)
  allowFullCdpAccess?: boolean
  config?: Config
}

async function harness(options: HarnessOptions = {}) {
  const ctx = new Context()
  await ctx.plugin(AgentRegistry)
  const approval = options.approval ?? 'allowed-once'
  if (approval !== false) {
    await ctx.plugin(ApprovalService)
    ctx.on('approval/request', request =>
      typeof approval === 'function' ? approval(request) : Promise.resolve(approval))
  }
  await ctx.plugin(MemorySettings)
  const fiber = await ctx.plugin(BrowserSessionService, {
    electronPath: '/fake/electron',
    show: false,
    ...options.allowFullCdpAccess === undefined ? {} : { allowFullCdpAccess: options.allowFullCdpAccess },
    ...options.config,
  })
  await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'allow' })
  const spawned: ScriptedChild[] = []
  electronBrowser(ctx).spawnChild = () => {
    const child = new ScriptedChild(`child-${spawned.length}`)
    spawned.push(child)
    return child
  }
  return { ctx, spawned, dispose: async () => { await fiber.dispose() } }
}

describe('BrowserSessionService', () => {
  it('rejects a scoped iframe search before opening an Electron session', async () => {
    const { ctx, spawned, dispose } = await harness()
    try {
      const owner = stubAgent(ctx, 'scoped-find')
      await expect(ctx.browsers.perform(owner, { method: 'find_element', text: 'Invoice', frame: '#payment' }))
        .rejects.toThrow('Iframe-scoped search is unavailable in this Browser connection.')
      expect(spawned).toHaveLength(0)
    } finally { await dispose() }
  })

  it.each(['allowed', 'denied', 'settings-changed', 'malformed-origin'] as const)('binds cross-origin iframe approval before native input (%s)', async (decision) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => {
      approvals.push(request)
      if (decision === 'allowed') child.responses.set('input_text', { success: true, message: 'Entered text' })
      if (decision === 'settings-changed') {
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'block' })
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'allow' })
      }
      return decision === 'denied' ? 'rejected' : 'allowed-once'
    } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const permit = 'a'.repeat(32)
    const child = new ScriptedChild('frame', undefined, undefined, true)
    child.responses.set('input_text', { success: false, message: 'Approval required',
      frameApproval: { tabId: 4, origin: decision === 'malformed-origin' ? 'https://child.test/path' : 'https://child.test',
        document: 7, controlRevision: 2, permit } })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'frame')
      owner.session.append('turn/start', { turn: 1 })
      const field = { target: '#embed >> #name', text: 'Ada' }
      const result = ctx.browsers.perform(owner, { method: 'input_text', ...field }, { captureState: false })
      if (decision === 'allowed') {
        expect((await result).action).toEqual({ success: true, message: 'Entered text' })
        expect(child.requests.filter(request => request.method === 'input_text')).toEqual([
          { method: 'input_text', args: { ...field, frameApprovalSupported: true } },
          { method: 'input_text', args: { ...field, frameApprovalSupported: true, tabId: 4, framePermit: permit } },
        ])
        expect(child.requests.at(-1)).toEqual({ method: 'get_browser_state', args: { metadataOnly: true, waitForReady: false, tabId: 4 } })
      } else {
        await expect(result).rejects.toThrow(/not approved|permissions changed|target is unavailable/)
        expect(child.seen.filter(method => method === 'input_text')).toEqual(['input_text'])
      }
      expect(approvals).toHaveLength(decision === 'malformed-origin' ? 0 : 1)
      if (approvals.length) expect(approvals[0]).toMatchObject({
        toolName: 'browser_type', reason: 'Use the iframe form at https://child.test in Browser tab [4].',
      })
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each(['request-body', 'response-body'] as const)('requires one-use approval and pins the native %s permit', async (part) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('body', undefined, undefined, true, { agentNetworkObservation: true, agentNetworkBodyReads: true })
    const target = { tabId: 4, origin: 'https://body.test', document: 7, controlRevision: 0,
      index: 3, part, url: 'https://body.test/api', permit: 'a'.repeat(32) }
    child.responses.set('get_network_body_target', target)
    child.responses.set('network_request', { success: true, message: 'Response body [3]\n{"public":true}' })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'body')
      owner.session.append('turn/start', { turn: 1 })
      const callId = CallId('body-read')
      const outcome = await ctx.browsers.perform(owner, { method: 'network_request', index: 3, part }, { callId, captureState: false })
      expect(outcome.action).toEqual({ success: true, message: 'Response body [3]\n{"public":true}' })
      expect(child.requests).toEqual([
        { method: 'get_network_body_target', args: { index: 3, part } },
        { method: 'network_request', args: { index: 3, part, tabId: 4, expectedOrigin: 'https://body.test', expectedDocument: 7,
          expectedControlRevision: 0, bodyPermit: target.permit } },
        { method: 'get_browser_state', args: { metadataOnly: true, waitForReady: false, tabId: 4,
          expectedOrigin: 'https://body.test', expectedDocument: 7, expectedControlRevision: 0,
          bodyPermit: target.permit, networkBodyIndex: 3, networkBodyPart: part } },
      ])
      expect(approvals).toHaveLength(1)
      expect(approvals[0]).toMatchObject({ toolName: 'browser_network_request', callId,
        reason: `Read ${part} for https://body.test/api in tab [4], request [3]. The body may contain private page data.` })
      expect(owner.session.events.filter(event => event.type === 'approval/asked')).toHaveLength(1)
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('withholds a completed body when its final pinned metadata confirmation fails', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, dispose } = await harness()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('body-final-race', async (method, args) => {
      if (method !== 'get_browser_state') return
      expect(args).toMatchObject({ metadataOnly: true, tabId: 4, expectedOrigin: 'https://body.test',
        expectedDocument: 7, expectedControlRevision: 0, bodyPermit: 'a'.repeat(32), networkBodyIndex: 3, networkBodyPart: 'response-body' })
      throw new Error('The native body source changed before its final metadata confirmation')
    }, undefined, true, { agentNetworkObservation: true, agentNetworkBodyReads: true })
    child.responses.set('get_network_body_target', { tabId: 4, origin: 'https://body.test', document: 7, controlRevision: 0,
      index: 3, part: 'response-body', url: 'https://body.test/api', permit: 'a'.repeat(32) })
    child.responses.set('network_request', { success: true, message: 'Private body that must be withheld' })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'body-final-race')
      owner.session.append('turn/start', { turn: 1 })
      await expect(ctx.browsers.perform(owner, { method: 'network_request', index: 3, part: 'response-body' }))
        .rejects.toThrow('final metadata confirmation')
      expect(child.seen).toEqual(['get_network_body_target', 'network_request', 'get_browser_state'])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each(['denied', 'unavailable', 'abort', 'control-roundtrip', 'policy-roundtrip', 'result-revocation'] as const)('withholds native body bytes after %s', async (change) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const controller = new AbortController()
    const { ctx, dispose } = await harness({ approval: async () => {
      if (change === 'control-roundtrip') {
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { controlEnabled: false })
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { controlEnabled: true })
      }
      if (change === 'policy-roundtrip') {
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'block' })
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'allow' })
      }
      if (change === 'abort') controller.abort()
      return change === 'denied' ? 'rejected' : change === 'unavailable' ? 'unavailable' : 'allowed-once'
    } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('body-revoked', async (method) => {
      if (method === 'network_request' && change === 'result-revocation') await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { controlEnabled: false })
    }, undefined, true, { agentNetworkObservation: true, agentNetworkBodyReads: true })
    child.responses.set('get_network_body_target', { tabId: 4, origin: 'https://body.test', document: 7, controlRevision: 0,
      index: 3, part: 'response-body', url: 'https://body.test/api', permit: 'a'.repeat(32) })
    child.responses.set('network_request', { success: true, message: 'private fixture body' })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'body-revoked')
      owner.session.append('turn/start', { turn: 1 })
      await expect(ctx.browsers.perform(owner, { method: 'network_request', tabId: 4, index: 3, part: 'response-body' }, { signal: controller.signal }))
        .rejects.toThrow()
      if (change !== 'result-revocation') expect(child.seen).not.toContain('network_request')
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each(['missing', 'tab', 'origin', 'document', 'control', 'part', 'index', 'permit', 'query', 'extra'] as const)('rejects a malformed body permit before approval (%s)', async (change) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const target: Record<string, unknown> = { tabId: 4, origin: 'https://body.test', document: 7, controlRevision: 0,
      index: 3, part: 'response-body', url: 'https://body.test/api', permit: 'a'.repeat(32) }
    const changes: Record<typeof change, Record<string, unknown>> = {
      missing: { permit: undefined }, tab: { tabId: 5 }, origin: { origin: 'https://foreign.test' }, document: { document: 0 },
      control: { controlRevision: 0xffff_ffff }, part: { part: 'request-body' }, index: { index: 4 },
      permit: { permit: 'arbitrary' }, query: { url: 'https://body.test/api?private=value' }, extra: { requestId: 'private' },
    }
    const child = new ScriptedChild('body-target', undefined, undefined, true, { agentNetworkObservation: true, agentNetworkBodyReads: true })
    child.responses.set('get_network_body_target', { ...target, ...changes[change] })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'body-target')
      owner.session.append('turn/start', { turn: 1 })
      await expect(ctx.browsers.perform(owner, { method: 'network_request', tabId: 4, index: 3, part: 'response-body' })).rejects.toThrow('body target is unavailable')
      expect(approvals).toHaveLength(0)
      expect(child.seen).toEqual(['get_network_body_target'])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each([undefined, {}, { agentNetworkObservation: false }, { agentNetworkObservation: 'true' }])('withholds native network reads without first-ready support (%j)', async (capabilities) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, dispose } = await harness()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-network-old', undefined, undefined, true, capabilities)
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-network-old')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' } })
      expect(ctx.browsers.supportedTools?.has('browser_network_requests')).toBe(true)
      expect(ctx.browsers.supportedTools?.has('browser_network_request')).toBe(true)
      await expect(ctx.browsers.perform(owner, { method: 'network_requests', includeStatic: false, tabId: 4 }))
        .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED', message: 'This Browser connection does not support network observation.' })
      expect(child.seen).toEqual([])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('pins native network reads to the requested tab and refuses both body parts before dispatch', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, dispose } = await harness()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-network', undefined, undefined, true, { agentNetworkObservation: true })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-network')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' } })
      await ctx.browsers.perform(owner, { method: 'network_requests', includeStatic: false, filter: '/api/i', tabId: 4 }, { captureState: false })
      await ctx.browsers.perform(owner, { method: 'network_request', index: 7, part: 'response-headers', tabId: 4 }, { captureState: false })
      expect(child.requests.slice(0, 4)).toEqual([
        { method: 'network_requests', args: { includeStatic: false, filter: '/api/i', tabId: 4 } },
        { method: 'get_browser_state', args: { metadataOnly: true, tabId: 4, waitForReady: false } },
        { method: 'network_request', args: { index: 7, part: 'response-headers', tabId: 4 } },
        { method: 'get_browser_state', args: { metadataOnly: true, tabId: 4, waitForReady: false } },
      ])
      const before = child.requests.length
      for (const part of ['request-body', 'response-body'] as const) {
        await expect(ctx.browsers.perform(owner, { method: 'network_request', index: 7, part, tabId: 4 }))
          .rejects.toThrow('Network body inspection is unavailable')
      }
      expect(child.requests).toHaveLength(before)
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { browserPermissions: { browsing: 'block', uploads: 'block', downloads: 'block' } })
      await expect(ctx.browsers.perform(owner, { method: 'network_request', index: 7, tabId: 4 }))
        .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
      expect(child.requests.filter(request => request.method.startsWith('network_'))).toHaveLength(2)
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each([undefined, {}, { agentViewportResize: false }, { agentViewportResize: 'true' }])('refuses native resizing before dispatch on older connections (%j)', async (capabilities) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, dispose } = await harness()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-resize-old', undefined, undefined, true, capabilities)
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-resize-old')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' } })
      expect(ctx.browsers.supportedTools?.has('browser_resize')).toBe(true)
      await expect(ctx.browsers.perform(owner, { method: 'resize', width: 1600, height: 900, tabId: 4 }))
        .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED', message: 'This Browser connection does not support viewport resizing.' })
      expect(child.seen).toEqual([])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('resizes only the requested native tab and requires valid CSS screenshot coordinates', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, dispose } = await harness()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-resize', undefined, undefined, true, { agentViewportResize: true })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-resize')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' } })
      await ctx.browsers.perform(owner, { method: 'resize', width: 1600, height: 900, tabId: 4 })
      expect(child.requests.slice(0, 2)).toEqual([
        { method: 'resize', args: { width: 1600, height: 900, tabId: 4 } },
        { method: 'get_browser_state', args: { tabId: 4, waitForReady: false } },
      ])
      await expect(ctx.browsers.takeScreenshot(owner)).rejects.toThrow('omitted screenshot CSS coordinates')
      for (const coordinates of [null, {}, { viewport: [], region: {} },
        { viewport: { width: 1600, height: 900 }, region: { x: 0, y: 0, width: -1, height: 900 } }]) {
        child.responses.set('browser_screenshot', { ...screenshot('native-resize'), coordinates })
        await expect(ctx.browsers.takeScreenshot(owner)).rejects.toThrow('invalid screenshot CSS coordinates')
      }
      const coordinates = { viewport: { width: 1600, height: 900 }, region: { x: 0, y: 0, width: 1600, height: 900 } }
      child.responses.set('browser_screenshot', { ...screenshot('native-resize'), coordinates })
      expect((await ctx.browsers.takeScreenshot(owner)).coordinates).toEqual(coordinates)
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each([undefined, {}, { agentCoordinateClicks: false }, { agentCoordinateClicks: 'true' }])('withholds native coordinate dispatch without negotiated support (%j)', async (capabilities) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, dispose } = await harness()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-coordinate-unsupported', undefined, undefined, true, capabilities)
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-coordinate-unsupported')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' } })
      expect(ctx.browsers.supportedTools?.has('browser_click_at')).toBe(true)
      await expect(ctx.browsers.perform(owner, { method: 'click_at', x: 20, y: 30, tabId: 4 }))
        .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED', message: 'This Browser connection does not support coordinate clicks.' })
      expect(child.seen).toEqual([])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('pins native coordinate input and its observation to the requested tab', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, dispose } = await harness()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-coordinate', undefined, undefined, true, { agentCoordinateClicks: true })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-coordinate')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' } })
      await ctx.browsers.perform(owner, { method: 'click_at', x: 20.5, y: 30.25, button: 'right', clickCount: 2, tabId: 4 })
      expect(child.requests).toEqual([
        { method: 'click_at', args: { x: 20.5, y: 30.25, button: 'right', clickCount: 2, tabId: 4 } },
        { method: 'get_browser_state', args: { tabId: 4, waitForReady: true } },
      ])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each(['files', 'text', 'mixed'] as const)('pins native %s drops to the approved node and exact target', async (kind) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-drop', undefined, undefined, true, { agentDrops: true })
    const target = { tabId: 4, document: 7, controlRevision: 0, origin: 'https://native-drop.test', node: 501 }
    child.responses.set('get_drop_target', target)
    electronBrowser(ctx).spawnChild = () => child
    try {
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { browserPermissions: { browsing: 'ask', uploads: 'ask', downloads: 'block' } })
      const owner = stubAgent(ctx, 'native-drop')
      owner.session.append('turn/start', { turn: 1 })
      const filePaths = kind === 'text' ? [] : [UPLOAD_FIXTURE]
      const data: Record<string, string> = kind === 'files' ? {} : { 'text/plain': 'Approved text' }
      await ctx.browsers.perform(owner, { method: 'drop', index: 3, filePaths, data })
      expect(child.requests.slice(0, 3)).toEqual([
        { method: 'get_drop_target', args: { index: 3, hasFiles: kind !== 'text' } },
        { method: 'get_drop_target', args: { index: 3, hasFiles: kind !== 'text', tabId: 4 } },
        { method: 'drop', args: { index: 3, filePaths: filePaths.map(path => realpathSync(path)), data, tabId: 4,
          expectedOrigin: target.origin, expectedDocument: 7, expectedControlRevision: 0, expectedNode: 501 } },
      ])
      expect(child.requests[3]).toEqual({ method: 'get_browser_state', args: { tabId: 4, waitForReady: false } })
      expect(approvals).toHaveLength(1)
      expect(approvals[0]?.toolName).toBe('browser_drop')
      expect(approvals[0]?.reason).toContain(`Browser permissions: ${kind === 'text' ? 'browsing' : 'uploads'}.`)
      if (kind !== 'text') expect(approvals[0]?.reason).toContain(realpathSync(UPLOAD_FIXTURE))
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each([undefined, {}, { agentDrops: false }, { agentDrops: 'true' }])('withholds native drops without negotiated support (%j)', async (capabilities) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-drop-unsupported', undefined, undefined, true, capabilities)
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-drop-unsupported')
      owner.session.append('turn/start', { turn: 1 })
      await expect(ctx.browsers.perform(owner, { method: 'drop', index: 3, filePaths: [UPLOAD_FIXTURE], data: {} }))
        .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED', message: 'This Browser connection does not support file or text drops.' })
      expect(approvals).toHaveLength(0)
      expect(child.seen).toEqual([])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each(['node', 'document', 'controlRevision', 'origin', 'tabId'] as const)('rejects a native drop whose %s changes during approval', async (field) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const target = { tabId: 4, document: 7, controlRevision: 0, origin: 'https://native-drop.test', node: 501 }
    const child = new ScriptedChild('native-drop-changed', undefined, undefined, true, { agentDrops: true })
    child.responses.set('get_drop_target', target)
    const { ctx, dispose } = await harness({ approval: async () => {
      child.responses.set('get_drop_target', { ...target, [field]: field === 'origin' ? 'https://changed.test' : target[field] + 1 })
      return 'allowed-once'
    } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-drop-changed')
      owner.session.append('turn/start', { turn: 1 })
      await expect(ctx.browsers.perform(owner, { method: 'drop', tabId: 4, index: 3, filePaths: [UPLOAD_FIXTURE], data: {} }))
        .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
      expect(child.seen).toEqual(['get_drop_target', 'get_drop_target'])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each([0, -1, 0.5, 0x8000_0000, undefined])('rejects an invalid native drop node before approval (%j)', async (node) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-drop-node', undefined, undefined, true, { agentDrops: true })
    child.responses.set('get_drop_target', { tabId: 4, document: 7, controlRevision: 0, origin: 'https://native-drop.test', node })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-drop-node')
      owner.session.append('turn/start', { turn: 1 })
      await expect(ctx.browsers.perform(owner, { method: 'drop', tabId: 4, index: 3, filePaths: [UPLOAD_FIXTURE], data: {} }))
        .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
      expect(approvals).toHaveLength(0)
      expect(child.seen).toEqual(['get_drop_target'])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  const invalidDropPayloads: { name: string; filePaths: string[]; data: Record<string, string> }[] = [
    { name: 'file count', filePaths: Array.from({ length: 33 }, () => UPLOAD_FIXTURE), data: {} },
    { name: 'MIME type', filePaths: [], data: { 'text/html': '<b>unsupported</b>' } },
    { name: 'UTF-8 size', filePaths: [], data: { 'text/plain': '🙂'.repeat(16_385) } },
  ]
  it.each(invalidDropPayloads)('rejects unsupported native drop payloads before launch ($name)', async ({ filePaths, data }) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, spawned, dispose } = await harness()
    try {
      await expect(ctx.browsers.perform(stubAgent(ctx, 'native-drop-bounds'), { method: 'drop', index: 3, filePaths, data }))
        .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
      expect(spawned).toHaveLength(0)
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('pins approved native metrics to the exact tab and document', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-metrics')
    const target = { tabId: 4, document: 7, controlRevision: 0, origin: 'https://native-metrics.test' }
    child.responses.set('get_cdp_target', target)
    child.responses.set('cdp_command', { cssVisualViewport: { clientWidth: 640, clientHeight: 480 } })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-metrics')
      owner.session.append('turn/start', { turn: 1 })
      expect(ctx.browsers.cdpDiagnosticsEnabled).toBe(false)
      await expect(ctx.browsers.sendCdpCommand(owner, 'Page.getLayoutMetrics', {}, 4)).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true, fullCdpAccess: true })
      expect(ctx.browsers.cdpDiagnosticsEnabled).toBe(true)
      expect(ctx.browsers.fullCdpAccess).toBe(false)
      const callId = CallId('native-metrics-call')
      await expect(ctx.browsers.sendCdpCommand(owner, 'Page.getLayoutMetrics', {}, 4, { callId })).resolves.toEqual({
        method: 'Page.getLayoutMetrics', result: { cssVisualViewport: { clientWidth: 640, clientHeight: 480 } },
      })
      expect(child.requests).toEqual([
        { method: 'get_cdp_target', args: { tabId: 4 } },
        { method: 'cdp_command', args: { method: 'Page.getLayoutMetrics', params: {}, tabId: 4, expectedOrigin: target.origin, expectedDocument: 7, expectedControlRevision: 0 } },
        { method: 'get_cdp_target', args: { tabId: 4 } },
      ])
      expect(approvals).toMatchObject([{ toolName: 'browser_cdp_command', callId, reason: 'Run CDP Page.getLayoutMetrics on https://native-metrics.test in tab [4].' }])
      expect(ctx.browsers.supportedTools?.has('browser_cdp_read_events')).toBe(true)
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: false })
      expect(ctx.browsers.cdpDiagnosticsEnabled).toBe(false)
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('reads approved native lifecycle milestones with document cursors and unchanged empty cursors', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-events')
    const target = { tabId: 4, document: 7, controlRevision: 0, origin: 'https://native-events.test' }
    const dom = { sequence: 15, method: 'Page.lifecycleEvent', params: { name: 'DOMContentLoaded', timestamp: 12.5 }, receivedAt: '2026-12-05T00:00:00.000Z' }
    const load = { ...dom, sequence: 16, params: { name: 'load', timestamp: 13 } }
    child.responses.set('get_cdp_target', target)
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-events')
      owner.session.append('turn/start', { turn: 1 })
      await expect(ctx.browsers.readCdpEvents(owner, { tabId: 4 })).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })
      const callId = CallId('native-events-call')
      child.responses.set('cdp_read_events', { events: [dom], nextSequence: 15 })
      await expect(ctx.browsers.readCdpEvents(owner, { tabId: 4, method: 'Page.lifecycleEvent', limit: 1 }, { callId })).resolves.toEqual({ events: [dom], nextSequence: 15 })
      expect(child.requests).toEqual([
        { method: 'get_cdp_target', args: { tabId: 4 } },
        { method: 'cdp_read_events', args: { tabId: 4, afterSequence: 0, limit: 1, method: 'Page.lifecycleEvent', expectedOrigin: target.origin, expectedDocument: 7, expectedControlRevision: 0 } },
        { method: 'get_cdp_target', args: { tabId: 4 } },
      ])
      child.responses.set('cdp_read_events', { events: [load], nextSequence: 16 })
      await expect(ctx.browsers.readCdpEvents(owner, { tabId: 4, afterSequence: 15 }))
        .resolves.toEqual({ events: [load], nextSequence: 16 })
      for (const afterSequence of [16, Number.MAX_SAFE_INTEGER]) {
        child.responses.set('cdp_read_events', { events: [], nextSequence: afterSequence })
        await expect(ctx.browsers.readCdpEvents(owner, { tabId: 4, afterSequence }))
          .resolves.toEqual({ events: [], nextSequence: afterSequence })
      }
      expect(approvals).toHaveLength(4)
      expect(approvals[0]).toMatchObject({
        toolName: 'browser_cdp_read_events', callId, reason: 'Read CDP events from https://native-events.test in tab [4].',
      })
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('rejects unsupported native event filters before creating a connection', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, spawned, dispose } = await harness()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    try {
      const owner = stubAgent(ctx, 'native-event-filter')
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })
      await expect(ctx.browsers.readCdpEvents(owner, { method: 'Network.responseReceived' })).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
      await expect(ctx.browsers.readCdpEvents(owner, { afterSequence: Number.MAX_SAFE_INTEGER + 1 })).rejects.toThrow('cursor')
      expect(spawned).toHaveLength(0)
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each(['page-fields', 'event-fields', 'params-fields', 'method', 'name', 'timestamp', 'zero-timestamp', 'received-at', 'old-document', 'order', 'capacity', 'limit', 'cursor', 'old-cursor', 'empty-cursor'] as const)('rejects malformed native lifecycle event responses (%s)', async (change) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, dispose } = await harness()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const dom = { sequence: 15, method: 'Page.lifecycleEvent', params: { name: 'DOMContentLoaded', timestamp: 12.5 }, receivedAt: '2026-12-05T00:00:00.000Z' }
    const load = { ...dom, sequence: 16, params: { name: 'load', timestamp: 13 } }
    const cases: Record<typeof change, unknown> = {
      'page-fields': { events: [], nextSequence: 0, frameId: 'secret' },
      'event-fields': { events: [{ ...dom, frameId: 'secret' }], nextSequence: 15 },
      'params-fields': { events: [{ ...dom, params: { ...dom.params, frameId: 'secret' } }], nextSequence: 15 },
      method: { events: [{ ...dom, method: 'Runtime.consoleAPICalled' }], nextSequence: 15 },
      name: { events: [{ ...dom, params: { ...dom.params, name: 'networkIdle' } }], nextSequence: 15 },
      timestamp: { events: [{ ...dom, params: { ...dom.params, timestamp: -1 } }], nextSequence: 15 },
      'zero-timestamp': { events: [{ ...dom, params: { ...dom.params, timestamp: 0 } }], nextSequence: 15 },
      'received-at': { events: [{ ...dom, receivedAt: 'invalid' }], nextSequence: 15 },
      'old-document': { events: [{ ...dom, sequence: 13 }], nextSequence: 13 },
      order: { events: [load, dom], nextSequence: 15 },
      capacity: { events: [dom, load, load], nextSequence: 16 },
      limit: { events: [dom, load], nextSequence: 16 },
      cursor: { events: [dom], nextSequence: 16 },
      'old-cursor': { events: [dom], nextSequence: 15 },
      'empty-cursor': { events: [], nextSequence: 0 },
    }
    const child = new ScriptedChild('native-event-result')
    child.responses.set('get_cdp_target', { tabId: 4, document: 7, controlRevision: 0, origin: 'https://native-event-result.test' })
    child.responses.set('cdp_read_events', cases[change])
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-event-result')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })
      await expect(ctx.browsers.readCdpEvents(owner, {
        tabId: 4, ...change === 'limit' ? { limit: 1 } : {},
        ...change === 'old-cursor' || change === 'empty-cursor' ? { afterSequence: 15 } : {},
      })).rejects.toThrow('lifecycle event')
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each(['denied', 'abort', 'reenable', 'document', 'control'] as const)('withholds native lifecycle events after revocation (%s)', async (change) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const controller = new AbortController()
    const { ctx, dispose } = await harness({ approval: async () => {
      if (change === 'reenable') {
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: false })
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })
      }
      if (change === 'abort') controller.abort()
      return change === 'denied' ? 'rejected' : 'allowed-once'
    } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const target = { tabId: 4, document: 7, controlRevision: 0, origin: 'https://native-revoked.test' }
    const child = new ScriptedChild('native-revoked', async (method) => {
      if (method === 'cdp_read_events') child.responses.set('get_cdp_target', {
        ...target, ...change === 'document' ? { document: 8 } : { controlRevision: 1 },
      })
    })
    child.responses.set('get_cdp_target', target)
    child.responses.set('cdp_read_events', { events: [], nextSequence: 0 })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-revoked')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })
      await expect(ctx.browsers.readCdpEvents(owner, { tabId: 4 }, { signal: controller.signal })).rejects.toThrow()
      if (!['document', 'control'].includes(change)) expect(child.seen).not.toContain('cdp_read_events')
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each([
    { method: 'Runtime.evaluate', params: {} },
    { method: 'Page.getLayoutMetrics', params: { frameId: 'foreign' } },
    { method: 'Performance.getMetrics', params: { sessionId: 'foreign' } },
  ])('rejects unsupported native CDP methods and parameters before opening a tab ($method)', async ({ method, params }) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, spawned, dispose } = await harness()
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    try {
      const owner = stubAgent(ctx, 'native-method-policy')
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })
      await expect(ctx.browsers.sendCdpCommand(owner, method, params, undefined)).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
      expect(spawned).toHaveLength(0)
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each(['rejected', 'cancelled', 'disable', 'reenable', 'preflight-reenable', 'abort', 'result-disable', 'result-reenable', 'result-abort', 'document', 'control', 'tab', 'origin', 'malformed', 'revision-missing', 'revision-negative', 'revision-overflow'] as const)('withholds native metrics when the approval or pinned target changes (%s)', async (change) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const controller = new AbortController()
    const { ctx, dispose } = await harness({ approval: async () => {
      if (change === 'disable') await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: false })
      if (change === 'reenable') {
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: false })
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })
      }
      if (change === 'abort') controller.abort()
      return change === 'rejected' || change === 'cancelled' ? change : 'allowed-once'
    } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-race', async (method) => {
      if (method === 'cdp_command' && change === 'document') child.responses.set('get_cdp_target', { ...target, document: 8 })
      if (method === 'cdp_command' && change === 'control') child.responses.set('get_cdp_target', { ...target, controlRevision: 1 })
      if (method === 'cdp_command' && change === 'result-disable') await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: false })
      if (method === 'get_cdp_target' && change === 'preflight-reenable'
        || method === 'cdp_command' && change === 'result-reenable') {
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: false })
        await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })
      }
      if (method === 'cdp_command' && change === 'result-abort') controller.abort()
    })
    const target = {
      tabId: change === 'tab' ? 5 : 4, document: 7, origin: change === 'origin' ? 'file:///tmp' : 'https://native-race.test',
      controlRevision: change === 'revision-missing' ? undefined : change === 'revision-negative' ? -1 : change === 'revision-overflow' ? 0x1_0000_0000 : 0,
    }
    child.responses.set('get_cdp_target', change === 'malformed' ? { ...target, document: null } : target)
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-race')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })
      await expect(ctx.browsers.sendCdpCommand(owner, 'Performance.getMetrics', {}, 4, { signal: controller.signal })).rejects.toThrow()
      if (!['document', 'control', 'result-disable', 'result-reenable', 'result-abort'].includes(change)) expect(child.seen).not.toContain('cdp_command')
      if (change.includes('reenable')) expect(ctx.browsers.cdpDiagnosticsEnabled).toBe(true)
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('enforces the deployment ceiling for native CDP diagnostics', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const { ctx, dispose } = await harness({ allowFullCdpAccess: false })
    try {
      await expect(ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })).rejects.toThrow('organization policy')
      expect(ctx.browsers.cdpDiagnosticsEnabled).toBe(false)
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('forwards the pre-approval control revision after takeover and return invalidate a queued approval', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    let currentRevision = 0
    const { ctx, dispose } = await harness({ approval: async () => { currentRevision = 1; return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-takeover', async (method, args) => {
      if (method !== 'cdp_command') return
      expect(args.expectedControlRevision).toBe(0)
      expect(currentRevision).toBe(1)
      throw new Error('The native Browser control revision changed')
    })
    child.responses.set('get_cdp_target', { tabId: 4, document: 7, controlRevision: 0, origin: 'https://native-takeover.test' })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-takeover')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { nativeCdpDiagnostics: true })
      await expect(ctx.browsers.sendCdpCommand(owner, 'Page.getLayoutMetrics', {}, 4)).rejects.toThrow('control revision changed')
      expect(child.seen).toEqual(['get_cdp_target', 'cdp_command'])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each([true, false])('revokes detached downloads only for the aborted Rust connection (%s)', async (desktop) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', desktop ? '1' : '')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', desktop ? 'stdio' : '')
    const { ctx, spawned, dispose } = await harness()
    // The constructor captures native mode; the fixture owns the subsequent child transport.
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    try {
      const owner = stubAgent(ctx, 'download-owner')
      const other = stubAgent(ctx, 'other-download-owner')
      await ctx.browsers.perform(owner, { method: 'get_browser_state' })
      await ctx.browsers.perform(other, { method: 'get_browser_state' })
      owner.session.append('turn/start', { turn: 1 })
      const ended = owner.session.append('turn/end', { turn: 1, reason: { kind: 'aborted', reason: { kind: 'user' } } })
      ctx.emit('session/event', owner.session, ended)
      await vi.waitFor(() => {
        expect(spawned[0]?.seen.filter(method => method === 'cancel_browser_call')).toHaveLength(desktop ? 1 : 0)
        expect(spawned[1]?.seen).not.toContain('cancel_browser_call')
      })
    } finally {
      await dispose()
      vi.unstubAllEnvs()
    }
  })

  it.each([true, false])('offers native history and uploads only for the Rust stdio Browser connection (%s)', async (desktop) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', desktop ? '1' : '')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', desktop ? 'stdio' : '')
    const ctx = new Context()
    try {
      await ctx.plugin(MemorySettings)
      const fiber = await ctx.plugin(BrowserRuntime, { show: false })
      expect(ctx.browsers.supportedTools?.has('browser_history_search')).toBe(desktop)
      expect(ctx.browsers.supportedTools?.has('browser_upload_file')).toBe(desktop)
      expect(ctx.browsers.supportedTools?.has('browser_drop')).toBe(desktop)
      expect(ctx.browsers.supportedTools?.has('browser_find')).toBe(desktop)
      expect(ctx.browsers.supportedTools?.has('browser_back')).toBe(desktop)
      expect(ctx.browsers.supportedTools?.has('browser_navigate_back')).toBe(desktop)
      expect(ctx.browsers.supportedTools?.has('browser_forward')).toBe(desktop)
      await fiber.dispose()
    } finally {
      vi.unstubAllEnvs()
    }
  })

  it.each(['back', 'forward'] as const)('approves the resolved Windows %s destination and pins its entry and document', async (method) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('history')
    const target = { id: 13, currentId: 29, url: 'https://earlier.test/form', sourceUrl: 'https://current.test/receipt' }
    child.responses.set('get_history_target', { tabId: 4, document: 7, target })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'history-owner')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'ask' })
      const outcome = await ctx.browsers.perform(owner, { method })
      expect(approvals).toHaveLength(1)
      expect(approvals[0]?.reason).toContain('History destination https://earlier.test/form in tab [4]')
      expect(child.requests).toEqual([
        { method: 'get_history_target', args: { direction: method } },
        { method, args: { tabId: 4, expectedDocument: 7, historyTarget: target } },
        { method: 'get_browser_state', args: { waitForReady: true, tabId: 4 } },
      ])
      expect(outcome.action?.success).toBe(true)
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('withholds a denied Windows history destination and reports an exhausted history without navigating', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    let allow = false
    const { ctx, dispose } = await harness({ approval: async () => allow ? 'allowed-once' : 'rejected' })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('history')
    child.responses.set('get_history_target', { tabId: 4, document: 7, target: { id: 13, currentId: 29, url: 'https://other.test/private', sourceUrl: 'https://current.test' } })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'history-denied')
      owner.session.append('turn/start', { turn: 1 })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'ask' })
      await expect(ctx.browsers.perform(owner, { method: 'back', tabId: 4 })).rejects.toThrow('was not approved')
      expect(child.seen).toEqual(['get_history_target'])
      allow = true
      child.responses.set('get_history_target', { tabId: 4, document: 7, target: null })
      const outcome = await ctx.browsers.perform(owner, { method: 'forward', tabId: 4 })
      expect(outcome.action).toEqual({ success: false, message: 'No later page in this view.' })
      expect(child.seen).not.toContain('forward')
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('requires a fresh destination decision when a logged Windows history call is retried', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('history')
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'history-retry')
      owner.session.append('turn/start', { turn: 1 })
      const callId = CallId('history-back-retry')
      owner.session.append('tool/call', { turn: 1, step: 1, callId, name: 'browser_back', arguments: '{}' })
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'ask' })
      for (const url of ['https://first.test', 'https://second.test']) {
        child.responses.set('get_history_target', { tabId: 4, document: 7, target: { id: 13, currentId: 29, url, sourceUrl: 'https://source.test' } })
        await ctx.browsers.perform(owner, { method: 'back' }, { callId })
      }
      expect(approvals).toHaveLength(2)
      expect(approvals[0]?.reason).toContain('https://first.test')
      expect(approvals[1]?.reason).toContain('https://second.test')
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('rejects malformed Windows history entries before requesting approval or navigation', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approve = vi.fn(async () => 'allowed-once' as const)
    const { ctx, dispose } = await harness({ approval: approve })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('history')
    child.responses.set('get_history_target', { tabId: 4, document: 7, target: { id: 1, currentId: 2, url: 'file:///private', sourceUrl: 'https://current.test' } })
    electronBrowser(ctx).spawnChild = () => child
    try {
      await expect(ctx.browsers.perform(stubAgent(ctx, 'history-invalid'), { method: 'back' })).rejects.toThrow('invalid history entry')
      expect(approve).not.toHaveBeenCalled()
      expect(child.seen).toEqual(['get_history_target'])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each([{ success: true, tabId: 2 }, { success: false, tabId: 2 }, { success: true, tabId: undefined }])('preserves the action result when its trailing page observation fails %j', async ({ success, tabId }) => {
    const { ctx, dispose } = await harness()
    const child = new ScriptedChild('observation', async (method, args) => {
      if (method === 'get_browser_state' && args.metadataOnly !== true) throw new Error('page preload did not answer get_browser_state')
    })
    const action = { success, message: success ? 'Clicked Calculate' : 'Target is not a select' }
    child.responses.set('click_element', action)
    electronBrowser(ctx).spawnChild = () => child
    try {
      const result = await ctx.browsers.perform(stubAgent(ctx, 'observed-action'), { method: 'click_element', target: '#calculate', ...tabId === undefined ? {} : { tabId } })
      expect(result.action).toEqual(action)
      expect(result.observationError).toBe('Error: page preload did not answer get_browser_state')
      expect(result.state).toMatchObject({ url: 'https://observation.test', tabId: tabId ?? 1, content: '', header: '', settled: false })
      expect(child.requests.at(-1)).toEqual({ method: 'get_browser_state', args: { metadataOnly: true, ...tabId === undefined ? {} : { tabId } } })
      expect(child.seen.filter(method => method === 'click_element')).toHaveLength(1)
    } finally {
      await dispose()
    }
  })

  it('reports unavailable metadata without inventing a recovery snapshot or repeating the action', async () => {
    const { ctx, dispose } = await harness()
    const child = new ScriptedChild('missing-metadata', async (method, args) => {
      if (method === 'get_browser_state') throw new Error(args.metadataOnly === true ? 'metadata unavailable' : 'preload unavailable')
    })
    electronBrowser(ctx).spawnChild = () => child
    try {
      await expect(ctx.browsers.perform(stubAgent(ctx, 'missing-metadata'), { method: 'click_element', target: '#calculate' })).rejects.toThrow('metadata unavailable')
      expect(child.seen).toEqual(['click_element', 'get_browser_state', 'get_browser_state'])
    } finally {
      await dispose()
    }
  })

  it('keeps explicit observation failures as errors rather than inventing a page result', async () => {
    const { ctx, dispose } = await harness()
    const child = new ScriptedChild('unreadable', async (method) => {
      if (method === 'get_browser_state') throw new Error('page unavailable')
    })
    electronBrowser(ctx).spawnChild = () => child
    try {
      await expect(ctx.browsers.perform(stubAgent(ctx, 'unreadable'), { method: 'get_browser_state' })).rejects.toThrow('page unavailable')
      expect(child.seen).toEqual(['get_browser_state'])
    } finally {
      await dispose()
    }
  })

  it('cancels an aborted observation without issuing a recovery read', async () => {
    const { ctx, dispose } = await harness()
    const controller = new AbortController()
    const child = new ScriptedChild('aborted', async (method) => {
      if (method === 'get_browser_state') controller.abort(new Error('cancelled by user'))
    })
    electronBrowser(ctx).spawnChild = () => child
    try {
      await expect(ctx.browsers.perform(stubAgent(ctx, 'abort-observation'), { method: 'click_element', target: '#calculate' }, { signal: controller.signal })).rejects.toThrow('cancelled by user')
      expect(child.seen).toEqual(['click_element', 'get_browser_state', 'cancel_browser_call'])
    } finally {
      await dispose()
    }
  })

  it('does not infer an action result after an action request fails', async () => {
    const { ctx, dispose } = await harness()
    const child = new ScriptedChild('unknown-action', async (method) => {
      if (method === 'click_element') throw new Error('action acknowledgement timed out')
    })
    electronBrowser(ctx).spawnChild = () => child
    try {
      await expect(ctx.browsers.perform(stubAgent(ctx, 'unknown-action'), { method: 'click_element', target: '#calculate' })).rejects.toThrow('action acknowledgement timed out')
      expect(child.seen).toEqual(['click_element'])
    } finally {
      await dispose()
    }
  })

  it.each(['relative', 'file:///private'])('rejects an invalid initial page %s', (homeUrl) => {
    expect(() => new BrowserSessionService(new Context(), { homeUrl })).toThrow('absolute http(s) URL')
  })

  it.each(['http://example.test', 'https://example.test'])('passes the normalized home page %s', async (homeUrl) => {
    const { ctx, dispose } = await harness({ config: { homeUrl, userDataDir: '/custom/profile' } })
    const spawn = vi.fn<NonNullable<BrowserSessionService['spawnChild']>>(() => new ScriptedChild('home'))
    electronBrowser(ctx).spawnChild = spawn
    await ctx.browsers.perform(stubAgent(ctx, 'home'), { method: 'get_browser_state' })
    const args = spawn.mock.calls[0]!
    expect(JSON.parse(args[1][1]!)).toMatchObject({ homeUrl: `${homeUrl}/`, userDataDir: '/custom/profile' })
    await dispose()
  })

  it('rejects malformed screenshot metadata and timestamps from Electron', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'screenshot')
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    for (const value of [null, [], { ...screenshot('bad'), mediaType: 'image/jpeg' },
      { ...screenshot('bad'), capturedAt: 'invalid' }, { ...screenshot('bad'), clip: null },
      { ...screenshot('bad'), clip: [] }, { ...screenshot('bad'), clip: { x: 1, y: 2, width: 3 } }]) {
      spawned[0]!.responses.set('browser_screenshot', value)
      await expect(ctx.browsers.takeScreenshot(owner)).rejects.toThrow('invalid screenshot')
    }
    const clipped = { ...screenshot('bad'), mode: 'clip', clip: { x: 1, y: 2, width: 3, height: 4 } }
    spawned[0]!.responses.set('browser_screenshot', clipped)
    await expect(ctx.browsers.takeScreenshot(owner)).resolves.toMatchObject({ clip: clipped.clip, mode: 'clip' })
    const signal = new AbortController().signal
    await expect(ctx.browsers.takeScreenshot(owner, { callId: CallId('legacy'), signal })).resolves.toMatchObject({ mode: 'clip' })
    await expect(ctx.browsers.takeScreenshot(owner, { fullPage: true }, { callId: CallId('options'), signal }))
      .resolves.toMatchObject({ mode: 'clip' })
    await dispose()
  })

  it('rejects malformed child history, page identity, and CDP replies', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'wire')
    owner.session.append('turn/start', { turn: 1 })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { historyAccessPolicy: 'allow', fullCdpAccess: true })
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    const child = spawned[0]!
    const history = { url: 'https://example.test', title: 'Page', visitedAt: '2026-09-01' }
    for (const value of [null, Array.from({ length: 21 }, () => history), [null], [{}],
      [{ ...history, url: 'invalid' }], [{ ...history, url: 'file:///private' }]]) {
      child.responses.set('search_browser_history', value)
      await expect(ctx.browsers.searchHistory(owner, 'page')).rejects.toThrow('invalid history')
    }
    const identity = { url: 'https://example.test', title: 'Page', tabId: 1, activeTabId: 1, settled: true }
    for (const value of [null, [], {}, { ...identity, url: 'invalid' }, { ...identity, tabId: 2 }]) {
      child.responses.set('get_page_identity', value)
      await expect(ctx.browsers.currentPage(owner, {}, 1)).rejects.toThrow(/invalid page|wrong tab/)
    }
    child.responses.set('get_page_identity', identity)
    await expect(ctx.browsers.currentPage(owner, {}, 1)).resolves.toEqual(identity)
    for (const value of [null, [], { data: 'x'.repeat(1_048_576) }]) {
      child.responses.set('cdp_command', value)
      await expect(ctx.browsers.sendCdpCommand(owner, 'Runtime.evaluate', {}, undefined)).rejects.toThrow(/CDP result/)
    }
    for (const value of [null, [], {}, { nextSequence: 0, events: [], data: 'x'.repeat(1_048_576) },
      { nextSequence: 0, events: [null] }, { nextSequence: 0, events: [{}] }]) {
      child.responses.set('cdp_read_events', value)
      await expect(ctx.browsers.readCdpEvents(owner, {})).rejects.toThrow(/CDP event/)
    }
    for (const method of ['get_cdp_target', 'get_upload_target']) {
      child.responses.set(method, {})
      if (method === 'get_upload_target') {
        await expect(ctx.browsers.perform(owner, { method: 'upload_file', filePath: UPLOAD_FIXTURE, index: 1 }))
          .rejects.toThrow('upload target is unavailable')
      } else {
        await expect(ctx.browsers.sendCdpCommand(owner, 'Runtime.evaluate', {}, undefined)).rejects.toThrow('CDP target is unavailable')
        await expect(ctx.browsers.readCdpEvents(owner, {})).rejects.toThrow('CDP target is unavailable')
      }
    }
    await dispose()
  })

  it('validates file, query and CDP inputs before dispatch', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'inputs')
    for (const tabId of [0, 1.5]) {
      await expect(ctx.browsers.currentPage(owner, {}, tabId)).rejects.toThrow('tabId')
      await expect(ctx.browsers.sendCdpCommand(owner, 'Runtime.evaluate', {}, tabId)).rejects.toThrow('tabId')
    }
    for (const query of [' ', 'x'.repeat(257)]) await expect(ctx.browsers.searchHistory(owner, query)).rejects.toThrow('query')
    for (const method of ['Runtime', `${'x'.repeat(129)}.evaluate`]) {
      await expect(ctx.browsers.sendCdpCommand(owner, method, {}, undefined)).rejects.toThrow('syntax')
    }
    for (const params of [null, []]) {
      await expect(ctx.browsers.sendCdpCommand(owner, 'Runtime.evaluate', params, undefined)).rejects.toThrow('JSON object')
    }
    await expect(ctx.browsers.perform(owner, { method: 'upload_file', index: 1, filePath: 'relative.txt' })).rejects.toThrow('absolute')
    await expect(ctx.browsers.perform(owner, { method: 'upload_file', index: 1, filePath: fileURLToPath(new URL('.', import.meta.url)) }))
      .rejects.toThrow('regular file')
    expect(spawned).toHaveLength(0)
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { fullCdpAccess: true })
    for (const method of ['DOM.setFileInputFiles', 'Input.dispatchDragEvent']) {
      await expect(ctx.browsers.sendCdpCommand(owner, method, {}, undefined)).rejects.toThrow('Use browser_upload_file')
    }
    await dispose()
  })

  it('binds every dropped file to the explicit approved tab', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'drop')
    owner.session.append('turn/start', { turn: 1 })
    await ctx.browsers.perform(owner, { method: 'drop', index: 1, filePaths: [UPLOAD_FIXTURE], data: {}, tabId: 2 })
    expect(spawned[0]!.requests).toContainEqual({
      method: 'drop', args: { index: 1, filePaths: [realpathSync(UPLOAD_FIXTURE)], data: {}, tabId: 2, expectedOrigin: 'https://child-0.test' },
    })
    await dispose()
  })

  it('rejects reads, screenshots and CDP after control is disabled or the service is disposed', async () => {
    const { ctx, dispose } = await harness()
    const owner = stubAgent(ctx, 'disabled')
    const service = ctx.browsers
    await service.perform(owner, { method: 'get_browser_state' })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { controlEnabled: false })
    const calls = [() => service.takeScreenshot(owner), () => service.searchHistory(owner, 'page'),
      () => service.sendCdpCommand(owner, 'Runtime.evaluate', {}, undefined)]
    await expect(service.currentPage(owner)).rejects.toMatchObject({ code: 'BROWSER_DISABLED' })
    for (const call of calls) await expect(call()).rejects.toMatchObject({ code: 'BROWSER_DISABLED' })
    await dispose()
    for (const call of calls) await expect(call()).rejects.toMatchObject({ code: 'BROWSER_DISPOSING' })
  })

  it('requires the approval service even after CDP is enabled', async () => {
    const { ctx, dispose } = await harness({ approval: false })
    const owner = stubAgent(ctx, 'approval')
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { fullCdpAccess: true })
    await expect(ctx.browsers.sendCdpCommand(owner, 'Runtime.evaluate', {}, undefined)).rejects.toThrow('no approval service')
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'ask' })
    await expect(ctx.browsers.perform(owner, { method: 'get_browser_state' })).rejects.toThrow('no approval service')
    await dispose()
  })

  it.each(['disabled', 'blocked'])('rechecks browsing after approval becomes %s', async (change) => {
    const decision = Promise.withResolvers<ApprovalOutcome>()
    const approval = vi.fn(() => decision.promise)
    const { ctx, spawned, dispose } = await harness({ approval })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'ask' })
    const owner = stubAgent(ctx, 'revoked')
    owner.session.append('turn/start', { turn: 1 })
    const action = ctx.browsers.perform(owner, { method: 'get_browser_state' })
    const rejected = expect(action).rejects.toThrow('was not approved')
    await vi.waitFor(() => { expect(approval).toHaveBeenCalledOnce() })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, change === 'disabled' ? { controlEnabled: false } : { navigationPolicy: 'block' })
    decision.resolve('allowed-once')
    await rejected
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('denies native media without a question provider and routes download filenames to approval', async () => {
    const approval = vi.fn((_request: ApprovalRequest) => Promise.resolve<ApprovalOutcome>('allowed-once'))
    const { ctx, spawned, dispose } = await harness({ approval })
    const owner = stubAgent(ctx, 'native')
    owner.session.append('turn/start', { turn: 1 })
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    const child = spawned[0]!
    for (const [id, request] of [
      [1, { kind: 'media', origin: 'https://example.test' }],
      [2, { kind: 'download', origin: 'https://example.test', filename: 'report.pdf' }],
      [3, { kind: 'navigation', origin: 'https://example.test' }],
    ] as const) {
      child.stdout.write(`${JSON.stringify({ event: 'browser:permission', id, request })}\n`)
      await vi.waitFor(() => { expect(child.requests.find(row => row.method === 'browser_permission_response' && row.args.id === id))
        .toMatchObject({ args: id === 1 ? { id } : { id, choice: 'once' } }) })
    }
    expect(approval.mock.calls[0]?.[0].reason).toContain('report.pdf from https://example.test')
    await dispose()
  })

  it.each([
    { selected: ['Allow once'], choice: 'once' }, { selected: ['Always allow'], choice: 'always' },
    { selected: ['Block'], choice: 'block' }, { selected: ['unexpected'] },
    { selected: [] }, { selected: ['Allow once', 'Block'] }, { selected: ['Allow once'], custom: 'typed' },
  ])('maps media permission answers %j', async ({ selected, choice, ...answer }) => {
    const { ctx, spawned, dispose } = await harness()
    await ctx.plugin(UserQuestionService)
    ctx.userQuestions.registerProvider({ ask: async () => ({ answers: [{ id: 'browser-permission', selected, ...answer }] }) })
    const owner = stubAgent(ctx, 'media')
    ctx.agents.register(owner)
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    const child = spawned[0]!
    child.stdout.write(`${JSON.stringify({ event: 'browser:permission', id: 1, request: { kind: 'media', origin: 'https://example.test' } })}\n`)
    await vi.waitFor(() => { expect(child.requests.find(row => row.method === 'browser_permission_response')?.args)
      .toEqual(choice === undefined ? { id: 1 } : { id: 1, choice }) })
    await dispose()
  })

  it('uses the selected Hydra model for a native PageAgent request', async () => {
    const { ctx, spawned, dispose } = await harness()
    await ctx.plugin(LlmRuntime)
    class Model extends LlmAdapter {
      async * stream(): AsyncIterable<StreamChunk> { yield { type: 'finish', reason: { kind: 'stop' } } }
    }
    ctx.llm.registerAdapter(['test'], new Model())
    const scope = ctx.plugin({ inject: ['llm'], apply() {} })
    await scope.await()
    const owner = { ...stubAgent(ctx, 'model'), ctx: scope.ctx, options: { provider: 'test', model: 'test' } }
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    const child = spawned[0]!
    child.stdout.write(`${JSON.stringify({ event: 'page-agent:llm', id: 1, tabId: 1, request: { messages: [{ role: 'user', content: 'Inspect' }] } })}\n`)
    await vi.waitFor(() => { expect(child.requests.find(row => row.method === 'page_agent_llm_response')).toBeDefined() })
    const response = child.requests.find(row => row.method === 'page_agent_llm_response')!.args
    expect(response.error).toBeUndefined()
    expect(response).toMatchObject({ callId: 1, ok: true })
    await dispose()
  })

  it('applies settings changed during startup and fails closed when control is revoked', async () => {
    const { ctx, dispose } = await harness()
    const spawned = Promise.withResolvers<ScriptedChild>()
    electronBrowser(ctx).spawnChild = () => {
      const child = new ScriptedChild('starting', undefined, undefined, false)
      spawned.resolve(child)
      return child
    }
    const action = ctx.browsers.perform(stubAgent(ctx, 'starting'), { method: 'get_browser_state' })
    const rejected = expect(action).rejects.toMatchObject({ code: 'BROWSER_DISABLED' })
    const child = await spawned.promise
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { controlEnabled: false, webDestination: 'system' })
    child.stdout.write('{"event":"ready"}\n')
    await rejected
    expect(child.requests).toContainEqual(expect.objectContaining({ method: 'configure_browser' }))
    await dispose()
  })

  it.each(['owner', 'service'])('closes a browser that becomes ready while its %s is ending', async (scope) => {
    const { ctx, dispose } = await harness()
    const owner = stubAgent(ctx, 'ready-race')
    const spawned = Promise.withResolvers<ScriptedChild>()
    electronBrowser(ctx).spawnChild = () => {
      const child = new ScriptedChild('ready', undefined, undefined, false)
      spawned.resolve(child)
      return child
    }
    const service = ctx.browsers
    const action = service.perform(owner, { method: 'get_browser_state' })
    const settled = Promise.allSettled([action])
    const child = await spawned.promise
    child.stdout.write('{"event":"ready"}\n')
    if (scope === 'owner') await service.close(owner)
    else await dispose()
    await settled
    expect(child.stdin.writableEnded).toBe(true)
    if (scope === 'owner') await dispose()
  })

  it.each([false, true])('reports settings dispatch failures unless disposal is in progress (%s)', async (ending) => {
    const { ctx, dispose } = await harness()
    const failure = Promise.withResolvers<undefined>()
    const requests: string[] = []
    electronBrowser(ctx).spawnChild = () => new ScriptedChild('failed', async (method) => {
      if (method === 'configure_browser' || method === 'page_agent_stop') {
        requests.push(method)
        await failure.promise
      }
    })
    await ctx.browsers.perform(stubAgent(ctx, 'failed'), { method: 'get_browser_state' })
    const warn = vi.spyOn(ctx.logger, 'warn').mockImplementation(() => {})
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { controlEnabled: false })
    await vi.waitFor(() => { expect(requests).toHaveLength(2) })
    const disposal = ending ? dispose() : undefined
    failure.reject(new Error('child failed'))
    await disposal
    if (!ending) {
      await vi.waitFor(() => { expect(warn).toHaveBeenCalledTimes(2) })
      await dispose()
    }
    warn.mockRestore()
  })

  it('serializes tab lifecycle actions and lets stop run after browsing is blocked', async () => {
    const { ctx, dispose } = await harness()
    const owner = stubAgent(ctx, 'tabs')
    for (const method of ['open_new_tab', 'switch_to_tab', 'close_tab'] as const) {
      await ctx.browsers.perform(owner, { method, tabId: 1 }, { captureState: false })
    }
    expect(ctx.browsers.experimentalScriptExecution).toBe(false)
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'block' })
    await expect(ctx.browsers.perform(owner, { method: 'page_agent_stop' })).resolves.toHaveProperty('action.success', true)
    await dispose()
  })

  it.each(['browsing', 'downloads', 'uploads'] as const)('enforces all three global modes for %s', async (capability) => {
    for (const mode of ['allow', 'ask', 'block'] as const) {
      const decision = Promise.withResolvers<ApprovalOutcome>()
      const approval = vi.fn(() => decision.promise)
      const { ctx, spawned, dispose } = await harness({ approval })
      const owner = stubAgent(ctx, 'permission-matrix')
      owner.session.append('turn/start', { turn: 1 })
      owner.session.append('user/message', createUserMessage({
        content: [{ type: 'text', text: 'Upload the generated artifact.' }], source: { kind: 'user' },
      }), { surfaceOp: 'append' })
      if (capability === 'downloads') await ctx.browsers.perform(owner, { method: 'get_browser_state' })
      const permissions = { browsing: 'allow', downloads: 'allow', uploads: 'allow', [capability]: mode }
      await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { browserPermissions: permissions })
      let result: Promise<unknown>
      if (capability === 'downloads') {
        const child = spawned[0]!
        child.stdout.write(`${JSON.stringify({
          event: 'browser:permission', id: 42,
          request: { kind: 'download', origin: 'https://second.test', filename: 'report.zip' },
        })}\n`)
        result = vi.waitFor(() => {
          const response = child.requests.find(request => request.method === 'browser_permission_response')
          expect(response?.args.id).toBe(42)
          expect(response?.args.choice).toBe(mode === 'block' ? undefined : 'once')
        })
      } else {
        const action = ctx.browsers.perform(owner, capability === 'browsing'
          ? { method: 'navigate', url: 'https://second.test' }
          : { method: 'upload_file', index: 3, filePath: UPLOAD_FIXTURE })
        result = mode === 'block'
          ? expect(action).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
          : action
      }
      if (mode === 'ask') {
        await vi.waitFor(() => { expect(approval).toHaveBeenCalledOnce() })
        expect(spawned.flatMap(child => child.seen)).not.toContain(capability === 'uploads' ? 'upload_file' : 'navigate')
        if (capability === 'downloads') expect(spawned[0]!.seen).not.toContain('browser_permission_response')
        decision.resolve('allowed-once')
      }
      await result
      if (mode !== 'ask') expect(approval).not.toHaveBeenCalled()
      expect(ctx.settings.describe().find(row => row.ns === BROWSER_SETTINGS_NAMESPACE)?.value)
        .toMatchObject({ browserPermissions: permissions })
      await dispose()
    }
  })
  it('applies global capability modes independently before execution', async () => {
    const { ctx, spawned, dispose } = await harness({ approval: false })
    const owner = stubAgent(ctx, 'agent-a')
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, {
      browserPermissions: { browsing: 'block', downloads: 'allow', uploads: 'ask' },
    })
    await expect(ctx.browsers.perform(owner, { method: 'navigate', url: 'https://example.test' }))
      .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(spawned).toHaveLength(0)

    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, {
      browserPermissions: { browsing: 'allow', downloads: 'allow', uploads: 'block' },
    })
    owner.session.append('turn/start', { turn: 1 })
    owner.session.append('user/message', createUserMessage({
      content: [{ type: 'text', text: `Use ${UPLOAD_FIXTURE}` }], source: { kind: 'user' },
    }), { surfaceOp: 'append' })
    await expect(ctx.browsers.perform(owner, { method: 'upload_file', index: 3, filePath: UPLOAD_FIXTURE }))
      .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(spawned).toHaveLength(0)
    await dispose()
  })
  it.each(['action', 'owner', 'service'])('cancels startup when its %s is stopped', async (stopped) => {
    const { ctx, dispose } = await harness()
    const owner = stubAgent(ctx, 'starting')
    const controller = new AbortController()
    const spawned = Promise.withResolvers<ScriptedChild>()
    electronBrowser(ctx).spawnChild = () => {
      const child = new ScriptedChild('starting', undefined, undefined, false)
      spawned.resolve(child)
      return child
    }
    const service = ctx.browsers
    const action = service.perform(owner, { method: 'get_browser_state' }, { signal: controller.signal })
    const rejected = expect(action).rejects.toMatchObject({ name: 'AbortError' })
    const child = await spawned.promise
    if (stopped === 'action') controller.abort()
    else if (stopped === 'owner') await disposeAgentScope(owner)
    else await dispose()
    await rejected
    expect(child.stdin.writableEnded).toBe(true)
    expect(await service.close(owner)).toBe(false)
    if (stopped !== 'service') await dispose()
  })

  it('starts one window on the first action and reuses it after that', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    expect(spawned).toHaveLength(0)

    const first = await ctx.browsers.perform(owner, { method: 'navigate', url: 'https://example.test' })
    expect(spawned).toHaveLength(1)
    expect(first.action).toEqual({ success: true, message: 'navigate on child-0' })
    expect(first.state.title).toBe('child-0')

    await ctx.browsers.perform(owner, { method: 'click_element', index: 2 })
    await ctx.browsers.perform(owner, { method: 'find_element', query: 'Requester' })
    await ctx.browsers.perform(owner, { method: 'fill_fields', fields: [{ name: 'who', text: 'Ada' }] })
    expect(spawned).toHaveLength(1)
    expect(spawned[0]?.seen).toEqual([
      'navigate', 'get_browser_state', 'click_element', 'get_browser_state',
      'find_element', 'get_browser_state', 'fill_fields', 'get_browser_state',
    ])

    await dispose()
  })

  it('reads state without claiming an action was taken', async () => {
    const { ctx, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    const outcome = await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    expect(outcome).not.toHaveProperty('action')
    expect(outcome.state.url).toBe('https://child-0.test')
    await dispose()
  })

  it('returns no page without starting an owner browser', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')

    await expect(ctx.browsers.currentPage(owner)).resolves.toBeUndefined()
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('reads live page identity through the child without requesting browser state', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    spawned[0]?.requests.splice(0)

    await expect(ctx.browsers.currentPage(owner)).resolves.toEqual({
      url: 'https://child-0.test',
      title: 'child-0',
      tabId: 1,
      activeTabId: 1,
      settled: true,
    })
    expect(spawned[0]?.requests).toEqual([{ method: 'get_page_identity', args: {} }])
    await dispose()
  })

  it('applies browsing policy to an existing page identity read', async () => {
    const { ctx, spawned, dispose } = await harness({ approval: false })
    const owner = stubAgent(ctx, 'agent-a')
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, {
      browserPermissions: { browsing: 'block', downloads: 'allow', uploads: 'allow' },
    })

    await expect(ctx.browsers.currentPage(owner)).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(spawned[0]?.seen).not.toContain('get_page_identity')
    await dispose()
  })

  it('does not prompt for a background page identity read under ask policy', async () => {
    const approval = vi.fn(() => Promise.resolve<ApprovalOutcome>('allowed-once'))
    const { ctx, spawned, dispose } = await harness({ approval })
    const owner = stubAgent(ctx, 'agent-a')
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, {
      browserPermissions: { browsing: 'ask', downloads: 'allow', uploads: 'allow' },
    })

    await expect(ctx.browsers.currentPage(owner)).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(approval).not.toHaveBeenCalled()
    expect(spawned[0]?.seen).not.toContain('get_page_identity')
    await dispose()
  })

  it('shares browsing approval within an active logged call while rechecking policy and reused ids', async () => {
    const approval = vi.fn(() => Promise.resolve<ApprovalOutcome>('allowed-once'))
    const { ctx, dispose } = await harness({ approval })
    const owner = stubAgent(ctx, 'agent-a')
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, {
      browserPermissions: { browsing: 'ask', downloads: 'allow', uploads: 'allow' },
    })
    const callId = CallId('reused-id')
    const execution = { callId, signal: new AbortController().signal }
    const call = { turn: 1, step: 1, callId, name: 'browser_click', arguments: '{"target":"#save"}' }
    owner.session.append('turn/start', { turn: 1 })
    const callSeq = owner.session.events.length
    owner.session.append('tool/call', call)
    await ctx.browsers.currentPage(owner, execution)
    await ctx.browsers.perform(owner, { method: 'get_browser_state', snapshot: { target: '#title' } }, execution)
    await ctx.browsers.perform(owner, { method: 'click_element', target: '#save' }, execution)
    expect(approval).toHaveBeenCalledTimes(1)
    expect(approval).toHaveBeenLastCalledWith(expect.objectContaining({ toolName: 'browser_click' }))
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, {
      browserPermissions: { browsing: 'block', downloads: 'allow', uploads: 'allow' },
    })
    await expect(ctx.browsers.currentPage(owner, execution)).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, {
      browserPermissions: { browsing: 'ask', downloads: 'allow', uploads: 'allow' },
    })
    await expect(ctx.browsers.currentPage(owner, { callId, signal: AbortSignal.abort() })).rejects.toBeDefined()
    owner.session.append('tool/result', {
      turn: 1, step: 1, message: createToolResultMessage({ callId, content: [], isError: false }),
    }, { surfaceOp: 'append', sourceEventSeqs: [callSeq] })
    await ctx.browsers.currentPage(owner, execution)
    expect(approval).toHaveBeenCalledTimes(2)
    owner.session.append('tool/call', { ...call, step: 2 })
    await ctx.browsers.currentPage(owner, execution)
    expect(approval).toHaveBeenCalledTimes(3)
    await ctx.browsers.currentPage(owner, execution)
    expect(approval).toHaveBeenCalledTimes(3)
    await dispose()
  })

  it('captures and validates the selected viewport without accepting a tab target', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')

    await expect(ctx.browsers.takeScreenshot(owner)).resolves.toEqual(screenshot('child-0'))
    expect(spawned[0]?.requests).toEqual([{ method: 'browser_screenshot', args: {} }])
    await dispose()
  })

  it('rejects malformed, non-HTTP(S), or out-of-bounds screenshot results', async () => {
    const oversizedPng = Buffer.from(PNG_1X1)
    oversizedPng.writeUInt32BE(2_001, 16)
    const cases: Array<{ value: unknown; message: RegExp }> = [
      { value: { ...screenshot('bad-base64'), data: `${PNG_1X1.toString('base64')}=` }, message: /canonical base64/ },
      { value: { ...screenshot('bad-bytes'), bytes: PNG_1X1.length + 1 }, message: /invalid PNG/ },
      { value: { ...screenshot('bad-size'), width: 2 }, message: /mismatched screenshot dimensions/ },
      {
        value: {
          ...screenshot('oversized'),
          data: oversizedPng.toString('base64'),
          bytes: oversizedPng.length,
          width: 2_001,
        },
        message: /configured bounds/,
      },
      { value: { ...screenshot('wrong-page'), url: 'about:blank' }, message: /non-HTTP\(S\)/ },
    ]

    for (const [index, test] of cases.entries()) {
      const { ctx, spawned, dispose } = await harness()
      const owner = stubAgent(ctx, `invalid-${index}`)
      electronBrowser(ctx).spawnChild = () => {
        const child = new ScriptedChild(`invalid-${index}`, undefined, test.value)
        spawned.push(child)
        return child
      }
      await expect(ctx.browsers.takeScreenshot(owner)).rejects.toThrow(test.message)
      await dispose()
    }
  })

  it('sends an action as its method name plus every remaining property', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    await ctx.browsers.perform(owner, { method: 'scroll', down: true, numPages: 1, pixels: 200 })
    expect(spawned[0]?.requests[0]).toEqual({
      method: 'scroll',
      args: { down: true, numPages: 1, pixels: 200 },
    })
    await dispose()
  })

  it('rejects experimental JavaScript before starting a browser unless the host enabled it', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    await expect(ctx.browsers.perform(owner, { method: 'execute_javascript', script: 'return document.title' }))
      .rejects.toThrow('experimental browser JavaScript is disabled by the host')
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('resolves and validates an upload file before exposing it to Electron', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    const missing = `${UPLOAD_FIXTURE}.missing`
    owner.session.append('turn/start', { turn: 1 })
    owner.session.append('user/message', createUserMessage({
      content: [{ type: 'text', text: `Use ${UPLOAD_FIXTURE} or ${missing}` }],
      source: { kind: 'user' },
    }), { surfaceOp: 'append' })
    const callId = CallId('upload-call')
    const signal = new AbortController().signal
    await ctx.browsers.perform(
      owner,
      { method: 'upload_file', index: 3, filePath: UPLOAD_FIXTURE },
      { callId, signal },
    )
    expect(spawned[0]?.requests.slice(0, 2)).toEqual([
      { method: 'get_upload_target', args: {} },
      {
        method: 'upload_file',
        args: {
          index: 3,
          filePath: realpathSync(UPLOAD_FIXTURE),
          expectedOrigin: 'https://child-0.test',
          tabId: 1,
        },
      },
    ])
    expect(owner.session.events.find(event => event.type === 'approval/asked')?.data).toMatchObject({
      callId,
      reason: `Browser permissions: uploads. Action: browser_upload_file. Upload ${realpathSync(UPLOAD_FIXTURE)} to https://child-0.test in tab [1] through input [3].`,
    })
    await expect(ctx.browsers.perform(owner, { method: 'upload_file', index: 3, filePath: missing }))
      .rejects.toThrow(/existing readable regular file/)
    expect(spawned[0]?.requests.some(request => request.args.filePath === missing)).toBe(false)
    await dispose()
  })

  it.each([0, 0xffff_fffe])('pins an approved Windows upload to its native control revision (%s)', async (controlRevision) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-upload')
    child.responses.set('get_upload_target', { tabId: 4, origin: 'https://native-upload.test', document: 7, controlRevision })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-upload')
      owner.session.append('turn/start', { turn: 1 })
      const callId = CallId('native-upload-call')
      await ctx.browsers.perform(owner, { method: 'upload_file', tabId: 4, index: 3, filePath: UPLOAD_FIXTURE }, { callId })
      expect(child.requests.slice(0, 2)).toEqual([
        { method: 'get_upload_target', args: { tabId: 4 } },
        { method: 'upload_file', args: { tabId: 4, index: 3, filePath: realpathSync(UPLOAD_FIXTURE),
          expectedOrigin: 'https://native-upload.test', expectedDocument: 7, expectedControlRevision: controlRevision } },
      ])
      expect(approvals).toHaveLength(1)
      expect(approvals[0]).toMatchObject({ toolName: 'browser_upload_file', callId,
        reason: `Browser permissions: uploads. Action: browser_upload_file. Upload ${realpathSync(UPLOAD_FIXTURE)} to https://native-upload.test in tab [4] through input [3].` })
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it.each([
    { name: 'null', value: null },
    { name: 'array', value: [] },
    { name: 'empty', value: {} },
    { name: 'file origin', patch: { origin: 'file:///tmp/private' } },
    { name: 'noncanonical origin', patch: { origin: 'https://native-upload.test/' } },
    { name: 'credential origin', patch: { origin: 'https://user:password@native-upload.test' } },
    { name: 'zero tab', patch: { tabId: 0 } },
    { name: 'wrong tab', patch: { tabId: 5 } },
    { name: 'overflow tab', patch: { tabId: 0x1_0000_0000 } },
    { name: 'missing document', patch: { document: undefined } },
    { name: 'zero document', patch: { document: 0 } },
    { name: 'overflow document', patch: { document: 0x1_0000_0000 } },
    { name: 'missing control revision', patch: { controlRevision: undefined } },
    { name: 'negative control revision', patch: { controlRevision: -1 } },
    { name: 'fractional control revision', patch: { controlRevision: 0.5 } },
    { name: 'string control revision', patch: { controlRevision: '0' } },
    { name: 'saturated control revision', patch: { controlRevision: 0xffff_ffff } },
    { name: 'overflow control revision', patch: { controlRevision: 0x1_0000_0000 } },
    { name: 'extra target field', patch: { frameId: 'foreign' } },
  ])('rejects an invalid Windows upload target before approval ($name)', async (test) => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    const approvals: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: async (request) => { approvals.push(request); return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-upload-target')
    child.responses.set('get_upload_target', 'value' in test ? test.value : {
      tabId: 4, origin: 'https://native-upload.test', document: 7, controlRevision: 0, ...test.patch,
    })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-upload-target')
      owner.session.append('turn/start', { turn: 1 })
      await expect(ctx.browsers.perform(owner, { method: 'upload_file', tabId: 4, index: 3, filePath: UPLOAD_FIXTURE }))
        .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED', message: 'browser upload target is unavailable' })
      expect(approvals).toHaveLength(0)
      expect(child.seen).toEqual(['get_upload_target'])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('retains the upload revision approved before takeover and return', async () => {
    vi.stubEnv('HYDRA_RUST_DESKTOP_HOST', '1')
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', 'stdio')
    let currentRevision = 0
    const { ctx, dispose } = await harness({ approval: async () => { currentRevision = 1; return 'allowed-once' } })
    vi.stubEnv('HYDRA_DESKTOP_BROWSER_BRIDGE', '')
    const child = new ScriptedChild('native-upload-takeover', async (method, args) => {
      if (method !== 'upload_file') return
      expect(args.expectedControlRevision).toBe(0)
      expect(currentRevision).toBe(1)
      throw new Error('The native Browser control revision changed')
    })
    child.responses.set('get_upload_target', { tabId: 4, origin: 'https://native-upload.test', document: 7, controlRevision: 0 })
    electronBrowser(ctx).spawnChild = () => child
    try {
      const owner = stubAgent(ctx, 'native-upload-takeover')
      owner.session.append('turn/start', { turn: 1 })
      await expect(ctx.browsers.perform(owner, { method: 'upload_file', tabId: 4, index: 3, filePath: UPLOAD_FIXTURE }))
        .rejects.toThrow('control revision changed')
      expect(child.seen).toEqual(['get_upload_target', 'upload_file'])
    } finally { await dispose(); vi.unstubAllEnvs() }
  })

  it('requires upload approval for a generated file even when its path is absent from the user message', async () => {
    const decision = Promise.withResolvers<ApprovalOutcome>()
    const approval = vi.fn((_request: ApprovalRequest) => decision.promise)
    const { ctx, spawned, dispose } = await harness({ approval })
    const owner = stubAgent(ctx, 'agent-a')
    owner.session.append('turn/start', { turn: 1 })
    owner.session.append('user/message', createUserMessage({
      content: [{ type: 'text', text: 'Upload the generated artifact.' }],
      source: { kind: 'user' },
    }), { surfaceOp: 'append' })
    const upload = ctx.browsers.perform(owner, { method: 'upload_file', index: 3, filePath: UPLOAD_FIXTURE })
    const denied = expect(upload).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    await vi.waitFor(() => { expect(approval).toHaveBeenCalledOnce() })
    expect(approval.mock.calls[0]?.[0].reason).toContain(realpathSync(UPLOAD_FIXTURE))
    expect(spawned.flatMap(child => child.seen)).not.toContain('upload_file')
    decision.resolve('rejected')
    await denied
    expect(spawned.flatMap(child => child.seen)).not.toContain('upload_file')
    await dispose()
  })

  it('blocks uploads before exposing a file to Electron', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    owner.session.append('turn/start', { turn: 1 })
    owner.session.append('user/message', createUserMessage({
      content: [{ type: 'text', text: `Use ${UPLOAD_FIXTURE}` }],
      source: { kind: 'user' },
    }), { surfaceOp: 'append' })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { uploadPolicy: 'block' })

    await expect(ctx.browsers.perform(owner, { method: 'upload_file', index: 3, filePath: UPLOAD_FIXTURE }))
      .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('allows history without prompting and sends only the bounded search contract', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { historyAccessPolicy: 'allow' })

    await expect(ctx.browsers.searchHistory(owner, ' orders ')).resolves.toEqual([{
      url: 'https://child-0.test/history',
      title: 'History child-0',
      visitedAt: '2026-08-26T00:00:00.000Z',
    }])
    expect(spawned[0]?.requests).toEqual([{
      method: 'search_browser_history',
      args: { query: 'orders', limit: 20 },
    }])
    expect(owner.session.events.some(event => event.type === 'approval/asked')).toBe(false)
    await dispose()
  })

  it('blocks history before starting Electron', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { historyAccessPolicy: 'block' })

    await expect(ctx.browsers.searchHistory(owner, 'orders'))
      .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('waits for explicit history approval before starting Electron', async () => {
    const decision = Promise.withResolvers<ApprovalOutcome>()
    const asked = Promise.withResolvers<ApprovalRequest>()
    const { ctx, spawned, dispose } = await harness({
      approval: (request) => {
        asked.resolve(request)
        return decision.promise
      },
    })
    const owner = stubAgent(ctx, 'agent-a')
    owner.session.append('turn/start', { turn: 1 })
    const callId = CallId('history-call')
    const signal = new AbortController().signal

    const search = ctx.browsers.searchHistory(owner, 'orders', { callId, signal })
    const request = await asked.promise
    expect(request.agent).toBe(owner)
    expect(request.signal).toBe(signal)
    expect(request).toMatchObject({
      toolName: 'browser_history_search',
      reason: 'Search sensitive Browser history for "orders".',
      callId,
    })
    expect(spawned).toHaveLength(0)
    decision.resolve('allowed-once')
    await expect(search).resolves.toHaveLength(1)
    expect(spawned[0]?.requests[0]).toEqual({
      method: 'search_browser_history',
      args: { query: 'orders', limit: 20 },
    })
    await dispose()
  })

  it('denies an unapproved history search without starting Electron', async () => {
    const { ctx, spawned, dispose } = await harness({ approval: 'rejected' })
    const owner = stubAgent(ctx, 'agent-a')
    owner.session.append('turn/start', { turn: 1 })

    await expect(ctx.browsers.searchHistory(owner, 'orders'))
      .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('honors history revocation while its separate approval is pending', async () => {
    const decision = Promise.withResolvers<ApprovalOutcome>()
    const asked = Promise.withResolvers<undefined>()
    const { ctx, spawned, dispose } = await harness({ approval: () => {
      asked.resolve(undefined)
      return decision.promise
    } })
    const owner = stubAgent(ctx, 'history-revoked')
    owner.session.append('turn/start', { turn: 1 })
    const search = ctx.browsers.searchHistory(owner, 'orders')
    const denied = expect(search).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    await asked.promise
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { historyAccessPolicy: 'block' })
    decision.resolve('allowed-once')
    await denied
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it.each(['history', 'browsing'] as const)('requires a matching approval if %s changes to ask during connection startup', async (policy) => {
    const { ctx, dispose } = await harness()
    const child = new ScriptedChild('pending-history', undefined, undefined, false)
    electronBrowser(ctx).spawnChild = () => child
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { historyAccessPolicy: 'allow' })
    const search = ctx.browsers.searchHistory(stubAgent(ctx, 'history-startup'), 'orders')
    const denied = expect(search).rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    await vi.waitFor(() => { expect(child.stdout.listenerCount('data')).toBeGreaterThan(0) })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, policy === 'history'
      ? { historyAccessPolicy: 'ask' } : { navigationPolicy: 'ask' })
    child.stdout.write(`${JSON.stringify({ event: 'ready' })}\n`)
    await denied
    expect(child.seen).not.toContain('search_browser_history')
    await dispose()
  })

  it.each(['history', 'browsing', 'control', 'cancel'] as const)('withholds a history reply after %s is revoked', async (kind) => {
    const { ctx, dispose } = await harness()
    const reply = Promise.withResolvers<undefined>()
    const requested = Promise.withResolvers<undefined>()
    const child = new ScriptedChild('pending-history', async (method) => {
      if (method !== 'search_browser_history') return
      requested.resolve(undefined)
      await reply.promise
    })
    electronBrowser(ctx).spawnChild = () => child
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { historyAccessPolicy: 'allow' })
    const controller = new AbortController()
    const search = ctx.browsers.searchHistory(stubAgent(ctx, 'history-reply'), 'orders', { signal: controller.signal })
    const denied = expect(search).rejects.toThrow()
    await requested.promise
    if (kind === 'history') await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { historyAccessPolicy: 'block' })
    else if (kind === 'browsing') await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'ask' })
    else if (kind === 'control') await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { controlEnabled: false })
    else controller.abort()
    reply.resolve(undefined)
    await denied
    await dispose()
  })

  it('requires Browsing and sensitive-history approvals separately for the same search', async () => {
    const requests: ApprovalRequest[] = []
    const { ctx, dispose } = await harness({ approval: (request) => {
      requests.push(request)
      return Promise.resolve('allowed-once')
    } })
    const owner = stubAgent(ctx, 'separate-history-approvals')
    owner.session.append('turn/start', { turn: 1 })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { navigationPolicy: 'ask' })
    await expect(ctx.browsers.searchHistory(owner, 'orders')).resolves.toHaveLength(1)
    expect(requests.map(request => request.reason)).toEqual([
      'Browser permissions: browsing. Action: browser_history_search.',
      'Search sensitive Browser history for "orders".',
    ])
    await dispose()
  })

  it('fails closed when history approval is unavailable', async () => {
    const { ctx, spawned, dispose } = await harness({ approval: false })
    const owner = stubAgent(ctx, 'agent-a')
    owner.session.append('turn/start', { turn: 1 })

    await expect(ctx.browsers.searchHistory(owner, 'orders'))
      .rejects.toThrow('no approval service is available')
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('keeps CDP disabled until the user opts in', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')

    await expect(ctx.browsers.sendCdpCommand(owner, 'Runtime.evaluate', {}, undefined))
      .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    await expect(ctx.browsers.readCdpEvents(owner, {}))
      .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('keeps the organization CDP ceiling authoritative', async () => {
    const { ctx, spawned, dispose } = await harness({ allowFullCdpAccess: false })
    const owner = stubAgent(ctx, 'agent-a')
    await expect(ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { fullCdpAccess: true }))
      .rejects.toThrow('organization policy disables full CDP access')

    expect(ctx.browsers.fullCdpAccess).toBe(false)
    await expect(ctx.browsers.sendCdpCommand(owner, 'Runtime.evaluate', {}, undefined))
      .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    await expect(ctx.browsers.readCdpEvents(owner, {}))
      .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('requires CDP approval and binds the command to the approved tab and origin', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    owner.session.append('turn/start', { turn: 1 })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { fullCdpAccess: true })
    const callId = CallId('cdp-call')
    const signal = new AbortController().signal

    await expect(ctx.browsers.sendCdpCommand(
      owner,
      'Runtime.evaluate',
      { expression: '1 + 1' },
      2,
      { callId, signal },
    )).resolves.toEqual({
      method: 'Runtime.evaluate',
      result: { echo: { expression: '1 + 1' } },
    })
    expect(spawned[0]?.requests).toEqual([
      { method: 'get_cdp_target', args: { tabId: 2 } },
      {
        method: 'cdp_command',
        args: {
          method: 'Runtime.evaluate',
          params: { expression: '1 + 1' },
          expectedOrigin: 'https://child-0.test',
          tabId: 2,
        },
      },
    ])
    expect(owner.session.events.find(event => event.type === 'approval/asked')?.data).toMatchObject({
      callId,
      reason: 'Run CDP Runtime.evaluate on https://child-0.test in tab [2].',
    })
    await dispose()
  })

  it('requires a separate approval to read CDP events and binds the cursor page to its origin', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    owner.session.append('turn/start', { turn: 1 })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { fullCdpAccess: true })

    await ctx.browsers.sendCdpCommand(owner, 'Runtime.enable', {}, 2, {
      callId: CallId('cdp-command-call'),
      signal: new AbortController().signal,
    })
    await expect(ctx.browsers.readCdpEvents(owner, {
      afterSequence: 10,
      limit: 1,
      method: 'Network.responseReceived',
      tabId: 2,
    }, {
      callId: CallId('cdp-events-call'),
      signal: new AbortController().signal,
    })).resolves.toEqual({
      events: [{
        sequence: 12,
        method: 'Network.responseReceived',
        params: { requestId: 'child-0' },
        receivedAt: '2026-08-26T00:00:02.000Z',
      }],
      nextSequence: 12,
    })
    expect(spawned[0]?.requests.slice(-2)).toEqual([
      { method: 'get_cdp_target', args: { tabId: 2 } },
      {
        method: 'cdp_read_events',
        args: {
          afterSequence: 10,
          limit: 1,
          method: 'Network.responseReceived',
          expectedOrigin: 'https://child-0.test',
          tabId: 2,
        },
      },
    ])
    expect(owner.session.events.filter(event => event.type === 'approval/asked').map(event => ({
      toolName: event.data.toolName,
      callId: event.data.callId,
      reason: event.data.reason,
    }))).toEqual([
      {
        toolName: 'browser_cdp_command',
        callId: CallId('cdp-command-call'),
        reason: 'Run CDP Runtime.enable on https://child-0.test in tab [2].',
      },
      {
        toolName: 'browser_cdp_read_events',
        callId: CallId('cdp-events-call'),
        reason: 'Read CDP events from https://child-0.test in tab [2].',
      },
    ])
    await dispose()
  })

  it('denies a CDP event read after target preflight but before reading events', async () => {
    const { ctx, spawned, dispose } = await harness({ approval: 'rejected' })
    const owner = stubAgent(ctx, 'agent-a')
    owner.session.append('turn/start', { turn: 1 })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { fullCdpAccess: true })

    await expect(ctx.browsers.readCdpEvents(owner, { tabId: 2 }))
      .rejects.toMatchObject({ code: 'BROWSER_POLICY_DENIED' })
    expect(spawned[0]?.requests).toEqual([{ method: 'get_cdp_target', args: { tabId: 2 } }])
    await dispose()
  })

  it('does not hide an Electron origin race during an approved CDP event read', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    owner.session.append('turn/start', { turn: 1 })
    await ctx.settings.update(BROWSER_SETTINGS_NAMESPACE, { fullCdpAccess: true })
    electronBrowser(ctx).spawnChild = () => {
      const child = new ScriptedChild('raced', async (method) => {
        if (method === 'cdp_read_events') throw new Error('CDP target changed before events could be read')
      })
      spawned.push(child)
      return child
    }

    await expect(ctx.browsers.readCdpEvents(owner, { tabId: 2 }))
      .rejects.toThrow('CDP target changed before events could be read')
    expect(spawned[0]?.requests).toEqual([
      { method: 'get_cdp_target', args: { tabId: 2 } },
      {
        method: 'cdp_read_events',
        args: {
          afterSequence: 0,
          limit: 100,
          expectedOrigin: 'https://raced.test',
          tabId: 2,
        },
      },
    ])
    await dispose()
  })

  it('rejects invalid CDP event cursor, filter, limit, and tab bounds before starting Electron', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    const cases: Array<{
      options: { afterSequence?: number; limit?: number; method?: string; tabId?: number }
      message: RegExp
    }> = [
      { options: { afterSequence: -1 }, message: /cursor/ },
      { options: { limit: 0 }, message: /limit/ },
      { options: { limit: 101 }, message: /limit/ },
      { options: { method: 'Runtime' }, message: /method filter/ },
      { options: { tabId: 0 }, message: /tabId/ },
    ]
    for (const { options, message } of cases) {
      await expect(ctx.browsers.readCdpEvents(owner, options)).rejects.toThrow(message)
    }
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('rejects cross-target CDP domains before starting Electron', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    for (const method of ['Browser.getVersion', 'SystemInfo.getInfo', 'Target.createTarget', 'Tethering.bind']) {
      await expect(ctx.browsers.sendCdpCommand(owner, method, {}, undefined))
        .rejects.toThrow(/unavailable outside the controlled tab/)
    }
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('rejects oversized CDP params before starting Electron', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')

    await expect(ctx.browsers.sendCdpCommand(
      owner,
      'Runtime.evaluate',
      { expression: 'x'.repeat(65_536) },
      undefined,
    )).rejects.toThrow('CDP params exceed 65536 bytes')
    expect(spawned).toHaveLength(0)
    await dispose()
  })

  it('gives each agent its own window', async () => {
    const { ctx, spawned, dispose } = await harness()
    const first = stubAgent(ctx, 'agent-a')
    const second = stubAgent(ctx, 'agent-b')
    const a = await ctx.browsers.perform(first, { method: 'get_browser_state' })
    const b = await ctx.browsers.perform(second, { method: 'get_browser_state' })
    expect(spawned).toHaveLength(2)
    expect([a.state.title, b.state.title]).toEqual(['child-0', 'child-1'])
    await dispose()
  })

  it('runs actions for one explicit tab in order', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    await Promise.all([
      ctx.browsers.perform(owner, { method: 'click_element', index: 1, tabId: 1 }),
      ctx.browsers.perform(owner, { method: 'input_text', index: 2, text: 'x', tabId: 1 }),
    ])
    // Interleaving would put the two actions next to each other.
    expect(spawned[0]?.seen).toEqual([
      'click_element', 'get_browser_state', 'input_text', 'get_browser_state',
    ])
    await dispose()
  })

  it('overlaps different explicit tabs while preserving one browser window', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    const bothStarted = Promise.withResolvers<undefined>()
    const release = Promise.withResolvers<undefined>()
    let started = 0
    electronBrowser(ctx).spawnChild = () => {
      const child = new ScriptedChild('parallel', async (method) => {
        if (method !== 'click_element') return
        started += 1
        if (started === 2) bothStarted.resolve(undefined)
        await release.promise
      })
      spawned.push(child)
      return child
    }

    const calls = Promise.all([
      ctx.browsers.perform(owner, { method: 'click_element', index: 1, tabId: 1 }),
      ctx.browsers.perform(owner, { method: 'click_element', index: 2, tabId: 2 }),
    ])
    const timeout = setTimeout(() => {
      bothStarted.reject(new Error('different tab actions did not overlap'))
    }, 1_000)
    try {
      await bothStarted.promise
      release.resolve(undefined)
      await calls

      expect(spawned).toHaveLength(1)
      expect(spawned[0]?.requests.slice(0, 2)).toEqual([
        { method: 'click_element', args: { index: 1, tabId: 1 } },
        { method: 'click_element', args: { index: 2, tabId: 2 } },
      ])
    } finally {
      clearTimeout(timeout)
      release.resolve(undefined)
      await Promise.allSettled([calls])
      await dispose()
    }
  })

  it('starts a fresh window after the user closes the old one', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    spawned[0]?.emit('exit')
    const after = await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    expect(spawned).toHaveLength(2)
    expect(after.state.title).toBe('child-1')
    await dispose()
  })

  it('closes an agent window with the agent', async () => {
    const { ctx, spawned, dispose } = await harness()
    const owner = stubAgent(ctx, 'agent-a')
    await ctx.browsers.perform(owner, { method: 'get_browser_state' })
    await disposeAgentScope(owner)
    expect(spawned[0]?.stdin.writableEnded).toBe(true)
    // A second close has nothing left to do.
    expect(await ctx.browsers.close(owner)).toBe(false)
    await dispose()
  })

  it('closes every window when the service goes away, and refuses later work', async () => {
    const { ctx, spawned, dispose } = await harness()
    const first = stubAgent(ctx, 'agent-a')
    const second = stubAgent(ctx, 'agent-b')
    await ctx.browsers.perform(first, { method: 'get_browser_state' })
    await ctx.browsers.perform(second, { method: 'get_browser_state' })
    const service = ctx.browsers
    await dispose()
    expect(spawned.map(child => child.stdin.writableEnded)).toEqual([true, true])
    await expect(service.perform(first, { method: 'get_browser_state' }))
      .rejects.toMatchObject({ code: 'BROWSER_DISPOSING' })
  })
})
