/** Keyless Web composition: slash controls, private sharing and workspace initialization. */
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium, type Browser, type Page } from 'playwright'
import { afterAll, beforeAll, describe, expect, it, onTestFailed } from 'vitest'
import { LlmAdapter, ReasoningEffortId, type GenerateOptions, type LlmResolvedModelInfo, type StreamChunk } from '@hydraharness/harness-llm'
import { SessionId } from '@hydraharness/harness-session'
import type {} from '@hydraharness/harness-session-title'
import {
  assertFixtureInventory, captureStableAria, compareOrRefreshGolden,
  launchWebScaffold, watchConsole, webSnapshotMode, type WebScaffold,
} from './scaffold.ts'
import { connectFreshWorkspace, newEnglishPage, saveFailureShot } from './support.ts'

const SNAPSHOT_DIR = fileURLToPath(new URL('./snapshots/slash-controls', import.meta.url))
const MODE = webSnapshotMode()
const PROVIDER = 'slash-fixture'
const PROMPT = 'Reply with SLASH READY and stop.'
const INSTRUCTIONS = '# Workspace guidance\n\nKeep this existing instruction.\n'

/** Only the external model response is replaced; commands and persistence remain assembled. */
class SlashAdapter extends LlmAdapter {
  readonly requests: GenerateOptions[] = []
  override providerInfo(provider: string) { return { id: provider, name: 'Slash fixture' } }
  override listModels(provider: string) {
    return Promise.resolve([{ provider, id: 'think', name: 'Slash Think' }, { provider, id: 'plain', name: 'Slash Plain' }])
  }
  override resolveModel(provider: string, model: string): Promise<LlmResolvedModelInfo> {
    return Promise.resolve({ provider, id: model, name: model === 'think' ? 'Slash Think' : 'Slash Plain',
      context: { contextWindow: 128_000 },
      ...model === 'think' ? { reasoning: { efforts: [
        { id: ReasoningEffortId('off'), name: 'Off' }, { id: ReasoningEffortId('high'), name: 'High' },
      ] } } : {},
    })
  }
  override async *stream(request: GenerateOptions): AsyncIterable<StreamChunk> {
    expect(this.requests.length).toBeLessThan(2)
    this.requests.push(request)
    yield { type: 'text-delta', index: 0, text: this.requests.length === 1 ? 'SLASH READY' : 'Workspace initialization request received.' }
    yield { type: 'finish', reason: { kind: 'stop' } }
  }
}

