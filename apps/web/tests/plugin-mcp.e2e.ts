/** Imported Claude/Codex MCP administration through the assembled Web application. */
import { createServer, type Server } from 'node:http'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium, type Browser, type Locator, type Page } from 'playwright'
import { afterAll, beforeAll, describe, expect, it, onTestFailed } from 'vitest'
import type {} from '@hydraharness/harness-plugin-runtime'
import type {} from '@hydraharness/harness-mcp-registry'
import {
  assertFixtureInventory, captureStableAria, compareOrRefreshGolden,
  launchWebScaffold, watchConsole, webSnapshotMode, type WebScaffold,
} from './scaffold.ts'
import { saveFailureShot } from './support.ts'

const SNAPSHOT_DIR = fileURLToPath(new URL('./snapshots/plugin-mcp', import.meta.url))
const MODE = webSnapshotMode()
const GOLDENS = ['plugin-servers.expected.md', 'oauth-unavailable.expected.md'] as const
const FIXTURE_SECRET = 'mcp-browser-private-header'
const FIXTURE_QUERY_SECRET = 'mcp-browser-private-query'

describe('web e2e: Claude and Codex plugin MCP management', () => {
  let scaffold: WebScaffold
  let browser: Browser
  let page: Page
  let settings: Locator
  let panel: Locator
  let service: Server
  let endpoint: string
  let claudeIdentity: string
  let codexIdentity: string
  let claudeRoot: string
  let codexRoot: string
  let tripwire: ReturnType<typeof watchConsole>
  const receivedHeaders: string[] = []

  beforeAll(async () => {
    if (MODE === 'refresh') await mkdir(SNAPSHOT_DIR, { recursive: true })
    service = createServer((request, response) => {
      if (request.method !== 'POST') {
        response.writeHead(405).end()
        return
      }
      let body = ''
      request.on('data', (chunk) => { body += String(chunk) })
      request.on('end', () => {
        const message = JSON.parse(body) as {
          id?: number | string
          method: string
          params?: { protocolVersion?: string }
        }
        receivedHeaders.push(String(request.headers['x-fixture-token'] ?? ''))
        if (message.id === undefined) {
          response.writeHead(202).end()
          return
        }
        const result = message.method === 'initialize'
          ? { protocolVersion: message.params?.protocolVersion ?? '2025-11-25', capabilities: { tools: {} }, serverInfo: { name: 'browser-fixture', version: '1' } }
          : message.method === 'tools/list'
            ? { tools: [{ name: 'find_issue', description: 'Read a fixture issue', inputSchema: { type: 'object', properties: {} } }] }
            : { content: [{ type: 'text', text: 'Fixture issue' }] }
        response.writeHead(200, { 'Content-Type': 'application/json' })
        response.end(JSON.stringify({ jsonrpc: '2.0', id: message.id, result }))
      })
    })
    await new Promise<void>((resolve) => { service.listen(0, '127.0.0.1', resolve) })
    const address = service.address()
    if (address === null || typeof address === 'string') throw new Error('MCP fixture did not bind TCP')
    endpoint = `http://127.0.0.1:${address.port}/mcp`
    scaffold = await launchWebScaffold({})
    for (const fixture of [
      { name: 'claude-tools', format: '.claude-plugin', document: { mcpServers: { issues: { type: 'http', url: endpoint, headers: { 'X-Fixture-Token': FIXTURE_SECRET } } } } },
      { name: 'codex-design', format: '.codex-plugin', document: { mcp_servers: { figma: { type: 'streamable_http', url: 'https://mcp.example.invalid/mcp', oauth_resource: 'https://mcp.example.invalid/mcp' } } } },
    ]) {
      const root = join(scaffold.harnessHome, fixture.name)
      if (fixture.name === 'claude-tools') claudeRoot = root
      else codexRoot = root
      await mkdir(join(root, fixture.format), { recursive: true })
      await writeFile(join(root, fixture.format, 'plugin.json'), JSON.stringify({ name: fixture.name, version: '1.0.0' }))
      await writeFile(join(root, '.mcp.json'), JSON.stringify(fixture.document))
      await scaffold.ctx.importedPlugins.import(root)
    }
    const installed = await scaffold.ctx.importedPlugins.list()
    claudeIdentity = installed.plugins.find(plugin => plugin.name === 'claude-tools')!.identity
    codexIdentity = installed.plugins.find(plugin => plugin.name === 'codex-design')!.identity
    browser = await chromium.launch()
    page = await browser.newPage({ viewport: { width: 1440, height: 1000 }, locale: 'en-US' })
    page.setDefaultTimeout(12_000)
    tripwire = watchConsole(page)
    await page.goto(scaffold.baseUrl, { waitUntil: 'load' })
    await page.getByRole('button', { name: 'Settings', exact: true }).click()
    settings = page.getByRole('dialog', { name: 'Settings', exact: true })
    await settings.getByRole('button', { name: 'Plugins', exact: true }).click()
    await settings.getByRole('tab', { name: 'MCP', exact: true }).click()
    panel = settings.getByRole('tabpanel', { name: 'MCP', exact: true })
    await panel.locator('[data-plugin-mcp]').first().waitFor()
  })

  afterAll(async () => {
    await browser?.close()
    await scaffold?.close()
    await new Promise<void>((resolve, reject) => {
      service?.close((error) => {
        if (error) reject(error)
        else resolve()
      })
    })
  })

  function row(identity: string, name: string): Locator {
    return panel.locator(`[data-plugin-mcp="${identity}:${name}"]`)
  }

  async function refresh(): Promise<void> {
    const refreshed = page.waitForResponse(response => response.url().includes('listImportedPlugins') && response.ok())
    const button = panel.getByRole('button', { name: 'Refresh MCP servers', exact: true })
    await button.click()
    await refreshed
    await expect.poll(() => button.isEnabled()).toBe(true)
  }

  async function snapshot(name: typeof GOLDENS[number], selector: string): Promise<void> {
    let aria = await captureStableAria(page, selector, scaffold.workspaceCwd)
    for (const [actual, label] of [
      [claudeIdentity, '{{claudeIdentity}}'], [codexIdentity, '{{codexIdentity}}'],
      [claudeRoot, '{{claudeSource}}'], [codexRoot, '{{codexSource}}'],
      [new URL(endpoint).origin, '{{endpointOrigin}}'],
    ] as const) {
      const normalized = actual.replaceAll(scaffold.workspaceCwd, '{{cwd}}')
      for (const spelling of [actual, normalized]) {
        aria = aria.replaceAll(spelling, label).replaceAll(JSON.stringify(spelling).slice(1, -1), label)
      }
    }
    expect(aria).not.toContain(FIXTURE_SECRET)
    await compareOrRefreshGolden(join(SNAPSHOT_DIR, name), aria, MODE)
  }

  it('shows plugin ownership and keeps both formats inactive until enabled', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-mcp-plugin-list'))
    const plugins = (await scaffold.ctx.importedPlugins.list()).plugins
    expect(plugins.every(plugin => !plugin.enabled && plugin.mcpServers.every(server => !server.enabled))).toBe(true)
    expect(receivedHeaders).toEqual([])
    await panel.getByRole('heading', { name: 'Plugin MCP servers', exact: true }).waitFor()
    await row(claudeIdentity, 'issues').waitFor()
    await row(codexIdentity, 'figma').waitFor()
    await snapshot(GOLDENS[0], '[role="tabpanel"]:not([hidden])')
    expect(await panel.innerText()).not.toContain(FIXTURE_SECRET)
  })

  it('starts a reviewed plugin server and preserves its per-tool approval choices', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-mcp-plugin-permissions'))
    await scaffold.ctx.importedPlugins.enable(claudeIdentity)
    await refresh()
    const server = row(claudeIdentity, 'issues')
    await server.getByRole('switch', { name: 'Enable issues', exact: true }).click()
    await expect.poll(async () => (await scaffold.ctx.importedPlugins.info(claudeIdentity)).mcpServers[0]?.startupState).toBe('started')
    await server.getByText('Connected', { exact: true }).waitFor()
    await server.locator('summary').filter({ hasText: 'Tools and permissions' }).click()
    const approval = server.getByRole('combobox').first()
    await approval.selectOption('deny')
    await expect.poll(async () => Object.values((await scaffold.ctx.importedPlugins.info(claudeIdentity)).mcpServers[0]!.toolApproval)).toContain('deny')
    await refresh()
    expect(await approval.inputValue()).toBe('deny')
    expect(receivedHeaders).toContain(FIXTURE_SECRET)
    expect(await panel.innerText()).not.toContain(FIXTURE_SECRET)
    await server.getByRole('switch', { name: 'Disable issues', exact: true }).click()
    await expect.poll(async () => (await scaffold.ctx.importedPlugins.info(claudeIdentity)).mcpServers[0]?.enabled).toBe(false)
  })

  it('reports unavailable OAuth explicitly and never creates an anonymous connection', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-mcp-plugin-oauth'))
    await scaffold.ctx.importedPlugins.enable(codexIdentity)
    await refresh()
    const server = row(codexIdentity, 'figma')
    expect(await server.getByRole('switch', { name: 'Enable figma', exact: true }).isDisabled()).toBe(true)
    await scaffold.ctx.importedPlugins.setMcpServerEnabled(codexIdentity, 'figma', true)
    await refresh()
    await expect.poll(async () => (await scaffold.ctx.importedPlugins.info(codexIdentity)).mcpServers[0]?.authenticationState).toBe('unsupported')
    await server.getByText('Sign-in unavailable on this Host', { exact: true }).waitFor()
    expect((await scaffold.ctx.importedPlugins.info(codexIdentity)).mcpServers[0]?.tools).toEqual([])
    const search = settings.getByRole('searchbox', { name: 'Search plugins, skills, hooks, marketplaces, and MCP servers', exact: true })
    await search.fill('codex-design')
    await expect.poll(() => panel.locator('[data-plugin-mcp]').count()).toBe(1)
    await snapshot(GOLDENS[1], '[role="tabpanel"]:not([hidden])')
    await page.emulateMedia({ colorScheme: 'dark' })
    await page.setViewportSize({ width: 390, height: 844 })
    await server.evaluate(async (element) => {
      await Promise.all(element.getAnimations({ subtree: true }).map(animation => animation.finished))
    })
    expect(await server.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true)
    await page.setViewportSize({ width: 1440, height: 1000 })
    await page.emulateMedia({ colorScheme: 'light' })
    await search.fill('')
    await server.getByRole('switch', { name: 'Disable figma', exact: true }).click()
  })

  it('creates edits and removes user servers while withholding saved credentials', async () => {
    onTestFailed(() => saveFailureShot(page, 'web-e2e-mcp-user-record'))
    await panel.getByRole('button', { name: 'Add server', exact: true }).click()
    let form = page.getByRole('dialog', { name: 'Add MCP server', exact: true })
    await form.getByLabel('Name', { exact: true }).fill('personal-issues')
    await form.getByLabel('Connection', { exact: true }).selectOption('streamable-http')
    await form.getByLabel('Endpoint URL', { exact: true }).fill(`${endpoint}?key=${FIXTURE_QUERY_SECRET}`)
    await form.getByLabel('Headers, one Name=value per line', { exact: true }).fill(`X-Fixture-Token=${FIXTURE_SECRET}`)
    await form.getByRole('button', { name: 'Save server', exact: true }).click()
    await form.waitFor({ state: 'hidden' })
    const server = panel.locator('[data-user-mcp="personal-issues"]')
    await server.waitFor()
    expect(await server.innerText()).not.toContain(FIXTURE_QUERY_SECRET)
    expect(scaffold.ctx.mcpServers.list().servers.find(entry => entry.name === 'personal-issues')?.enabled).toBe(false)
    await server.getByRole('button', { name: 'Edit', exact: true }).click()
    form = page.getByRole('dialog', { name: 'Edit MCP server', exact: true })
    expect(await form.getByLabel('Headers, one Name=value per line', { exact: true }).inputValue()).toBe('')
    expect(await form.getByLabel('Endpoint URL', { exact: true }).inputValue()).toBe(endpoint)
    await form.getByRole('button', { name: 'Save server', exact: true }).click()
    await form.waitFor({ state: 'hidden' })
    expect(await readFile(join(scaffold.harnessHome, 'settings.yaml'), 'utf8')).toContain(FIXTURE_SECRET)
    expect(await readFile(join(scaffold.harnessHome, 'settings.yaml'), 'utf8')).toContain(FIXTURE_QUERY_SECRET)
    expect(await server.innerText()).not.toContain(FIXTURE_SECRET)
    await server.getByRole('switch', { name: 'Enable personal-issues', exact: true }).click()
    await expect.poll(() => scaffold.ctx.mcpServers.list().servers.find(entry => entry.name === 'personal-issues')?.status).toBe('started')
    await server.getByRole('switch', { name: 'Disable personal-issues', exact: true }).click()
    await server.getByRole('button', { name: 'Remove', exact: true }).click()
    await server.waitFor({ state: 'detached' })
    expect(scaffold.ctx.mcpServers.list().servers.some(entry => entry.name === 'personal-issues')).toBe(false)
    expect(tripwire.pageErrors).toEqual([])
  })

  it('keeps only the owned browser snapshots', async () => {
    await assertFixtureInventory(SNAPSHOT_DIR, [...GOLDENS])
  })
})
