/** The owner-scoped Browser API shared by tools and runtime providers. */
import type { Agent } from '@hydraharness/harness-agent'
import type { ApprovalRequest } from '@hydraharness/harness-user-approval'
import type {
  BrowserAction, BrowserCdpCommandResult, BrowserCdpEventPage, BrowserHistorySearchEntry,
  BrowserOutcome, BrowserPageIdentity, BrowserScreenshot, BrowserScreenshotOptions,
} from './types.ts'

export { BrowserError } from './errors.ts'
export type * from './types.ts'

/** Tool-call identity and cancellation used by Browser approval. */
export type BrowserExecutionContext = Pick<ApprovalRequest, 'callId' | 'signal'>

/** A provider's controlled tabs and actions, scoped to the owning agent. */
export interface BrowserService {
  readonly experimentalScriptExecution: boolean
  readonly fullCdpAccess: boolean
  /** Whether approved native CDP metrics and lifecycle reads are available. */
  readonly cdpDiagnosticsEnabled?: boolean
  /** Optional set of tool names implemented by this provider. */
  readonly supportedTools?: ReadonlySet<string> | undefined
  /** Whether captures accept full-page and viewport clip arguments. */
  readonly extendedScreenshots?: boolean

  /**
   * Execute an operation on an owned tab and observe its resulting state.
   *
   * @param owner - agent that owns the tab.
   * @param action - controlled Browser operation.
   * @param execution - tool identity, cancellation and optional snapshot selection.
   * @returns the operation result and the trailing Browser state.
   */
  perform(owner: Agent, action: BrowserAction, execution?: BrowserExecutionContext & {
    captureState?: boolean
  }): Promise<BrowserOutcome>

  /**
   * Read the current page identity without replacing observed element references.
   *
   * @param owner - agent that owns the tab.
   * @param execution - tool identity and cancellation.
   * @param tabId - explicit target, or the selected tab when omitted.
   * @returns current page identity, if the owner has a Browser.
   */
  currentPage(owner: Agent, execution?: BrowserExecutionContext, tabId?: number): Promise<BrowserPageIdentity | undefined>

  /**
   * Capture a bounded PNG of the selected page.
   *
   * @param owner - agent that owns the tab.
   * @param options - screenshot extent or the execution for a viewport capture.
   * @param execution - tool identity and cancellation.
   * @returns the bounded image and its page identity.
   */
  takeScreenshot(owner: Agent, options?: BrowserScreenshotOptions | BrowserExecutionContext,
    execution?: BrowserExecutionContext): Promise<BrowserScreenshot>

  /**
   * Return approved matches from the provider's Browser history.
   *
   * @param owner - agent that owns the Browser history.
   * @param query - title or URL text.
   * @param execution - tool identity and cancellation.
   * @returns the bounded matches permitted by Browser policy.
   */
  searchHistory(owner: Agent, query: string, execution?: BrowserExecutionContext): Promise<BrowserHistorySearchEntry[]>

  /**
   * Run a provider-supported CDP command after approval.
   *
   * @param owner - agent that owns the tab.
   * @param method - an approved CDP method name.
   * @param params - input to validate for the requested method.
   * @param tabId - explicit target, or the selected tab when omitted.
   * @param execution - tool identity and cancellation.
   * @returns the bounded command result.
   */
  sendCdpCommand(owner: Agent, method: string, params: unknown, tabId?: number,
    execution?: BrowserExecutionContext): Promise<BrowserCdpCommandResult>

  /**
   * Read approved CDP events after the supplied cursor if the provider supports them.
   *
   * @param owner - agent that owns the tab.
   * @param options - cursor, limit, method filter, and target tab.
   * @param execution - tool identity and cancellation.
   * @returns the bounded page of events and its next cursor.
   */
  readCdpEvents(owner: Agent, options: { afterSequence?: number; limit?: number; method?: string; tabId?: number },
    execution?: BrowserExecutionContext): Promise<BrowserCdpEventPage>

  /**
   * Close the Browser connection and release its owned tabs.
   *
   * @param owner - agent whose controlled tabs should close.
   * @returns whether an owned Browser was running or starting.
   */
  close(owner: Agent): Promise<boolean>
}

declare module '@hydraharness/cordis' {
  interface Context {
    browsers: BrowserService
  }
  interface Events {
    /**
     * CDP tool registration can change when the effective policy changes.
     * @mode emit
     * @param enabled - whether the deployment and user permit CDP tools.
     */
    'browser/full-cdp-access'(enabled: boolean): void
    /**
     * Native CDP diagnostics tools follow the effective organization and user settings.
     * @mode emit
     * @param enabled - whether approved native diagnostics reads are available.
     */
    'browser/cdp-diagnostics-access'(enabled: boolean): void
  }
}
