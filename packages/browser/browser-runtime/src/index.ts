/**
 * Browser permissions, tab operations and lifecycle for the owning agent.
 * @module @hydraharness/harness-browser-runtime
 */

import { constants } from 'node:fs'
import { access, realpath, stat } from 'node:fs/promises'
import { isAbsolute, join } from 'node:path'
import { Context, Service } from '@hydraharness/cordis'
import z from '@hydraharness/schemastery'
import type { Agent } from '@hydraharness/harness-agent'
import type {} from '@hydraharness/harness-host-webserver'
import { BrowserError } from '@hydraharness/harness-browser'
import { resolveHydraHome } from '@hydraharness/harness-home-paths'
import { installSettingsSection, settingsNamespace } from '@hydraharness/harness-settings'
import '@hydraharness/harness-user-questions'
import { launchManagedBrowser } from './child.ts'
import type { BrowserChild, BrowserChildProcess, LaunchOptions, PageAgentLlmRequest } from './child.ts'
import { launchChromium } from './chromium.ts'
import { readReadyDesktopState, waitForDesktopPage } from './desktop-wait.ts'
import type {
  ActionResult, BrowserAction, BrowserCdpCommandResult, BrowserCdpEventPage, BrowserHistorySearchEntry,
  BrowserExecutionContext, BrowserJsonValue, BrowserOutcome, BrowserPageIdentity, BrowserScreenshot,
  BrowserScreenshotOptions, BrowserService, BrowserState,
} from '@hydraharness/harness-browser'

export { launchManagedBrowser } from './child.ts'
export type { BrowserChild, BrowserChildProcess, LaunchOptions, PageAgentLlmRequest } from './child.ts'
export { BrowserError } from '@hydraharness/harness-browser'
export type {
  ActionResult, BrowserAction, BrowserCdpCommandResult, BrowserCdpEvent, BrowserCdpEventPage, BrowserErrorCode,
  BrowserExecutionContext, BrowserSnapshotOptions, BrowserFillField, BrowserHistorySearchEntry, BrowserJsonValue,
  BrowserOutcome, BrowserPageIdentity, BrowserScreenshot, BrowserScreenshotClip, BrowserScreenshotOptions, BrowserState, BrowserUiChanges,
  BrowserTabState,
} from '@hydraharness/harness-browser'

/** Durable settings namespace owned by the embedded browser service. */
export const BROWSER_SETTINGS_NAMESPACE = settingsNamespace('browser-electron')

/** Closed user decision used by native Browser permission checks. */
export type BrowserDecision = 'allow' | 'ask' | 'block'

/** Independent global permissions for Browser Use, shared by all agents and websites. */
export interface BrowserPermissions {
  /** Decision before browser navigation, page actions, and reads. */
  browsing: BrowserDecision
  /** Decision before Chromium writes downloaded files. */
  downloads: BrowserDecision
  /** Decision before selecting a local file for a website. */
  uploads: BrowserDecision
}

/** Where a user-opened HTTP(S) URL leaves the desktop application. */
export type BrowserDestination = 'hydra' | 'system'

/** Whether a browser annotation carries a bounded element screenshot. */
export type BrowserAnnotationScreenshots = 'include' | 'ask' | 'never'

/** User-controlled Browser settings consumed by Host and Electron operations. */
export interface BrowserSettings {
  /** Global action permissions; absent values inherit the existing saved policies. */
  browserPermissions: BrowserPermissions | undefined
  /** Whether agents may control the embedded browser. */
  controlEnabled: boolean
  /** Destination for user-opened non-loopback web URLs. */
  webDestination: BrowserDestination
  /** Destination for user-opened loopback HTTP(S) URLs. */
  localDestination: BrowserDestination
  /** Screenshot behavior for browser annotations. */
  annotationScreenshots: BrowserAnnotationScreenshots
  /** Directory used for downloads; empty keeps the system Downloads folder. */
  downloadDirectory: string
  /** Whether every download opens a native save dialog. */
  askWhereToSave: boolean
  /** Default decision before opening a website without a site override. */
  navigationPolicy: BrowserDecision
  /** Default decision before a website download starts. */
  downloadPolicy: BrowserDecision
  /** Decision before an agent selects a local file for upload. */
  uploadPolicy: BrowserDecision
  /** Decision before an agent searches the profile browsing history. */
  historyAccessPolicy: BrowserDecision
  /** User opt-in for raw, tab-scoped Chrome DevTools Protocol commands. */
  fullCdpAccess: boolean
  /** User opt-in for approved native CDP metrics and lifecycle reads. */
  nativeCdpDiagnostics: boolean
}

/** Schema for the small user-facing browser policy section. */
const BrowserSettingsSchema: z<BrowserSettings> = z.object({
  browserPermissions: z.union([z.const(undefined), z.object({
    browsing: z.union(['allow', 'ask', 'block'] as const).default('ask').loose(),
    downloads: z.union(['allow', 'ask', 'block'] as const).default('ask').loose(),
    uploads: z.union(['allow', 'ask', 'block'] as const).default('ask').loose(),
  })]).loose(),
  controlEnabled: z.boolean().default(true),
  webDestination: z.union(['hydra', 'system'] as const).default('hydra'),
  localDestination: z.union(['hydra', 'system'] as const).default('hydra'),
  annotationScreenshots: z.union(['include', 'ask', 'never'] as const).default('include'),
  downloadDirectory: z.string().default(''),
  askWhereToSave: z.boolean().default(false),
  navigationPolicy: z.union(['allow', 'ask', 'block'] as const).default('ask').loose(),
  downloadPolicy: z.union(['allow', 'ask', 'block'] as const).default('ask').loose(),
  uploadPolicy: z.union(['allow', 'ask', 'block'] as const).default('ask').loose(),
  historyAccessPolicy: z.union(['allow', 'ask', 'block'] as const).default('ask'),
  fullCdpAccess: z.boolean().default(false),
  nativeCdpDiagnostics: z.boolean().default(false),
})

const DEFAULT_BROWSER_SETTINGS: BrowserSettings = Object.freeze({
  browserPermissions: undefined,
  controlEnabled: true,
  webDestination: 'hydra',
  localDestination: 'hydra',
  annotationScreenshots: 'include',
  downloadDirectory: '',
  askWhereToSave: false,
  navigationPolicy: 'ask',
  downloadPolicy: 'ask',
  uploadPolicy: 'ask',
  historyAccessPolicy: 'ask',
  fullCdpAccess: false,
  nativeCdpDiagnostics: false,
})
const DISABLED_BROWSER_SETTINGS: BrowserSettings = Object.freeze({
  ...DEFAULT_BROWSER_SETTINGS,
  controlEnabled: false,
})

/** Embedded browser configuration. */
export interface Config {
  /** Chromium profile directory; the default keeps SSO under the harness home. */
  userDataDir?: string
  /** Optional initial HTTP(S) page for each newly created browser window. */
  homeUrl?: string
  /** Promote session cookies into the persistent Chromium cookie store. */
  persistSessionCookies?: boolean
  /** Window width in pixels. */
  width?: number
  /** Window height in pixels. */
  height?: number
  /** Show the window. Headed by default: the user watches what the agent does. */
  show?: boolean
  /** How long one Electron start may take. */
  startupTimeoutMs?: number
  /** How long one action may take. */
  actionTimeoutMs?: number
  /** How long navigation/state reads wait for usable SPA content. */
  readinessTimeoutMs?: number
  /** Allow the experimental isolated-world JavaScript action. */
  experimentalScriptExecution?: boolean
  /** Organization ceiling for the elevated-risk full CDP setting. */
  allowFullCdpAccess?: boolean
  /** Explicit Electron binary; omitted resolves the optional `electron` package. */
  electronPath?: string
  /** Optional composition default for browser permissions; user settings override it. */
  browserPermissions?: BrowserPermissions | undefined
}

/** Config after schemastery's defaults, with the profile path resolved. */
type ResolvedSettings = Omit<Required<Config>, 'homeUrl' | 'electronPath'> & Pick<Config, 'homeUrl' | 'electronPath'>

/** Normalize the optional browser home before an Electron child receives it. */
function homeUrl(value: string | undefined): string | undefined {
  if (value === undefined) return undefined
  try {
    const url = new URL(value)
    if (url.protocol === 'http:' || url.protocol === 'https:') return url.href
  } catch {}
  throw new Error('browser-electron: homeUrl must be an absolute http(s) URL')
}

const MAX_HISTORY_SEARCH_RESULTS = 20
/** Maximum accepted PNG payload size. */
export const MAX_BROWSER_SCREENSHOT_BYTES = 3_500_000
/** Maximum accepted PNG image edge length. */
export const MAX_BROWSER_SCREENSHOT_EDGE = 2_000
const MAX_BROWSER_SCREENSHOT_BASE64_CHARS = Math.ceil(MAX_BROWSER_SCREENSHOT_BYTES / 3) * 4
const MAX_CDP_PARAMS_BYTES = 64 * 1_024
const MAX_CDP_RESULT_BYTES = 1_024 * 1_024
const MAX_CDP_EVENT_RESULTS = 100
const CDP_METHOD = /^[A-Za-z][A-Za-z0-9]*\.[A-Za-z][A-Za-z0-9]*$/u
const CROSS_TARGET_CDP_DOMAINS = new Set(['Browser', 'SystemInfo', 'Target', 'Tethering'])

