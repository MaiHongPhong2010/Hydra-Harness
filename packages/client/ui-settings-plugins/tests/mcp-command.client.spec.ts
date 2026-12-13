import { expect, it, vi } from 'vitest'
import type { ImportedPluginSnapshot, McpServerSnapshot, PluginInventorySnapshot } from '@hydraharness/harness-api-remotes/client'
import { mcpCommand, type McpCommandSources } from '../src/client/mcp-command.ts'
import { en } from '../src/client/locales.ts'

const session = { sessionId: 'root' as never }
const dictionary: Readonly<Record<string, string>> = en
const t: Parameters<typeof mcpCommand>[1] = key => dictionary[key] ?? key
const signal = () => new AbortController().signal
const server = (name: string, status: 'starting' | 'started' | 'stopped' | 'failed' | 'invalid' = 'started', enabled = true): McpServerSnapshot => ({
  servers: [{ name, transport: 'stdio', enabled, status, command: '/secret/command', args: ['--secret'],
    envNames: ['PRIVATE_TOKEN'], headerNames: ['Authorization'], tools: [], toolCallTimeoutMs: 60000 }],
})
const empty = (): McpCommandSources => ({ workspace: () => undefined,
  user: async () => ({ servers: [] }), imported: async () => ({ plugins: [] }), builtins: async () => ({ entries: [] }),
})

it('shows the workspace inventory without reintroducing inherited records the Host excluded', async () => {
  const user = vi.fn(async (target: { layer?: 'shared' | 'local' }) => target.layer === 'local'
    ? server('notes', 'stopped', false) : server('global-only'))
  const command = mcpCommand({ ...empty(), workspace: () => 'workspace' as never, user }, t)
  expect(command.name).toBe('mcp')
  expect(command.available(session)).toBe(true)
  const rows = await command.ui.options(session, signal())
  expect(rows).toEqual([{ id: 'user/workspace/notes', label: 'notes', detail: 'Current workspace · Disabled · stopped' }])
  expect(user.mock.calls).toEqual([[{ workspaceId: 'workspace', layer: 'local' }]])
  expect(JSON.stringify(rows)).not.toMatch(/PRIVATE_TOKEN|Authorization|secret/)
  await command.ui.onSelect({ id: 'user/workspace/notes', label: 'notes' }, session)
  expect(user).toHaveBeenCalledOnce()
})

it('preserves imported startup states and distinguishes built-in plugin state from a server connection', async () => {
  const imported = { plugins: [{ name: 'Imported notes', identity: 'imported',
    mcpServers: [{ name: 'archive', enabled: true, startupState: 'starting', command: 'private command' },
      { name: 'disabled', enabled: false, startupState: 'not-started' }],
  }] } as unknown as ImportedPluginSnapshot
  const builtins = { entries: [
    { entryId: 'obsidian', moduleName: '@hydraharness/harness-obsidian-knowledge', enabled: true, fiberPhase: 'active' },
    { entryId: 'obsidian-paused', moduleName: 'hydra-native:obsidian-knowledge', enabled: false, fiberPhase: null },
    { entryId: 'other', moduleName: 'ordinary-plugin', enabled: true, fiberPhase: 'active' },
  ] } as unknown as PluginInventorySnapshot
  const command = mcpCommand({ ...empty(), imported: async () => imported, builtins: async () => builtins }, t)
  const rows = await command.ui.options(session, signal())
  expect(rows).toEqual([
    { id: 'builtin/obsidian', label: en.mcpTitle, detail: 'Built-in plugin control · Enabled · active' },
    { id: 'builtin/obsidian-paused', label: en.mcpTitle, detail: 'Built-in plugin control · Disabled · Runtime state not reported' },
    { id: 'imported/imported/archive', label: 'archive', detail: 'Imported notes · Enabled · starting' },
    { id: 'imported/imported/disabled', label: 'disabled', detail: 'Imported notes · Disabled · not-started' },
  ])
})

it('keeps successful records when one inventory fails, and provides explicit empty and unavailable rows', async () => {
  expect(await mcpCommand(empty(), t).ui.options(session, signal())).toEqual([{ id: 'empty', label: en.mcpCommandEmpty }])
  const unavailable = await mcpCommand({ workspace: () => undefined }, t).ui.options(session, signal())
  expect(unavailable).toHaveLength(3)
  expect(unavailable.every(row => row.detail === en.mcpCommandUnavailable)).toBe(true)
  const failed = await mcpCommand({ ...empty(), user: async () => server('running'),
    imported: async () => { throw new Error('credential=private') }, builtins: async () => { throw 'private command' },
  }, t).ui.options(session, signal())
  expect(failed).toContainEqual({ id: 'user/global/running', label: 'running', detail: 'Global configuration · Enabled · started' })
  expect(failed.filter(row => row.detail === en.mcpCommandFailed)).toHaveLength(2)
  expect(JSON.stringify(failed)).not.toMatch(/private|credential/)
})

it('does not publish inventory after the command popup has been canceled', async () => {
  const controller = new AbortController()
  controller.abort()
  const user = vi.fn(async () => ({ servers: [] }))
  const command = mcpCommand({ ...empty(), user }, t)
  await expect(command.ui.options(session, controller.signal)).rejects.toThrow()
  expect(user).not.toHaveBeenCalled()
  let finish!: (value: McpServerSnapshot) => void
  const later = new AbortController()
  const pending = mcpCommand({ ...empty(), user: () => new Promise((resolve) => { finish = resolve }) }, t)
    .ui.options(session, later.signal)
  later.abort()
  finish({ servers: [] })
  await expect(pending).rejects.toThrow()
})
