/** Obsidian and imported-plugin MCP controls in the dedicated Plugins tab. */

import { useEffect, useRef, useState } from 'react'
import type { ImportedPluginSnapshot, PluginInventorySnapshot } from '@hydraharness/harness-api-remotes/client'
import { Button, Switch } from '@hydraharness/harness-client-ui-primitives'
import type { InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import { SecretField } from './fields.tsx'
import { McpServerCatalog, type UserMcpControls } from './McpServerCatalog.tsx'
import { PluginCard } from './PluginCard.tsx'
import type { McpSettingsFace } from './mcp-settings-controller.ts'
import css from './PluginsSettingsSection.module.css'

/** Props the renderer binds for the MCP tab. */
export type McpSettingsTabProps =
  PropsRuntime<'settings.plugins.tab'>
  & PropsLocale<'settings.plugins'>
  & InjectFace<McpSettingsFace & ImportedMcpSettingsFace & NativeMcpSettingsFace & UserMcpSettingsFace>

const OBSIDIAN_MCP_MODULE = '@hydraharness/harness-obsidian-knowledge'

type ImportedMcpStartupState = ImportedPluginSnapshot['plugins'][number]['mcpServers'][number]['startupState']
type ImportedMcpApproval = 'ask' | 'allow' | 'deny'
type ImportedMcpServer = ImportedPluginSnapshot['plugins'][number]['mcpServers'][number]

function authenticationLabel(server: ImportedMcpServer, t: McpSettingsTabProps['t']): string | undefined {
  switch (server.authenticationState) {
    case 'required': return t('mcpAuthRequired')
    case 'connected': return t('mcpAuthConnected')
    case 'connecting': return t('mcpAuthConnecting')
    case 'reconnect': return t('mcpAuthReconnect')
    case 'unsupported': return t('mcpAuthUnsupported')
    default:
      switch (server.authMode) {
        case 'oauth': return t('userMcpAuthenticationOAuth')
        case 'headers': return t('mcpAuthHeaders')
        case 'bearer': return t('mcpAuthBearer')
        case 'none': return server.transport === 'stdio' ? undefined : t('mcpAuthNone')
        default: return undefined
      }
  }
}

function importedMcpApprovalLabel(
  approval: ImportedMcpApproval,
  t: McpSettingsTabProps['t'],
): string {
  switch (approval) {
    case 'allow': return t('mcpApprovalAllow')
    case 'deny': return t('mcpApprovalDeny')
    case 'ask': return t('mcpApprovalAsk')
    /* v8 ignore next -- every ImportedMcpApproval member is handled above. */
    default: return approval
  }
}

function importedMcpStatusLabel(
  state: ImportedMcpStartupState,
  t: McpSettingsTabProps['t'],
): string {
  switch (state) {
    case 'not-started': return t('mcpServerNotStarted')
    case 'starting': return t('mcpServerStarting')
    case 'started': return t('mcpServerConnected')
    case 'failed': return t('mcpServerFailed')
    /* v8 ignore next -- every ImportedMcpStartupState member is handled above. */
    default: return state
  }
}

/** Imported MCP controls that remain separate from the owning bundle lifecycle. */
export interface ImportedMcpSettingsFace {
  importedMcp?: {
    list: () => Promise<ImportedPluginSnapshot>
    setEnabled: (identity: string, server: string, enabled: boolean) => Promise<ImportedPluginSnapshot>
    setToolApproval?: (
      identity: string,
      server: string,
      tool: string,
      approval: 'ask' | 'allow' | 'deny',
    ) => Promise<ImportedPluginSnapshot>
  }
}

/** The user's own MCP server records; available only in the local desktop app. */
export interface UserMcpSettingsFace {
  userMcp?: UserMcpControls
  /** Open the locally mounted Connector accounts tab for MCP authorization. */
  openMcpAccounts?: () => Promise<boolean>
}

/** Local controls for the native Obsidian MCP plugin. */
export interface NativeMcpSettingsFace {
  nativeMcp?: {
    list: () => Promise<PluginInventorySnapshot>
  }
}

/** Render the current MCP setup without exposing its stored credential. */
export function McpSettingsTab(props: McpSettingsTabProps) {
  const { t, active } = props
  const importedMcp = props.workspace ? undefined : props.importedMcp
  const nativeMcp = props.workspace ? undefined : props.nativeMcp
  const state = props.useMcpSettings(snapshot => snapshot)
  const [request, setRequest] = useState(0)
  const [imported, setImported] = useState<ImportedPluginSnapshot>()
  const [native, setNative] = useState<PluginInventorySnapshot>()
  const [importedMutating, setImportedMutating] = useState<string>()
  const [importedFailed, setImportedFailed] = useState(false)
  const [nativeLoadFailed, setNativeLoadFailed] = useState(false)
  const [importedLoadFailed, setImportedLoadFailed] = useState(false)
  const [importedLoading, setImportedLoading] = useState(false)
  const [accountsFailed, setAccountsFailed] = useState(false)
  const importedRead = useRef(0)

  useEffect(() => {
    if (!active || importedMcp === undefined) return undefined
    let current = true
    const generation = ++importedRead.current
    setImportedLoading(true)
    setImportedLoadFailed(false)
    void importedMcp.list().then((snapshot) => {
      if (current && generation === importedRead.current) {
        setImported(snapshot)
      }
    }, () => { if (current && generation === importedRead.current) setImportedLoadFailed(true) })
      .finally(() => { if (current && generation === importedRead.current) setImportedLoading(false) })
    return () => { current = false; importedRead.current += 1 }
  }, [active, importedMcp, request])

  useEffect(() => {
    if (!active || nativeMcp === undefined) return undefined
    let current = true
    setNativeLoadFailed(false)
    void nativeMcp.list().then(
      (snapshot) => { if (current) setNative(snapshot) },
      () => { if (current) setNativeLoadFailed(true) },
    )
    return () => { current = false }
  }, [active, nativeMcp, request])

  const setImportedEnabled = (identity: string, server: string, enabled: boolean): void => {
    /* v8 ignore if -- server switches render only while importedMcp is supplied. */
    if (importedMcp === undefined) return
    importedRead.current += 1
    setImportedLoading(false)
    setImportedMutating(`${identity}:${server}`)
    setImportedFailed(false)
    void importedMcp.setEnabled(identity, server, enabled).then(
      setImported,
      () => { setImportedFailed(true); setRequest(value => value + 1) },
    ).finally(() => { setImportedMutating(undefined) })
  }

  const setImportedToolApproval = (
    identity: string,
    server: string,
    tool: string,
    approval: ImportedMcpApproval,
  ): void => {
    const action = importedMcp?.setToolApproval
    /* v8 ignore if -- approval controls render only when the setter is supplied. */
    if (action === undefined) return
    importedRead.current += 1
    setImportedLoading(false)
    const mutation = `${identity}:${server}:${tool}`
    setImportedMutating(mutation)
    setImportedFailed(false)
    void action(identity, server, tool, approval).then(
      setImported,
      () => { setImportedFailed(true); setRequest(value => value + 1) },
    ).finally(() => { setImportedMutating(undefined) })
  }

  const normalizedQuery = props.query.trim().toLocaleLowerCase()
  const matchesQuery = (haystack: readonly string[]): boolean => normalizedQuery.length === 0
    || haystack.some(value => value.toLocaleLowerCase().includes(normalizedQuery))
  const nativeMatchesQuery = matchesQuery([t('mcpTitle'), OBSIDIAN_MCP_MODULE])
  const nativeEntry = native?.entries.find(entry => entry.moduleName === OBSIDIAN_MCP_MODULE)
  // The plugin inventory remains available while a disabled plugin's settings
  // namespace is absent. Its credential is independent, so keep the card
  // editable whenever the Host confirms that the plugin is composed.
  const nativeState = nativeEntry === undefined || state.available
    ? state
    : { ...state, available: true }
  const nativeControl = nativeEntry === undefined ? null : (
    <span className={css.nativeStatus}>{nativeEntry.enabled ? t('mcpEnabled') : t('disabled')}</span>
  )

  const importedRows = imported?.plugins.flatMap(plugin => plugin.mcpServers.map(server => ({ plugin, server })))
    .filter(({ plugin, server }) => matchesQuery([server.name, plugin.name, plugin.identity,
      plugin.source.marketplace ?? plugin.source.source, server.transport ?? '', server.endpointOrigin ?? '', ...server.tools])) ?? []
  const importedCount = imported?.plugins.reduce((count, plugin) => count + plugin.mcpServers.length, 0) ?? 0
  const openAccounts = (): void => {
    if (props.openMcpAccounts === undefined) return
    setAccountsFailed(false)
    void props.openMcpAccounts().then((opened) => { setAccountsFailed(!opened) }, () => { setAccountsFailed(true) })
  }

  if (!state.available && importedMcp === undefined && nativeMcp === undefined && props.userMcp === undefined) return <p className={css.empty}>{t('mcpUnavailable')}</p>
  return (
    <div className={css.mcpPage}>
      <div className={css.mcpToolbar}>
        <div><h3>{t('mcpOverviewTitle')}</h3><p>{t('mcpOverviewDescription')}</p></div>
        <Button variant="outline" size="sm" disabled={importedMutating !== undefined || importedLoading}
          onClick={() => { setRequest(value => value + 1) }}>{t('mcpRefresh')}</Button>
      </div>
      {accountsFailed ? <p role="alert" className={css.saveFailed}>{t('mcpAccountsUnavailable')}</p> : null}
      {nativeLoadFailed || importedLoadFailed ? (
        <div>
          <p role="alert">{t('mcpLoadError')}</p>
          <button type="button" onClick={() => { setRequest(value => value + 1) }}>{t('mcpRetry')}</button>
        </div>
      ) : null}
      {props.userMcp === undefined
        ? null
        : <McpServerCatalog active={active} controls={props.userMcp} query={props.query} t={t} workspace={props.workspace ?? false}
          refreshVersion={request} {...props.openMcpAccounts === undefined ? {} : { openAccounts }} />}
      {!props.workspace && (state.available || nativeEntry !== undefined) && nativeMatchesQuery ? <PluginCard
        t={t}
        titleKey="mcpTitle"
        descriptionKey="mcpDescription"
        state={nativeState}
        onSave={props.save}
        onDiscard={props.discard}
        action={nativeControl}
      >
        <SecretField
          id="plugin-mcp-obsidian-key"
          label={t('mcpApiKey')}
          hint={t('mcpApiKeyHint')}
          disabled={!state.apiKeyWritable}
          text={state.apiKey.text}
          configured={state.apiKeyConfigured}
          stateLabel={state.apiKeyConfigured ? t('mcpApiKeySet') : t('mcpApiKeyUnset')}
          onEdit={(text) => { props.edit('apiKey', text) }}
        />
      </PluginCard> : null}
      {!state.available && native === undefined && !nativeLoadFailed && nativeMcp !== undefined ? <p className={css.empty}>{t('mcpLoading')}</p> : null}
      {importedMcp !== undefined ? (
        <section className={css.importedMcp} aria-labelledby="imported-mcp-title">
          <div className={css.mcpSectionHeading}><h3 id="imported-mcp-title">{t('importedMcpTitle')}</h3><span>{importedCount}</span></div>
          <p className={css.empty}>{t('importedMcpDescription')}</p>
          {imported === undefined && !importedLoadFailed ? <p className={css.empty}>{t('mcpLoading')}</p> : null}
          {imported !== undefined && importedRows.length === 0
            ? <p className={css.empty}>{importedCount === 0 ? t('importedMcpEmpty') : t('importedMcpEmptySearch')}</p>
            : null}
          {importedFailed ? <p className={css.empty} role="alert">{t('mcpToggleFailed')}</p> : null}
          {importedRows.map(({ plugin, server }) => (
            <article className={css.importedMcpRow} key={`${plugin.identity}:${server.name}`} data-plugin-mcp={`${plugin.identity}:${server.name}`}>
              <div className={css.mcpServerIdentity}>
                <strong>{server.name}</strong>
                <span>{plugin.name} · {plugin.version}</span>
                <code>{plugin.source.marketplace ?? plugin.source.source}</code>
                <div className={css.mcpMetadata}>
                  {server.transport === undefined ? null : <span>{server.transport === 'stdio' ? t('mcpLocalTransport') : t('mcpRemoteTransport')}</span>}
                  {server.endpointOrigin === undefined ? null : <code>{server.endpointOrigin}</code>}
                  {authenticationLabel(server, t) === undefined ? null : <span>{authenticationLabel(server, t)}</span>}
                </div>
                {!plugin.enabled ? <p className={css.mcpNotice}>{t('mcpPluginDisabled')}</p> : null}
                {server.detail === undefined ? null : <p className={css.mcpServerError}>{server.detail}</p>}
              </div>
              <div className={css.mcpServerActions}>
                <label className={css.switchControl}>
                  <span>{importedMutating === `${plugin.identity}:${server.name}`
                    ? t('saving')
                    : server.enabled ? importedMcpStatusLabel(server.startupState, t) : t('disabled')}</span>
                  <Switch
                    checked={server.enabled}
                    disabled={importedMutating !== undefined || (!server.enabled && server.authenticationState === 'unsupported')}
                    aria-label={`${server.enabled ? t('disable') : t('enable')} ${server.name}`}
                    onClick={() => { setImportedEnabled(plugin.identity, server.name, !server.enabled) }}
                  />
                </label>
                {server.accountId === undefined || props.openMcpAccounts === undefined ? null : (
                  <Button variant="outline" size="sm" disabled={!server.enabled || !plugin.enabled}
                    onClick={openAccounts}>{t('mcpManageSignIn')}</Button>
                )}
              </div>
              <details className={css.mcpServerDetails}>
                <summary>{t('mcpToolsAndPermissions')} ({server.tools.length})</summary>
                <p className={css.empty}>{t('mcpPermissionsDescription')}</p>
                {server.tools.length === 0 ? <p className={css.empty}>{t('mcpToolsUnavailable')}</p> : (
                  <ul className={css.importedMcpTools}>
                    {server.tools.map((tool) => {
                      const approval = server.toolApproval[tool] ?? server.defaultToolsApprovalMode
                      const mutation = `${plugin.identity}:${server.name}:${tool}`
                      return (
                        <li key={tool} className={css.importedMcpTool}>
                          <code>{tool}</code>
                          <label>
                            <span className={css.visuallyHidden}>{t('mcpToolApproval')} {tool}</span>
                            {importedMcp.setToolApproval === undefined ? (
                              <span>{importedMcpApprovalLabel(approval, t)}</span>
                            ) : <select
                              data-hydra-control="field"
                              aria-label={`${t('mcpToolApproval')} ${tool}`}
                              value={approval}
                              disabled={importedMutating !== undefined}
                              onChange={(event) => {
                                setImportedToolApproval(
                                  plugin.identity, server.name, tool, event.currentTarget.value as ImportedMcpApproval,
                                )
                              }}
                            >
                              {(['ask', 'allow', 'deny'] as const).map(value => (
                                <option key={value} value={value}>{importedMcpApprovalLabel(value, t)}</option>
                              ))}
                            </select>}
                          </label>
                          {importedMutating === mutation ? <span>{t('saving')}</span> : null}
                        </li>
                      )
                    })}
                  </ul>
                )}
              </details>
            </article>
          ))}
        </section>
      ) : null}
    </div>
  )
}