/** Validate the transient capture before any consumer can persist it. */
function browserScreenshotOf(value: unknown): BrowserScreenshot {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error('embedded browser returned an invalid screenshot')
  }
  const screenshot = value as Record<string, unknown>
  if (screenshot.mediaType !== 'image/png'
    || typeof screenshot.data !== 'string'
    || screenshot.data.length > MAX_BROWSER_SCREENSHOT_BASE64_CHARS
    || !Number.isSafeInteger(screenshot.bytes) || (screenshot.bytes as number) < 1
    || !Number.isSafeInteger(screenshot.width) || (screenshot.width as number) < 1
    || !Number.isSafeInteger(screenshot.height) || (screenshot.height as number) < 1
    || !Number.isSafeInteger(screenshot.tabId) || (screenshot.tabId as number) < 1
    || typeof screenshot.url !== 'string' || screenshot.url.length > 2_048
    || typeof screenshot.title !== 'string' || screenshot.title.length > 512
    || !['viewport', 'full-page', 'clip'].includes(screenshot.mode as string)
    || typeof screenshot.capturedAt !== 'string' || screenshot.capturedAt.length > 64) {
    throw new Error('embedded browser returned an invalid screenshot')
  }
  if (screenshot.clip !== undefined) {
    const clip = screenshot.clip
    if (typeof clip !== 'object' || clip === null || Array.isArray(clip)
      || !['x', 'y', 'width', 'height'].every(key => Number.isSafeInteger((clip as Record<string, unknown>)[key]))) {
      throw new Error('embedded browser returned an invalid screenshot clip')
    }
  }
  if (screenshot.coordinates !== undefined) {
    const coordinates = screenshot.coordinates
    const record = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null && !Array.isArray(value)
    if (!record(coordinates) || !record(coordinates.viewport) || !record(coordinates.region)) {
      throw new Error('embedded browser returned invalid screenshot CSS coordinates')
    }
    const { viewport, region, requiresFreshViewport } = coordinates
    if (requiresFreshViewport !== undefined && (screenshot.mode !== 'full-page' || requiresFreshViewport !== true)) {
      throw new Error('embedded browser returned invalid screenshot CSS coordinates')
    }
    const finite = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value) && Math.abs(value) <= 100_000
    const positive = (value: unknown) => finite(value) && value > 0
    if (!['width', 'height'].every(key => positive(viewport[key]))
      || !['x', 'y', 'width', 'height'].every(key => finite(region[key]))
      || !positive(region.width) || !positive(region.height)) throw new Error('embedded browser returned invalid screenshot CSS coordinates')
  }
  try {
    const url = new URL(screenshot.url)
    if (url.protocol !== 'http:' && url.protocol !== 'https:') throw new Error()
  } catch {
    throw new Error('embedded browser returned a screenshot for a non-HTTP(S) page')
  }
  const png = Buffer.from(screenshot.data, 'base64')
  if (png.toString('base64') !== screenshot.data) {
    throw new Error('embedded browser returned a screenshot with non-canonical base64')
  }
  if (png.length !== screenshot.bytes
    || png.length < 24
    || !png.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]))
    || png.readUInt32BE(8) !== 13
    || png.toString('ascii', 12, 16) !== 'IHDR') {
    throw new Error('embedded browser returned invalid PNG screenshot bytes')
  }
  const width = png.readUInt32BE(16)
  const height = png.readUInt32BE(20)
  if (width !== screenshot.width || height !== screenshot.height) {
    throw new Error('embedded browser returned mismatched screenshot dimensions')
  }
  if (png.length > MAX_BROWSER_SCREENSHOT_BYTES
    || width > MAX_BROWSER_SCREENSHOT_EDGE || height > MAX_BROWSER_SCREENSHOT_EDGE) {
    throw new Error('embedded browser returned a screenshot outside the configured bounds')
  }
  if (Number.isNaN(Date.parse(screenshot.capturedAt))) {
    throw new Error('embedded browser returned an invalid screenshot timestamp')
  }
  return screenshot as unknown as BrowserScreenshot
}

function historySearchResults(value: unknown): BrowserHistorySearchEntry[] {
  if (!Array.isArray(value) || value.length > MAX_HISTORY_SEARCH_RESULTS) {
    throw new Error('embedded browser returned an invalid history search result')
  }
  return value.map((entry) => {
    if (typeof entry !== 'object' || entry === null) {
      throw new Error('embedded browser returned an invalid history entry')
    }
    const candidate = entry as Record<string, unknown>
    if (typeof candidate.url !== 'string' || candidate.url.length > 2_048
      || typeof candidate.title !== 'string' || candidate.title.length > 512
      || typeof candidate.visitedAt !== 'string' || candidate.visitedAt.length > 64) {
      throw new Error('embedded browser returned an invalid history entry')
    }
    try {
      const url = new URL(candidate.url)
      if (url.protocol !== 'http:' && url.protocol !== 'https:') throw new Error()
    } catch {
      throw new Error('embedded browser returned an invalid history URL')
    }
    return { url: candidate.url, title: candidate.title, visitedAt: candidate.visitedAt }
  })
}

function browserPageIdentityOf(value: unknown): BrowserPageIdentity {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error('embedded browser returned an invalid page identity')
  }
  const identity = value as Record<string, unknown>
  if (typeof identity.url !== 'string' || identity.url.length === 0 || identity.url.length > 2_048
    || typeof identity.title !== 'string' || identity.title.length > 512
    || !Number.isSafeInteger(identity.tabId) || (identity.tabId as number) < 1
    || !Number.isSafeInteger(identity.activeTabId) || (identity.activeTabId as number) < 1
    || typeof identity.settled !== 'boolean') {
    throw new Error('embedded browser returned an invalid page identity')
  }
  if (!URL.canParse(identity.url)) throw new Error('embedded browser returned an invalid page URL')
  return identity as unknown as BrowserPageIdentity
}

function boundedCdpParams(method: string, params: unknown): Record<string, unknown> {
  if (method.length > 128 || !CDP_METHOD.test(method)) throw new Error('CDP method must use Domain.command syntax')
  if (CROSS_TARGET_CDP_DOMAINS.has(method.slice(0, method.indexOf('.')))) {
    throw new Error(`CDP domain ${method.slice(0, method.indexOf('.'))} is unavailable outside the controlled tab`)
  }
  if (typeof params !== 'object' || params === null || Array.isArray(params)) {
    throw new Error('CDP params must be a JSON object')
  }
  const serialized = JSON.stringify(params)
  if (Buffer.byteLength(serialized, 'utf8') > MAX_CDP_PARAMS_BYTES) {
    throw new Error(`CDP params exceed ${MAX_CDP_PARAMS_BYTES} bytes`)
  }
  return params as Record<string, unknown>
}

function boundedCdpResult(method: string, value: unknown): BrowserCdpCommandResult {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error('embedded browser returned an invalid CDP result')
  }
  const serialized = JSON.stringify(value)
  if (Buffer.byteLength(serialized, 'utf8') > MAX_CDP_RESULT_BYTES) {
    throw new Error(`CDP result exceeds ${MAX_CDP_RESULT_BYTES} bytes`)
  }
  return { method, result: value as Record<string, BrowserJsonValue> }
}

function boundedCdpEventPage(value: unknown): BrowserCdpEventPage {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error('embedded browser returned an invalid CDP event page')
  }
  const page = value as Record<string, unknown>
  if (!Number.isSafeInteger(page.nextSequence) || (page.nextSequence as number) < 0
    || !Array.isArray(page.events) || page.events.length > MAX_CDP_EVENT_RESULTS) {
    throw new Error('embedded browser returned an invalid CDP event page')
  }
  const encoded = JSON.stringify(page)
  if (Buffer.byteLength(encoded, 'utf8') > MAX_CDP_RESULT_BYTES) {
    throw new Error(`CDP event page exceeds ${MAX_CDP_RESULT_BYTES} bytes`)
  }
  for (const event of page.events) {
    if (typeof event !== 'object' || event === null || Array.isArray(event)) {
      throw new Error('embedded browser returned an invalid CDP event')
    }
    const candidate = event as Record<string, unknown>
    if (!Number.isSafeInteger(candidate.sequence) || (candidate.sequence as number) < 1
      || typeof candidate.method !== 'string' || !CDP_METHOD.test(candidate.method)
      || typeof candidate.receivedAt !== 'string' || candidate.receivedAt.length > 64
      || typeof candidate.params !== 'object' || candidate.params === null || Array.isArray(candidate.params)) {
      throw new Error('embedded browser returned an invalid CDP event')
    }
  }
  return page as unknown as BrowserCdpEventPage
}

interface NativeDocumentTarget {
  tabId: number
  origin: string
  document: number
  controlRevision: number
}

function nativeDocumentTarget(value: unknown, tabId: number | undefined, unavailable: string): NativeDocumentTarget {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new BrowserError(unavailable, 'BROWSER_POLICY_DENIED')
  }
  const target = value as Record<string, unknown>
  const origin = typeof target.origin === 'string' && URL.canParse(target.origin) ? new URL(target.origin) : undefined
  if ((origin?.protocol !== 'http:' && origin?.protocol !== 'https:') || origin.origin !== target.origin
    || !Number.isSafeInteger(target.tabId) || (target.tabId as number) < 1 || (target.tabId as number) > 0xffff_ffff
    || tabId !== undefined && target.tabId !== tabId
    || !Number.isSafeInteger(target.document) || (target.document as number) < 1 || (target.document as number) > 0xffff_ffff
    || !Number.isSafeInteger(target.controlRevision) || (target.controlRevision as number) < 0
    || (target.controlRevision as number) > 0xffff_ffff) {
    throw new BrowserError(unavailable, 'BROWSER_POLICY_DENIED')
  }
  return target as unknown as NativeDocumentTarget
}

/** Capture native control before asking for approval and retain it through dispatch. */
async function bindDesktopControl<T extends BrowserExecutionContext>(
  child: BrowserChild,
  execution: T,
  control = child.agentControl,
): Promise<{ child: BrowserChild; execution: T }> {
  if (control === undefined) return { child, execution }
  const signal = execution.signal === undefined ? control.signal : AbortSignal.any([execution.signal, control.signal])
  const call: BrowserChild['call'] = (method, args) => {
    return child.call(method, args, signal, control.revision)
  }
  await call('check_browser_control', {})
  return { child: { ...child, call }, execution: { ...execution, signal } }
}

interface NativeDropTarget extends NativeDocumentTarget { node: number }

function nativeDropTarget(value: unknown, tabId: number | undefined): NativeDropTarget {
  const unavailable = 'browser drop target is unavailable'
  const target = nativeDocumentTarget(value, tabId, unavailable) as NativeDropTarget
  if (Object.keys(target).length !== 5 || target.controlRevision === 0xffff_ffff
    || !Number.isSafeInteger(target.node) || target.node < 1 || target.node > 0x7fff_ffff) {
    throw new BrowserError(unavailable, 'BROWSER_POLICY_DENIED')
  }
  return target
}

