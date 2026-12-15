/** Marketplace discovery and imported-plugin lifecycle through the assembled Web application. */
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium, type Browser, type Locator, type Page } from 'playwright'
import { afterAll, beforeAll, describe, expect, it, onTestFailed } from 'vitest'
import type {} from '@hydraharness/harness-plugin-runtime'
import {
  assertFixtureInventory, captureStableAria, compareOrRefreshGolden,
  launchWebScaffold, watchConsole, webSnapshotMode, type WebScaffold,
} from './scaffold.ts'
import { connectFreshWorkspace, saveFailureShot } from './support.ts'

const SNAPSHOT_DIR = fileURLToPath(new URL('./snapshots/plugin-marketplaces', import.meta.url))
const MODE = webSnapshotMode()
const GOLDENS = [
  'suggested-sources.expected.md', 'codex-plugins.expected.md', 'empty.expected.md', 'hook-review.expected.md',
  'session-skill.expected.md',
] as const

describe('web e2e: Claude and Codex marketplaces', () => {
  let scaffold: WebScaffold
  let browser: Browser
  let page: Page
  let settings: Locator
  let claudeRoot: string
  let codexRoot: string
  let hookRoot: string
  let tripwire: ReturnType<typeof watchConsole>

  beforeAll(async () => {
    if (MODE === 'refresh') await mkdir(SNAPSHOT_DIR, { recursive: true })
    scaffold = await launchWebScaffold({})
    const office = join(scaffold.workspaceCwd, 'workspace', '.agents', 'skills', 'office')
    await mkdir(office, { recursive: true })
    await writeFile(join(office, 'SKILL.md'), [
      '---', 'name: office',
      'description: Load this skill to enable document_render, document_convert and document_recalculate.',
      '---', 'Work with documents.', '',
    ].join('\n'))
    claudeRoot = join(scaffold.harnessHome, 'claude-marketplace')
    codexRoot = join(scaffold.harnessHome, 'codex-marketplace')
    hookRoot = join(scaffold.harnessHome, 'hook-review-marketplace')
    for (const fixture of [
      { root: claudeRoot, name: 'claude-writing', format: '.claude-plugin' },
      { root: codexRoot, name: 'codex-review', format: '.codex-plugin' },
      { root: codexRoot, name: 'codex-api-tools', format: '.codex-plugin' },
    ]) {
      const plugin = join(fixture.root, 'plugins', fixture.name)
      await mkdir(join(plugin, fixture.format), { recursive: true })
      await mkdir(join(plugin, 'skills', fixture.name), { recursive: true })
      await writeFile(join(plugin, fixture.format, 'plugin.json'), JSON.stringify({
        name: fixture.name, version: '1.0.0', description: `${fixture.name} fixture`, skills: './skills',
      }))
      await writeFile(join(plugin, 'skills', fixture.name, 'SKILL.md'),
        `---\nname: ${fixture.name}\ndescription: Marketplace fixture skill\n---\nFixture instructions.\n`)
    }
    await mkdir(join(claudeRoot, '.claude-plugin'), { recursive: true })
    await writeFile(join(claudeRoot, '.claude-plugin', 'marketplace.json'), JSON.stringify({
      name: 'claude-fixture', owner: { name: 'Fixture' },
      plugins: [{ name: 'claude-writing', source: './plugins/claude-writing' }],
    }))
    await mkdir(join(codexRoot, '.agents', 'plugins'), { recursive: true })
    await writeFile(join(codexRoot, '.agents', 'plugins', 'marketplace.json'), JSON.stringify({
      name: 'codex-fixture',
      plugins: [{ name: 'codex-review', source: { source: 'local', path: './plugins/codex-review' } }],
    }))
    await writeFile(join(codexRoot, '.agents', 'plugins', 'api_marketplace.json'), JSON.stringify({
      name: 'codex-api-fixture',
      plugins: [{ name: 'codex-api-tools', source: { source: 'local', path: './plugins/codex-api-tools' } }],
    }))
    const hookPlugin = join(hookRoot, 'plugins', 'claude-hook-review')
    await mkdir(join(hookRoot, '.claude-plugin'), { recursive: true })
    await mkdir(join(hookPlugin, '.claude-plugin'), { recursive: true })
    await mkdir(join(hookPlugin, 'hooks'), { recursive: true })
    await writeFile(join(hookRoot, '.claude-plugin', 'marketplace.json'), JSON.stringify({
      name: 'hook-review-fixture', owner: { name: 'Fixture' },
      plugins: [{ name: 'claude-hook-review', source: './plugins/claude-hook-review' }],
    }))
    await writeFile(join(hookPlugin, '.claude-plugin', 'plugin.json'), JSON.stringify({
      name: 'claude-hook-review', version: '1.0.0', description: 'Hook review fixture',
    }))
    await writeFile(join(hookPlugin, 'hooks', 'hooks.json'), JSON.stringify({
      hooks: { Stop: [{ hooks: [{ type: 'command', command: 'echo marketplace-hook' }] }] },
    }))
    browser = await chromium.launch()
    page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, locale: 'en-US' })
    page.setDefaultTimeout(10_000)
    tripwire = watchConsole(page)
    await page.goto(scaffold.baseUrl, { waitUntil: 'load' })
    await connectFreshWorkspace(page, scaffold.workspaceCwd)
    await page.getByRole('button', { name: 'Settings', exact: true }).click()
    settings = page.getByRole('dialog', { name: 'Settings', exact: true })
    await settings.getByRole('button', { name: 'Plugins', exact: true }).click()
    await settings.getByRole('tab', { name: 'Marketplace', exact: true }).click()
    await settings.getByText('No marketplaces have been added.', { exact: true }).waitFor()
  })

  afterAll(async () => {
    await browser?.close()
    await scaffold?.close()
  })

  function sourceRow(name: string): Locator {
    return settings.getByRole('heading', { name, exact: true }).locator('..')
  }

  async function addSource(source: string, name: string): Promise<void> {
    await settings.getByRole('button', { name: 'Add marketplace', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: 'Add plugin marketplace', exact: true })
    await dialog.getByLabel('Source', { exact: true }).fill(source)
    await dialog.getByRole('button', { name: 'Add marketplace', exact: true }).click()
    await dialog.waitFor({ state: 'hidden' })
    await sourceRow(name).getByText('Available', { exact: true }).waitFor()
  }

  it('fills suggested sources without saving or fetching a marketplace', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-marketplace-suggestions'))
    await settings.getByRole('button', { name: 'Add marketplace', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: 'Add plugin marketplace', exact: true })
    await dialog.getByRole('button', { name: 'Anthropic', exact: true }).click()
    expect(await dialog.getByLabel('Source', { exact: true }).inputValue()).toBe('anthropics/claude-plugins-official')
    await dialog.getByLabel('Git ref', { exact: true }).fill('some-ref')
    await dialog.getByRole('button', { name: 'Codex', exact: true }).click()
    expect(await dialog.getByLabel('Source', { exact: true }).inputValue()).toBe('openai/plugins')
    expect(await dialog.getByLabel('Git ref', { exact: true }).inputValue()).toBe('')
    expect(await dialog.getByLabel('Sparse paths', { exact: true }).inputValue()).toBe('')
    expect(await readFile(join(scaffold.harnessHome, 'settings.yaml'), 'utf8')).not.toContain('plugin-marketplaces')
    await compareOrRefreshGolden(join(SNAPSHOT_DIR, GOLDENS[0]),
      await captureStableAria(page, '[role="dialog"]:has(#marketplace-add-form)', scaffold.workspaceCwd), MODE)
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
    await settings.getByText('No marketplaces have been added.', { exact: true }).waitFor()
  })

  it('reads Claude catalogs and merges the two Codex catalogs into the install picker', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-marketplace-catalogs'))
    await addSource(claudeRoot, 'claude-marketplace')
    await addSource(codexRoot, 'codex-marketplace')
    const document = await readFile(join(scaffold.harnessHome, 'settings.yaml'), 'utf8')
    expect(document).toContain('claude-marketplace')
    expect(document).toContain('codex-marketplace')
    await sourceRow('codex-marketplace').getByRole('button', { name: 'Install plugin', exact: true }).click()
    const dialog = page.getByRole('dialog', { name: 'Install plugin', exact: true })
    expect(await dialog.getByLabel('Plugin name', { exact: true }).locator('option').allTextContents())
      .toEqual(['Plugin name', 'codex-review', 'codex-api-tools'])
    await compareOrRefreshGolden(join(SNAPSHOT_DIR, GOLDENS[1]),
      await captureStableAria(page, '#marketplace-install-name', scaffold.workspaceCwd), MODE)
    await page.emulateMedia({ colorScheme: 'dark' })
    await page.setViewportSize({ width: 390, height: 844 })
    await dialog.getByLabel('Plugin name', { exact: true }).evaluate(async (element) => {
      await Promise.all(element.getAnimations().map(animation => animation.finished))
    })
    await expect.poll(async () => (await dialog.boundingBox())?.width ?? 0).toBeGreaterThan(0)
    const bounds = await dialog.boundingBox()
    expect(bounds).not.toBeNull()
    expect(bounds!.x).toBeGreaterThanOrEqual(0)
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(390)
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.emulateMedia({ colorScheme: 'light' })
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  })

  it('installs a selected entry from each format disabled until explicitly enabled', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-marketplace-install'))
    for (const fixture of [
      { owner: 'claude-marketplace', name: 'claude-writing' },
      { owner: 'codex-marketplace', name: 'codex-api-tools' },
    ]) {
      await sourceRow(fixture.owner).getByRole('button', { name: 'Install plugin', exact: true }).click()
      const dialog = page.getByRole('dialog', { name: 'Install plugin', exact: true })
      await dialog.getByLabel('Plugin name', { exact: true }).selectOption(fixture.name)
      await dialog.getByRole('button', { name: 'Install plugin', exact: true }).click()
      await dialog.waitFor({ state: 'hidden' })
      await settings.getByRole('status').filter({ hasText: 'Plugin installed. Review it in the Plugins tab.' }).waitFor()
    }
    const installed = (await scaffold.ctx.importedPlugins.list()).plugins
    expect(installed.map(plugin => plugin.name).sort()).toEqual(['claude-writing', 'codex-api-tools'])
    expect(installed.every(plugin => !plugin.enabled)).toBe(true)
    await settings.getByRole('tab', { name: 'Skills', exact: true }).click()
    await settings.getByText('claude-writing', { exact: true }).first().waitFor()
    await settings.getByText('codex-api-tools', { exact: true }).first().waitFor()
    const skills = settings.getByRole('region', { name: 'Current session skills' })
    const description = skills.getByText('Load this skill to enable Render Document, Convert Document and Recalculate Workbook.', { exact: true })
    await description.waitFor()
    const typography = await description.evaluate((element) => {
      const style = getComputedStyle(element)
      return [style.fontSize, style.lineHeight, style.margin]
    })
    expect(typography).toEqual(['13px', '20px', '0px'])
    await compareOrRefreshGolden(join(SNAPSHOT_DIR, GOLDENS[4]), await skills.ariaSnapshot(), MODE)
    await settings.getByRole('tab', { name: 'Marketplace', exact: true }).click()
  })

  it('cascades source switches and removal through the imported-plugin runtime', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-marketplace-lifecycle'))
    for (const fixture of [
      { root: claudeRoot, owner: 'claude-marketplace', name: 'claude-writing' },
      { root: codexRoot, owner: 'codex-marketplace', name: 'codex-api-tools' },
    ]) {
      const row = sourceRow(fixture.owner)
      await row.getByRole('switch', { name: `Disable marketplace ${fixture.root}`, exact: true }).click()
      await row.getByRole('switch', { name: `Enable marketplace ${fixture.root}`, exact: true }).waitFor()
      expect(await row.getByRole('button', { name: 'Install plugin', exact: true }).isDisabled()).toBe(true)
      await row.getByRole('switch', { name: `Enable marketplace ${fixture.root}`, exact: true }).click()
      await expect.poll(async () => (await scaffold.ctx.importedPlugins.list()).plugins
        .find(plugin => plugin.name === fixture.name)?.enabled).toBe(true)
      await row.getByRole('button', { name: 'Remove marketplace', exact: true }).click()
      await expect.poll(async () => (await scaffold.ctx.importedPlugins.list()).plugins
        .some(plugin => plugin.name === fixture.name)).toBe(false)
    }
    await settings.getByText('No marketplaces have been added.', { exact: true }).waitFor()
    await compareOrRefreshGolden(join(SNAPSHOT_DIR, GOLDENS[2]),
      await captureStableAria(page, '[role="tabpanel"]:not([hidden])', scaffold.workspaceCwd), MODE)
    expect(tripwire.pageErrors).toEqual([])
    expect(tripwire.warnings).toEqual([])
  })

  it('reviews hook definitions before trust and keeps cancellation and revocation durable', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-marketplace-hook-review'))
    await addSource(hookRoot, 'hook-review-marketplace')
    await sourceRow('hook-review-marketplace').getByRole('button', { name: 'Install plugin', exact: true }).click()
    const install = page.getByRole('dialog', { name: 'Install plugin', exact: true })
    await install.getByLabel('Plugin name', { exact: true }).selectOption('claude-hook-review')
    await install.getByRole('button', { name: 'Install plugin', exact: true }).click()
    await install.waitFor({ state: 'hidden' })
    const plugin = (await scaffold.ctx.importedPlugins.list()).plugins.find(entry => entry.name === 'claude-hook-review')
    if (plugin === undefined) throw new Error('Hook fixture was not installed')
    expect(plugin.hookTrustState).toBe('pending')
    expect(plugin.enabled).toBe(false)
    expect(plugin.hookDefinitionDigest).toMatch(/^[0-9a-f]{64}$/u)
    const storedDigest = async (): Promise<string | undefined> => {
      const registry = JSON.parse(await readFile(join(scaffold.harnessHome, 'plugins', 'registry.json'), 'utf8')) as {
        plugins: Record<string, { hookTrustDigest?: string }>
      }
      return registry.plugins[plugin.identity]?.hookTrustDigest
    }
    await settings.getByRole('tab', { name: 'Hooks', exact: true }).click()
    const reviewButton = settings.getByRole('button', { name: 'Review and trust hooks', exact: true })
    await reviewButton.click()
    const review = page.getByRole('dialog', { name: 'Review plugin hooks', exact: true })
    await review.getByText(plugin.source.source, { exact: true }).waitFor()
    await review.getByText(plugin.pluginRoot, { exact: true }).waitFor()
    await review.getByText('hooks/hooks.json', { exact: true }).waitFor()
    await review.getByText(plugin.hookDefinitionDigest!, { exact: true }).waitFor()
    const snapshot = await captureStableAria(page, '[role="dialog"][aria-label="Review plugin hooks"]', scaffold.workspaceCwd)
    const source = plugin.source.source.replaceAll(scaffold.workspaceCwd, '{{cwd}}')
    const folder = plugin.pluginRoot.replaceAll(scaffold.workspaceCwd, '{{cwd}}')
    // Aria row labels escape Windows separators while code nodes keep native paths.
    const stableSnapshot = snapshot.replaceAll(source, '{{source}}').replaceAll(folder, '{{pluginRoot}}')
      .replaceAll(JSON.stringify(plugin.source.source).slice(1, -1), '{{source}}')
      .replaceAll(JSON.stringify(plugin.pluginRoot).slice(1, -1), '{{pluginRoot}}')
    await compareOrRefreshGolden(join(SNAPSHOT_DIR, GOLDENS[3]),
      stableSnapshot, MODE)
    await page.emulateMedia({ colorScheme: 'dark' })
    await page.setViewportSize({ width: 390, height: 844 })
    await review.evaluate(async (element) => {
      await Promise.all(element.getAnimations({ subtree: true }).map(animation => animation.finished))
    })
    const reviewBounds = await review.boundingBox()
    expect(reviewBounds).not.toBeNull()
    expect(reviewBounds!.x).toBeGreaterThanOrEqual(0)
    expect(reviewBounds!.x + reviewBounds!.width).toBeLessThanOrEqual(390)
    expect(await review.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true)
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.emulateMedia({ colorScheme: 'light' })
    expect(await storedDigest()).toBeUndefined()
    await review.getByRole('button', { name: 'Cancel', exact: true }).click()
    await review.waitFor({ state: 'hidden' })
    expect((await scaffold.ctx.importedPlugins.list()).plugins.find(entry => entry.identity === plugin.identity)?.hookTrustState)
      .toBe('pending')
    expect(await storedDigest()).toBeUndefined()
    await reviewButton.click()
    await review.getByRole('button', { name: 'Trust hooks', exact: true }).click()
    await review.waitFor({ state: 'hidden' })
    await settings.getByText('Hooks trusted', { exact: true }).waitFor()
    expect(await storedDigest()).toBe(plugin.hookDefinitionDigest)
    expect((await scaffold.ctx.importedPlugins.list()).plugins.find(entry => entry.identity === plugin.identity))
      .toMatchObject({ hookTrustState: 'trusted', enabled: false })
    await settings.getByRole('button', { name: 'Untrust hooks', exact: true }).click()
    await reviewButton.waitFor()
    expect(await storedDigest()).toBeUndefined()
    expect((await scaffold.ctx.importedPlugins.list()).plugins.find(entry => entry.identity === plugin.identity))
      .toMatchObject({ hookTrustState: 'pending', enabled: false })
    await settings.getByRole('tab', { name: 'Marketplace', exact: true }).click()
    await sourceRow('hook-review-marketplace').getByRole('button', { name: 'Remove marketplace', exact: true }).click()
    await settings.getByText('No marketplaces have been added.', { exact: true }).waitFor()
    expect(tripwire.pageErrors).toEqual([])
    expect(tripwire.warnings).toEqual([])
    await assertFixtureInventory(SNAPSHOT_DIR, [...GOLDENS])
  })
})
