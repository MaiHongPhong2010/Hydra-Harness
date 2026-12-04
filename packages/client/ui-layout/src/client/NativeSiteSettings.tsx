/** Native Browser site access backed by the desktop profile. */
import { useCallback, useEffect, useState } from 'react'
import { Modal } from '@hydraharness/harness-client-ui-primitives'
import type { PropsLocale } from '@hydraharness/harness-client-ui-slots'
import type { BrowserSitePermission } from './DesktopBrowserPanel.tsx'
import css from './BrowserSection.module.css'

/** Personal website permissions. Allow enables a separate native confirmation for each request. */
export interface NativeSitePermission extends BrowserSitePermission {
  location?: 'allow' | 'block'
  notifications?: 'allow' | 'block'
}

/** Profile-local site access operations available to the trusted Settings page. */
export interface NativeSiteSettingsApi {
  list(): Promise<NativeSitePermission[]>
  save(site: NativeSitePermission): Promise<void>
  remove(origin: string): Promise<void>
}

/** Render exact-origin native permissions and their editor. */
export function NativeSiteSettings({ api, disabled, t }: {
  api: NativeSiteSettingsApi
  disabled: boolean
  t: PropsLocale<'settings.browser'>['t']
}) {
  const [entries, setEntries] = useState<NativeSitePermission[]>([])
  const [loading, setLoading] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string>()
  const [manager, setManager] = useState(false)
  const [draft, setDraft] = useState<(NativeSitePermission & { editing: boolean })>()
  const load = useCallback(async () => {
    setLoading(true)
    try { setEntries(await api.list()) }
    finally { setLoading(false) }
  }, [api])
  useEffect(() => { void load().catch((reason: unknown) => { setError(String(reason)) }) }, [load])
  const change = async (operation: () => Promise<void>) => {
    setBusy(true)
    setError(undefined)
    try {
      await operation()
      await load()
      setDraft(undefined)
    } catch (reason: unknown) { setError(String(reason)) }
    finally { setBusy(false) }
  }
  const edit = (site?: NativeSitePermission) => {
    setError(undefined)
    setDraft({ origin: site?.origin ?? '', access: site?.access ?? 'block', media: site?.media ?? 'block',
      location: site?.location ?? 'block', notifications: site?.notifications ?? 'block', editing: site !== undefined })
  }
  const rows = <ul className={css.siteList}>
    {entries.length === 0 && <li className={css.emptySite}>{t('browser.noSiteOverrides')}</li>}
    {entries.map(site => <li className={css.siteRow} key={site.origin}>
      <div className={css.siteCopy}>
        <strong>{site.origin}</strong>
        <span>{t('browser.siteAccess')}: {t(site.access === 'allow' ? 'browser.allow' : 'browser.block')}</span>
      </div>
      <div className={css.listActions}>
        <button type="button" disabled={disabled || busy} onClick={() => { edit(site) }}>{t('browser.edit')}</button>
        <button type="button" disabled={disabled || busy} aria-label={`${t('browser.remove')} ${site.origin}`}
          onClick={() => { void change(() => api.remove(site.origin)) }}>{t('browser.remove')}</button>
      </div>
    </li>)}
  </ul>
  return <>
    <section className={css.sitePermissions} aria-label={t('browser.sitePermissions')}>
      <div className={css.siteHeading}>
        <div><h3 className={css.groupTitle}>{t('browser.sitePermissions')}</h3>
          <p className={css.siteDescription}>{t('browser.sitePermissionsDescription')}</p></div>
        <button type="button" className={css.action} disabled={disabled || busy} onClick={() => { edit() }}>+ {t('browser.add')}</button>
      </div>
      <button type="button" className={css.action} disabled={disabled || busy}
        onClick={() => { setManager(true) }}>{t('browser.siteSettings')} · {t('browser.manage')}</button>
      {loading ? <p role="status">{t('browser.loading')}</p> : rows}
      {error !== undefined && <p className={css.error} role="alert">{error}</p>}
    </section>
    <Modal open={manager} onClose={() => { setManager(false) }} title={t('browser.siteSettings')} closeLabel={t('browser.close')}>
      <button type="button" className={css.action} disabled={disabled || busy} onClick={() => { edit() }}>+ {t('browser.add')}</button>
      {rows}
    </Modal>
    <Modal open={draft !== undefined} onClose={() => { if (!busy) setDraft(undefined) }}
      title={t(draft?.editing ? 'browser.editSite' : 'browser.addSite')} closeLabel={t('browser.close')}
      footer={<>
        <button type="button" className={css.action} disabled={busy} onClick={() => { setDraft(undefined) }}>{t('browser.cancel')}</button>
        <button type="submit" form="native-browser-site" className={css.action}
          disabled={disabled || busy || !draft?.origin.trim()}>{t('browser.save')}</button>
      </>}>
      <form id="native-browser-site" className={css.siteForm} onSubmit={(event) => {
        event.preventDefault()
        if (draft !== undefined) void change(() => api.save({ origin: draft.origin, access: draft.access, media: draft.media,
          location: draft.location ?? 'block', notifications: draft.notifications ?? 'block' }))
      }}>
        <label><span>{t('browser.siteOrigin')}</span>
          <input data-hydra-control="field" value={draft?.origin ?? ''} placeholder="https://example.com"
            disabled={disabled || busy || draft?.editing}
            onChange={(event) => { const origin = event.currentTarget.value; setDraft(current => current && { ...current, origin }) }} />
        </label>
        <label><span>{t('browser.siteAccess')}</span>
          <select data-hydra-control="field" value={draft?.access ?? 'block'} disabled={disabled || busy}
            onChange={(event) => {
              const access = event.currentTarget.value as BrowserSitePermission['access']
              setDraft(current => current && { ...current, access })
            }}>
            <option value="allow">{t('browser.allow')}</option><option value="block">{t('browser.block')}</option>
          </select>
        </label>
        {(['media', 'location', 'notifications'] as const).map(field => <label key={field}>
          <span>{t(field === 'media' ? 'browser.siteMedia' : field === 'location' ? 'browser.siteLocation' : 'browser.siteNotifications')}</span>
          <select data-hydra-control="field" value={draft?.[field] ?? 'block'} disabled={disabled || busy}
            onChange={(event) => {
              const value = event.currentTarget.value as 'allow' | 'block'
              setDraft(current => current && { ...current, [field]: value })
            }}>
            <option value="allow">{t('browser.askEachTime')}</option><option value="block">{t('browser.block')}</option>
          </select>
        </label>)}
        <p>{t('browser.nativePermissionConsent')}</p>
        {error !== undefined && <p className={css.error} role="alert">{error}</p>}
      </form>
    </Modal>
  </>
}