function checkNativeDrop(action: Extract<BrowserAction, { method: 'drop' }>): void {
  if (!Number.isSafeInteger(action.index) || action.index < 0 || action.filePaths.length > 32
    || Object.entries(action.data).some(([mime, value]) => mime !== 'text/plain' || Buffer.byteLength(value, 'utf8') > 65_536)
    || action.filePaths.length === 0 && Object.keys(action.data).length === 0) {
    throw new BrowserError('Native Browser drops accept up to 32 files and text/plain data up to 65536 UTF-8 bytes.', 'BROWSER_POLICY_DENIED')
  }
}

function nativeCdpEventPage(value: unknown, document: number, afterSequence: number, limit: number): BrowserCdpEventPage {
  const page = boundedCdpEventPage(value)
  if (Object.keys(page).length !== 2 || page.events.length > Math.min(2, limit)) {
    throw new Error('native Browser returned an invalid lifecycle event page')
  }
  let previous = afterSequence
  for (const event of page.events) {
    const { params } = event
    const offset = params.name === 'DOMContentLoaded' ? 1 : params.name === 'load' ? 2 : undefined
    if (Object.keys(event).length !== 4 || event.method !== 'Page.lifecycleEvent'
      || Object.keys(params).length !== 2 || offset === undefined
      || typeof params.timestamp !== 'number' || !Number.isFinite(params.timestamp) || params.timestamp <= 0
      || event.sequence !== 2 * document + offset || event.sequence <= previous
      || !Number.isFinite(Date.parse(event.receivedAt))) {
      throw new Error('native Browser returned an invalid lifecycle event')
    }
    previous = event.sequence
  }
  if (page.nextSequence !== previous) throw new Error('native Browser returned an invalid lifecycle event cursor')
  return page
}

/** Resolve and validate the file before the Uploads permission decision. */
async function prepareAction(action: BrowserAction): Promise<BrowserAction> {
  if (action.method === 'drop') {
    const filePaths: string[] = []
    for (const filePath of action.filePaths) {
      const file = await prepareAction({ method: 'upload_file', index: action.index, filePath })
      /* v8 ignore next -- Preparing an upload preserves its method. */
      if (file.method === 'upload_file') filePaths.push(file.filePath)
    }
    return { ...action, filePaths }
  }
  if (action.method !== 'upload_file') return action
  if (!isAbsolute(action.filePath)) throw new Error('upload file path must be absolute')
  try {
    const filePath = await realpath(action.filePath)
    if (!(await stat(filePath)).isFile()) throw new Error('path is not a regular file')
    await access(filePath, constants.R_OK)
    return { ...action, filePath }
  } catch (cause) {
    throw new Error(`upload file must be an existing readable regular file: ${action.filePath}`, { cause })
  }
}

const READY = Promise.resolve()

interface OwnerQueue {
  barrier: Promise<void>
  readonly tabs: Map<number, Promise<void>>
}

/** Explicit page targets may overlap; implicit and lifecycle actions are barriers. */
function queueTabId(action: BrowserAction): number | undefined {
  if (action.method === 'open_new_tab' || action.method === 'switch_to_tab' || action.method === 'close_tab') {
    return undefined
  }
  return action.tabId
}

/** Tab whose state must follow an action; close/open resolve to the selected tab. */
function stateTabId(action: BrowserAction): number | undefined {
  if (action.method === 'open_new_tab' || action.method === 'close_tab') return undefined
  return action.tabId
}

/** Settings forwarded to the owning native Browser connection. */
function nativeSettings(settings: BrowserSettings, fullCdpAccessAllowed: boolean): Pick<
  BrowserSettings,
  'controlEnabled' | 'webDestination' | 'localDestination' | 'annotationScreenshots'
  | 'downloadDirectory' | 'askWhereToSave' | 'navigationPolicy' | 'downloadPolicy' | 'uploadPolicy' | 'fullCdpAccess' | 'nativeCdpDiagnostics'
> & { fullCdpAccessAllowed: boolean } {
  return {
    controlEnabled: settings.controlEnabled,
    webDestination: settings.webDestination,
    localDestination: settings.localDestination,
    annotationScreenshots: settings.annotationScreenshots,
    downloadDirectory: settings.downloadDirectory,
    askWhereToSave: settings.askWhereToSave,
    navigationPolicy: settings.browserPermissions?.browsing ?? settings.navigationPolicy,
    downloadPolicy: settings.browserPermissions?.downloads ?? settings.downloadPolicy,
    uploadPolicy: settings.browserPermissions?.uploads ?? settings.uploadPolicy,
    fullCdpAccess: settings.fullCdpAccess,
    nativeCdpDiagnostics: settings.controlEnabled && fullCdpAccessAllowed && settings.nativeCdpDiagnostics,
    fullCdpAccessAllowed,
  }
}

/** One controlled Browser per agent, started on first use and closed with the agent. */
export class BrowserSessionService extends Service implements BrowserService {
  static Config: z<Config> = z.object({
    userDataDir: z.string(),
    homeUrl: z.string(),
    persistSessionCookies: z.boolean().default(false),
    width: z.number().step(1).min(1).default(1280),
    height: z.number().step(1).min(1).default(900),
    show: z.boolean().default(true),
    startupTimeoutMs: z.number().step(1).min(1).default(60_000),
    actionTimeoutMs: z.number().step(1).min(1).default(60_000),
    readinessTimeoutMs: z.number().step(1).min(1).default(45_000),
    experimentalScriptExecution: z.boolean().default(false),
    allowFullCdpAccess: z.boolean().default(true),
    electronPath: z.string(),
    browserPermissions: z.union([z.const(undefined), z.object({
      browsing: z.union(['allow', 'ask', 'block'] as const).default('ask'),
      downloads: z.union(['allow', 'ask', 'block'] as const).default('ask'),
      uploads: z.union(['allow', 'ask', 'block'] as const).default('ask'),
    }).loose()]).loose(),
  })

  private readonly sessions = new Map<Agent, BrowserChild>()
  private readonly browsingApprovals = new WeakMap<Agent, object>()
  private readonly launches = new Map<Agent, { ready: Promise<BrowserChild>; controller: AbortController }>()
  private readonly queues = new WeakMap<Agent, OwnerQueue>()
  private readonly ownerCleanups = new Map<Agent, () => Promise<void> | void>()
  private readonly settings: ResolvedSettings
  /* v8 ignore start -- The constructor installs the settings source before publishing this service. */
  private browserSettings: () => BrowserSettings = () => DEFAULT_BROWSER_SETTINGS
  /* v8 ignore stop */
  private lastFullCdpAccess = false
  private lastCdpDiagnosticsEnabled = false
  private nativeCdpAuthorization = {}
  private nativeApprovalSettings = { controlEnabled: false, browsing: 'block' as BrowserDecision }
  private disposing = false

  /** The Rust launcher owns the tab and exposes its control through the process pipe. */
  private readonly rustDesktop = process.env.HYDRA_RUST_DESKTOP_HOST === '1'
    && process.env.HYDRA_DESKTOP_BROWSER_BRIDGE === 'stdio'

  get supportedTools(): ReadonlySet<string> | undefined {
    return this.rustDesktop ? DESKTOP_BROWSER_TOOLS : this.usesCoreBrowser ? CORE_BROWSER_TOOLS : undefined
  }

  get extendedScreenshots(): boolean {
    return this.rustDesktop || !this.usesCoreBrowser
  }

  protected get usesCoreBrowser(): boolean {
    return this.rustDesktop || this.spawnChild === undefined
  }

  /** Test seam standing in for the real Electron spawn. */
  spawnChild?: (command: string, args: string[]) => BrowserChildProcess

  /** Whether this host explicitly enabled the experimental JavaScript action. */
  get experimentalScriptExecution(): boolean {
    return !this.usesCoreBrowser && this.settings.experimentalScriptExecution
  }

  /** Whether organization policy and the user's elevated-risk opt-in both allow CDP. */
  get fullCdpAccess(): boolean {
    return !this.rustDesktop && !this.usesCoreBrowser && this.settings.allowFullCdpAccess && this.browserSettings().fullCdpAccess
  }

  /** Whether the native Browser permits approved CDP diagnostics. */
  get cdpDiagnosticsEnabled(): boolean {
    return this.rustDesktop && this.settings.allowFullCdpAccess
      && this.browserSettings().controlEnabled && this.browserSettings().nativeCdpDiagnostics
  }

  constructor(ctx: Context, config: Config) {
    super(ctx, 'browsers')
    // Schemastery filled every default before construction, so only the
    // profile path is resolved here — deliberately per boot, because its
    // default reads the harness home rather than a constant.
    const initialUrl = homeUrl(config.homeUrl)
    this.settings = {
      ...config as Omit<ResolvedSettings, 'userDataDir'>,
      userDataDir: config.userDataDir ?? join(resolveHydraHome(), 'browser-profile'),
      ...initialUrl === undefined ? {} : { homeUrl: initialUrl },
    }
    const settingsEntry: BrowserSettings = config.browserPermissions === undefined
      ? DEFAULT_BROWSER_SETTINGS
      : { ...DEFAULT_BROWSER_SETTINGS, browserPermissions: config.browserPermissions }
    /* v8 ignore start -- installSettingsSection replaces this source synchronously before any caller can read it. */
    this.browserSettings = () => settingsEntry
    /* v8 ignore stop */
    installSettingsSection(ctx, BROWSER_SETTINGS_NAMESPACE, BrowserSettingsSchema, settingsEntry, {
      validate: (value) => {
        if (!this.settings.allowFullCdpAccess) {
          if (value.nativeCdpDiagnostics) throw new Error('browser-electron: organization policy disables native CDP diagnostics')
          if (value.fullCdpAccess) throw new Error('browser-electron: organization policy disables full CDP access')
        }
      },
      setSource: (source) => {
        this.browserSettings = source() === settingsEntry ? () => DISABLED_BROWSER_SETTINGS : source
      },
      onChange: () => {
        const settings = { controlEnabled: this.browserSettings().controlEnabled, browsing: this.permissions().browsing }
        if (settings.controlEnabled !== this.nativeApprovalSettings.controlEnabled
          || settings.browsing !== this.nativeApprovalSettings.browsing) this.nativeApprovalSettings = settings
        if (!this.usesCoreBrowser
          && (!this.browserSettings().controlEnabled || this.permissions().browsing !== 'allow')) this.stopPageAgents()
        this.configureChildren()
        const fullCdpAccess = this.fullCdpAccess
        if (fullCdpAccess !== this.lastFullCdpAccess) {
          this.lastFullCdpAccess = fullCdpAccess
          this.ctx.emit('browser/full-cdp-access', fullCdpAccess)
        }
        const diagnostics = this.cdpDiagnosticsEnabled
        if (diagnostics !== this.lastCdpDiagnosticsEnabled) {
          this.lastCdpDiagnosticsEnabled = diagnostics
          this.nativeCdpAuthorization = {}
          this.ctx.emit('browser/cdp-diagnostics-access', diagnostics)
        }
      },
    })
    ctx.effect(() => () => this.disposeAll(), 'browser teardown')
    ctx.on('session/event', (session, event) => {
      if (!this.rustDesktop || event.type !== 'turn/end' || event.data.reason.kind !== 'aborted') return
      for (const [owner, child] of this.sessions) {
        if (owner.session !== session) continue
        // DownloadStarting can outlive the click's call and its abort listener.
        void child.call('cancel_browser_call', {}).catch((error: unknown) => {
          if (!this.disposing) this.ctx.logger.warn(`browser: failed to cancel Agent downloads: ${String(error)}`)
        })
      }
    })
  }

