/** Legacy Electron provider for reference and migration runs. */
import BrowserRuntime from '@hydraharness/harness-browser-runtime'
import type { BrowserChild, LaunchOptions, PageAgentLlmRequest } from '@hydraharness/harness-browser-runtime'
import type { Agent } from '@hydraharness/harness-agent'
import { launchBrowser } from './child.ts'
import { executePageAgentLlm } from './page-agent-llm.ts'

export { launchBrowser, resolveElectronPath } from './child.ts'
export * from '@hydraharness/harness-browser-runtime'

/** Supplies the legacy Electron child and its private PageAgent model route. */
export default class BrowserSessionService extends BrowserRuntime {
  protected override get usesCoreBrowser(): boolean {
    return false
  }

  protected override launchConnection(options: LaunchOptions): Promise<BrowserChild> {
    return launchBrowser(options)
  }

  protected override runPageAgentModel(owner: Agent, request: PageAgentLlmRequest): Promise<unknown> {
    return executePageAgentLlm(owner, request)
  }
}
