/** Advisory model preferences shared by process and browser decision tools. */
import { useState } from 'react'
import type { IApiClient, ModelProviderGroup, SettingsNamespaceView } from '@hydraharness/harness-api-remotes/client'
import { inferModelEndpoints, supportsConversation } from '@hydraharness/harness-llm/model-endpoints'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import { messageOf } from './store.ts'
import type { en } from './locales.ts'
import styles from './ModelsSection.module.css'

/**
 * Save one advisory route for new decision calls with revision checking.
 * @param props - available conversation routes, global settings and acknowledged writes.
 * @returns the selector with retained unavailable choices and retryable writes.
 */
export function DecisionModel({ namespace, groups, unavailableProviders, loading, hasJev, readOnly, api, onSaved, t }: {
  namespace: SettingsNamespaceView
  groups: readonly ModelProviderGroup[]
  unavailableProviders: readonly string[]
  loading: boolean
  hasJev: boolean
  readOnly: boolean
  api: Pick<IApiClient, 'settings'>
  onSaved: (view: SettingsNamespaceView) => Promise<void>
  t: (key: keyof typeof en) => string
}) {
  const value = namespace.value as { enabled?: boolean; provider?: string; model?: string }
  const provider = value.provider ?? ''
  const model = value.model ?? ''
  const saved = value.enabled !== true ? 'off' : provider === '' && model === '' ? 'session'
    : provider === 'jev' && model === '' ? 'jev' : JSON.stringify([provider, model])
  const [draft, setDraft] = useState<string>()
  const [busy, setBusy] = useState(false)
  const [failure, setFailure] = useState<string>()
  const [savedNotice, setSavedNotice] = useState(false)
  const catalogs = groups.filter(group => !unavailableProviders.includes(group.id)).map(group => ({
    ...group, models: group.models.filter(entry => supportsConversation(entry.endpoints ?? inferModelEndpoints(entry.id))),
  })).filter(group => group.models.length > 0)
  const choices = new Map(catalogs.flatMap(group => group.models.map(entry => [
    JSON.stringify([group.id, entry.id]), { provider: group.id, model: entry.id },
  ] as const)))
  const selected = draft ?? saved
  const selectedRoute = selected === 'off' || selected === 'session' || selected === 'jev' ? undefined
    : JSON.parse(selected) as [string, string]
  const available = (key: string): boolean => key === 'off' || key === 'session' || key === 'jev' && hasJev || choices.has(key)
  const apply = async (key: string): Promise<void> => {
    if (busy || readOnly || loading || !available(key)) return
    setDraft(key)
    setBusy(true)
    setFailure(undefined)
    setSavedNotice(false)
    const route = key === 'session' ? { provider: '', model: '' } : key === 'jev' ? { provider: 'jev', model: '' } : choices.get(key)
    try {
      const response = await api.settings.mutate({ ns: namespace.ns, expectedRevision: namespace.revision, ops: [
        { op: 'set', path: ['enabled'], value: key !== 'off' },
        ...route === undefined ? [] : [
          { op: 'set' as const, path: ['provider'], value: route.provider },
          { op: 'set' as const, path: ['model'], value: route.model },
        ],
      ] })
      if (!response.result.ok) {
        setFailure(response.result.error.message)
        if (response.result.error.code === 'settings-conflict') {
          const refreshed = await api.settings.describe({})
          if (!refreshed.result.ok) throw new Error(refreshed.result.error.message)
          const latest = refreshed.result.value.namespaces.find(row => row.ns === namespace.ns)
          if (latest !== undefined) await onSaved(latest)
        }
        return
      }
      await onSaved(response.result.value)
      setDraft(undefined)
      setSavedNotice(true)
    } catch (error) { setFailure(messageOf(error)) }
    finally { setBusy(false) }
  }
  return <>
    <label className={styles['field']}>
      <span className={styles['fieldLabel']}>{t('decisionModel')}</span>
      <select data-hydra-control="field" className={styles['input']} aria-label={t('decisionModel')}
        value={selected} disabled={readOnly || loading || busy}
        onChange={(event) => { void apply(event.currentTarget.value) }}>
        <option value="off">{t('decisionOff')}</option>
        <option value="session">{t('decisionSession')}</option>
        {hasJev && <option value="jev">Jev</option>}
        {!available(selected) && <option value={selected} disabled>
          {`${selected === 'jev' ? 'Jev' : selectedRoute?.join(' / ')} — ${t('generationModelUnavailable')}`}
        </option>}
        {catalogs.map(group => <optgroup key={group.id} label={`${group.name} (${group.id})`}>
          {group.models.map(entry => <option key={entry.id} value={JSON.stringify([group.id, entry.id])}>
            {entry.name || entry.id}
          </option>)}
        </optgroup>)}
      </select>
    </label>
    {selectedRoute !== undefined && <p className={styles['advancedHint']}>{selectedRoute.join(' / ')}</p>}
    <p className={styles['advancedHint']}>{t('decisionHint')}</p>
    {busy ? <p role="status" className={styles['advancedHint']}>{t('saving')}</p>
      : savedNotice && <p role="status" className={styles['savedNotice']}>{t('decisionSaved')}</p>}
    {failure !== undefined && <>
      <p className={styles['error']} role="alert">{failure}</p>
      <div className={styles['addActions']}>
        <Button variant="outline" disabled={busy || readOnly || loading || !available(selected)}
          onClick={() => { void apply(selected) }}>{t('retry')}</Button>
        <Button variant="outline" disabled={busy}
          onClick={() => { setDraft(undefined); setFailure(undefined) }}>{t('discard')}</Button>
      </div>
    </>}
  </>
}