  /**
   * Do one thing to an owner's page and report the page afterwards.
   *
   * A captured snapshot refreshes numeric element indexes. With captureState
   * false, the trailing read contains only page identity, tabs, loading, and
   * dialogs; callers must observe the page before reusing numeric indexes.
   * Explicit targets are ordered per tab; implicit and lifecycle actions are barriers.
   * Windows takeover cancels pending approvals and invalidates their dispatch.
   * @param owner - agent whose window this is; its first call starts one.
   * @param action - what to do, in page-agent's own vocabulary.
   * @param requested - tool-call identity, cancellation, and optional captureState (default true).
   * @returns the action's report and state; a failed trailing read preserves the report with observationError and live metadata.
   */
  async perform(
    owner: Agent,
    action: BrowserAction,
    requested: BrowserExecutionContext & { captureState?: boolean } = {},
  ): Promise<BrowserOutcome> {
    const control = this.sessions.get(owner)?.agentControl
    return this.serialized(owner, queueTabId(action), async () => {
      requested.signal?.throwIfAborted()
      if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
      if (!this.browserSettings().controlEnabled) {
        throw new BrowserError('embedded browser control is disabled in settings', 'BROWSER_DISABLED')
      }
      const uploads = action.method === 'upload_file' || (action.method === 'drop' && action.filePaths.length > 0)
      const nativeDrop = this.rustDesktop && action.method === 'drop'
      const scopedFind = action.method === 'find_element' && action.frame !== undefined
      if (scopedFind && !this.rustDesktop) throw new BrowserError('Iframe-scoped search is unavailable in this Browser connection.', 'BROWSER_POLICY_DENIED')
      const nativeNetwork = this.rustDesktop && (action.method === 'network_requests' || action.method === 'network_request')
      const nativeBody = nativeNetwork && action.method === 'network_request' && (action.part === 'request-body' || action.part === 'response-body')
      const approvalSettings = this.nativeApprovalSettings
      if (nativeDrop) checkNativeDrop(action)
      const desktopHistory = this.rustDesktop && (action.method === 'back' || action.method === 'forward')
      if (action.method !== 'page_agent_stop') this.checkPermission(uploads ? 'uploads' : 'browsing')
      const browsingApproval = this.permissions().browsing === 'ask'
      const desktop = this.rustDesktop
        ? await bindDesktopControl(await this.session(owner, requested.signal), requested, control)
        : undefined
      const execution = desktop?.execution ?? requested
      if (!uploads && !desktopHistory && !nativeDrop && action.method !== 'page_agent_stop') {
        await this.approveBrowserPermission(owner, 'browsing', action.method,
          'url' in action ? action.url : undefined, execution)
      }
      const prepared = await prepareAction(action)
      if ((prepared.method === 'execute_javascript' || prepared.method === 'execute_javascript_page')
        && !this.experimentalScriptExecution) {
        throw new Error('experimental browser JavaScript is disabled by the host')
      }
      const child = desktop?.child ?? await this.session(owner, execution.signal)
      if (nativeDrop && child.agentDrops !== true) {
        throw new BrowserError('This Browser connection does not support file or text drops.', 'BROWSER_POLICY_DENIED')
      }
      if (this.rustDesktop && prepared.method === 'click_at' && child.agentCoordinateClicks !== true) {
        throw new BrowserError('This Browser connection does not support coordinate clicks.', 'BROWSER_POLICY_DENIED')
      }
      if (this.rustDesktop && prepared.method === 'resize' && child.agentViewportResize !== true) {
        throw new BrowserError('This Browser connection does not support viewport resizing.', 'BROWSER_POLICY_DENIED')
      }
      if (nativeNetwork && child.agentNetworkObservation !== true) {
        throw new BrowserError('This Browser connection does not support network observation.', 'BROWSER_POLICY_DENIED')
      }
      if (nativeBody && child.agentNetworkBodyReads !== true) {
        throw new BrowserError('Network body inspection is unavailable. Only sanitized request and response headers are supported.', 'BROWSER_POLICY_DENIED')
      }
      const { method, ...args } = prepared
      const wireMethod = scopedFind ? 'find_frame_element' : method
      let networkBodyTabId: number | undefined
      let bodyStateTarget: Record<string, unknown> | undefined
      let historyTabId: number | undefined
      let dropTabId: number | undefined
      let unavailableHistory: ActionResult | undefined
      if (nativeBody && prepared.method === 'network_request') {
        const resolved = await child.call('get_network_body_target', {
          index: prepared.index, part: prepared.part, ...prepared.tabId === undefined ? {} : { tabId: prepared.tabId },
        }, execution.signal)
        if (typeof resolved !== 'object' || resolved === null || Array.isArray(resolved)) {
          throw new BrowserError('The network body target is unavailable', 'BROWSER_POLICY_DENIED')
        }
        const target = resolved as Record<string, unknown>
        const native = nativeDocumentTarget(target, prepared.tabId, 'The network body target is unavailable')
        const url = typeof target.url === 'string' && URL.canParse(target.url) ? new URL(target.url) : undefined
        if (Object.keys(target).length !== 8 || native.controlRevision === 0xffff_ffff
          || target.index !== prepared.index || target.part !== prepared.part
          || typeof target.permit !== 'string' || !/^[a-f0-9]{32}$/.test(target.permit)
          || url?.origin !== native.origin || url.username || url.password || url.search || url.hash
          || typeof target.url !== 'string' || target.url.length > 2048) {
          throw new BrowserError('The network body target is unavailable', 'BROWSER_POLICY_DENIED')
        }
        this.checkNativeBodyAccess(approvalSettings)
        const approval = this.ctx.get('approval')
        if (approval === undefined) throw new BrowserError('Reading a network body requires one-use approval', 'BROWSER_POLICY_DENIED')
        const outcome = await approval.request({
          agent: owner, toolName: 'browser_network_request',
          reason: `Read ${prepared.part} for ${target.url} in tab [${native.tabId}], request [${prepared.index}]. The body may contain private page data.`,
          ...execution.callId === undefined ? {} : { callId: execution.callId },
          ...execution.signal === undefined ? {} : { signal: execution.signal },
        })
        execution.signal?.throwIfAborted()
        this.checkNativeBodyAccess(approvalSettings)
        if (outcome !== 'allowed-once') throw new BrowserError(`Network body read was not approved (${outcome})`, 'BROWSER_POLICY_DENIED')
        networkBodyTabId = native.tabId
        Object.assign(args, { tabId: native.tabId, expectedOrigin: native.origin, expectedDocument: native.document,
          expectedControlRevision: native.controlRevision, bodyPermit: target.permit })
        bodyStateTarget = { expectedOrigin: native.origin, expectedDocument: native.document,
          expectedControlRevision: native.controlRevision, bodyPermit: target.permit,
          networkBodyIndex: prepared.index, networkBodyPart: prepared.part }
      }
      if (desktopHistory) {
        const resolved = await child.call('get_history_target', { direction: method, ...args }, execution.signal)
        if (typeof resolved !== 'object' || resolved === null || Array.isArray(resolved)) {
          throw new Error('Desktop Browser returned an invalid history target')
        }
        const target = resolved as { tabId?: unknown; document?: unknown; target?: unknown }
        if (!Number.isSafeInteger(target.tabId) || (target.tabId as number) < 1
          || !Number.isSafeInteger(target.document) || (target.document as number) < 1
          || 'tabId' in prepared && prepared.tabId !== undefined && target.tabId !== prepared.tabId) {
          throw new Error('Desktop Browser returned an invalid history target')
        }
        historyTabId = target.tabId as number
        let destination: string | undefined
        if (target.target !== null) {
          if (typeof target.target !== 'object' || target.target === undefined || Array.isArray(target.target)) {
            throw new Error('Desktop Browser returned an invalid history entry')
          }
          const entry = target.target as { id?: unknown; currentId?: unknown; url?: unknown; sourceUrl?: unknown }
          if (!Number.isSafeInteger(entry.id) || !Number.isSafeInteger(entry.currentId)
            || typeof entry.url !== 'string' || typeof entry.sourceUrl !== 'string'
            || !URL.canParse(entry.url) || !URL.canParse(entry.sourceUrl)
            || !['http:', 'https:'].includes(new URL(entry.url).protocol)
            || !['http:', 'https:'].includes(new URL(entry.sourceUrl).protocol)) {
            throw new Error('Desktop Browser returned an invalid history entry')
          }
          destination = entry.url
        }
        await this.approveBrowserPermission(owner, 'browsing', method,
          destination === undefined ? `No ${method === 'back' ? 'earlier' : 'later'} page in tab [${historyTabId}].`
            : `History destination ${destination} in tab [${historyTabId}].`, execution, true)
        this.checkPermission('browsing')
        Object.assign(args, { tabId: historyTabId, expectedDocument: target.document, historyTarget: target.target })
        if (target.target === null) unavailableHistory = { success: false, message: `No ${method === 'back' ? 'earlier' : 'later'} page in this view.` }
      }
      if ((method === 'navigate' || method === 'open_new_tab') && browsingApproval) {
        Object.assign(args, { navigationApproved: true })
      }
      if (nativeDrop && prepared.method === 'drop') {
        const request = { index: prepared.index, hasFiles: uploads, ...prepared.tabId === undefined ? {} : { tabId: prepared.tabId } }
        const target = nativeDropTarget(await child.call('get_drop_target', request, execution.signal), prepared.tabId)
        if (uploads) {
          for (const filePath of prepared.filePaths) {
            await this.approveBrowserPermission(owner, 'uploads', 'browser_drop',
              `Upload ${filePath} to ${target.origin} in tab [${target.tabId}] through drop target [${prepared.index}].`, execution)
          }
        } else {
          await this.approveBrowserPermission(owner, 'browsing', 'browser_drop',
            `Drop text in ${target.origin} in tab [${target.tabId}] through target [${prepared.index}].`, execution)
        }
        execution.signal?.throwIfAborted()
        this.checkPermission(uploads ? 'uploads' : 'browsing')
        const current = nativeDropTarget(await child.call('get_drop_target', { ...request, tabId: target.tabId }, execution.signal), target.tabId)
        if (current.origin !== target.origin || current.document !== target.document || current.controlRevision !== target.controlRevision
          || current.node !== target.node) {
          throw new BrowserError('The Browser drop target changed. Observe the page and request approval again.', 'BROWSER_POLICY_DENIED')
        }
        Object.assign(args, { tabId: target.tabId, expectedOrigin: target.origin, expectedDocument: target.document,
          expectedControlRevision: target.controlRevision, expectedNode: target.node })
        dropTabId = target.tabId
      } else if (prepared.method === 'upload_file' || (prepared.method === 'drop' && prepared.filePaths.length > 0)) {
        const nativeUpload = this.rustDesktop && prepared.method === 'upload_file'
        const resolved = await child.call('get_upload_target', {
          ...prepared.tabId === undefined ? {} : { tabId: prepared.tabId },
        }, nativeUpload ? execution.signal : undefined)
        const unavailable = 'browser upload target is unavailable'
        const nativeTarget = nativeUpload ? nativeDocumentTarget(resolved, prepared.tabId, unavailable) : undefined
        if (nativeTarget !== undefined && (nativeTarget.controlRevision === 0xffff_ffff || Object.keys(nativeTarget).length !== 4)) {
          throw new BrowserError(unavailable, 'BROWSER_POLICY_DENIED')
        }
        const target = nativeTarget ?? resolved as { origin?: unknown; tabId?: unknown; document?: unknown }
        if (typeof target.origin !== 'string' || !Number.isSafeInteger(target.tabId)) {
          throw new BrowserError(unavailable, 'BROWSER_POLICY_DENIED')
        }
        for (const filePath of prepared.method === 'upload_file' ? [prepared.filePath] : prepared.filePaths) {
          await this.approveUpload(owner, filePath, {
            origin: target.origin,
            tabId: target.tabId as number,
            index: prepared.index,
          }, execution)
        }
        execution.signal?.throwIfAborted()
        Object.assign(args, { expectedOrigin: target.origin, tabId: target.tabId })
        if (Number.isSafeInteger(target.document)) Object.assign(args, { expectedDocument: target.document })
        if (nativeTarget !== undefined) Object.assign(args, { expectedControlRevision: nativeTarget.controlRevision })
      }
      if (method !== 'page_agent_stop') this.checkPermission(uploads ? 'uploads' : 'browsing')
      const scopedRef = (target: string | undefined) => /^e\d+s\d+r\d+$/u.test(target ?? '')
      const frameTarget = (target: string | undefined) => target?.includes('>>') || scopedRef(target)
      const pointer = (prepared.method === 'click_element' || prepared.method === 'hover_element') && scopedRef(prepared.target)
      const explicitFrame = this.rustDesktop && (scopedFind || pointer ||
        ((prepared.method === 'input_text' || prepared.method === 'select_option') && frameTarget(prepared.target))
        || (prepared.method === 'fill_fields' && prepared.fields.some(field => frameTarget(field.target))))
      if (explicitFrame) Object.assign(args, { frameApprovalSupported: true })
      const desktopWait = this.rustDesktop && (prepared.method === 'wait' || prepared.method === 'wait_for')
        ? await waitForDesktopPage(child, prepared, execution.signal, () => this.checkPermission('browsing'))
        : undefined
      let result = unavailableHistory ?? desktopWait?.action ?? (method === 'get_browser_state'
        ? undefined
        : await child.call(wireMethod, args, execution.signal) as ActionResult)
      let frameTabId: number | undefined
      if (explicitFrame && typeof result === 'object' && result !== null && 'frameApproval' in result) {
        const unavailable = 'The cross-origin iframe target is unavailable.'
        const requestedTab = 'tabId' in prepared ? prepared.tabId : undefined
        const target = nativeDocumentTarget(result.frameApproval, requestedTab, unavailable) as NativeDocumentTarget & { permit: unknown }
        if (result.success !== false || Object.keys(target).length !== 5 || target.controlRevision === 0xffff_ffff
          || typeof target.permit !== 'string' || !/^[a-f0-9]{32}$/.test(target.permit)) {
          throw new BrowserError(unavailable, 'BROWSER_POLICY_DENIED')
        }
        this.checkPermission('browsing')
        if (approvalSettings !== this.nativeApprovalSettings) {
          throw new BrowserError('Browser permissions changed before iframe approval.', 'BROWSER_POLICY_DENIED')
        }
        const approval = this.ctx.get('approval')
        const operation = scopedFind ? 'search' : pointer ? 'pointer action' : 'form'
        if (approval === undefined) throw new BrowserError(`Cross-origin iframe ${operation} requires one-use approval.`, 'BROWSER_POLICY_DENIED')
        const toolName = scopedFind ? 'browser_find' : method === 'click_element' ? 'browser_click' : method === 'hover_element' ? 'browser_hover'
          : method === 'select_option' ? 'browser_select_option' : method === 'fill_fields' ? 'browser_fill_form' : 'browser_type'
        const purpose = scopedFind ? 'Search visible text in the iframe' : method === 'click_element' ? 'Click the observed target in the iframe'
          : method === 'hover_element' ? 'Hover over the observed target in the iframe' : 'Use the iframe form'
        const outcome = await approval.request({
          agent: owner, toolName,
          reason: `${purpose} at ${target.origin} in Browser tab [${target.tabId}].`,
          ...execution,
        })
        execution.signal?.throwIfAborted()
        this.checkPermission('browsing')
        if (approvalSettings !== this.nativeApprovalSettings) {
          throw new BrowserError('Browser permissions changed while awaiting iframe approval.', 'BROWSER_POLICY_DENIED')
        }
        if (outcome !== 'allowed-once') {
          throw new BrowserError(`Cross-origin iframe ${operation} was not approved (${outcome}).`, 'BROWSER_POLICY_DENIED')
        }
        frameTabId = target.tabId
        result = await child.call(wireMethod, { ...args, tabId: frameTabId, framePermit: target.permit }, execution.signal) as ActionResult
        if (typeof result !== 'object' || result === null || 'frameApproval' in result) {
          throw new BrowserError(unavailable, 'BROWSER_POLICY_DENIED')
        }
      }
      if (nativeBody) {
        execution.signal?.throwIfAborted()
        this.checkNativeBodyAccess(approvalSettings)
        if (typeof result !== 'object' || result === null || Object.keys(result).length !== 2
          || typeof result.success !== 'boolean' || typeof result.message !== 'string'
          || Buffer.byteLength(JSON.stringify(result), 'utf8') > 16 * 1024) {
          throw new Error('The native network body result is invalid or exceeds its bounded read limit')
        }
      }
      const waitForReady = prepared.method === 'get_browser_state'
        || prepared.method === 'navigate'
        || prepared.method === 'back'
        || prepared.method === 'forward'
        || prepared.method === 'click_element'
        || prepared.method === 'click_at'
        || prepared.method === 'fill_fields'
        || prepared.method === 'find_element'
        || prepared.method === 'press'
        || prepared.method === 'wait'
        || prepared.method === 'open_new_tab'
        || prepared.method === 'switch_to_tab'
        || prepared.method === 'close_tab'
        || prepared.method === 'select_text'
      const tabId = networkBodyTabId ?? historyTabId ?? dropTabId ?? frameTabId ?? desktopWait?.tabId ?? stateTabId(prepared)
      let state: BrowserState
      try {
        const metadataOnly = execution.captureState === false || nativeBody || scopedFind
        const desktopReadiness = this.rustDesktop && waitForReady && !metadataOnly && desktopWait === undefined
        const observation = {
          ...metadataOnly ? { metadataOnly: true } : {},
          ...prepared.method === 'get_browser_state' && prepared.snapshot !== undefined ? { snapshot: prepared.snapshot } : {},
          waitForReady: waitForReady && desktopWait === undefined,
          ...tabId === undefined ? {} : { tabId },
          ...bodyStateTarget,
        }
        state = desktopReadiness
          ? await readReadyDesktopState(child, observation, this.settings.readinessTimeoutMs, execution.signal,
            () => this.checkPermission('browsing'))
          : await child.call('get_browser_state', observation, execution.signal) as BrowserState
      } catch (error) {
        execution.signal?.throwIfAborted()
        if (nativeBody || result === undefined || execution.captureState === false) throw error
        this.checkPermission(uploads ? 'uploads' : 'browsing')
        // Native metadata does not require the preload and cannot verify page content.
        state = await child.call('get_browser_state', {
          metadataOnly: true,
          ...tabId === undefined ? {} : { tabId },
        }, execution.signal) as BrowserState
        return {
          action: result,
          state: { ...state, header: '', content: '', settled: false },
          observationError: String(error),
        }
      }
      if (nativeBody) { execution.signal?.throwIfAborted(); this.checkNativeBodyAccess(approvalSettings) }
      return result === undefined ? { state } : { action: result, state }
    })
  }

