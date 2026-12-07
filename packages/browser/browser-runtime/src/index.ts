/**
 * Agent-owned Browser permissions and lifecycle over native or Chromium transports.
 * @module @hydraharness/harness-browser-runtime
 */

import { constants } from 'node:fs'
import { access, realpath, stat } from 'node:fs/promises'
import { isAbsolute, join } from 'node:path'
import { Context, Service } from '@hydraharness/cordis'
import z from '@hydraharness/schemastery'
import type { Agent } from '@hydraharness/harness-agent'
import type {} from '@hydraharness/harness-session/types'
import { resolveHydraHome } from '@hydraharness/harness-home-paths'
import { installSettingsSection, settingsNamespace } from '@hydraharness/harness-settings'
import type { ApprovalRequest } from '@hydraharness/harness-user-approval'
import '@hydraharness/harness-user-questions'
import { launchManagedBrowser } from './child.ts'
import { launchChromium } from './chromium.ts'
import type {} from '@hydraharness/harness-host-webserver'
import type { BrowserChild, BrowserChildProcess, LaunchOptions, PageAgentLlmRequest } from './child.ts'
import { BrowserError } from '@hydraharness/harness-browser'
import type {
  ActionResult, BrowserAction, BrowserCdpCommandResult, BrowserCdpEventPage, BrowserHistorySearchEntry,
  BrowserJsonValue, BrowserOutcome, BrowserPageIdentity, BrowserScreenshot, BrowserScreenshotOptions, BrowserService, BrowserState,
} from '@hydraharness/harness-browser'

export { launchManagedBrowser } from './child.ts'
export type { BrowserChild, BrowserChildProcess, LaunchOptions, PageAgentLlmRequest } from './child.ts'
export { BrowserError } from '@hydraharness/harness-browser'

declare module '@hydraharness/harness-session/types' {
  interface SessionEventMap {
    /** Resolution of a CEF PageAgent navigation question for a specific tab and origin. */
    'browser/page-agent-navigation': { tabId: number; origin: string; outcome: 'allowed-once' | 'denied' | 'cancelled' }
  }
}

export type {
  ActionResult, BrowserAction, BrowserCdpCommandResult, BrowserCdpEvent, BrowserCdpEventPage, BrowserErrorCode,
  BrowserSnapshotOptions, BrowserFillField, BrowserHistorySearchEntry, BrowserJsonValue,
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
}

/** Tool-call identity and cancellation carried into an interactive Browser decision. */
export type BrowserExecutionContext = Pick<ApprovalRequest, 'callId' | 'signal'>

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

/** Validate the transient Electron capture before any consumer can persist it. */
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

async function resolveUploadPath(path: string): Promise<string> {
  if (!isAbsolute(path)) throw new Error('upload file path must be absolute')
  try {
    const filePath = await realpath(path)
    if (!(await stat(filePath)).isFile()) throw new Error('path is not a regular file')
    await access(filePath, constants.R_OK)
    return filePath
  } catch (cause) {
    throw new Error(`upload file must be an existing readable regular file: ${path}`, { cause })
  }
}

/** Resolve and validate the files before the Uploads permission decision. */
async function prepareAction(action: BrowserAction): Promise<BrowserAction> {
  if (action.method === 'upload_file') return { ...action, filePath: await resolveUploadPath(action.filePath) }
  if (action.method !== 'drop') return action
  return { ...action, filePaths: await resolveDropPaths(action.filePaths) }
}

async function resolveDropPaths(paths: readonly string[]): Promise<string[]> {
  const resolved: string[] = []
  for (const path of paths) resolved.push(await resolveUploadPath(path))
  return resolved
}

const READY = Promise.resolve()

interface OwnerQueue {
  barrier: Promise<void>
  readonly tabs: Map<number, Promise<void>>
}

/** Explicit page targets may overlap; implicit and lifecycle actions are barriers. */
function queueTabId(action: BrowserAction): number | undefined {
  if (action.method === 'open_new_tab' || action.method === 'switch_to_tab' || action.method === 'close_tab'
    || action.method === 'page_agent_run' || action.method === 'page_agent_stop') {
    return undefined
  }
  return action.tabId
}

/** Explicit tab whose state must follow an action. */
function stateTabId(action: BrowserAction): number | undefined {
  if (action.method === 'open_new_tab' || action.method === 'close_tab') return undefined
  return action.tabId
}

