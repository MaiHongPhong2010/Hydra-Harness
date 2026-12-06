/** Profile history and downloads shared by the Browser panel and Settings. */
import { useEffect, useState } from 'react'
import { Modal } from '@hydraharness/harness-client-ui-primitives'
import type { BrowserDownloadEntry, BrowserHistoryEntry, DesktopBrowserApi } from './DesktopBrowserPanel.tsx'
import { en, type BrowserKey } from './browser-locales.ts'
import css from './BrowserSection.module.css'

/** The two native profile ledgers exposed to the user. */
export type BrowserRecordsKind = 'history' | 'downloads'

type RecordsSource = Pick<DesktopBrowserApi,
  'history' | 'removeHistory' | 'openUrl' | 'downloads' | 'removeDownload' | 'openDownload' | 'revealDownload'>
type RecordEntry = BrowserHistoryEntry | BrowserDownloadEntry

/** Read and manage one native profile ledger while its dialog is open. */
export function BrowserRecordsDialog({ kind, source, close, t = key => en[key] }: {
  kind: BrowserRecordsKind
  source: RecordsSource
  close: () => void
  t?: (key: BrowserKey) => string
}) {
  const history = kind === 'history'
  const list = history ? source.history : source.downloads
  const remove = history ? source.removeHistory : source.removeDownload
  const [entries, setEntries] = useState<readonly RecordEntry[]>()
  const [query, setQuery] = useState('')
  const [error, setError] = useState<string>()
  const [busy, setBusy] = useState(false)
  const [reload, setReload] = useState(0)
  useEffect(() => {
    if (!list) return undefined
    let active = true
    setEntries(undefined)
    setError(undefined)
    void list().then((value) => { if (active) setEntries(value) }, (reason: unknown) => { if (active) setError(String(reason)) })
    return () => { active = false }
  }, [list, reload])

  async function perform(action: () => Promise<void>): Promise<void> {
    setBusy(true)
    try { await action() }
    catch (reason) { setError(String(reason)) }
    finally { setBusy(false) }
  }

  const normalizedQuery = query.trim().toLocaleLowerCase()
  const filtered = entries?.filter(entry => ('filename' in entry
    ? `${entry.filename}\n${entry.url}\n${entry.path}` : `${entry.title}\n${entry.url}`).toLocaleLowerCase().includes(normalizedQuery))

  return (
    <Modal open onClose={close} title={t(history ? 'browser.browsingHistory' : 'browser.downloadHistory')}
      closeLabel={t('browser.close')} className={css.managerDialog ?? ''} contentClassName={css.managerContent ?? ''}>
      <label className={css.search}>
        <span>{t(history ? 'browser.searchHistory' : 'browser.searchDownloads')}</span>
        <input data-hydra-control="field" type="search" value={query} onChange={(event) => { setQuery(event.currentTarget.value) }} />
      </label>
      {error !== undefined ? <div className={css.managerError}>
        <p role="alert">{error}</p>
        <button type="button" onClick={() => { setReload(value => value + 1) }}>{t('browser.retry')}</button>
      </div> : filtered === undefined ? <p className={css.managerStatus}>{t('browser.loading')}</p>
        : filtered.length === 0 ? <p className={css.managerStatus}>{t(history ? 'browser.noHistory' : 'browser.noDownloads')}</p>
          : <ul className={css.managerList}>
            {filtered.map((entry) => {
              const download = 'filename' in entry
              const label = download ? entry.filename : entry.title || entry.url
              const fileReady = download && entry.state === 'completed' && entry.path !== ''
              const open = download ? fileReady && source.openDownload : source.openUrl
              const reveal = fileReady && source.revealDownload
              const started = download ? entry.startedAt : entry.visitedAt
              return (
                <li key={entry.id}>
                  <div className={css.managerCopy}>
                    <strong>{label}</strong>
                    <span>{download ? entry.path : entry.url}</span>
                    {download && <span>{entry.state}</span>}
                    <time dateTime={started}>{download ? entry.endedAt ?? started : started}</time>
                  </div>
                  <div className={css.listActions}>
                    {open && <button type="button" disabled={busy} aria-label={`${t('browser.open')} ${label}`}
                      onClick={() => { void perform(async () => {
                        await open(download ? entry.id : entry.url)
                        if (!download) close()
                      }) }}>{t('browser.open')}</button>}
                    {reveal && <button type="button" disabled={busy} aria-label={`${t('browser.showInFolder')} ${label}`}
                      onClick={() => { void perform(() => reveal(entry.id)) }}>{t('browser.showInFolder')}</button>}
                    {remove && <button type="button" disabled={busy} aria-label={`${t('browser.remove')} ${label}`}
                      onClick={() => { void perform(async () => {
                        await remove(entry.id)
                        setEntries(value => value?.filter(record => record.id !== entry.id))
                      }) }}>{t('browser.remove')}</button>}
                  </div>
                </li>
              )
            })}
          </ul>}
    </Modal>
  )
}