describe.skipIf(MODE === 'record')('web e2e: session slash controls', () => {
  let scaffold: WebScaffold
  let browser: Browser
  let page: Page
  let tripwire: ReturnType<typeof watchConsole>
  const adapter = new SlashAdapter()

  beforeAll(async () => {
    scaffold = await launchWebScaffold({ extraPatches: [{
      id: 'agent-default-model', config: { provider: PROVIDER, model: 'think' },
    }] })
    scaffold.ctx.effect(() => scaffold.ctx.llm.registerAdapter([PROVIDER], adapter))
    browser = await chromium.launch({ headless: true })
    page = await newEnglishPage(browser)
    page.setDefaultTimeout(10_000)
    tripwire = watchConsole(page)
    await page.goto(scaffold.baseUrl, { waitUntil: 'load' })
    await page.waitForSelector('[class*="frame"]', { timeout: 30_000 })
    await connectFreshWorkspace(page, scaffold.workspaceCwd)
    await writeFile(join(scaffold.workspaceCwd, 'workspace', 'AGENTS.md'), INSTRUCTIONS)
    if (MODE === 'refresh') await mkdir(SNAPSHOT_DIR, { recursive: true })
  }, 120_000)

  afterAll(async () => {
    try { await browser?.close() } finally { await scaffold?.close() }
  })

  it('changes model and reasoning, refuses unsupported speed, shares only after consent and routes workspace commands', async () => {
    onTestFailed(async () => {
      await saveFailureShot(page, 'web-e2e-slash-controls')
      console.error('Slash controls diagnostics', tripwire, await page.getByRole('listbox').allTextContents())
    })
    const input = page.locator('textarea[data-quote-composer]').first()
    const settled = scaffold.whenTurnSettled()
    await input.fill(PROMPT)
    await input.press('Enter')
    const sessionId = await settled
    await page.getByText('SLASH READY', { exact: true }).waitFor()
    const submit = async (command: string): Promise<void> => {
      await input.fill('')
      await input.pressSequentially(command, { delay: 15 })
      if (!command.includes(' ')) {
        await page.getByRole('listbox', { name: 'Trigger suggestions' })
          .getByRole('option', { name: new RegExp('^' + command.slice(1) + ' ') }).click()
      } else await input.press('Enter')
    }
    const popup = (command: string) => page.locator(`[aria-label="/${command} options"]`)
    const captures: string[] = []
    const capture = async (title: string, selector: string): Promise<void> => {
      captures.push(`## ${title}\n\n${await captureStableAria(page, selector, scaffold.workspaceCwd)}`)
    }
    const model = page.getByRole('button', { name: /^Select model/ })
    await model.waitFor({ timeout: 15_000 })
    for (const name of ['Slash Plain', 'Slash Think']) {
      await submit('/model')
      await popup('model').getByRole('option', { name: new RegExp('^' + name) }).click()
      await expect.poll(() => model.getAttribute('aria-label'))
        .toBe('Select model, current ' + name + (name === 'Slash Think' ? ', reasoning effort Default' : ''))
      await expect.poll(() => input.inputValue()).toBe('')
    }
    await submit('/reasoning')
    await expect.poll(() => popup('reasoning').getByRole('option').allTextContents()).toEqual(['Default', 'Off', 'High'])
    await popup('reasoning').getByRole('option', { name: 'Default', exact: true }).hover()
    await capture('Reasoning choices', '[aria-label="/reasoning options"]')
    await popup('reasoning').getByRole('option', { name: 'High', exact: true }).click()
    await expect.poll(() => model.getAttribute('aria-label')).toBe('Select model, current Slash Think, reasoning effort High')

    await submit('/fast')
    await popup('fast').getByRole('alert').waitFor()
    expect(await popup('fast').getByRole('alert').textContent()).toContain('does not support processing tier selection. No preference was changed.')
    await capture('Unsupported processing tier', '[aria-label="/fast options"] [role="alert"]')
    await page.keyboard.press('Escape')
    expect(adapter.requests).toHaveLength(1)
    await submit('/status')
    await popup('status').getByRole('textbox', { name: 'Filter options' }).fill('think')
    await expect.poll(() => popup('status').getByRole('option').allTextContents()).toEqual(['Selected modelthink'])
    await capture('Session model status', '[aria-label="/status options"]')
    await page.keyboard.press('Escape')

    await submit('/share')
    await popup('share').getByRole('option', { name: /^Download Markdown/ }).click()
    const confirmation = page.getByRole('dialog', { name: 'Chat transcript', exact: true })
    const proceed = confirmation.getByRole('button', { name: 'Continue', exact: true })
    expect(await proceed.isDisabled()).toBe(true)
    await capture('Share privacy confirmation', '[role="dialog"][aria-modal="true"]')
    await confirmation.getByRole('checkbox', { name: 'I will review the text before sending it' }).check()
    const downloaded = page.waitForEvent('download')
    await proceed.click()
    const download = await downloaded
    const path = await download.path()
    if (path === null) throw new Error('The confirmed Markdown export was not downloaded')
    const markdown = await readFile(path, 'utf8')
    expect(download.suggestedFilename()).toBe('chat.md')
    expect(markdown).toContain(`## User\n\n${PROMPT}`)
    expect(markdown).toContain('## Assistant\n\nSLASH READY')

    await submit('/rename Slash command chat')
    await expect.poll(() => scaffold.ctx.agents.get(sessionId)?.session.events
      .filter(event => event.type === 'session/title').at(-1)?.data.title).toBe('Slash command chat')
    const initialized = scaffold.whenTurnSettled()
    await submit('/init')
    expect(await initialized).toBe(sessionId)
    await page.getByText('Workspace initialization request received.', { exact: true }).waitFor()
    expect(adapter.requests).toHaveLength(2)
    const init = adapter.requests[1]!.messages.findLast(message => message.role === 'user')?.content
      .flatMap(block => block.type === 'text' ? [block.text] : []).join('\n')
    expect(init).toContain('AGENTS.md')
    expect(init).toContain('current workspace')
    expect(init).toContain('Do not overwrite')
    expect(adapter.requests[1]?.sessionId).toBe(sessionId)
    expect(await readFile(join(scaffold.workspaceCwd, 'workspace', 'AGENTS.md'), 'utf8')).toBe(INSTRUCTIONS)

    await submit('/new')
    await expect.poll(() => input.getAttribute('data-quote-composer')).not.toBe(String(sessionId))
    const next = await input.getAttribute('data-quote-composer')
    if (next === null) throw new Error('/new did not open a composer')
    expect(scaffold.ctx.agents.get(SessionId(next))?.session.header.cwd).toBe(join(scaffold.workspaceCwd, 'workspace'))
    expect(adapter.requests).toHaveLength(2)
    await compareOrRefreshGolden(join(SNAPSHOT_DIR, 'ui.expected.md'), captures.join('\n\n'), MODE)
    expect(tripwire.pageErrors).toEqual([])
    expect(tripwire.warnings).toEqual([])
    await assertFixtureInventory(SNAPSHOT_DIR, ['ui.expected.md'])
  }, 90_000)
})