  /**
   * Read one live tab's URL, title, and selection without refreshing its page state.
   * Background reads without a call id fail closed when Browsing approval is set to `ask`.
   * @param owner - agent whose open browser owns the tab.
   * @param requested - tool-call identity and cancellation for the browsing approval.
   * @param tabId - optional positive controlled-tab id; omission uses the selected tab.
   * @returns live page metadata, or `undefined` when the owner has no open browser.
   */
  async currentPage(
    owner: Agent,
    requested: BrowserExecutionContext = {},
    tabId?: number,
  ): Promise<BrowserPageIdentity | undefined> {
    if (tabId !== undefined && (!Number.isSafeInteger(tabId) || tabId < 1)) {
      throw new Error('tabId must be a positive integer')
    }
    const control = this.sessions.get(owner)?.agentControl
    return this.serialized(owner, tabId, async () => {
      requested.signal?.throwIfAborted()
      const existing = this.sessions.get(owner)
      if (existing === undefined) return undefined
      /* v8 ignore next -- disposeAll clears sessions synchronously when disposal begins. */
      if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
      if (!this.browserSettings().controlEnabled) {
        throw new BrowserError('embedded browser control is disabled in settings', 'BROWSER_DISABLED')
      }
      if (this.permissions().browsing === 'ask' && requested.callId === undefined) {
        throw new BrowserError('reading the current page requires an active Browser call when browsing approval is enabled', 'BROWSER_POLICY_DENIED')
      }
      this.checkPermission('browsing')
      const { child, execution } = await bindDesktopControl(existing, requested, control)
      await this.approveBrowserPermission(owner, 'browsing', 'browser_current_page', undefined, execution)
      execution.signal?.throwIfAborted()
      this.checkPermission('browsing')
      const identity = browserPageIdentityOf(await child.call(
        'get_page_identity',
        tabId === undefined ? {} : { tabId },
        execution.signal,
      ))
      if (tabId !== undefined && identity.tabId !== tabId) {
        throw new Error('embedded browser returned a page identity for the wrong tab')
      }
      return identity
    })
  }

