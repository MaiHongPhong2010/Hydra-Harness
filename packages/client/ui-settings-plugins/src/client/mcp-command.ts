/** Read-only MCP command rows from configuration and reported runtime inventories. */
import type { ImportedPluginSnapshot, McpServerSnapshot, PluginInventorySnapshot, WorkspaceId } from '@hydraharness/harness-api-remotes/client'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import type { CommandContribution, CommandUiSpec, SelectOption } from '@hydraharness/harness-client-ui-commands/client'
import type { TranslateNS } from '@hydraharness/harness-client-ui-slots'

/** Read capabilities captured by this plugin without retargeting Settings. */
export interface McpCommandSources {
  user?: (target: { workspaceId?: WorkspaceId; layer?: 'local' }) => Promise<McpServerSnapshot>
  imported?: () => Promise<ImportedPluginSnapshot>
  builtins?: () => Promise<PluginInventorySnapshot>
  workspace: (sessionId: SessionId) => WorkspaceId | undefined
}

/**
 * Create a read-only popup whose selections only dismiss the shared command shell.
 * @param sources - existing inventory reads and current chat workspace resolution.
 * @param t - live plugin dictionary.
 * @returns one client-owned MCP command.
 */
export function mcpCommand(sources: McpCommandSources, t: TranslateNS<'settings.plugins'>): CommandContribution & { readonly ui: CommandUiSpec } {
  return { name: 'mcp', description: t('mcpCommandDescription'), available: () => true, ui: {
    kind: 'popupSelect',
    options: async (session, signal) => {
      signal.throwIfAborted()
      const rows: SelectOption[] = []
      const workspaceId = sources.workspace(session.sessionId)
      const read = async (id: string, label: string, load: (() => Promise<void>) | undefined): Promise<void> => {
        if (load === undefined) { rows.push({ id, label, detail: t('mcpCommandUnavailable') }); return }
        try { await load() }
        catch { rows.push({ id, label, detail: t('mcpCommandFailed') }) }
      }
      const user = sources.user
      // The Host resolves the entire server list, including inherited settings and explicit empty overrides.
      const scope = workspaceId === undefined ? 'global' : 'workspace'
      const label = t(workspaceId === undefined ? 'mcpCommandGlobal' : 'mcpCommandWorkspace')
      const imported = sources.imported
      const builtins = sources.builtins
      await Promise.all([
        read(`user/${scope}`, label, user === undefined ? undefined : async () => {
          const snapshot = await user(workspaceId === undefined ? {} : { workspaceId, layer: 'local' })
          for (const server of snapshot.servers) rows.push({
            id: `user/${scope}/${server.name}`, label: server.name,
            detail: `${label} · ${server.enabled ? t('mcpEnabled') : t('disabled')} · ${server.status}`,
          })
        }),
        read('imported', t('importedMcpTitle'), imported === undefined ? undefined : async () => {
          const snapshot = await imported()
          for (const plugin of snapshot.plugins) for (const server of plugin.mcpServers) rows.push({
            id: `imported/${plugin.identity}/${server.name}`, label: server.name,
            detail: `${plugin.name} · ${server.enabled ? t('mcpEnabled') : t('disabled')} · ${server.startupState}`,
          })
        }),
        read('builtin', t('mcpCommandBuiltin'), builtins === undefined ? undefined : async () => {
          const snapshot = await builtins()
          for (const entry of snapshot.entries) {
            if (entry.moduleName !== '@hydraharness/harness-obsidian-knowledge' && entry.moduleName !== 'hydra-native:obsidian-knowledge') continue
            const state = entry.fiberPhase ?? t('mcpCommandUnreported')
            rows.push({
              id: `builtin/${entry.entryId}`, label: t('mcpTitle'),
              detail: `${t('mcpCommandBuiltin')} · ${entry.enabled ? t('mcpEnabled') : t('disabled')} · ${state}`,
            })
          }
        }),
      ])
      signal.throwIfAborted()
      rows.sort((a, b) => a.id.localeCompare(b.id))
      return rows.length === 0 ? [{ id: 'empty', label: t('mcpCommandEmpty') }] : rows
    },
    onSelect: () => {},
  } }
}
