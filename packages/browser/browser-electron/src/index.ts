/** Electron and CEF reference provider over the shared Browser service. @module */
import type { Agent } from '@hydraharness/harness-agent'
import type { Context } from '@hydraharness/cordis'
import { BrowserSessionService as ManagedBrowserSessionService } from '@hydraharness/harness-browser-runtime'
import type { BrowserChild, Config as ManagedBrowserConfig, LaunchOptions, PageAgentLlmRequest } from '@hydraharness/harness-browser-runtime'
import { launchBrowser } from './child.ts'
import { executePageAgentLlm, selectPageAgentModel } from './page-agent-llm.ts'

export { launchBrowser, resolveElectronPath } from './child.ts'
export type { BrowserChild, BrowserChildProcess, LaunchOptions, PageAgentLlmRequest } from './child.ts'
export {
  BROWSER_SETTINGS_NAMESPACE, BrowserError, MAX_BROWSER_SCREENSHOT_BYTES, MAX_BROWSER_SCREENSHOT_EDGE,
} from '@hydraharness/harness-browser-runtime'
export type {
  BrowserDecision, BrowserPermissions, BrowserDestination, BrowserAnnotationScreenshots,
  BrowserSettings, BrowserExecutionContext,
} from '@hydraharness/harness-browser-runtime'
export type {
  ActionResult, BrowserAction, BrowserCdpCommandResult, BrowserCdpEvent, BrowserCdpEventPage, BrowserErrorCode,
  BrowserSnapshotOptions, BrowserFillField, BrowserHistorySearchEntry, BrowserJsonValue,
  BrowserOutcome, BrowserPageIdentity, BrowserScreenshot, BrowserScreenshotClip, BrowserScreenshotOptions, BrowserState, BrowserUiChanges,
  BrowserTabState,
} from '@hydraharness/harness-browser'

/** Reference Browser configuration inherited from the shared provider. */
export type Config = ManagedBrowserConfig

/** Agent-owned reference Browser with explicit PageAgent model routing. */
export class BrowserSessionService extends ManagedBrowserSessionService {
  // oxlint-disable-next-line eslint/no-useless-constructor -- The config catalog reads this provider's own Config parameter.
  constructor(ctx: Context, config: Config) { super(ctx, config) }

  protected override get usesCoreBrowser(): boolean { return false }

  protected override launchConnection(options: LaunchOptions): Promise<BrowserChild> {
    return launchBrowser(options)
  }

  protected override pageAgentModelSelection(owner: Agent): unknown {
    return selectPageAgentModel(owner)
  }

  protected override runPageAgentModel(owner: Agent, request: PageAgentLlmRequest, signal: AbortSignal): Promise<unknown> {
    return executePageAgentLlm(owner, request, { signal, retainRequest: this.isCefBackend })
  }
}

export default BrowserSessionService