  /**
   * Capture the selected controlled page's visible viewport as a bounded PNG.
   * The base64 is transient: callers must consume it before persisting output.
   * @param owner - agent whose selected controlled tab is captured.
   * @param optionsOrExecution - screenshot options, or the legacy execution context for the two-argument form.
   * @param execution - tool-call identity and cancellation when screenshot options are supplied.
   * @returns the bounded screenshot payload.
   */
  async takeScreenshot(
    owner: Agent,
    optionsOrExecution: BrowserScreenshotOptions | BrowserExecutionContext = {},
    execution: BrowserExecutionContext = {},
  ): Promise<BrowserScreenshot> {
    const legacyExecution = 'callId' in optionsOrExecution || 'signal' in optionsOrExecution
    const options = legacyExecution ? {} : optionsOrExecution
    const actualExecution = legacyExecution ? optionsOrExecution : execution
    const control = this.sessions.get(owner)?.agentControl
    return this.serialized(owner, undefined, async () => {
      if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
      if (!this.browserSettings().controlEnabled) {
        throw new BrowserError('embedded browser control is disabled in settings', 'BROWSER_DISABLED')
      }
      this.checkPermission('browsing')
      const desktop = this.rustDesktop
        ? await bindDesktopControl(await this.session(owner, actualExecution.signal), actualExecution, control)
        : undefined
      const scoped = desktop?.execution ?? actualExecution
      await this.approveBrowserPermission(owner, 'browsing', 'browser_screenshot', undefined, scoped)
      const child = desktop?.child ?? await this.session(owner, scoped.signal)
      this.checkPermission('browsing')
      const screenshot = browserScreenshotOf(await child.call('browser_screenshot', { ...options }, scoped.signal))
      if (this.rustDesktop && child.agentViewportResize === true && screenshot.coordinates === undefined) {
        throw new Error('embedded browser omitted screenshot CSS coordinates')
      }
      return screenshot
    })
  }

  /**
   * Search only the bounded app-owned history after applying the model-access policy.
   * @param owner - requesting agent whose session owns the approval and Browser connection.
   * @param query - case-insensitive title/URL text, from 1 to 256 characters.
   * @param execution - tool-call identity and cancellation for approval.
   * @returns matching title, URL, and visit-time metadata.
   */
  async searchHistory(
    owner: Agent,
    query: string,
    execution: BrowserExecutionContext = {},
  ): Promise<BrowserHistorySearchEntry[]> {
    const normalized = query.trim()
    if (normalized.length === 0 || normalized.length > 256) {
      throw new Error('browser history query must contain 1 to 256 characters')
    }
    return this.serialized(owner, undefined, async () => {
      if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
      if (!this.browserSettings().controlEnabled) {
        throw new BrowserError('embedded browser control is disabled in settings', 'BROWSER_DISABLED')
      }
      execution.signal?.throwIfAborted()
      const browsingApproved = await this.approveBrowserPermission(owner, 'browsing', 'browser_history_search', undefined, execution)
      const approved = await this.approveHistorySearch(owner, normalized, execution)
      execution.signal?.throwIfAborted()
      this.checkHistoryAccess(approved, browsingApproved)
      const child = await this.session(owner, execution.signal)
      this.checkHistoryAccess(approved, browsingApproved)
      const result = await child.call('search_browser_history', {
        query: normalized,
        limit: MAX_HISTORY_SEARCH_RESULTS,
      }, execution.signal)
      execution.signal?.throwIfAborted()
      this.checkHistoryAccess(approved, browsingApproved)
      return historySearchResults(result)
    })
  }

  /**
   * Send one approved, bounded CDP command to the exact controlled tab.
   * @param owner - agent whose controlled browser owns the target tab.
   * @param method - CDP method name.
   * @param params - JSON parameters for the method.
   * @param tabId - optional positive controlled-tab id; omission uses the selected tab.
   * @param execution - tool-call identity and cancellation for approval.
   * @returns the bounded method name and JSON result.
   */
  async sendCdpCommand(
    owner: Agent,
    method: string,
    params: unknown,
    tabId: number | undefined,
    execution: BrowserExecutionContext = {},
  ): Promise<BrowserCdpCommandResult> {
    const boundedParams = boundedCdpParams(method, params)
    if (this.rustDesktop && (!['Page.getLayoutMetrics', 'Performance.getMetrics'].includes(method)
      || Object.keys(boundedParams).length !== 0)) {
      throw new BrowserError('Native CDP diagnostics support Page.getLayoutMetrics and Performance.getMetrics with empty parameters.', 'BROWSER_POLICY_DENIED')
    }
    if (tabId !== undefined && (!Number.isSafeInteger(tabId) || tabId < 1)) {
      throw new Error('tabId must be a positive integer')
    }
    if (this.rustDesktop) {
      return this.nativeCdpRead(owner, 'browser_cdp_command', tabId, execution, `Run CDP ${method} on`,
        async (child, target) => boundedCdpResult(method, await child.call('cdp_command', {
          method, params: boundedParams, tabId: target.tabId, expectedOrigin: target.origin,
          expectedDocument: target.document, expectedControlRevision: target.controlRevision,
        }, execution.signal)))
    }
    return this.serialized(owner, tabId, async () => {
      this.assertCdpAccess()
      await this.approveBrowserPermission(owner, 'browsing', 'browser_cdp_command', undefined, execution)
      if (method === 'DOM.setFileInputFiles' || method === 'Input.dispatchDragEvent') {
        throw new BrowserError('Use browser_upload_file for local file transfers.', 'BROWSER_POLICY_DENIED')
      }
      execution.signal?.throwIfAborted()
      const child = await this.session(owner, execution.signal)
      const target = await child.call('get_cdp_target', tabId === undefined ? {} : { tabId }) as {
        origin?: unknown
        tabId?: unknown
      }
      if (typeof target.origin !== 'string' || !Number.isSafeInteger(target.tabId)) {
        throw new BrowserError('browser CDP target is unavailable', 'BROWSER_POLICY_DENIED')
      }
      await this.approveCdpAccess(
        owner,
        'browser_cdp_command',
        `Run CDP ${method} on ${target.origin} in tab [${target.tabId as number}].`,
        execution,
      )
      execution.signal?.throwIfAborted()
      this.assertCdpAccess()
      this.checkPermission('browsing')
      const result = await child.call('cdp_command', {
        method, params: boundedParams, expectedOrigin: target.origin, tabId: target.tabId,
      }, execution.signal)
      execution.signal?.throwIfAborted()
      this.assertCdpAccess()
      this.checkPermission('browsing')
      return boundedCdpResult(method, result)
    })
  }

