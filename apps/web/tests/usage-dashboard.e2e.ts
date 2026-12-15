/** Usage filters, activity and workspace totals through the assembled Web application. */
import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium, type Browser, type Locator, type Page } from 'playwright'
import { afterAll, beforeAll, describe, expect, it, onTestFailed } from 'vitest'
import { LlmAdapter, type GenerateOptions, type StreamChunk } from '@hydraharness/harness-llm'
import { SessionId } from '@hydraharness/harness-session'
import { settingsNamespace } from '@hydraharness/harness-settings'
import type {} from '@hydraharness/harness-token-meter'
import {
  assertFixtureInventory, captureStableAria, compareOrRefreshGolden,
  launchWebScaffold, watchConsole, webSnapshotMode, type WebScaffold,
} from './scaffold.ts'
import { saveFailureShot } from './support.ts'

const SNAPSHOT_DIR = fileURLToPath(new URL('./snapshots/usage-dashboard', import.meta.url))
const MODE = webSnapshotMode()
const GOLDENS = ['all-models.expected.md', 'workspace-model.expected.md', 'filters.expected.md'] as const
const PROVIDER = 'usage-fixture'
const LONG_MODEL = 'fixture-model-with-a-long-context-aware-name'
const SMALL_MODEL = 'fixture-small'
const LONG_WORKSPACE = 'chat-abc123'
const OTHER_WORKSPACE = 'second-workspace'
const LONG_TITLE = 'Review the dashboard layout and keyboard navigation on small screens'
const OTHER_TITLE = 'Check monthly usage'
const SECTION = '[aria-labelledby="settings-usage-title"]'

/** A local provider completes ordinary turns with known, provider-reported token counts. */
class UsageAdapter extends LlmAdapter {
  readonly requests: GenerateOptions[] = []
  override providerInfo(provider: string) { return { id: provider, name: 'Usage fixture' } }
  override listModels(provider: string) {
    return Promise.resolve([LONG_MODEL, SMALL_MODEL].map(id => ({ provider, id, name: id })))
  }
  override resolveModel(provider: string, model: string) {
    return Promise.resolve({ provider, id: model, name: model })
  }
  override async *stream(request: GenerateOptions): AsyncIterable<StreamChunk> {
    this.requests.push(request)
    const response = 'Usage fixture complete.'
    yield { type: 'block-start', index: 0, blockType: 'text' }
    yield { type: 'text-delta', index: 0, text: response }
    yield { type: 'block-end', index: 0, block: { type: 'text', text: response } }
    yield { type: 'usage', usage: request.model === LONG_MODEL
      ? { inputTokens: 1234, outputTokens: 56 }
      : { inputTokens: 2345, outputTokens: 78 } }
    yield { type: 'finish', reason: { kind: 'stop' } }
  }
}