/** Settings enforced inside the Electron-owned profile and navigation paths. */
function nativeSettings(settings: BrowserSettings, fullCdpAccessAllowed: boolean): Pick<
  BrowserSettings,
  'webDestination' | 'localDestination' | 'annotationScreenshots'
  | 'downloadDirectory' | 'askWhereToSave' | 'navigationPolicy' | 'downloadPolicy' | 'fullCdpAccess'
> & { fullCdpAccessAllowed: boolean } {
  return {
    webDestination: settings.webDestination,
    localDestination: settings.localDestination,
    annotationScreenshots: settings.annotationScreenshots,
    downloadDirectory: settings.downloadDirectory,
    askWhereToSave: settings.askWhereToSave,
    navigationPolicy: settings.browserPermissions?.browsing ?? settings.navigationPolicy,
    downloadPolicy: settings.browserPermissions?.downloads ?? settings.downloadPolicy,
    fullCdpAccess: fullCdpAccessAllowed && settings.controlEnabled && settings.fullCdpAccess,
    fullCdpAccessAllowed,
  }
}

/** One Electron window per agent, started lazily and closed with its owner. */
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

  private readonly rustDesktop = process.env.HYDRA_RUST_DESKTOP_HOST === '1'
    && process.env.HYDRA_DESKTOP_BROWSER_BRIDGE === 'stdio'

  get supportedTools(): ReadonlySet<string> | undefined {
    return this.usesCoreBrowser ? CORE_BROWSER_TOOLS : undefined
  }

  protected get usesCoreBrowser(): boolean {
    return this.rustDesktop || this.spawnChild === undefined
  }

  protected launchConnection(options: LaunchOptions): Promise<BrowserChild> {
    if (this.rustDesktop || this.spawnChild !== undefined) return launchManagedBrowser(options)
    return launchChromium(options, this.ctx.get('webServer')?.port)
  }

  /**
   * Resolve the model fixed for an explicit native PageAgent task.
   * @param _owner - agent owning the Browser task.
   * @returns the model selection when this provider supports PageAgent.
   */
  protected pageAgentModelSelection(_owner: Agent): unknown {
    throw new BrowserError('PageAgent is unavailable in this Browser', 'BROWSER_POLICY_DENIED')
  }

  /**
   * Route one explicit PageAgent model exchange through the owning agent.
   * @param _owner - agent owning the requesting tab.
   * @param _request - requested model exchange.
   * @param _signal - cancellation for the native model request.
   * @returns the provider response when PageAgent is supported.
   */
  protected runPageAgentModel(_owner: Agent, _request: PageAgentLlmRequest, _signal: AbortSignal): Promise<unknown> {
    return Promise.reject(new BrowserError('PageAgent is unavailable in this Browser', 'BROWSER_POLICY_DENIED'))
  }

  private readonly sessions = new Map<Agent, BrowserChild>()
  private readonly browsingApprovals = new WeakMap<Agent, object>()
  private readonly launches = new Map<Agent, { ready: Promise<BrowserChild>; controller: AbortController }>()
  private readonly queues = new WeakMap<Agent, OwnerQueue>()
  private readonly ownerCleanups = new Map<Agent, () => Promise<void> | void>()
  private readonly settings: ResolvedSettings
  protected readonly isCefBackend = process.env.HYDRA_DESKTOP_BROWSER_BACKEND === 'cef'
  /* v8 ignore start -- The constructor installs the settings source before publishing this service. */
  private browserSettings: () => BrowserSettings = () => DEFAULT_BROWSER_SETTINGS
  /* v8 ignore stop */
  private lastFullCdpAccess = false
  private disposing = false

  /** Test seam standing in for the real Electron spawn. */
  spawnChild?: (command: string, args: string[]) => BrowserChildProcess

  /** Whether this host explicitly enabled the experimental JavaScript action. */
  get experimentalScriptExecution(): boolean {
    return !this.usesCoreBrowser && this.settings.experimentalScriptExecution
  }

  /** Whether the backend, organization policy, and user opt-in allow elevated CDP. */
  get fullCdpAccess(): boolean {
    return !this.usesCoreBrowser && this.settings.allowFullCdpAccess && this.browserSettings().fullCdpAccess
  }

  private get fullCdpAccessAllowed(): boolean {
    return this.settings.allowFullCdpAccess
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
        if (value.fullCdpAccess && !this.settings.allowFullCdpAccess) {
          throw new Error('browser-electron: organization policy disables full CDP access')
        }
      },
      setSource: (source) => {
        this.browserSettings = source() === settingsEntry ? () => DISABLED_BROWSER_SETTINGS : source
      },
      onChange: () => {
        if (!this.usesCoreBrowser
          && (!this.browserSettings().controlEnabled || this.permissions().browsing !== 'allow')) this.stopPageAgents()
        this.configureChildren()
        const fullCdpAccess = this.fullCdpAccess
        if (fullCdpAccess !== this.lastFullCdpAccess) {
          this.lastFullCdpAccess = fullCdpAccess
          this.ctx.emit('browser/full-cdp-access', fullCdpAccess)
        }
      },
    })
    ctx.effect(() => () => this.disposeAll(), 'browser teardown')
  }

  /** Authorize browsing for a controller that manages its own Browser connection.
   * @param owner - session owner that receives and audits any approval request.
   * @param action - browser action shown when there is no associated tool call.
   * @param target - optional destination shown with the request.
   * @param execution - cancellation and optional tool call for reuse of its browsing approval.
   * @returns the live browsing policy after approval.
   * @throws if browsing is disabled, denied, or cancelled.
   */
  async authorizeBrowsing(
    owner: Agent,
    action: string,
    target: string | undefined,
    execution: BrowserExecutionContext,
  ): Promise<BrowserDecision> {
    await this.approveBrowserPermission(owner, 'browsing', action, target, execution)
    return this.checkPermission('browsing')
  }

  /** Read the configured save destination when assigning a task to a native tab.
   * @returns the configured directory and Save As preference.
   */
  downloadDestination(): Pick<BrowserSettings, 'downloadDirectory' | 'askWhereToSave'> {
    const { downloadDirectory, askWhereToSave } = this.browserSettings()
    return { downloadDirectory, askWhereToSave }
  }

  /** Authorize a native download in its owning session under the current Downloads policy.
   * @param owner - agent whose session owns the decision.
   * @param origin - canonical HTTP(S) origin reported by the browser.
   * @param filename - proposed filename, when available.
   * @param signal - cancellation tied to the originating document and native tab claim.
   */
  async authorizeDownload(owner: Agent, origin: string, filename: string | undefined, signal: AbortSignal): Promise<void> {
    await this.approveBrowserPermission(owner, 'downloads', 'browser_download',
      filename === undefined ? origin : `${filename} from ${origin}`, { signal })
  }

  /** Select a file in the observed document of a tab already assigned to a browser task.
   * @param owner - delegating agent whose session owns the upload decision.
   * @param child - connection that holds the tab assignment.
   * @param target - observed tab, document, optional iframe and file input, with the requested absolute local path.
   * @param execution - cancellation and call identity in the delegating session.
   * @returns the browser's file selection receipt.
   */
  async uploadToAssignedTab(
    owner: Agent,
    child: BrowserChild,
    target: { tabId: number; document: number; frame?: number; index: number; filePath: string },
    execution: BrowserExecutionContext,
  ): Promise<ActionResult> {
    execution.signal?.throwIfAborted()
    this.checkPermission('uploads')
    const { document, frame, filePath, ...input } = target
    const observed = { document, ...(frame === undefined ? {} : { frame }) }
    return await this.transferFiles(owner, child, { method: 'upload_file', ...input, filePath: await resolveUploadPath(filePath) }, execution, observed)
  }

  /** Drop local files on a control observed in an assigned tab's main document.
   * @param owner - delegating agent whose session owns the upload decisions.
   * @param child - connection that holds the tab assignment.
   * @param target - observed tab, document and control, with local paths and optional MIME text.
   * @param execution - cancellation and call identity in the delegating session.
   * @returns the browser's drop receipt after the files are individually authorized.
   */
  async dropFilesToAssignedTab(
    owner: Agent,
    child: BrowserChild,
    target: { tabId: number; document: number; index: number; filePaths: readonly string[]; data: Record<string, string> },
    execution: BrowserExecutionContext,
  ): Promise<ActionResult> {
    execution.signal?.throwIfAborted()
    this.checkPermission('uploads')
    const { document, filePaths, ...drop } = target
    if (filePaths.length === 0) throw new Error('Provide local files for the assigned drop')
    return await this.transferFiles(owner, child, { method: 'drop', ...drop, filePaths: await resolveDropPaths(filePaths) }, execution, { document })
  }

  /** Ask the controlling session how an exact site may use camera or microphone.
   * @param owner - session that owns the browser request.
   * @param origin - canonical HTTP(S) origin reported by the browser.
   * @param signal - cancellation tied to the requesting document and tab ownership.
   * @returns the user's decision, or undefined if the request cannot be answered.
   */
  async authorizeMedia(owner: Agent, origin: string, signal: AbortSignal): Promise<'once' | 'always' | 'block' | undefined> {
    const questions = this.ctx.get('userQuestions')
    const available = () => !signal.aborted && this.browserSettings().controlEnabled
    if (questions === undefined || !available()) return undefined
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
    if (!available()
      || selected?.custom !== undefined || selected?.selected.length !== 1) return undefined
    switch (selected.selected[0]) {
      case 'Allow once': return 'once'
      case 'Always allow': return 'always'
      case 'Block': return 'block'
      default: return undefined
    }
  }

  /** Ask the controlling session before recording a profile-level permission.
   * @param owner - session that owns the browser request.
   * @param kind - permission requested by the site.
   * @param origin - canonical origin reported by the browser.
   * @param signal - cancellation tied to the native request and tab ownership.
   * @returns the profile decision, if the user selected one.
   */
  async authorizeSitePermission(
    owner: Agent, kind: 'geolocation' | 'notifications', origin: string, signal: AbortSignal,
  ): Promise<'always' | 'block' | undefined> {
    const questions = this.ctx.get('userQuestions')
    const available = () => !signal.aborted && this.browserSettings().controlEnabled
    if (questions === undefined || !available()) return undefined
    const location = kind === 'geolocation'
    const answer = await questions.ask({
      agent: owner,
      signal,
      questions: [{
        id: 'browser-site-permission',
        header: location ? 'Location' : 'Notifications',
        question: `Allow ${origin} to ${location ? 'access your location' : 'show notifications'}?`,
        options: [
          { label: 'Allow this site', description: 'Save permission for this site in the Browser profile.' },
          { label: 'Block this site', description: 'Save a block for this site in the Browser profile.' },
          { label: 'Dismiss', description: 'Close this request and leave the site setting as it is.' },
        ],
      }],
    })
    const selected = answer.answers.find(item => item.id === 'browser-site-permission')
    if (!available()
      || selected?.custom !== undefined || selected?.selected.length !== 1) return undefined
    switch (selected.selected[0]) {
      case 'Allow this site': return 'always'
      case 'Block this site': return 'block'
      default: return undefined
    }
  }

  private async authorizePageAgentNavigation(owner: Agent, tabId: number, origin: string, signal: AbortSignal): Promise<'once' | undefined> {
    signal.throwIfAborted()
    this.checkPermission('browsing')
    const approval = this.ctx.get('approval')
    const questions = this.ctx.get('userQuestions')
    if (approval === undefined || questions === undefined) return undefined
    const canAsk = () => (approval.overrideOf(owner.session) ?? approval.config.policy) !== 'never'
    if (!canAsk()) return undefined
    let allowed = false
    try {
      const answer = await questions.ask({
        agent: owner,
        signal,
        questions: [{
          id: 'page-agent-navigation',
          header: 'Browser navigation',
          question: `Allow PageAgent to open ${origin} in tab ${tabId}?`,
          options: [{ label: 'Allow once' }, { label: 'Cancel' }],
        }],
      })
      const selected = answer.answers.find(item => item.id === 'page-agent-navigation')
      signal.throwIfAborted()
      this.checkPermission('browsing')
      allowed = canAsk() && selected?.custom === undefined && selected?.selected.length === 1 && selected.selected[0] === 'Allow once'
      return allowed ? 'once' : undefined
    } finally {
      owner.session.append('browser/page-agent-navigation', { tabId, origin,
        outcome: signal.aborted ? 'cancelled' : allowed ? 'allowed-once' : 'denied' })
    }
  }

  /**
   * Do one thing to an owner's page and report the page afterwards.
   *
   * A captured snapshot refreshes numeric element indexes. With captureState
   * false, the trailing read contains only page identity, tabs, loading, and
   * dialogs; callers must observe the page before reusing numeric indexes.
   * Explicit targets are ordered per tab; implicit and lifecycle actions are barriers.
   * @param owner - agent whose window this is; its first call starts one.
   * @param action - what to do, in page-agent's own vocabulary.
   * @param execution - tool-call identity, cancellation, and optional captureState (default true).
   * @returns the action's report and state; a failed trailing read preserves the report with observationError and live metadata.
   */
  async perform(
    owner: Agent,
    action: BrowserAction,
    execution: BrowserExecutionContext & { captureState?: boolean } = {},
  ): Promise<BrowserOutcome> {
    return this.serialized(owner, queueTabId(action), async () => {
      execution.signal?.throwIfAborted()
      if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
      if (!this.browserSettings().controlEnabled) {
        throw new BrowserError('embedded browser control is disabled in settings', 'BROWSER_DISABLED')
      }
      const uploads = action.method === 'upload_file' || (action.method === 'drop' && action.filePaths.length > 0)
      if (uploads) this.checkPermission('uploads')
      const browsingApproval = this.permissions().browsing === 'ask'
      if (!uploads && action.method !== 'page_agent_stop') {
        await this.approveBrowserPermission(owner, 'browsing', action.method,
          'url' in action ? action.url : undefined, execution)
      }
      const prepared = await prepareAction(action)
      if ((prepared.method === 'execute_javascript' || prepared.method === 'execute_javascript_page')
        && !this.experimentalScriptExecution) {
        throw new Error('experimental browser JavaScript is disabled by the host')
      }
      const child = await this.session(owner, execution.signal)
      const { method, ...args } = prepared
      const cefPageAgent = this.isCefBackend && (method === 'page_agent_run' || method === 'page_agent_status' || method === 'page_agent_stop')
      if (cefPageAgent && method === 'page_agent_run') {
        Object.assign(args, { modelSelection: this.pageAgentModelSelection(owner) })
      }
      if ((method === 'navigate' || method === 'open_new_tab') && browsingApproval) {
        Object.assign(args, { navigationApproved: true })
      }
      let result: ActionResult | undefined
      let tabId = stateTabId(prepared)
      if (prepared.method === 'upload_file' || (prepared.method === 'drop' && prepared.filePaths.length > 0)) {
        result = await this.transferFiles(owner, child, prepared, execution)
      } else {
        if (method !== 'page_agent_stop') this.checkPermission('browsing')
        if (method !== 'get_browser_state') {
          const reply = await child.call(method, args, execution.signal)
          if (method === 'navigate' && this.isCefBackend) {
            if (typeof reply !== 'object' || reply === null || !('success' in reply)) {
              throw new Error('CEF did not report a navigation result')
            }
            if (reply.success === false && 'message' in reply && typeof reply.message === 'string') {
              result = { success: false, message: reply.message }
            } else {
              if (reply.success !== true || !('tabId' in reply) || typeof reply.tabId !== 'number'
                || !Number.isSafeInteger(reply.tabId) || reply.tabId < 1 || (tabId !== undefined && reply.tabId !== tabId)) {
                throw new Error('CEF did not confirm navigation in the assigned tab')
              }
              tabId = reply.tabId
              result = { success: true, message: 'Opened the page.' }
            }
          } else {
            result = reply as ActionResult
            if (cefPageAgent && result.tabId !== undefined) {
              if (!Number.isSafeInteger(result.tabId) || result.tabId < 1 || (tabId !== undefined && result.tabId !== tabId)) {
                throw new Error('CEF reported a different PageAgent tab or an invalid tab ID')
              }
              tabId = result.tabId
            }
          }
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
      const inventoryOnly = cefPageAgent || prepared.method === 'close_tab' || (prepared.method === 'get_browser_state' && prepared.inventoryOnly === true)
      let state: BrowserState
      try {
        state = await child.call('get_browser_state', {
          ...execution.captureState === false ? { metadataOnly: true } : {},
          ...inventoryOnly ? { inventoryOnly: true } : {},
          ...prepared.method === 'get_browser_state' && prepared.snapshot !== undefined ? { snapshot: prepared.snapshot } : {},
          waitForReady,
          ...tabId === undefined ? {} : { tabId },
        }, execution.signal) as BrowserState
      } catch (error) {
        execution.signal?.throwIfAborted()
        if (result === undefined || execution.captureState === false) throw error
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
      return result === undefined ? { state } : { action: result, state }
    })
  }

  /**
   * Read one live tab's URL, title, and selection without refreshing its page state.
   * Background reads without a call id fail closed when Browsing approval is set to `ask`.
   * @param owner - agent whose open browser owns the tab.
   * @param execution - tool-call identity and cancellation for the browsing approval.
   * @param tabId - optional positive controlled-tab id; omission uses the selected tab.
   * @returns live page metadata, or `undefined` when the owner has no open browser.
   */
  async currentPage(
    owner: Agent,
    execution: BrowserExecutionContext = {},
    tabId?: number,
  ): Promise<BrowserPageIdentity | undefined> {
    if (tabId !== undefined && (!Number.isSafeInteger(tabId) || tabId < 1)) {
      throw new Error('tabId must be a positive integer')
    }
    return this.serialized(owner, tabId, async () => {
      execution.signal?.throwIfAborted()
      const child = this.sessions.get(owner)
      if (child === undefined) return undefined
      /* v8 ignore next -- disposeAll clears sessions synchronously when disposal begins. */
      if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
      if (!this.browserSettings().controlEnabled) {
        throw new BrowserError('embedded browser control is disabled in settings', 'BROWSER_DISABLED')
      }
      if (this.permissions().browsing === 'ask' && execution.callId === undefined) {
        throw new BrowserError('reading the current page requires an active Browser call when browsing approval is enabled', 'BROWSER_POLICY_DENIED')
      }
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
    return this.serialized(owner, undefined, async () => {
      if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
      if (!this.browserSettings().controlEnabled) {
        throw new BrowserError('embedded browser control is disabled in settings', 'BROWSER_DISABLED')
      }
      await this.approveBrowserPermission(owner, 'browsing', 'browser_screenshot', undefined, actualExecution)
      const child = await this.session(owner, actualExecution.signal)
      this.checkPermission('browsing')
      return browserScreenshotOf(await child.call('browser_screenshot', { ...options }, actualExecution.signal))
    })
  }

  /** Capture the observed document on a tab already assigned to a CEF browser task.
   * @param child - connection that holds the active tab assignment.
   * @param target - assigned tab ID and observed document revision.
   * @param options - viewport, full-page, or CSS-pixel clip.
   * @param signal - cancellation tied to the task and its tab assignment.
   * @returns a verified PNG capture of the assigned tab.
   */
  async takeAssignedScreenshot(
    child: BrowserChild,
    target: { tabId: number; document: number },
    options: BrowserScreenshotOptions,
    signal: AbortSignal,
  ): Promise<BrowserScreenshot & { visualToken: string }> {
    signal.throwIfAborted()
    if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
    this.checkPermission('browsing')
    const response = await child.call('lab_screenshot', { ...options, ...target }, signal)
    const screenshot = browserScreenshotOf(response)
    signal.throwIfAborted()
    this.checkPermission('browsing')
    if (screenshot.tabId !== target.tabId) throw new Error('The browser captured a different tab')
    const token = (response as Record<string, unknown>).visualToken
    if (typeof token !== 'string' || !/^[1-9]\d{0,19}$/u.test(token)) throw new Error('The browser did not bind the screenshot to its tab')
    return { ...screenshot, visualToken: token }
  }

  /**
   * Search only the bounded app-owned history after applying the model-access policy.
   * @param owner - agent whose browser profile owns the history ledger.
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
      await this.approveBrowserPermission(owner, 'browsing', 'browser_history_search', undefined, execution)
      await this.approveHistorySearch(owner, normalized, execution)
      execution.signal?.throwIfAborted()
      const child = await this.session(owner, execution.signal)
      this.checkPermission('browsing')
      return historySearchResults(await child.call('search_browser_history', {
        query: normalized,
        limit: MAX_HISTORY_SEARCH_RESULTS,
      }))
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
    if (tabId !== undefined && (!Number.isSafeInteger(tabId) || tabId < 1)) {
      throw new Error('tabId must be a positive integer')
    }
    return this.serialized(owner, tabId, async () => {
      this.assertCdpAccess()
      await this.approveBrowserPermission(owner, 'browsing', 'browser_cdp_command', undefined, execution)
      if (method === 'DOM.setFileInputFiles' || method === 'Input.dispatchDragEvent') {
        throw new BrowserError('Use browser_upload_file for local file transfers.', 'BROWSER_POLICY_DENIED')
      }
      execution.signal?.throwIfAborted()
      const child = await this.session(owner, execution.signal)
      const target = await this.cdpTarget(child, tabId, execution.signal)
      await this.approveCdpAccess(
        owner,
        'browser_cdp_command',
        `Run CDP ${method} on ${target.origin} in tab [${target.tabId}].`,
        execution,
      )
      execution.signal?.throwIfAborted()
      this.assertCdpAccess()
      this.checkPermission('browsing')
      return boundedCdpResult(method, await child.call('cdp_command', {
        method,
        params: boundedParams,
        expectedOrigin: target.origin,
        tabId: target.tabId,
        ...target.cdpScope === undefined ? {} : { cdpScope: target.cdpScope },
      }, execution.signal))
    })
  }

  /**
   * Read a bounded cursor page of events captured from an approved controlled tab.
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
    return this.serialized(owner, options.tabId, async () => {
      this.assertCdpAccess()
      await this.approveBrowserPermission(owner, 'browsing', 'browser_cdp_read_events', undefined, execution)
      execution.signal?.throwIfAborted()
      const child = await this.session(owner, execution.signal)
      const target = await this.cdpTarget(child, options.tabId, execution.signal)
      await this.approveCdpAccess(
        owner,
        'browser_cdp_read_events',
        `Read CDP events from ${target.origin} in tab [${target.tabId}].`,
        execution,
      )
      execution.signal?.throwIfAborted()
      this.assertCdpAccess()
      this.checkPermission('browsing')
      return boundedCdpEventPage(await child.call('cdp_read_events', {
        afterSequence,
        limit,
        ...options.method === undefined ? {} : { method: options.method },
        expectedOrigin: target.origin,
        tabId: target.tabId,
        ...target.cdpScope === undefined ? {} : { cdpScope: target.cdpScope },
      }, execution.signal))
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

  private assertCdpAccess(): void {
    if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
    if (!this.browserSettings().controlEnabled) {
      throw new BrowserError('embedded browser control is disabled in settings', 'BROWSER_DISABLED')
    }
    if (!this.fullCdpAccess) throw new BrowserError('full browser CDP access is disabled by settings or organization policy', 'BROWSER_POLICY_DENIED')
  }

  private async cdpTarget(child: BrowserChild, tabId: number | undefined, signal?: AbortSignal): Promise<{
    origin: string
    tabId: number
    cdpScope: number | undefined
  }> {
    const target = await child.call('get_cdp_target', tabId === undefined ? {} : { tabId }, signal) as {
      origin?: unknown
      tabId?: unknown
      cdpScope?: unknown
    } | null
    if (typeof target?.origin !== 'string' || typeof target.tabId !== 'number' || !Number.isSafeInteger(target.tabId)
      || target.tabId < 1 || (tabId !== undefined && target.tabId !== tabId)
      || (this.isCefBackend && (typeof target.cdpScope !== 'number' || !Number.isSafeInteger(target.cdpScope) || target.cdpScope < 1))) {
      throw new BrowserError('browser CDP target is unavailable', 'BROWSER_POLICY_DENIED')
    }
    return { origin: target.origin, tabId: target.tabId, cdpScope: this.isCefBackend ? target.cdpScope as number : undefined }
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
    const settingsAtLaunch = nativeSettings(this.browserSettings(), this.fullCdpAccessAllowed)
    const controller = new AbortController()
    const ready = this.launchConnection({
      ...this.rustDesktop ? { ownerSession: owner.session.id } : {},
      signal: signal === undefined ? controller.signal : AbortSignal.any([controller.signal, signal]),
      ...this.settings,
      ...settingsAtLaunch,
      ...this.isCefBackend ? { pageAgentSession: owner.session.id } : {},
      spawnChild: this.spawnChild,
      onPermission: async ({ kind, origin, filename, scope, tabId }, signal) => {
        if (kind === 'media') return await this.authorizeMedia(owner, origin, signal)
        if (scope === 'site' && (kind === 'geolocation' || kind === 'notifications')) {
          return await this.authorizeSitePermission(owner, kind, origin, signal)
        }
        try {
          if (scope === 'page-agent') {
            return tabId === undefined ? undefined : await this.authorizePageAgentNavigation(owner, tabId, origin, signal)
          }
          if (kind === 'download') {
            await this.authorizeDownload(owner, origin, filename, signal)
          } else {
            await this.authorizeBrowsing(owner, 'browser_navigate', origin, { signal })
          }
          return 'once'
        } catch {
          // Policy denial, cancellation, and an unavailable answerer all deny this native request.
          return undefined
        }
      },
      onPageAgentLlm: async (request, signal) => {
        if (!this.browserSettings().controlEnabled) {
          return Promise.reject(new BrowserError(
            'embedded browser control is disabled in settings',
            'BROWSER_DISABLED',
          ))
        }
        if (!this.isCefBackend) {
          await this.approveBrowserPermission(owner, 'browsing', 'page_agent_run', undefined, { signal })
        } else {
          this.checkPermission('browsing')
        }
        const result = await this.runPageAgentModel(owner, request, signal)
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
      const currentSettings = nativeSettings(this.browserSettings(), this.fullCdpAccessAllowed)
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

  /** Revoke detached PageAgent loops when the user disables browser control. */
  private stopPageAgents(): void {
    for (const child of new Set(this.sessions.values())) {
      void child.call('get_browser_state', this.isCefBackend ? { inventoryOnly: true } : {})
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
    const settings = nativeSettings(this.browserSettings(), this.fullCdpAccessAllowed)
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

  /** Global capability decisions never depend on a destination or create a site rule. */
  private async approveBrowserPermission(
    owner: Agent,
    capability: keyof BrowserPermissions,
    action: string,
    context: string | undefined,
    execution: BrowserExecutionContext,
  ): Promise<void> {
    execution.signal?.throwIfAborted()
    const policy = this.checkPermission(capability)
    this.ctx.logger.debug('browser permission: action=%s capability=%s decision=%s source=general', action, capability, policy)
    if (policy === 'allow') return
    const related = capability === 'browsing' && execution.callId !== undefined
      ? owner.session.events.findLast(event => event.type === 'tool/call'
        ? event.data.callId === execution.callId
        : event.type === 'tool/result' && event.data.message.source.callId === execution.callId)
      : undefined
    const call = related?.type === 'tool/call' ? related : undefined
    // The logged invocation, rather than a reusable model id, owns this approval.
    if (call !== undefined && this.browsingApprovals.get(owner) === call) return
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
  }

  private async transferFiles(
    owner: Agent,
    child: BrowserChild,
    action: Extract<BrowserAction, { method: 'upload_file' | 'drop' }>,
    execution: BrowserExecutionContext,
    observed?: { document: number; frame?: number },
  ): Promise<ActionResult> {
    execution.signal?.throwIfAborted()
    if (this.disposing) throw new BrowserError('the embedded browser is shutting down', 'BROWSER_DISPOSING')
    this.checkPermission('uploads')
    const { method, ...args } = action
    const target = await child.call('get_upload_target', {
      ...action.tabId === undefined ? {} : { tabId: action.tabId },
      index: action.index,
      ...method === 'drop' ? { drop: true } : {},
      ...observed,
    }, execution.signal) as { origin?: unknown; tabId?: unknown; frame?: unknown; uploadTicket?: unknown } | null | undefined
    if (typeof target?.origin !== 'string' || typeof target.tabId !== 'number' || !Number.isSafeInteger(target.tabId) || target.tabId < 1
      || (action.tabId !== undefined && target.tabId !== action.tabId)
      || target.frame !== observed?.frame
      || ((target.uploadTicket !== undefined || observed !== undefined) &&
        (typeof target.uploadTicket !== 'string' || !/^[1-9]\d{0,19}$/u.test(target.uploadTicket)))) {
      throw new BrowserError('browser upload target is unavailable', 'BROWSER_POLICY_DENIED')
    }
    const frame = observed?.frame
    const location = frame === undefined ? `tab [${target.tabId}]` : `tab [${target.tabId}] iframe [${frame}]`
    for (const filePath of action.method === 'upload_file' ? [action.filePath] : action.filePaths) {
      const context = action.method === 'drop' ? `Drop ${filePath} on ${target.origin} in tab [${target.tabId}] at control [${action.index}].`
        : `Upload ${filePath} to ${target.origin} in ${location} through input [${action.index}].`
      await this.approveBrowserPermission(owner, 'uploads', 'browser_upload_file',
        context, execution)
    }
    execution.signal?.throwIfAborted()
    this.checkPermission('uploads')
    return await child.call(method, { ...args, expectedOrigin: target.origin, tabId: target.tabId,
      ...frame === undefined ? {} : { frame },
      ...target.uploadTicket === undefined ? {} : { uploadTicket: target.uploadTicket } }, execution.signal) as ActionResult
  }

  /** Apply the separate sensitive-history policy before any ledger row crosses to the model. */
  private async approveHistorySearch(
    owner: Agent,
    query: string,
    execution: BrowserExecutionContext,
  ): Promise<void> {
    const policy = this.browserSettings().historyAccessPolicy
    if (policy === 'allow') return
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

export default BrowserSessionService