  /**
   * Read a bounded cursor page of approved controlled-tab events.
   * @param owner - agent whose controlled browser owns the target tab.
   * @param options - cursor, page-size, method filter, and optional tab id.
   * @param execution - tool-call identity and cancellation for approval.
   * @returns the bounded events and the next cursor value.
   */
  async readCdpEvents(
    owner: Agent,
    options: { afterSequence?: number; limit?: number; method?: string; tabId?: number },
    execution: BrowserExecutionContext = {},
  ): Promise<BrowserCdpEventPage> {
    const afterSequence = options.afterSequence ?? 0
    const limit = options.limit ?? MAX_CDP_EVENT_RESULTS
    if (!Number.isSafeInteger(afterSequence) || afterSequence < 0) {
      throw new Error('CDP event cursor must be a non-negative integer')
    }
    if (!Number.isSafeInteger(limit) || limit < 1 || limit > MAX_CDP_EVENT_RESULTS) {
      throw new Error(`CDP event limit must be from 1 to ${MAX_CDP_EVENT_RESULTS}`)
    }
    if (options.method !== undefined && (options.method.length > 128 || !CDP_METHOD.test(options.method))) {
      throw new Error('CDP event method filter must use Domain.event syntax')
    }
    if (options.tabId !== undefined && (!Number.isSafeInteger(options.tabId) || options.tabId < 1)) {
      throw new Error('tabId must be a positive integer')
    }
    if (this.rustDesktop) {
      if (options.method !== undefined && options.method !== 'Page.lifecycleEvent') {
        throw new BrowserError('Native CDP events support Page.lifecycleEvent only.', 'BROWSER_POLICY_DENIED')
      }
      return this.nativeCdpRead(owner, 'browser_cdp_read_events', options.tabId, execution, 'Read CDP events from',
        async (child, target) => nativeCdpEventPage(await child.call('cdp_read_events', {
          afterSequence, limit, ...options.method === undefined ? {} : { method: options.method },
          tabId: target.tabId, expectedOrigin: target.origin, expectedDocument: target.document,
          expectedControlRevision: target.controlRevision,
        }, execution.signal), target.document, afterSequence, limit))
    }
    return this.serialized(owner, options.tabId, async () => {
      this.assertCdpAccess()
      await this.approveBrowserPermission(owner, 'browsing', 'browser_cdp_read_events', undefined, execution)
      execution.signal?.throwIfAborted()
      const child = await this.session(owner, execution.signal)
      const target = await child.call('get_cdp_target', options.tabId === undefined ? {} : { tabId: options.tabId }) as {
        origin?: unknown
        tabId?: unknown
      }
      if (typeof target.origin !== 'string' || !Number.isSafeInteger(target.tabId)) {
        throw new BrowserError('browser CDP target is unavailable', 'BROWSER_POLICY_DENIED')
      }
      await this.approveCdpAccess(
        owner,
        'browser_cdp_read_events',
        `Read CDP events from ${target.origin} in tab [${target.tabId as number}].`,
        execution,
      )
      execution.signal?.throwIfAborted()
      this.checkPermission('browsing')
      return boundedCdpEventPage(await child.call('cdp_read_events', {
        afterSequence,
        limit,
        ...options.method === undefined ? {} : { method: options.method },
        expectedOrigin: target.origin,
        tabId: target.tabId,
      }))
    })
  }

  /**
   * Close one owner's window now, if it has one.
   * @param owner - agent whose window to close.
   * @returns true when a window was open and is now closed.
   */
  async close(owner: Agent): Promise<boolean> {
    const child = this.sessions.get(owner)
    const launch = this.launches.get(owner)
    if (child === undefined && launch === undefined) return false
    this.sessions.delete(owner)
    this.launches.delete(owner)
    const children = new Set<BrowserChild>()
    if (child !== undefined) children.add(child)
    if (launch !== undefined) {
      launch.controller.abort()
      try {
        children.add(await launch.ready)
      } catch {
        // A failed launch owns no browser process that close() can release.
      }
    }
    await Promise.all([...children].map(async current => current.close()))
    return true
  }

  private nativeCdpRead<T>(
    owner: Agent,
    toolName: 'browser_cdp_command' | 'browser_cdp_read_events',
    tabId: number | undefined,
    requested: BrowserExecutionContext,
    reason: string,
    read: (child: BrowserChild, target: NativeDocumentTarget) => Promise<T>,
  ): Promise<T> {
    const control = this.sessions.get(owner)?.agentControl
    return this.serialized(owner, tabId, async () => {
      this.assertCdpAccess(true)
      const authorization = this.nativeCdpAuthorization
      this.checkPermission('browsing')
      const { child, execution } = await bindDesktopControl(await this.session(owner, requested.signal), requested, control)
      await this.approveBrowserPermission(owner, 'browsing', toolName, undefined, execution)
      execution.signal?.throwIfAborted()
      this.assertCdpAccess(true, authorization)
      const target = nativeDocumentTarget(await child.call('get_cdp_target',
        tabId === undefined ? {} : { tabId }, execution.signal), tabId, 'native Browser CDP target is unavailable')
      execution.signal?.throwIfAborted()
      this.assertCdpAccess(true, authorization)
      await this.approveCdpAccess(owner, toolName, `${reason} ${target.origin} in tab [${target.tabId}].`, execution)
      execution.signal?.throwIfAborted()
      this.assertCdpAccess(true, authorization)
      this.checkPermission('browsing')
      const result = await read(child, target)
      execution.signal?.throwIfAborted()
      this.assertCdpAccess(true, authorization)
      this.checkPermission('browsing')
      const current = nativeDocumentTarget(await child.call('get_cdp_target', { tabId: target.tabId }, execution.signal), target.tabId, 'native Browser CDP target is unavailable')
      execution.signal?.throwIfAborted()
      this.assertCdpAccess(true, authorization)
      this.checkPermission('browsing')
      if (current.origin !== target.origin || current.document !== target.document
        || current.controlRevision !== target.controlRevision) {
        throw new BrowserError('native Browser CDP document changed before its result could be read', 'BROWSER_POLICY_DENIED')
      }
      return result
    })
  }

  private assertCdpAccess(diagnostics = false, authorization?: object): void {
    if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
    if (!this.browserSettings().controlEnabled) {
      throw new BrowserError('embedded browser control is disabled in settings', 'BROWSER_DISABLED')
    }
    if (!(diagnostics ? this.cdpDiagnosticsEnabled : this.fullCdpAccess)) {
      const capability = diagnostics ? 'native CDP diagnostics' : 'full browser CDP access'
      throw new BrowserError(`${capability} ${diagnostics ? 'are' : 'is'} disabled by settings or organization policy`, 'BROWSER_POLICY_DENIED')
    }
    if (diagnostics && authorization !== undefined && authorization !== this.nativeCdpAuthorization) {
      throw new BrowserError('native Browser CDP permission changed; request approval again', 'BROWSER_POLICY_DENIED')
    }
  }

  private checkNativeBodyAccess(authorization: object): void {
    this.checkPermission('browsing')
    if (authorization !== this.nativeApprovalSettings) {
      throw new BrowserError('Browser permission changed; request network body approval again', 'BROWSER_POLICY_DENIED')
    }
  }

  /** Serialize one tab while letting different explicit tab targets overlap. */
  private async serialized<T>(owner: Agent, tabId: number | undefined, operation: () => Promise<T>): Promise<T> {
    let queue = this.queues.get(owner)
    if (queue === undefined) {
      queue = { barrier: READY, tabs: new Map() }
      this.queues.set(owner, queue)
    }
    const dependencies = tabId === undefined
      ? [queue.barrier, ...queue.tabs.values()]
      : [queue.barrier, queue.tabs.get(tabId) ?? READY]
    const run = Promise.all(dependencies).then(operation)
    const tail = run.then(() => undefined, () => undefined)
    if (tabId === undefined) {
      queue.barrier = tail
      queue.tabs.clear()
    } else {
      queue.tabs.set(tabId, tail)
    }
    try {
      return await run
    } finally {
      if (tabId === undefined && queue.barrier === tail) queue.barrier = READY
      if (tabId !== undefined && queue.tabs.get(tabId) === tail) queue.tabs.delete(tabId)
      if (queue.barrier === READY && queue.tabs.size === 0) this.queues.delete(owner)
    }
  }

  /** Reuse this owner's window, or start the one it does not have yet. */
  private session(owner: Agent, signal?: AbortSignal): Promise<BrowserChild> {
    signal?.throwIfAborted()
    const existing = this.sessions.get(owner)
    if (existing !== undefined) return Promise.resolve(existing)
    const launching = this.launches.get(owner)
    if (launching !== undefined) return launching.ready
    this.ensureOwnerCleanup(owner)
    const settingsAtLaunch = nativeSettings(this.browserSettings(), this.settings.allowFullCdpAccess)
    const controller = new AbortController()
    const ready = this.launchConnection({
      ...this.rustDesktop ? { ownerSession: owner.session.id } : {},
      signal: signal === undefined ? controller.signal : AbortSignal.any([controller.signal, signal]),
      ...this.settings,
      ...settingsAtLaunch,
      spawnChild: this.spawnChild,
      onPermission: async ({ kind, origin, filename }, signal) => {
        if (kind !== 'media') {
          try {
            await this.approveBrowserPermission(owner, kind === 'download' ? 'downloads' : 'browsing',
              kind === 'download' ? 'browser_download' : 'browser_navigate',
              filename === undefined ? origin : `${filename} from ${origin}`, { signal })
            return 'once'
          } catch {
            // Policy denial, cancellation, and an unavailable answerer all deny this native request.
            return undefined
          }
        }
        const questions = this.ctx.get('userQuestions')
        if (questions === undefined || !this.browserSettings().controlEnabled) return undefined
        const answer = await questions.ask({
          agent: owner,
          signal,
          questions: [{
            id: 'browser-permission',
            header: 'Camera and microphone',
            question: `Allow ${origin} to use camera or microphone?`,
            options: [
              { label: 'Allow once', description: 'Allow only this request.' },
              { label: 'Always allow', description: 'Remember this exact website in Browser settings.' },
              { label: 'Block', description: 'Block this permission for this website.' },
            ],
          }],
        })
        const selected = answer.answers.find(item => item.id === 'browser-permission')
        if (signal.aborted || !this.browserSettings().controlEnabled
          || selected?.custom !== undefined || selected?.selected.length !== 1) return undefined
        switch (selected.selected[0]) {
          case 'Allow once': return 'once'
          case 'Always allow': return 'always'
          case 'Block': return 'block'
          default: return undefined
        }
      },
      onPageAgentLlm: async (request) => {
        if (!this.browserSettings().controlEnabled) {
          return Promise.reject(new BrowserError(
            'embedded browser control is disabled in settings',
            'BROWSER_DISABLED',
          ))
        }
        await this.approveBrowserPermission(owner, 'browsing', 'page_agent_run', undefined, {})
        const result = await this.runPageAgentModel(owner, request)
        this.checkPermission('browsing')
        return result
      },
    }).then(async (child) => {
      if (this.launches.get(owner)?.ready !== ready) return child
      this.launches.delete(owner)
      /* v8 ignore next 4 -- disposeAll clears launches before awaiting; an ending launch returns at the ownership guard above. */
      if (this.disposing) {
        await child.close()
        throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
      }
      const currentSettings = nativeSettings(this.browserSettings(), this.settings.allowFullCdpAccess)
      if (JSON.stringify(currentSettings) !== JSON.stringify(settingsAtLaunch)) {
        await child.call('configure_browser', currentSettings)
      }
      this.sessions.set(owner, child)
      // Whoever ends the child — the user closing the window, a crash, our own
      // close() — the next action starts a fresh one instead of talking to it.
      void child.closed.then(() => {
        if (this.sessions.get(owner) === child) this.sessions.delete(owner)
      })
      return child
    }, (error: unknown) => {
      if (this.launches.get(owner)?.ready === ready) this.launches.delete(owner)
      throw error
    })
    this.launches.set(owner, { ready, controller })
    return ready
  }