describe('web e2e: usage dashboard', () => {
  let scaffold: WebScaffold
  let browser: Browser
  let page: Page
  let section: Locator
  let workspacePath: string
  let otherWorkspacePath: string
  let tokenDay: string
  let tripwire: ReturnType<typeof watchConsole>
  const adapter = new UsageAdapter()

  beforeAll(async () => {
    if (MODE === 'refresh') await mkdir(SNAPSHOT_DIR, { recursive: true })
    scaffold = await launchWebScaffold({})
    scaffold.ctx.llm.registerAdapter([PROVIDER], adapter)
    for (const [name, model] of [[LONG_WORKSPACE, LONG_MODEL], [OTHER_WORKSPACE, SMALL_MODEL]] as const) {
      const root = join(scaffold.workspaceCwd, name)
      await mkdir(root, { recursive: true })
      const workspace = await scaffold.ctx.workspaceRegistry.create(root)
      if (name === LONG_WORKSPACE) workspacePath = workspace.path
      else otherWorkspacePath = workspace.path
      await scaffold.ctx.settings.update(settingsNamespace('agent-default-model'), { provider: PROVIDER, model })
      const created = await scaffold.ctx.apiProxy.sessions.create({
        rpcId: `usage-create-${name}` as never,
        payload: { sessionId: SessionId(`usage-${name}`), workspaceId: workspace.id },
      })
      if (!created.result.ok) throw new Error(`Usage session creation failed: ${created.result.error.message}`)
      const id = created.result.value.sessionId
      const settled = scaffold.whenTurnSettled()
      const prompted = await scaffold.ctx.apiProxy.sessions.prompt({
        rpcId: `usage-prompt-${name}` as never,
        payload: { sessionId: id, mode: 'queue', content: [{ type: 'text', text: 'Complete the usage fixture' }] },
      })
      if (!prompted.result.ok) throw new Error(`Usage prompt failed: ${prompted.result.error.message}`)
      expect(await settled).toBe(id)
      const renamed = await scaffold.ctx.apiProxy.sessions.rename({
        rpcId: `usage-rename-${name}` as never,
        payload: { sessionId: id, title: name === LONG_WORKSPACE ? LONG_TITLE : OTHER_TITLE },
      })
      if (!renamed.result.ok) throw new Error(`Usage rename failed: ${renamed.result.error.message}`)
      const event = scaffold.ctx.agents.get(id)!.session.events.find(entry => entry.type === 'assistant/chunk'
        && entry.data.chunk.type === 'usage')
      if (event === undefined) throw new Error('Completed usage fixture did not log its usage')
      const date = new Date(event.time)
      tokenDay = `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`
    }
    expect(adapter.requests).toHaveLength(2)
    browser = await chromium.launch()
    page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, locale: 'en-US' })
    page.setDefaultTimeout(12_000)
    tripwire = watchConsole(page)
    await page.goto(scaffold.baseUrl, { waitUntil: 'load' })
    await page.getByRole('button', { name: 'Settings', exact: true }).click()
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true })
    await settings.getByRole('button', { name: 'Usage', exact: true }).click()
    section = settings.locator(SECTION)
    await section.getByRole('columnheader', { name: 'Input tokens', exact: true }).waitFor()
  })

  afterAll(async () => {
    await browser?.close()
    await scaffold?.close()
  })

  async function modelSnapshot(name: typeof GOLDENS[number]): Promise<void> {
    await compareOrRefreshGolden(join(SNAPSHOT_DIR, name),
      await captureStableAria(page, `${SECTION} table`, scaffold.workspaceCwd), MODE)
  }

  async function allTime(): Promise<void> {
    await section.getByLabel('Period', { exact: true }).selectOption({ label: 'All time' })
  }

  it('aggregates durable usage from completed prompts and exposes workspace and period filters', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-usage-overview'))
    await expect.poll(() => section.getByRole('table').innerText()).toContain('3,579')
    const workspace = section.getByLabel('Workspace', { exact: true })
    const period = section.getByLabel('Period', { exact: true })
    expect(await workspace.locator('option:checked').innerText()).toBe('All workspaces')
    expect(await period.locator('option:checked').innerText()).toBe('All time')
    expect(await period.locator('option').allTextContents()).toEqual(['Today', 'This month', 'This year', 'All time'])
    expect(await workspace.locator('option').allTextContents()).toEqual(['All workspaces', OTHER_TITLE, LONG_TITLE])
    const distribution = section.locator('[aria-labelledby="usage-workspaces-title"]')
    expect(await distribution.innerText()).not.toContain(LONG_WORKSPACE)
    expect(await distribution.innerText()).not.toContain(OTHER_WORKSPACE)
    const controls = [await workspace.ariaSnapshot(), await period.ariaSnapshot(), await distribution.ariaSnapshot()].join('\n')
    await compareOrRefreshGolden(join(SNAPSHOT_DIR, GOLDENS[2]), controls
      .replaceAll(workspacePath, '{{workspacePath}}').replaceAll(otherWorkspacePath, '{{otherWorkspacePath}}'), MODE)
    const table = section.getByRole('table')
    expect(await table.getByRole('columnheader').allTextContents()).toEqual(['Model', 'Input tokens', 'Output tokens', 'Total'])
    expect(await table.innerText()).toContain(LONG_MODEL)
    expect(await table.innerText()).toContain(SMALL_MODEL)
    expect(await table.innerText()).toContain('134')
    await modelSnapshot(GOLDENS[0])
  })

  it('switches activity views and applies a selected day and workspace to the model totals', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-usage-activity'))
    const activity = section.locator('[data-usage-activity]')
    await activity.waitFor()
    for (const mode of ['Monthly', 'Cumulative', 'Daily']) {
      const button = activity.getByRole('button', { name: mode, exact: true })
      await button.click()
      expect(await button.getAttribute('aria-pressed')).toBe('true')
    }
    const day = section.locator(`[data-usage-day="${tokenDay}"]`)
    expect(await day.count()).toBe(1)
    await day.press('Home')
    expect(await page.locator(':focus').getAttribute('data-usage-day')).toBe(`${tokenDay.slice(0, 4)}-01-01`)
    await page.locator(':focus').press('End')
    expect(await page.locator(':focus').getAttribute('data-usage-day')).toBe(`${tokenDay.slice(0, 4)}-12-31`)
    await day.press('Enter')
    expect(await section.getByRole('table').innerText()).toContain('3,579')
    await allTime()
    const distribution = section.locator('[data-usage-workspace]').filter({ hasText: LONG_TITLE })
    expect(await distribution.getAttribute('title')).toBe(LONG_TITLE + '\n' + workspacePath)
    await distribution.click()
    expect(await section.getByLabel('Workspace', { exact: true }).inputValue()).toBe(workspacePath)
    await expect.poll(() => section.getByRole('table').innerText()).toContain('1,234')
    expect(await section.getByRole('table').innerText()).not.toContain(SMALL_MODEL)
    await modelSnapshot(GOLDENS[1])
    for (const period of ['Today', 'This month', 'This year', 'All time']) {
      await section.getByLabel('Period', { exact: true }).selectOption({ label: period })
      expect(await section.getByRole('table').innerText()).toContain('1,234')
    }
    await section.getByLabel('Workspace', { exact: true }).selectOption({ label: 'All workspaces' })
  })

  it('keeps long model and workspace labels usable in the narrow dark view', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-usage-narrow'))
    await page.emulateMedia({ colorScheme: 'dark' })
    await page.setViewportSize({ width: 390, height: 844 })
    await section.evaluate(async (element) => {
      await Promise.all(element.getAnimations({ subtree: true }).map(animation => animation.finished))
    })
    const workspace = section.getByLabel('Workspace', { exact: true })
    await workspace.scrollIntoViewIfNeeded()
    const bounds = await workspace.boundingBox()
    expect(bounds).not.toBeNull()
    expect(bounds!.x).toBeGreaterThanOrEqual(0)
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(390)
    const dimensions = await section.evaluate(element => ({ width: element.clientWidth, scroll: element.scrollWidth }))
    expect(dimensions.scroll, `Usage section width ${dimensions.width}`).toBeLessThanOrEqual(dimensions.width)
    await section.locator('[data-usage-activity]').getByRole('button', { name: 'Monthly', exact: true }).click()
    await section.locator(`[data-usage-month="${tokenDay.slice(0, 7)}"]`).click()
    expect(await section.getByRole('table').innerText()).toContain('3,579')
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.emulateMedia({ colorScheme: 'light' })
    expect(tripwire.pageErrors).toEqual([])
    expect(tripwire.warnings).toEqual([])
    await assertFixtureInventory(SNAPSHOT_DIR, [...GOLDENS])
  })
})
