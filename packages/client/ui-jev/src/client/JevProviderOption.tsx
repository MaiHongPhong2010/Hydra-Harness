/** Write-only Jev credential editor in the shared decision settings. */
import { useState, type ReactNode } from 'react'
import { Button } from '@hydraharness/harness-client-ui-primitives'
import type { InjectFace, PropsLocale, PropsRuntime } from '@hydraharness/harness-client-ui-slots'
import type { SettingsDescribeFace } from '@hydraharness/harness-client-ui-settings/client'
import type {} from '@hydraharness/harness-client-ui-settings-models/client'
import styles from './JevProviderOption.module.css'

/** Settings and credentials are acknowledged by the Host before showing success. */
export interface JevProviderInjected {
  hooks: { settings: SettingsDescribeFace }
  saveKey: (ref: string, value: string) => Promise<boolean>
}

type Props = PropsRuntime<'settings.models.decision'> & InjectFace<JevProviderInjected> & PropsLocale<'settings.models'>

/**
 * Render an explicitly opened Jev credential editor when its provider is mounted.
 * @param props - global settings, value-free credentials, and acknowledged writes.
 * @returns the advisory decision settings and credential controls.
 */
export function JevProviderOption(props: Props): ReactNode {
  const { t } = props
  const [editing, setEditing] = useState(false)
  const [key, setKey] = useState('')
  const [savingKey, setSavingKey] = useState(false)
  const [keyError, setKeyError] = useState<string>()
  const [keySaved, setKeySaved] = useState(false)
  const settings = props.useSettings(value => value)
  const config = settings.view?.namespaces.find(row => row.ns === 'jev')?.value as
    { apiKeyEnv: string; model: string } | undefined
  const route = settings.view?.namespaces.find(row => row.ns === 'browser-decisions')?.value as
    { enabled: boolean; provider: string; model: string } | undefined
  const ready = settings.error === null && config !== undefined
  const saveKey = async (): Promise<void> => {
    if (config === undefined || !ready || props.readOnly || savingKey) return
    const value = key.trim()
    if (value === '') { setKeyError(t('decisionKeyRequired')); return }
    setSavingKey(true)
    setKeyError(undefined)
    try {
      if (!await props.saveKey(config.apiKeyEnv, value)) { setKeyError(t('decisionKeyError')); return }
      setKey('')
      setEditing(false)
      setKeySaved(true)
    } catch { setKeyError(t('decisionKeyError')) }
    finally { setSavingKey(false) }
  }
  if (config === undefined || !route?.enabled || route.provider !== 'jev' || route.model !== '') return null
  return <div className={styles['editor']}>
    {!ready ? <>
      <p className={styles['description']} role="status">{t(settings.status === 'loading' || settings.status === 'idle'
        ? 'decisionLoading' : 'decisionSettingsUnavailable')}</p>
      <Button variant="outline" onClick={() => { props.openSection('plugins') }}>{t('managePlugins')}</Button>
    </> : <>
      <p className={styles['description']}>{`${t('decisionModelLabel')}: ${config.model}`}</p>
      <p className={styles['description']} role="status">{props.credentials[config.apiKeyEnv]?.configured === true
        ? t('credentialConfigured') : t('credentialMissing')}</p>
      <Button variant="outline" disabled={props.readOnly || savingKey}
        onClick={() => { setEditing(true); setKeySaved(false) }}>{t('configureDecision')}</Button>
    </>}
    {editing && <>
      <label className={styles['field']}>
        <span>{t('keyInput')}</span>
        <input data-hydra-control="field" type="password" value={key} autoComplete="off" disabled={props.readOnly || savingKey || !ready}
          onChange={(event) => { setKey(event.currentTarget.value); setKeyError(undefined) }} />
      </label>
      {keyError !== undefined && <p className={styles['error']} role="alert">{keyError}</p>}
      <div className={styles['actions']}>
        <Button variant="outline" disabled={props.readOnly || savingKey || !ready}
          onClick={() => { void saveKey() }}>{t(savingKey ? 'saving' : 'apply')}</Button>
        <Button variant="outline" disabled={savingKey}
          onClick={() => { setKey(''); setKeyError(undefined); setEditing(false) }}>{t('cancel')}</Button>
      </div>
    </>}
    {keySaved && <p role="status">{t('decisionKeySaved')}</p>}
  </div>
}