  /**
   * @param options - deadlines, owner identity and lifecycle callbacks.
   * @returns an isolated Browser connection for the running profile.
   */
  protected launchConnection(options: LaunchOptions): Promise<BrowserChild> {
    if (this.rustDesktop || this.spawnChild !== undefined) return launchManagedBrowser(options)
    return launchChromium(options, this.ctx.get('webServer')?.port)
  }

  /**
   * @param _owner - agent that owns the requesting tab.
   * @param _request - requested model exchange.
   * @returns the provider response when supported.
   */
  protected runPageAgentModel(_owner: Agent, _request: PageAgentLlmRequest): Promise<unknown> {
    return Promise.reject(new BrowserError('PageAgent is unavailable in this Browser', 'BROWSER_POLICY_DENIED'))
  }

  /** Revoke detached PageAgent loops when the user disables browser control. */
  private stopPageAgents(): void {
    for (const child of new Set(this.sessions.values())) {
      void child.call('get_browser_state', {})
        .then(async (state) => {
          await Promise.all((state as BrowserState).tabs.map(async (tab) => {
            await child.call('page_agent_stop', { tabId: tab.id })
          }))
        })
        .catch((error: unknown) => {
          if (!this.disposing) this.ctx.logger.warn(`browser-electron: failed to stop PageAgent after control was disabled: ${String(error)}`)
        })
    }
  }

  /** Apply profile-owned preferences to every already-connected Electron controller. */
  private configureChildren(): void {
    const settings = nativeSettings(this.browserSettings(), this.settings.allowFullCdpAccess)
    for (const child of new Set(this.sessions.values())) {
      void child.call('configure_browser', settings).catch((error: unknown) => {
        if (!this.disposing) this.ctx.logger.warn(`browser-electron: failed to apply Browser settings: ${String(error)}`)
      })
    }
  }

  private permissions(): BrowserPermissions {
    const settings = this.browserSettings()
    return settings.browserPermissions ?? {
      browsing: settings.navigationPolicy,
      downloads: settings.downloadPolicy,
      uploads: settings.uploadPolicy,
    }
  }

  /** Recheck revocation after asynchronous preparation and before dispatch. */
  private checkPermission(capability: keyof BrowserPermissions): BrowserDecision {
    if (!this.browserSettings().controlEnabled) {
      throw new BrowserError('embedded browser control is disabled in settings', 'BROWSER_DISABLED')
    }
    const policy = this.permissions()[capability]
    this.ctx.logger.debug('browser permission: capability=%s decision=%s source=general', capability, policy)
    if (policy === 'block') {
      throw new BrowserError(`${capability} is blocked by Browser permissions.`, 'BROWSER_POLICY_DENIED')
    }
    return policy
  }

  /** Apply global capability policy and return whether this invocation received explicit approval. */
  private async approveBrowserPermission(
    owner: Agent,
    capability: keyof BrowserPermissions,
    action: string,
    context: string | undefined,
    execution: BrowserExecutionContext,
    freshDecision = false,
  ): Promise<boolean> {
    execution.signal?.throwIfAborted()
    const policy = this.checkPermission(capability)
    this.ctx.logger.debug('browser permission: action=%s capability=%s decision=%s source=general', action, capability, policy)
    if (policy === 'allow') return false
    const related = capability === 'browsing' && execution.callId !== undefined
      ? owner.session.events.findLast(event => event.type === 'tool/call'
        ? event.data.callId === execution.callId
        : event.type === 'tool/result' && event.data.message.source.callId === execution.callId)
      : undefined
    const call = related?.type === 'tool/call' ? related : undefined
    // The logged invocation, rather than a reusable model id, owns this approval.
    if (!freshDecision && call !== undefined && this.browsingApprovals.get(owner) === call) return true
    const requestedAction = call?.data.name ?? action
    const approval = this.ctx.get('approval')
    if (approval === undefined) {
      throw new BrowserError(`${capability} requires approval, but no approval service is available`, 'BROWSER_POLICY_DENIED')
    }
    const outcome = await approval.request({
      agent: owner,
      toolName: requestedAction,
      reason: `Browser permissions: ${capability}. Action: ${requestedAction}.${context === undefined ? '' : ` ${context}`}`,
      ...execution,
    })
    execution.signal?.throwIfAborted()
    if (outcome !== 'allowed-once' || !this.browserSettings().controlEnabled || this.permissions()[capability] === 'block') {
      throw new BrowserError(`${capability} was not approved (${outcome})`, 'BROWSER_POLICY_DENIED')
    }
    if (call !== undefined) this.browsingApprovals.set(owner, call)
    return true
  }

  /** Bind upload approval to the resolved file and destination. */
  private async approveUpload(
    owner: Agent,
    filePath: string,
    target: { origin: string; tabId: number; index: number },
    execution: BrowserExecutionContext,
  ): Promise<void> {
    await this.approveBrowserPermission(owner, 'uploads', 'browser_upload_file',
      `Upload ${filePath} to ${target.origin} in tab [${target.tabId}] through input [${target.index}].`, execution)
  }

  /** Return whether this exact query received a separate, single-use history approval. */
  private async approveHistorySearch(
    owner: Agent,
    query: string,
    execution: BrowserExecutionContext,
  ): Promise<boolean> {
    const policy = this.browserSettings().historyAccessPolicy
    if (policy === 'allow') return false
    if (policy === 'block') {
      throw new BrowserError('browser history access is blocked in settings', 'BROWSER_POLICY_DENIED')
    }
    const approval = this.ctx.get('approval')
    if (approval === undefined) {
      throw new BrowserError('browser history access requires approval, but no approval service is available', 'BROWSER_POLICY_DENIED')
    }
    const outcome = await approval.request({
      agent: owner,
      toolName: 'browser_history_search',
      reason: `Search sensitive Browser history for ${JSON.stringify(query)}.`,
      ...execution.callId === undefined ? {} : { callId: execution.callId },
      ...execution.signal === undefined ? {} : { signal: execution.signal },
    })
    if (outcome !== 'allowed-once') {
      throw new BrowserError(`browser history search was not approved (${outcome})`, 'BROWSER_POLICY_DENIED')
    }
    return true
  }

  private checkHistoryAccess(approved: boolean, browsingApproved: boolean): void {
    if (this.checkPermission('browsing') === 'ask' && !browsingApproved) {
      throw new BrowserError('browsing requires a new approval in settings', 'BROWSER_POLICY_DENIED')
    }
    const policy = this.browserSettings().historyAccessPolicy
    if (policy === 'block' || policy === 'ask' && !approved) {
      throw new BrowserError('browser history access was revoked in settings', 'BROWSER_POLICY_DENIED')
    }
  }

  /** Full CDP always requires a fresh decision bound to the tab, origin, and method. */
  private async approveCdpAccess(
    owner: Agent,
    toolName: 'browser_cdp_command' | 'browser_cdp_read_events',
    reason: string,
    execution: BrowserExecutionContext,
  ): Promise<void> {
    const approval = this.ctx.get('approval')
    if (approval === undefined) {
      throw new BrowserError('full browser CDP access requires approval, but no approval service is available', 'BROWSER_POLICY_DENIED')
    }
    const outcome = await approval.request({
      agent: owner,
      toolName,
      reason,
      ...execution.callId === undefined ? {} : { callId: execution.callId },
      ...execution.signal === undefined ? {} : { signal: execution.signal },
    })
    execution.signal?.throwIfAborted()
    if (outcome !== 'allowed-once') {
      throw new BrowserError(`browser CDP command was not approved (${outcome})`, 'BROWSER_POLICY_DENIED')
    }
  }

  private ensureOwnerCleanup(owner: Agent): void {
    if (this.ownerCleanups.has(owner)) return
    const detach = owner.ctx.effect(() => async () => {
      this.ownerCleanups.delete(owner)
      await this.close(owner)
    }, 'browser.ownerCleanup()')
    this.ownerCleanups.set(owner, detach)
  }

  private async disposeAll(): Promise<void> {
    this.disposing = true
    const children = [...this.sessions.values()]
    const launches = [...this.launches.values()]
    for (const launch of launches) launch.controller.abort()
    this.sessions.clear()
    this.launches.clear()
    const cleanups = [...this.ownerCleanups.values()]
    this.ownerCleanups.clear()
    await Promise.all(cleanups.map(async detach => detach()))
    const launched = (await Promise.allSettled(launches.map(launch => launch.ready)))
      .flatMap(result => result.status === 'fulfilled' ? [result.value] : [])
    await Promise.all([...new Set([...children, ...launched])].map(async child => child.close()))
  }
}

const CORE_BROWSER_TOOLS = new Set([
  'browser_close', 'browser_navigate', 'browser_state', 'browser_snapshot',
  'browser_tabs', 'browser_open_tab', 'browser_switch_tab', 'browser_close_tab',
  'browser_click', 'browser_type', 'browser_fill', 'browser_fill_form', 'browser_scroll',
  'browser_screenshot', 'browser_take_screenshot',
])

const DESKTOP_BROWSER_TOOLS = new Set([
  ...CORE_BROWSER_TOOLS, 'browser_history_search', 'browser_upload_file',
  'browser_press', 'browser_press_key', 'browser_hover', 'browser_scroll_horizontally',
  'browser_select_option', 'browser_select_text', 'browser_wait', 'browser_wait_for',
  'browser_handle_dialog', 'browser_find', 'browser_drag', 'browser_console_messages',
  'browser_back', 'browser_navigate_back', 'browser_forward',
  'browser_cdp_command', 'browser_cdp_read_events',
  'browser_drop',
  'browser_click_at',
  'browser_resize',
  'browser_network_requests', 'browser_network_request',
])

export default BrowserSessionService
