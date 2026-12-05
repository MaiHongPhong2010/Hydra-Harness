/** Desktop-only Browser preferences and native browser-data managers. */
import { useCallback, useEffect, useId, useMemo, useState } from 'react'
import type { FormEvent, ReactNode } from 'react'
import { Modal, RiskConfirmation } from '@hydraharness/harness-client-ui-primitives'
import type {
  HostObservable, InjectFace, PropsLocale, PropsRenderSlots, PropsRuntime,
} from '@hydraharness/harness-client-ui-slots'
import type { SettingsScopeSnapshot } from '@hydraharness/harness-client-runtime/client'
import type { BrowserDestinations, NativeBrowserPreferences } from '../preferences.ts'
import type { BrowserKey } from './browser-locales.ts'
import type { NativeBrowserApi } from './NativeBrowserPane.tsx'
import type {
  BrowserAnnotationScreenshots, BrowserAutofillStatus, BrowserContact, BrowserContactFields,
  BrowserClearDataScope, BrowserContactInput, BrowserContactMetadata, BrowserDestination, BrowserDownloadEntry,
  BrowserHistoryEntry, BrowserLoginInput, BrowserLoginMetadata, BrowserNativeCapabilities,
  BrowserNativeSettings, BrowserPolicy, BrowserSitePermission,
} from './DesktopBrowserPanel.tsx'
import css from './BrowserSection.module.css'
import { NativeSiteSettings, type NativeSiteSettingsApi } from './NativeSiteSettings.tsx'

/** Durable values consumed by the Browser settings surface. */
export interface BrowserSettings extends BrowserNativeSettings {
  /** Global permissions; legacy policy fields remain the fallback for saved profiles. */
  browserPermissions?: { browsing: BrowserPolicy; downloads: BrowserPolicy; uploads: BrowserPolicy }
  /** Whether agent browser actions are accepted by the Host. */
  controlEnabled: boolean
  /** Whether the agent may query the built-in browser history. */
  historyAccessPolicy: BrowserPolicy
}

/** Narrow face injected into the Browser section. */
export interface BrowserSectionInjected {
  /** Persist one typed Browser setting. */
  setSetting<K extends keyof BrowserSettings>(key: K, value: BrowserSettings[K]): Promise<void>
  /** Apply one authoritative Host snapshot to the native controller. */
  configureNative(settings: BrowserNativeSettings): Promise<BrowserNativeCapabilities>
  /** Ask the local Host for a download directory. */
  pickDownloadDirectory(): Promise<string | null>
  clearData(scope: BrowserClearDataScope): Promise<void>
  openUrl?(url: string): Promise<void>
  history(): Promise<BrowserHistoryEntry[]>
  removeHistory(id: string): Promise<void>
  downloads(): Promise<BrowserDownloadEntry[]>
  removeDownload(id: string): Promise<void>
  openDownload?(id: string): Promise<void>
  sites(): Promise<BrowserSitePermission[]>
  setSite(site: BrowserSitePermission): Promise<void>
  removeSite(origin: string): Promise<void>
  autofillStatus(): Promise<BrowserAutofillStatus>
  logins(): Promise<BrowserLoginMetadata[]>
  saveLogin(login: BrowserLoginInput): Promise<BrowserLoginMetadata>
  removeLogin(id: string): Promise<boolean>
  contacts(): Promise<BrowserContactMetadata[]>
  getContact(id: string): Promise<BrowserContact | null>
  saveContact(contact: BrowserContactInput): Promise<BrowserContactMetadata>
  removeContact(id: string): Promise<boolean>
  hooks: {
    /** Host-backed setting snapshot bound by the renderer. */
    snapshot: HostObservable<SettingsScopeSnapshot<BrowserSettings>>
  }
}

/** Props delivered by the Settings section outlet. */
export type BrowserSectionProps = PropsRuntime<'settings.section'>
  & PropsRenderSlots<'settings.browser.item'>
  & PropsLocale<'settings.browser'>
  & InjectFace<BrowserSectionInjected>

type Choice<T extends string = string> = { value: T; label: string }

interface ControlA11y {
  labelledBy: string
  describedBy: string
}

interface CollectionState<T> {
  status: 'idle' | 'loading' | 'ready' | 'error'
  entries: readonly T[]
  error?: string | undefined
}

interface SiteDraft {
  mode: 'add' | 'edit'
  origin: string
  access: BrowserSitePermission['access']
  media: BrowserSitePermission['media']
}

interface LoginDraft {
  mode: 'add' | 'edit'
  id?: string | undefined
  origin: string
  username: string
  password: string
}

interface ContactDraft {
  mode: 'add' | 'edit'
  id?: string | undefined
  label: string
  fields: BrowserContactFields
}

const contactFields = [
  ['name', 'browser.contactName'],
  ['givenName', 'browser.contactGivenName'],
  ['additionalName', 'browser.contactAdditionalName'],
  ['familyName', 'browser.contactFamilyName'],
  ['organization', 'browser.contactOrganization'],
  ['email', 'browser.contactEmail'],
  ['tel', 'browser.contactTelephone'],
  ['addressLine1', 'browser.contactAddressLine1'],
  ['addressLine2', 'browser.contactAddressLine2'],
  ['city', 'browser.contactCity'],
  ['region', 'browser.contactRegion'],
  ['postalCode', 'browser.contactPostalCode'],
  ['countryCode', 'browser.contactCountryCode'],
] as const satisfies ReadonlyArray<readonly [keyof BrowserContactFields, BrowserKey]>

const DEFAULT_SETTINGS: BrowserSettings = {
  controlEnabled: true,
  webDestination: 'hydra',
  localDestination: 'hydra',
  annotationScreenshots: 'include',
  downloadDirectory: '',
  askWhereToSave: false,
  navigationPolicy: 'ask',
  downloadPolicy: 'ask',
  uploadPolicy: 'ask',
  historyAccessPolicy: 'ask',
  fullCdpAccess: false,
}

function nativeSettings(settings: BrowserSettings): BrowserNativeSettings {
  return {
    webDestination: settings.webDestination,
    localDestination: settings.localDestination,
    annotationScreenshots: settings.annotationScreenshots,
    downloadDirectory: settings.downloadDirectory,
    askWhereToSave: settings.askWhereToSave,
    navigationPolicy: settings.browserPermissions?.browsing ?? settings.navigationPolicy,
    downloadPolicy: settings.browserPermissions?.downloads ?? settings.downloadPolicy,
    uploadPolicy: settings.browserPermissions?.uploads ?? settings.uploadPolicy,
    fullCdpAccess: settings.fullCdpAccess,
  }
}

function Toggle({ checked, disabled, onChange, a11y }: {
  checked: boolean
  disabled?: boolean
  onChange?: (next: boolean) => void
  a11y: ControlA11y
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-labelledby={a11y.labelledBy}
      aria-describedby={a11y.describedBy}
      aria-checked={checked}
      className={css.toggle}
      data-checked={checked || undefined}
      disabled={disabled}
      onClick={onChange === undefined ? undefined : () => { onChange(!checked) }}
    >
      <span className={css.toggleThumb} />
    </button>
  )
}

/**
 * Shared native dropdown using the Browser settings tokens.
 * @param props - selected value, choices, accessibility labels, and mutation callback.
 * @returns the labeled select control.
 */
function SelectControl<T extends string>({ value, choices, disabled, onChange, a11y }: {
  value: T
  choices: readonly Choice<T>[]
  disabled?: boolean
  onChange?: (value: T) => void
  a11y: ControlA11y
}) {
  return (
    <label className={css.selectWrap}>
      <select data-hydra-control="field"
        aria-labelledby={a11y.labelledBy}
        aria-describedby={a11y.describedBy}
        value={value}
        disabled={disabled}
        onChange={onChange === undefined ? undefined : (event) => { onChange(event.currentTarget.value as T) }}
      >
        {choices.map(choice => <option value={choice.value} key={choice.value}>{choice.label}</option>)}
      </select>
    </label>
  )
}

function Row({ title, description, children, disabled = false }: {
  title: string
  description: string
  children: (a11y: ControlA11y) => ReactNode
  disabled?: boolean
}) {
  const rowId = useId()
  const a11y = { labelledBy: `${rowId}-title`, describedBy: `${rowId}-description` }
  return (
    <div className={css.row} data-disabled={disabled || undefined}>
      <div className={css.rowCopy}>
        <div id={a11y.labelledBy} className={css.rowTitle}>{title}</div>
        <div id={a11y.describedBy} className={css.rowDescription}>{description}</div>
      </div>
      <div className={css.rowControl}>{children(a11y)}</div>
    </div>
  )
}

function Group({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className={css.group}>
      <h3 className={css.groupTitle}>{title}</h3>
      <div className={css.card}>{children}</div>
    </section>
  )
}

function DestinationRows({ settings, disabled, save, t }: {
  settings: BrowserDestinations
  disabled: boolean
  save: (key: keyof BrowserDestinations, value: BrowserDestination) => void
  t: BrowserSectionProps['t']
}) {
  const choices: readonly Choice<BrowserDestination>[] = [
    { value: 'hydra', label: 'Hydra harness' },
    { value: 'system', label: t('browser.systemBrowser') },
  ]
  return <>
    {([
      ['webDestination', 'browser.webDestination', 'browser.destinationDescription'],
      ['localDestination', 'browser.localDestination', 'browser.localDestinationDescription'],
    ] as const).map(([field, title, description]) => (
      <Row key={field} title={t(title)} description={t(description)} disabled={disabled}>
        {a11y => <SelectControl value={settings[field]} choices={choices} disabled={disabled}
          onChange={(value) => { save(field, value) }} a11y={a11y} />}
      </Row>
    ))}
  </>
}

function ClearDataRows({ t, unavailable, busy, savedOnly = false, scopes, clear }: {
  t: BrowserSectionProps['t']
  unavailable: boolean
  busy: boolean
  savedOnly?: boolean
  scopes?: readonly BrowserClearDataScope[]
  clear: (scope: BrowserClearDataScope) => Promise<boolean>
}) {
  const [open, setOpen] = useState(false)
  const [acknowledged, setAcknowledged] = useState(false)
  const [scope, setScope] = useState<BrowserClearDataScope>(scopes?.[0] ?? 'all')
  const allChoices: readonly Choice<BrowserClearDataScope>[] = [
    { value: 'all', label: t(savedOnly ? 'browser.clearAllSavedData' : 'browser.clearAllData') },
    { value: 'history', label: t(savedOnly ? 'browser.clearSavedHistoryOnly' : 'browser.clearHistoryOnly') },
    { value: 'site-data', label: t('browser.clearSiteDataOnly') },
    { value: 'cache', label: t('browser.clearCacheOnly') },
    { value: 'downloads', label: t('browser.clearDownloadsOnly') },
  ]
  const choices = scopes === undefined ? allChoices : allChoices.filter(choice => scopes.includes(choice.value))
  const selected = choices.find(choice => choice.value === scope)?.label ?? scope
  const close = () => { setOpen(false); setAcknowledged(false) }
  const disabled = unavailable || busy
  return <>
    <Row title={t('browser.clearScope')} description={t('browser.clearScopeDescription')} disabled={unavailable}>
      {a11y => <SelectControl value={scope} choices={choices} disabled={disabled} onChange={setScope} a11y={a11y} />}
    </Row>
    <Row title={t('browser.browsingData')}
      description={t(savedOnly ? 'browser.nativeBrowsingDataDescription' : 'browser.browsingDataDescription')} disabled={unavailable}>
      {a11y => <Action label={t('browser.clearData')} a11y={a11y} disabled={disabled} onClick={() => { setOpen(true) }} />}
    </Row>
    <RiskConfirmation
      open={open}
      title={t('browser.clearTitle')}
      description={`${t('browser.clearWarning')} ${t('browser.clearSelection')}: ${selected}.`}
      acknowledgeLabel={t('browser.clearAcknowledge')}
      cancelLabel={t('browser.cancel')}
      confirmLabel={t('browser.clearData')}
      acknowledged={acknowledged}
      disabled={disabled}
      onAcknowledgedChange={setAcknowledged}
      onCancel={() => { if (!busy) close() }}
      onConfirm={() => { void clear(scope).then((cleared) => { if (cleared) close() }) }}
    />
  </>
}

/** Agent control is exposed by the Host connected to a session-aware Browser. */
export type NativeBrowserSettings = NativeBrowserPreferences
  & Partial<Pick<BrowserSettings, 'controlEnabled' | 'annotationScreenshots' | 'historyAccessPolicy'>>
  & { nativeCdpDiagnostics?: boolean }

/** Host settings and optional profile managers for the native Browser. */
export interface NativeBrowserSettingsInjected {
  agentControl: boolean
  /** Whether the session-owned native connection supports approved Agent file selection. */
  uploadsAvailable?: boolean
  /** Whether the native Browser can read approved CDP metrics. */
  cdpDiagnosticsAvailable?: boolean
  sites?: NativeSiteSettingsApi
  autofill?: BrowserAutofillManagement
  data?: NativeBrowserApi['data']
  annotationsAvailable: boolean
  downloadManagement?: NonNullable<NativeBrowserApi['downloadManagement']>
  history?: {
    visits(): Promise<BrowserHistoryEntry[]>
    openVisit(id: string): Promise<void>
    removeVisit(id: string): Promise<void>
    clearVisits(): Promise<void>
  }
  management?: Pick<Extract<NativeBrowserApi, { basicNavigation?: false }>,
    'clearData' | 'visits' | 'openVisit' | 'removeVisit' | 'clearVisits' | 'downloads'
    | 'removeDownload' | 'openDownload' | 'revealDownload' | 'clearDownloads' | 'pickDownloadDirectory'>
  save<K extends keyof NativeBrowserSettings>(key: K, value: NativeBrowserSettings[K]): Promise<void>
  hooks: { snapshot: HostObservable<SettingsScopeSnapshot<NativeBrowserSettings>> }
}

/** Render the settings available to the Rust Browser and the shared Browser contributions. */
export function NativeBrowserSettingsSection({
  useSnapshot, save, agentControl, uploadsAvailable, cdpDiagnosticsAvailable, annotationsAvailable,
  data, management, history, sites, autofill, downloadManagement, t, renderSlot,
}: PropsRuntime<'settings.section'>
  & PropsRenderSlots<'settings.browser.item'> & PropsLocale<'settings.browser'> & InjectFace<NativeBrowserSettingsInjected>) {
  const snapshot = useSnapshot(value => value)
  const settings = snapshot.value ?? DEFAULT_SETTINGS
  const permissions = settings.browserPermissions ?? {
    browsing: settings.navigationPolicy, downloads: settings.downloadPolicy, uploads: settings.uploadPolicy,
  }
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string>()
  const unavailable = snapshot.status !== 'ready' || !snapshot.writable
  const applyChange = async (change: () => Promise<void>) => {
    setBusy(true)
    setError(undefined)
    try { await change(); return true }
    catch (reason: unknown) { setError(String(reason)); return false }
    finally { setBusy(false) }
  }
  const disabled = unavailable || busy
  const downloads = downloadManagement ?? management
  const revealDownload = downloads?.revealDownload
  const transferPolicies: readonly Choice<BrowserPolicy>[] = [
    { value: 'ask', label: t('browser.requiresApproval') },
    { value: 'allow', label: t('browser.alwaysAllow') },
    { value: 'block', label: t('browser.block') },
  ]
  const screenshotChoices: readonly Choice<BrowserAnnotationScreenshots>[] = [
    { value: 'include', label: t('browser.alwaysInclude') },
    { value: 'ask', label: t('browser.askEachTime') },
    { value: 'never', label: t('browser.neverInclude') },
  ]
  const historyPolicies: readonly Choice<BrowserPolicy>[] = policyValues.map(value => ({
    value, label: value === 'allow' ? t('browser.alwaysAllow')
      : value === 'ask' ? t('browser.alwaysAsk') : t('browser.neverAllow'),
  }))
  const changePolicy = (kind: keyof typeof permissions, value: BrowserPolicy) => {
    void applyChange(() => save('browserPermissions', { ...permissions, [kind]: value }))
  }
  return <section className={css.section} aria-labelledby="settings-browser-title" aria-busy={busy}>
    <h2 id="settings-browser-title" className={css.title}>{t('browser.title')}</h2>
    {snapshot.status === 'unavailable' && <p className={css.unavailable} role="status">{t('browser.unavailable')}</p>}
    {error !== undefined && <p className={css.error} role="alert">{error}</p>}
    {agentControl && <Group title={t('browser.globalPermissions')}>
      <Row title={t('browser.agentControl')} description={t('browser.controlDescription')} disabled={disabled}>
        {a11y => <Toggle checked={settings.controlEnabled ?? DEFAULT_SETTINGS.controlEnabled} disabled={disabled} a11y={a11y}
          onChange={(value) => { void applyChange(() => save('controlEnabled', value)) }} />}
      </Row>
      <Row title={t('browser.browsing')} description={t('browser.browsingDescription')} disabled={disabled}>
        {a11y => <SelectControl value={permissions.browsing} choices={transferPolicies} disabled={disabled}
          a11y={a11y} onChange={(value) => { changePolicy('browsing', value) }} />}
      </Row>
      {uploadsAvailable === true && <Row title={t('browser.uploads')} description={t('browser.uploadPolicyDescription')} disabled={disabled}>
        {a11y => <SelectControl value={permissions.uploads} choices={transferPolicies} disabled={disabled}
          a11y={a11y} onChange={(value) => { changePolicy('uploads', value) }} />}
      </Row>}
    </Group>}
    <Group title={t('browser.general')}>
      <DestinationRows settings={settings} disabled={disabled}
        save={(field, value) => { void applyChange(() => save(field, value)) }} t={t} />
      {data !== undefined && management === undefined && <ClearDataRows
        t={t} unavailable={unavailable} busy={busy} savedOnly scopes={data.scopes}
        clear={scope => applyChange(() => data.clear(scope))} />}
      {annotationsAvailable && <Row
        title={t('browser.annotationScreenshots')} description={t('browser.annotationDescription')} disabled={disabled}>
        {a11y => <SelectControl value={settings.annotationScreenshots ?? DEFAULT_SETTINGS.annotationScreenshots}
          choices={screenshotChoices} disabled={disabled} a11y={a11y}
          onChange={(value) => { void applyChange(() => save('annotationScreenshots', value)) }} />}
      </Row>}
      {history !== undefined && management === undefined && <HistoryManagerRow kind="visits" t={t}
        disabled={disabled} list={() => history.visits()} openEntry={entry => history.openVisit(entry.id)}
        remove={id => history.removeVisit(id)} clear={() => history.clearVisits()} />}
      {history !== undefined && agentControl && <Row
        title={t('browser.historyAccess')} description={t('browser.historyDescription')} disabled={disabled}>
        {a11y => <SelectControl value={settings.historyAccessPolicy ?? DEFAULT_SETTINGS.historyAccessPolicy}
          choices={historyPolicies} disabled={disabled} a11y={a11y}
          onChange={(value) => { void applyChange(() => save('historyAccessPolicy', value)) }} />}
      </Row>}
      {management !== undefined && <>
        <ClearDataRows t={t} unavailable={unavailable} busy={busy} savedOnly
          clear={scope => applyChange(() => management.clearData(scope))} />
        <HistoryManagerRow kind="visits" t={t} disabled={disabled} list={management.visits}
          openEntry={entry => management.openVisit(entry.id)} remove={management.removeVisit} clear={management.clearVisits} />
        <Row title={t('browser.uploadPolicy')} description={t('browser.filePickerPolicyDescription')} disabled={disabled}>
          {a11y => <SelectControl value={permissions.uploads} choices={transferPolicies}
            disabled={disabled} a11y={a11y} onChange={(value) => { changePolicy('uploads', value) }} />}
        </Row>
      </>}
    </Group>
    {downloads !== undefined && <Group title={t('browser.downloads')}>
      <Row title={t('browser.downloadPolicy')} description={t('browser.downloadPolicyDescription')} disabled={disabled}>
        {a11y => <SelectControl value={permissions.downloads} choices={transferPolicies}
          disabled={disabled} a11y={a11y} onChange={(value) => { changePolicy('downloads', value) }} />}
      </Row>
      <Row title={t('browser.location')} description={settings.downloadDirectory || t('browser.locationDescription')} disabled={disabled}>
        {a11y => <Action label={t('browser.change')} a11y={a11y} disabled={disabled} onClick={() => {
          void applyChange(async () => {
            const path = await downloads.pickDownloadDirectory()
            if (path !== null) await save('downloadDirectory', path)
          })
        }} />}
      </Row>
      <Row title={t('browser.askWhereToSave')} description={t('browser.askWhereToSaveDescription')} disabled={disabled}>
        {a11y => <Toggle checked={settings.askWhereToSave} disabled={disabled} a11y={a11y}
          onChange={(value) => { void applyChange(() => save('askWhereToSave', value)) }} />}
      </Row>
      <HistoryManagerRow kind="downloads" t={t} disabled={disabled} list={downloads.downloads}
        revealEntry={revealDownload === undefined ? undefined : entry => revealDownload(entry.id)}
        openEntry={entry => downloads.openDownload(entry.id)} remove={downloads.removeDownload} clear={downloads.clearDownloads} />
    </Group>}
    {sites !== undefined && <NativeSiteSettings api={sites} disabled={disabled} t={t} />}
    {autofill !== undefined && <AutofillManagers {...autofill} unavailable={unavailable} t={t} />}
    {agentControl && cdpDiagnosticsAvailable === true && <Group title={t('browser.developerMode')}>
      <Row title={t('browser.cdpDiagnostics')} description={t('browser.cdpDiagnosticsDescription')} disabled={disabled}>
        {a11y => <Toggle checked={snapshot.value?.nativeCdpDiagnostics === true} disabled={disabled} a11y={a11y}
          onChange={(value) => { void applyChange(() => save('nativeCdpDiagnostics', value)) }} />}
      </Row>
    </Group>}
    <div className={css.browserItems} role="list">{renderSlot('settings.browser.item', {})}</div>
  </section>
}

function HistoryManagerRow<Entry extends BrowserDownloadEntry | BrowserHistoryEntry>({
  t, disabled, kind, list, remove, openEntry, revealEntry, clear,
}: {
  t: BrowserSectionProps['t']
  disabled: boolean
  kind: 'downloads' | 'visits'
  list: () => Promise<Entry[]>
  remove: (id: string) => Promise<void>
  openEntry?: ((entry: Entry) => Promise<void>) | undefined
  revealEntry?: ((entry: Entry) => Promise<void>) | undefined
  clear?: (() => Promise<void>) | undefined
}) {
  const downloadHistory = kind === 'downloads'
  const title = t(downloadHistory ? 'browser.downloadHistory' : 'browser.browsingHistory')
  const description = t(downloadHistory ? 'browser.downloadHistoryDescription' : 'browser.browsingHistoryDescription')
  const clearLabel = t(downloadHistory ? 'browser.clearDownloads' : 'browser.clearVisits')
  const [open, setOpen] = useState(false)
  const [busy, setBusy] = useState(false)
  const [clearOpen, setClearOpen] = useState(false)
  const [acknowledged, setAcknowledged] = useState(false)
  const [searchQuery, setSearchQuery] = useState('')
  const [historyState, setHistoryState] = useState<CollectionState<Entry>>({ status: 'idle', entries: [] })

  const report = (reason: unknown) => {
    setHistoryState(current => ({ status: 'error', entries: current.entries, error: String(reason) }))
  }
  const load = async () => {
    setHistoryState(current => ({ status: 'loading', entries: current.entries }))
    try {
      setHistoryState({ status: 'ready', entries: await list() })
    } catch (reason: unknown) {
      report(reason)
    }
  }
  const change = async (
    action: () => Promise<void>,
    update?: (entries: readonly Entry[]) => readonly Entry[],
  ) => {
    setBusy(true)
    try {
      await action()
      if (update !== undefined) setHistoryState(current => ({ status: 'ready', entries: update(current.entries) }))
    } catch (reason: unknown) {
      report(reason)
    } finally {
      setBusy(false)
    }
  }
  const closeClear = () => { setClearOpen(false); setAcknowledged(false) }
  const query = searchQuery.trim().toLocaleLowerCase()
  const matches = historyState.entries.filter((entry) => {
    const text = 'filename' in entry ? [entry.filename, entry.url, entry.path] : [entry.title, entry.url]
    return text.join('\n').toLocaleLowerCase().includes(query)
  })

  return <>
    <Row title={title} description={description} disabled={disabled}>
      {a11y => <Action label={t('browser.manage')} a11y={a11y} disabled={disabled}
        onClick={() => { setOpen(true); void load() }} />}
    </Row>
    <Modal
      open={open}
      onClose={() => { setOpen(false) }}
      title={title}
      closeLabel={t('browser.close')}
      className={css.managerDialog ?? ''}
      contentClassName={css.managerContent ?? ''}
    >
      <label className={css.search}>
        <span>{t(downloadHistory ? 'browser.searchDownloads' : 'browser.searchHistory')}</span>
        <input data-hydra-control="field"
          type="search"
          value={searchQuery}
          onChange={(event) => { setSearchQuery(event.currentTarget.value) }}
        />
      </label>
      {clear !== undefined && historyState.status === 'ready' && historyState.entries.length > 0 && (
        <div className={css.managerHeading}>
          <Action label={clearLabel} disabled={busy} onClick={() => { setClearOpen(true) }} />
        </div>
      )}
      {historyState.status === 'loading' && <p className={css.managerStatus}>{t('browser.loading')}</p>}
      {historyState.status === 'error' ? (
        <div className={css.managerError}>
          <p role="alert">{historyState.error}</p>
          <button type="button" onClick={() => { void load() }}>{t('browser.retry')}</button>
        </div>
      ) : null}
      {historyState.status === 'ready' && matches.length === 0
        ? <p className={css.managerStatus}>{t(downloadHistory ? 'browser.noDownloads' : 'browser.noHistory')}</p>
        : null}
      {historyState.status === 'ready' && matches.length > 0 ? (
        <ul className={css.managerList}>
          {matches.map((item) => {
            const entry: BrowserDownloadEntry | BrowserHistoryEntry = item
            const download = 'filename' in entry ? entry : undefined
            const label = 'filename' in entry ? entry.filename : (entry.title || entry.url)
            const date = 'startedAt' in entry ? (entry.endedAt ?? entry.startedAt) : entry.visitedAt
            return (
              <li key={entry.id}>
                <div className={css.managerCopy}>
                  <strong>{label}</strong>
                  <span>{download === undefined ? entry.url : download.path}</span>
                  {download !== undefined && <span>{download.state}</span>}
                  <time dateTime={date}>{date}</time>
                </div>
                <div className={css.listActions}>
                  {revealEntry !== undefined && download?.state === 'completed' && download.path.length > 0 && (
                    <button type="button" disabled={busy || disabled} aria-label={`${t('browser.showInFolder')} ${label}`}
                      onClick={() => { void change(() => revealEntry(item)) }}
                    >{t('browser.showInFolder')}</button>
                  )}
                  {openEntry !== undefined && (download === undefined || download.path.length > 0) && (
                    <button type="button" disabled={busy} aria-label={`${t('browser.open')} ${label}`}
                      onClick={() => {
                        void change(async () => {
                          await openEntry(item)
                          if (!downloadHistory) setOpen(false)
                        })
                      }}>{t('browser.open')}</button>
                  )}
                  <button type="button" disabled={busy} aria-label={`${t('browser.remove')} ${label}`}
                    onClick={() => { void change(() => remove(entry.id), entries => entries.filter(item => item.id !== entry.id)) }}
                  >{t('browser.remove')}</button>
                </div>
              </li>
            )
          })}
        </ul>
      ) : null}
    </Modal>
    {clear !== undefined && (
      <RiskConfirmation
        open={clearOpen}
        title={clearLabel}
        description={t(downloadHistory ? 'browser.clearDownloadsPrompt' : 'browser.clearVisitsPrompt')}
        acknowledgeLabel={t('browser.clearAcknowledge')}
        cancelLabel={t('browser.cancel')}
        confirmLabel={clearLabel}
        acknowledged={acknowledged}
        disabled={busy}
        onAcknowledgedChange={setAcknowledged}
        onCancel={() => { if (!busy) closeClear() }}
        onConfirm={() => { void change(clear, () => []).then(closeClear) }}
      />
    )}
  </>
}

function Action({ label, a11y, disabled = false, busy = false, onClick }: {
  label: string
  a11y?: ControlA11y
  disabled?: boolean
  busy?: boolean
  onClick?: () => void
}) {
  const labelId = useId()
  return (
    <button
      type="button"
      className={css.action}
      aria-labelledby={a11y === undefined ? undefined : `${a11y.labelledBy} ${labelId}`}
      aria-describedby={a11y?.describedBy}
      aria-busy={busy || undefined}
      disabled={disabled}
      onClick={onClick}
    >
      <span id={labelId}>{label}</span>
    </button>
  )
}

function SiteRows({
  entries, disabled, editLabel, removeLabel, emptyLabel, accessLabel, mediaLabel, allowLabel, blockLabel,
  onEdit, onRemove,
}: {
  entries: readonly BrowserSitePermission[]
  disabled: boolean
  editLabel: string
  removeLabel: string
  emptyLabel: string
  accessLabel: string
  mediaLabel: string
  allowLabel: string
  blockLabel: string
  onEdit: (site: BrowserSitePermission) => void
  onRemove: (origin: string) => void
}) {
  if (entries.length === 0) return <div className={css.emptySite}>{emptyLabel}</div>
  return (
    <ul className={css.siteList}>
      {entries.map(site => (
        <li className={css.siteRow} key={site.origin}>
          <div className={css.siteCopy}>
            <strong>{site.origin}</strong>
            <span>
              {`${accessLabel}: ${site.access === 'allow' ? allowLabel : blockLabel} · ${mediaLabel}: ${site.media === 'allow' ? allowLabel : blockLabel}`}
            </span>
          </div>
          <div className={css.listActions}>
            <button type="button" disabled={disabled} onClick={() => { onEdit(site) }}>
              {editLabel}
            </button>
            <button
              type="button"
              disabled={disabled}
              aria-label={`${removeLabel} ${site.origin}`}
              onClick={() => { onRemove(site.origin) }}
            >
              {removeLabel}
            </button>
          </div>
        </li>
      ))}
    </ul>
  )
}

const policyValues = ['allow', 'ask', 'block'] as const satisfies readonly BrowserPolicy[]

/** Render the Browser page shown only by the desktop shell. */
export function BrowserSection({
  renderSlot, setSetting, configureNative, pickDownloadDirectory, clearData,
  openUrl,
  history: listHistory, removeHistory, downloads: listDownloads, removeDownload, openDownload,
  sites: listSites, setSite, removeSite, autofillStatus, logins, saveLogin, removeLogin,
  contacts, getContact, saveContact, removeContact, useSnapshot, t,
}: BrowserSectionProps) {
  const snapshot = useSnapshot(value => value)
  const settings = useMemo(
    () => ({ ...DEFAULT_SETTINGS, ...(snapshot.value ?? {}) }),
    [snapshot.value],
  )
  const [error, setError] = useState<string | undefined>()
  const [pending, setPending] = useState<string | undefined>()
  const [fullCdpAccessAllowed, setFullCdpAccessAllowed] = useState<boolean | undefined>()
  const [manager, setManager] = useState<'sites' | undefined>()
  const [siteState, setSiteState] = useState<CollectionState<BrowserSitePermission>>({
    status: 'idle', entries: [],
  })
  const [siteDraft, setSiteDraft] = useState<SiteDraft | undefined>()
  const [siteDraftError, setSiteDraftError] = useState<string | undefined>()
  const [siteFeedback, setSiteFeedback] = useState<string | undefined>()

  const unavailable = snapshot.status !== 'ready' || !snapshot.writable
  const busy = pending !== undefined
  const permissionId = useId()
  const permissions = settings.browserPermissions ?? {
    browsing: settings.navigationPolicy, downloads: settings.downloadPolicy, uploads: settings.uploadPolicy,
  }
  const permissionChoices: readonly Choice<BrowserPolicy>[] = [
    { value: 'ask', label: t('browser.requiresApproval') },
    { value: 'allow', label: t('browser.alwaysAllow') },
    { value: 'block', label: t('browser.block') },
  ]

  const actionChoices = useMemo<readonly Choice<BrowserPolicy>[]>(() => policyValues.map(value => ({
    value,
    label: value === 'allow' ? t('browser.alwaysAllow')
      : value === 'ask' ? t('browser.alwaysAsk') : t('browser.neverAllow'),
  })), [t])
  const screenshotChoices = useMemo<readonly Choice<BrowserAnnotationScreenshots>[]>(() => [
    { value: 'include', label: t('browser.alwaysInclude') },
    { value: 'ask', label: t('browser.askEachTime') },
    { value: 'never', label: t('browser.neverInclude') },
  ], [t])
  const loadSites = useCallback(async (): Promise<readonly BrowserSitePermission[] | undefined> => {
    setSiteState(current => ({ status: 'loading', entries: current.entries }))
    try {
      const entries = await listSites()
      setSiteState({ status: 'ready', entries })
      return entries
    } catch (reason) {
      setSiteState(current => ({ status: 'error', entries: current.entries, error: String(reason) }))
      return undefined
    }
  }, [listSites])


  useEffect(() => {
    if (snapshot.status !== 'ready') return
    let current = true
    setFullCdpAccessAllowed(undefined)
    void configureNative(nativeSettings(settings)).then((capabilities) => {
      if (current) setFullCdpAccessAllowed(capabilities.fullCdpAccessAllowed)
    }).catch((reason: unknown) => {
      if (current) {
        setFullCdpAccessAllowed(false)
        setError(String(reason))
      }
    })
    return () => { current = false }
  }, [
    configureNative, snapshot.status, settings.annotationScreenshots, settings.askWhereToSave,
    settings.downloadDirectory, settings.downloadPolicy, settings.fullCdpAccess,
    settings.localDestination, settings.navigationPolicy, settings.uploadPolicy, settings.webDestination, settings.browserPermissions,
  ])

  useEffect(() => {
    if (snapshot.status === 'ready') void loadSites()
  }, [loadSites, snapshot.status])


  const saveSetting = useCallback(async <K extends keyof BrowserSettings,>(
    key: K,
    value: BrowserSettings[K],
  ) => {
    setPending(key)
    setError(undefined)
    try {
      await setSetting(key, value)
    } catch (reason) {
      setError(String(reason))
    } finally {
      setPending(undefined)
    }
  }, [setSetting])

  const chooseDownloadDirectory = useCallback(async () => {
    setPending('downloadDirectory')
    setError(undefined)
    try {
      const path = await pickDownloadDirectory()
      if (path === null) return
      await setSetting('downloadDirectory', path)
    } catch (reason) {
      setError(String(reason))
    } finally {
      setPending(undefined)
    }
  }, [pickDownloadDirectory, setSetting])

  const changeFullCdpAccess = useCallback(async (next: boolean) => {
    if (!next) {
      await saveSetting('fullCdpAccess', false)
      return
    }
    if (fullCdpAccessAllowed !== true) return
    setPending('fullCdpAccess')
    setError(undefined)
    try {
      if (await window.hydraDesktop?.browser.confirmFullCdpAccess?.() === true) {
        await setSetting('fullCdpAccess', true)
      }
    } catch (reason) {
      setError(String(reason))
    } finally {
      setPending(undefined)
    }
  }, [fullCdpAccessAllowed, saveSetting, setSetting])

  const confirmClearData = async (scope: BrowserClearDataScope) => {
    setPending('clearData')
    setError(undefined)
    try {
      await clearData(scope)
      return true
    } catch (reason) {
      setError(String(reason))
      return false
    } finally {
      setPending(undefined)
    }
  }

  const openSiteEditor = useCallback((site?: BrowserSitePermission) => {
    setManager(undefined)
    setSiteDraftError(undefined)
    setSiteDraft(site === undefined
      ? { mode: 'add', origin: '', access: 'block', media: 'block' }
      : { mode: 'edit', origin: site.origin, access: site.access, media: site.media })
  }, [])

  const saveSite = useCallback(async (event: FormEvent) => {
    event.preventDefault()
    if (siteDraft === undefined) return
    setPending('site')
    setSiteDraftError(undefined)
    try {
      await setSite({
        origin: siteDraft.origin.trim(), access: siteDraft.access, media: siteDraft.media,
      })
      await loadSites()
      setSiteDraft(undefined)
      setSiteFeedback(t('browser.siteSaved'))
    } catch (reason) {
      setSiteDraftError(String(reason))
    } finally {
      setPending(undefined)
    }
  }, [loadSites, setSite, siteDraft, t])

  const deleteSite = useCallback(async (origin: string) => {
    setPending(`site:${origin}`)
    setSiteFeedback(undefined)
    try {
      await removeSite(origin)
      await loadSites()
    } catch (reason) {
      setSiteState(current => ({ status: 'error', entries: current.entries, error: String(reason) }))
    } finally {
      setPending(undefined)
    }
  }, [loadSites, removeSite])


  return (
    <section className={css.section} aria-labelledby="settings-browser-title" aria-busy={busy}>
      <header className={css.intro}>
        <h2 id="settings-browser-title" className={css.title}>{t('browser.title')}</h2>
        <p className={css.description}>{t('browser.description')}</p>
      </header>

      <div className={css.card}>
        <Row title={t('browser.control')} description={t('browser.controlDescription')} disabled={unavailable}>
          {a11y => (
            <Toggle
              checked={settings.controlEnabled}
              disabled={unavailable || busy}
              onChange={(next) => { void saveSetting('controlEnabled', next) }}
              a11y={a11y}
            />
          )}
        </Row>
      </div>

      {snapshot.status === 'unavailable' && <p className={css.unavailable} role="status">{t('browser.unavailable')}</p>}
      {busy && <p className={css.unavailable} role="status">{t('browser.saving')}</p>}
      {error !== undefined && <p className={css.error} role="alert">{error}</p>}

      <section className={css.globalPermissions} aria-labelledby={`${permissionId}-title`}>
        <div className={css.intro}>
          <h3 className={css.groupTitle} id={`${permissionId}-title`}>{t('browser.globalPermissions')}</h3>
          <p className={css.description} id={`${permissionId}-description`}>{t('browser.globalPermissionsDescription')}</p>
        </div>
        <div className={css.permissionsGrid}>
          {(['browsing', 'downloads', 'uploads'] as const).map(capability => (
            <div className={css.permissionItem} key={capability}>
              <span id={`${permissionId}-${capability}`} className={css.rowTitle}>{t(`browser.${capability}`)}</span>
              <SelectControl
                value={permissions[capability]}
                choices={permissionChoices}
                disabled={unavailable || busy}
                onChange={(value) => { void saveSetting('browserPermissions', { ...permissions, [capability]: value }) }}
                a11y={{ labelledBy: `${permissionId}-${capability}`, describedBy: `${permissionId}-description` }}
              />
            </div>
          ))}
        </div>
      </section>

      <div className={css.browserItems} role="list">
        {renderSlot('settings.browser.item', {})}
      </div>

      <Group title={t('browser.general')}>
        <DestinationRows settings={settings} disabled={unavailable || busy}
          save={(field, value) => { void saveSetting(field, value) }} t={t} />
        <ClearDataRows t={t} unavailable={unavailable} busy={busy} clear={confirmClearData} />
        <HistoryManagerRow kind="visits" t={t} disabled={unavailable || busy} list={listHistory}
          remove={removeHistory} openEntry={openUrl === undefined ? undefined : entry => openUrl(entry.url)} />
        <Row title={t('browser.annotationScreenshots')} description={t('browser.annotationDescription')} disabled={unavailable}>
          {a11y => (
            <SelectControl
              value={settings.annotationScreenshots}
              choices={screenshotChoices}
              disabled={unavailable || busy}
              onChange={(value) => { void saveSetting('annotationScreenshots', value) }}
              a11y={a11y}
            />
          )}
        </Row>
      </Group>

      <AutofillManagers unavailable={unavailable} t={t} autofillStatus={autofillStatus}
        logins={logins} saveLogin={saveLogin} removeLogin={removeLogin}
        contacts={contacts} getContact={getContact} saveContact={saveContact} removeContact={removeContact} />

      <Group title={t('browser.downloads')}>
        <Row
          title={t('browser.location')}
          description={settings.downloadDirectory || t('browser.locationDescription')}
          disabled={unavailable}
        >
          {a11y => (
            <Action
              label={t('browser.change')}
              a11y={a11y}
              disabled={unavailable || busy}
              busy={pending === 'downloadDirectory'}
              onClick={() => { void chooseDownloadDirectory() }}
            />
          )}
        </Row>
        <Row title={t('browser.askWhereToSave')} description={t('browser.askWhereToSaveDescription')} disabled={unavailable}>
          {a11y => (
            <Toggle
              checked={settings.askWhereToSave}
              disabled={unavailable || busy}
              onChange={(next) => { void saveSetting('askWhereToSave', next) }}
              a11y={a11y}
            />
          )}
        </Row>
        <HistoryManagerRow kind="downloads" t={t} disabled={unavailable || busy}
          list={listDownloads} remove={removeDownload}
          openEntry={openDownload === undefined ? undefined : entry => openDownload(entry.id)} />
      </Group>

      <div className={css.card}>
        <Row title={t('browser.siteSettings')} description={t('browser.siteSettingsDescription')} disabled={unavailable}>
          {a11y => (
            <Action
              label={t('browser.manage')}
              a11y={a11y}
              disabled={unavailable || busy}
              onClick={() => { setManager('sites'); void loadSites() }}
            />
          )}
        </Row>
        <Row title={t('browser.historyAccess')} description={t('browser.historyDescription')} disabled={unavailable}>
          {a11y => (
            <SelectControl
              value={settings.historyAccessPolicy}
              choices={actionChoices}
              disabled={unavailable || busy}
              onChange={(value) => { void saveSetting('historyAccessPolicy', value) }}
              a11y={a11y}
            />
          )}
        </Row>
      </div>

      <section className={css.sitePermissions}>
        <div className={css.siteHeading}>
          <div>
            <h3 className={css.groupTitle}>{t('browser.sitePermissions')}</h3>
            <p className={css.siteDescription}>{t('browser.sitePermissionsDescription')}</p>
          </div>
          <Action
            label={`+ ${t('browser.add')}`}
            disabled={unavailable || busy}
            onClick={() => { openSiteEditor() }}
          />
        </div>
        {siteFeedback !== undefined && <p className={css.feedback} role="status">{siteFeedback}</p>}
        {siteState.status === 'idle' || siteState.status === 'loading'
          ? <p className={css.managerStatus}>{t('browser.loading')}</p>
          : null}
        {siteState.status === 'error' ? (
          <div className={css.managerError}>
            <p role="alert">{siteState.error}</p>
            <button type="button" onClick={() => { void loadSites() }}>{t('browser.retry')}</button>
          </div>
        ) : null}
        {siteState.status === 'ready' ? (
          <SiteRows
            entries={siteState.entries}
            disabled={unavailable || busy}
            editLabel={t('browser.edit')}
            removeLabel={t('browser.remove')}
            emptyLabel={t('browser.noSiteOverrides')}
            accessLabel={t('browser.siteAccess')}
            mediaLabel={t('browser.siteMedia')}
            allowLabel={t('browser.allow')}
            blockLabel={t('browser.block')}
            onEdit={openSiteEditor}
            onRemove={(origin) => { void deleteSite(origin) }}
          />
        ) : null}
      </section>

      <section className={css.developer}>
        <h3 className={css.groupTitle}>{t('browser.developerMode')}</h3>
        <div className={css.card}>
          <Row
            title={t('browser.fullCdp')}
            description={`${t('browser.fullCdpDescription')}${fullCdpAccessAllowed === false ? ` ${t('browser.fullCdpLocked')}` : ''}`}
            disabled={unavailable || fullCdpAccessAllowed !== true}
          >
            {a11y => (
              <Toggle
                checked={settings.fullCdpAccess}
                disabled={unavailable || busy || fullCdpAccessAllowed !== true}
                onChange={(next) => { void changeFullCdpAccess(next) }}
                a11y={a11y}
              />
            )}
          </Row>
        </div>
      </section>

      <Modal
        open={manager === 'sites'}
        onClose={() => { setManager(undefined) }}
        title={t('browser.siteSettings')}
        closeLabel={t('browser.close')}
        className={css.managerDialog ?? ''}
        contentClassName={css.managerContent ?? ''}
      >
        {/* jscpd:ignore-start -- inline and modal site managers intentionally mirror the same controls. */}
        <div className={css.managerHeading}>
          <p>{t('browser.sitePermissionsDescription')}</p>
          <Action label={`+ ${t('browser.add')}`} disabled={unavailable || busy} onClick={() => { openSiteEditor() }} />
        </div>
        {siteState.status === 'idle' || siteState.status === 'loading'
          ? <p className={css.managerStatus}>{t('browser.loading')}</p>
          : null}
        {siteState.status === 'error' ? (
          <div className={css.managerError}>
            <p role="alert">{siteState.error}</p>
            <button type="button" onClick={() => { void loadSites() }}>{t('browser.retry')}</button>
          </div>
        ) : null}
        {siteState.status === 'ready' ? (
          <SiteRows
            entries={siteState.entries}
            disabled={unavailable || busy}
            editLabel={t('browser.edit')}
            removeLabel={t('browser.remove')}
            emptyLabel={t('browser.noSiteOverrides')}
            accessLabel={t('browser.siteAccess')}
            mediaLabel={t('browser.siteMedia')}
            allowLabel={t('browser.allow')}
            blockLabel={t('browser.block')}
            onEdit={openSiteEditor}
            onRemove={(origin) => { void deleteSite(origin) }}
          />
        ) : null}
      </Modal>
      {/* jscpd:ignore-end */}

      <Modal
        open={siteDraft !== undefined}
        onClose={() => { if (!busy) setSiteDraft(undefined) }}
        title={t(siteDraft?.mode === 'edit' ? 'browser.editSite' : 'browser.addSite')}
        closeLabel={t('browser.close')}
        className={css.siteDialog ?? ''}
        footer={(
          <>
            <button type="button" className={css.action} disabled={busy} onClick={() => { setSiteDraft(undefined) }}>
              {t('browser.cancel')}
            </button>
            <button
              type="submit"
              form="browser-site-form"
              className={css.action}
              disabled={unavailable || busy || siteDraft?.origin.trim().length === 0}
            >
              {busy ? t('browser.saving') : t('browser.save')}
            </button>
          </>
        )}
      >
        <form id="browser-site-form" className={css.siteForm} onSubmit={(event) => { void saveSite(event) }}>
          <label>
            <span>{t('browser.siteOrigin')}</span>
            <input data-hydra-control="field"
              value={siteDraft?.origin ?? ''}
              disabled={unavailable || busy || siteDraft?.mode === 'edit'}
              placeholder="https://example.com"
              onChange={(event) => {
                const origin = event.currentTarget.value
                setSiteDraft(current => current === undefined ? current : { ...current, origin })
              }}
            />
          </label>
          <label>
            <span>{t('browser.siteAccess')}</span>
            <select data-hydra-control="field"
              value={siteDraft?.access ?? 'block'}
              disabled={unavailable || busy}
              onChange={(event) => {
                const access = event.currentTarget.value as BrowserSitePermission['access']
                setSiteDraft(current => current === undefined ? current : { ...current, access })
              }}
            >
              <option value="allow">{t('browser.allow')}</option>
              <option value="block">{t('browser.block')}</option>
            </select>
          </label>
          <label>
            <span>{t('browser.siteMedia')}</span>
            <select data-hydra-control="field"
              value={siteDraft?.media ?? 'block'}
              disabled={unavailable || busy}
              onChange={(event) => {
                const media = event.currentTarget.value as BrowserSitePermission['media']
                setSiteDraft(current => current === undefined ? current : { ...current, media })
              }}
            >
              <option value="allow">{t('browser.allow')}</option>
              <option value="block">{t('browser.block')}</option>
            </select>
          </label>
          {siteDraftError !== undefined && <p className={css.error} role="alert">{siteDraftError}</p>}
        </form>
      </Modal>
    </section>
  )
}

/** Management callbacks keep login reads free of stored passwords. */
export type BrowserAutofillManagement = Pick<BrowserSectionInjected,
  'autofillStatus' | 'logins' | 'saveLogin' | 'removeLogin'
  | 'contacts' | 'getContact' | 'saveContact' | 'removeContact'>

function AutofillManagers({
  unavailable, t, autofillStatus, logins: listLogins, saveLogin, removeLogin,
  contacts: listContacts, getContact, saveContact, removeContact,
}: BrowserAutofillManagement & { unavailable: boolean; t: BrowserSectionProps['t'] }) {
  const [pending, setPending] = useState<string | undefined>()
  const [manager, setManager] = useState<'logins' | 'contacts' | undefined>()
  const busy = pending !== undefined
  const [autofill, setAutofill] = useState<BrowserAutofillStatus>({ available: false })
  const [loginState, setLoginState] = useState<CollectionState<BrowserLoginMetadata>>({
    status: 'idle', entries: [],
  })
  const [contactState, setContactState] = useState<CollectionState<BrowserContactMetadata>>({
    status: 'idle', entries: [],
  })
  const [loginDraft, setLoginDraft] = useState<LoginDraft | undefined>()
  const [loginDraftError, setLoginDraftError] = useState<string | undefined>()
  const [contactDraft, setContactDraft] = useState<ContactDraft | undefined>()
  const [contactDraftError, setContactDraftError] = useState<string | undefined>()
  const autofillAvailable = typeof autofill.available === 'boolean' && autofill.available
  const autofillDescription = (description: string) => autofillAvailable
    ? description
    : `${description} ${autofill.reason ?? t('browser.autofillUnavailable')}`
  const loadLogins = useCallback(async () => {
    setLoginState(current => ({ status: 'loading', entries: current.entries }))
    try {
      setLoginState({ status: 'ready', entries: await listLogins() })
    } catch (reason) {
      setLoginState(current => ({ status: 'error', entries: current.entries, error: String(reason) }))
    }
  }, [listLogins])

  const loadContacts = useCallback(async () => {
    setContactState(current => ({ status: 'loading', entries: current.entries }))
    try {
      setContactState({ status: 'ready', entries: await listContacts() })
    } catch (reason) {
      setContactState(current => ({ status: 'error', entries: current.entries, error: String(reason) }))
    }
  }, [listContacts])
  useEffect(() => {
    if (unavailable) return
    let current = true
    void autofillStatus().then((status) => {
      if (current) setAutofill(status)
    }).catch(() => {
      if (current) setAutofill({ available: false })
    })
    return () => { current = false }
  }, [autofillStatus, unavailable])
  const openLoginEditor = useCallback((entry?: BrowserLoginMetadata) => {
    setManager(undefined)
    setLoginDraftError(undefined)
    setLoginDraft(entry === undefined
      ? { mode: 'add', origin: '', username: '', password: '' }
      : { mode: 'edit', id: entry.id, origin: entry.origin, username: entry.username, password: '' })
  }, [])

  const submitLogin = useCallback(async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    if (loginDraft === undefined) return
    const form = event.currentTarget
    setPending('login')
    setLoginDraftError(undefined)
    try {
      await saveLogin({
        ...(loginDraft.id === undefined ? {} : { id: loginDraft.id }),
        origin: loginDraft.origin.trim(),
        username: loginDraft.username,
        ...(loginDraft.password === '' ? {} : { password: loginDraft.password }),
      })
      const password = form.elements.namedItem('password')
      if (password instanceof HTMLInputElement) {
        password.value = ''
        password.defaultValue = ''
      }
      setLoginDraft(current => current === undefined ? current : { ...current, password: '' })
      setLoginDraft(undefined)
      await loadLogins()
      setManager('logins')
    } catch (reason) {
      const password = form.elements.namedItem('password')
      if (password instanceof HTMLInputElement) {
        password.value = ''
        password.defaultValue = ''
      }
      setLoginDraft(current => current === undefined ? current : { ...current, password: '' })
      setLoginDraftError(String(reason))
    } finally {
      setPending(undefined)
    }
  }, [loadLogins, loginDraft, saveLogin])

  const deleteLogin = useCallback(async (id: string) => {
    setPending(`login:${id}`)
    try {
      await removeLogin(id)
      await loadLogins()
    } catch (reason) {
      setLoginState(current => ({ status: 'error', entries: current.entries, error: String(reason) }))
    } finally {
      setPending(undefined)
    }
  }, [loadLogins, removeLogin])

  const openContactEditor = useCallback(async (entry?: BrowserContactMetadata) => {
    setManager(undefined)
    setContactDraftError(undefined)
    if (entry === undefined) {
      setContactDraft({ mode: 'add', label: '', fields: {} })
      return
    }
    setPending(`contact:${entry.id}`)
    try {
      const contact = await getContact(entry.id)
      if (contact === null) throw new Error('saved contact does not exist')
      setContactDraft({ mode: 'edit', id: contact.id, label: contact.label, fields: contact.fields })
    } catch (reason) {
      setContactState(current => ({ status: 'error', entries: current.entries, error: String(reason) }))
      setManager('contacts')
    } finally {
      setPending(undefined)
    }
  }, [getContact])

  const submitContact = useCallback(async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    if (contactDraft === undefined) return
    const fields = Object.fromEntries(contactFields
      .map(([key]) => [key, contactDraft.fields[key]?.trim()])
      .filter((entry): entry is [string, string] => entry[1] !== undefined && entry[1] !== '')) as BrowserContactFields
    setPending('contact')
    setContactDraftError(undefined)
    try {
      await saveContact({
        ...(contactDraft.id === undefined ? {} : { id: contactDraft.id }),
        label: contactDraft.label.trim(),
        fields,
      })
      setContactDraft(undefined)
      await loadContacts()
      setManager('contacts')
    } catch (reason) {
      setContactDraftError(String(reason))
    } finally {
      setPending(undefined)
    }
  }, [contactDraft, loadContacts, saveContact])

  const deleteContact = useCallback(async (id: string) => {
    setPending(`contact:${id}`)
    try {
      await removeContact(id)
      await loadContacts()
    } catch (reason) {
      setContactState(current => ({ status: 'error', entries: current.entries, error: String(reason) }))
    } finally {
      setPending(undefined)
    }
  }, [loadContacts, removeContact])

  return <>
    <Group title={t('browser.autofillPasswords')}>
      <Row
        title={t('browser.passwordManager')}
        description={autofillDescription(t('browser.passwordManagerDescription'))}
        disabled={unavailable || !autofillAvailable}
      >
        {a11y => (
          <Action
            label={t('browser.manage')}
            a11y={a11y}
            disabled={unavailable || busy || !autofillAvailable}
            onClick={() => { setManager('logins'); void loadLogins() }}
          />
        )}
      </Row>
      <Row
        title={t('browser.contactInfo')}
        description={autofillDescription(t('browser.contactInfoDescription'))}
        disabled={unavailable || !autofillAvailable}
      >
        {a11y => (
          <Action
            label={t('browser.manage')}
            a11y={a11y}
            disabled={unavailable || busy || !autofillAvailable}
            onClick={() => { setManager('contacts'); void loadContacts() }}
          />
        )}
      </Row>
    </Group>

    <Modal
      open={manager === 'logins'}
      onClose={() => { setManager(undefined) }}
      title={t('browser.passwordManager')}
      closeLabel={t('browser.close')}
      className={css.managerDialog ?? ''}
      contentClassName={css.managerContent ?? ''}
    >
      <div className={css.managerHeading}>
        <p>{t('browser.passwordManagerDescription')}</p>
        <Action label={`+ ${t('browser.add')}`} disabled={busy} onClick={() => { openLoginEditor() }} />
      </div>
      {loginState.status === 'loading' && <p className={css.managerStatus}>{t('browser.loading')}</p>}
      {loginState.status === 'error' ? (
        <div className={css.managerError}>
          <p role="alert">{loginState.error}</p>
          <button type="button" onClick={() => { void loadLogins() }}>{t('browser.retry')}</button>
        </div>
      ) : null}
      {loginState.status === 'ready' && loginState.entries.length === 0
        ? <p className={css.managerStatus}>{t('browser.noLogins')}</p>
        : null}
      {loginState.status === 'ready' && loginState.entries.length > 0 ? (
        <ul className={css.managerList}>
          {loginState.entries.map(entry => (
            <li key={entry.id}>
              <div className={css.managerCopy}>
                <strong>{entry.origin}</strong>
                <span>{entry.username}</span>
              </div>
              <div className={css.listActions}>
                <button type="button" disabled={busy} onClick={() => { openLoginEditor(entry) }}>
                  {t('browser.edit')}
                </button>
                <button
                  type="button"
                  disabled={busy}
                  aria-label={`${t('browser.remove')} ${entry.origin} ${entry.username}`}
                  onClick={() => { void deleteLogin(entry.id) }}
                >
                  {t('browser.remove')}
                </button>
              </div>
            </li>
          ))}
        </ul>
      ) : null}
    </Modal>

    <Modal
      open={loginDraft !== undefined}
      onClose={() => { if (!busy) setLoginDraft(undefined) }}
      title={t(loginDraft?.mode === 'edit' ? 'browser.editLogin' : 'browser.addLogin')}
      closeLabel={t('browser.close')}
      className={css.siteDialog ?? ''}
      footer={(
        <>
          <button type="button" className={css.action} disabled={busy} onClick={() => { setLoginDraft(undefined) }}>
            {t('browser.cancel')}
          </button>
          <button
            type="submit"
            form="browser-login-form"
            className={css.action}
            disabled={busy || loginDraft?.origin.trim() === '' || (loginDraft?.mode === 'add' && loginDraft.password === '')}
          >
            {busy ? t('browser.saving') : t('browser.save')}
          </button>
        </>
      )}
    >
      <form id="browser-login-form" className={css.siteForm} onSubmit={(event) => { void submitLogin(event) }}>
        <label>
          <span>{t('browser.loginOrigin')}</span>
          <input data-hydra-control="field"
            type="url"
            value={loginDraft?.origin ?? ''}
            disabled={busy}
            placeholder="https://example.com"
            onChange={(event) => {
              const origin = event.currentTarget.value
              setLoginDraft(current => current === undefined ? current : { ...current, origin })
            }}
          />
        </label>
        <label>
          <span>{t('browser.loginUsername')}</span>
          <input data-hydra-control="field"
            value={loginDraft?.username ?? ''}
            disabled={busy}
            autoComplete="off"
            onChange={(event) => {
              const username = event.currentTarget.value
              setLoginDraft(current => current === undefined ? current : { ...current, username })
            }}
          />
        </label>
        <label>
          <span>{t('browser.loginPassword')}</span>
          <input data-hydra-control="field"
            name="password"
            type="password"
            value={loginDraft?.password ?? ''}
            disabled={busy}
            autoComplete="new-password"
            onChange={(event) => {
              const password = event.currentTarget.value
              setLoginDraft(current => current === undefined ? current : { ...current, password })
            }}
          />
        </label>
        {loginDraft?.mode === 'edit' && <p className={css.managerStatus}>{t('browser.passwordKeepExisting')}</p>}
        {loginDraftError !== undefined && <p className={css.error} role="alert">{loginDraftError}</p>}
      </form>
    </Modal>

    <Modal
      open={manager === 'contacts'}
      onClose={() => { setManager(undefined) }}
      title={t('browser.contactInfo')}
      closeLabel={t('browser.close')}
      className={css.managerDialog ?? ''}
      contentClassName={css.managerContent ?? ''}
    >
      <div className={css.managerHeading}>
        <p>{t('browser.contactInfoDescription')}</p>
        <Action label={`+ ${t('browser.add')}`} disabled={busy} onClick={() => { void openContactEditor() }} />
      </div>
      {contactState.status === 'loading' && <p className={css.managerStatus}>{t('browser.loading')}</p>}
      {contactState.status === 'error' ? (
        <div className={css.managerError}>
          <p role="alert">{contactState.error}</p>
          <button type="button" onClick={() => { void loadContacts() }}>{t('browser.retry')}</button>
        </div>
      ) : null}
      {contactState.status === 'ready' && contactState.entries.length === 0
        ? <p className={css.managerStatus}>{t('browser.noContacts')}</p>
        : null}
      {contactState.status === 'ready' && contactState.entries.length > 0 ? (
        <ul className={css.managerList}>
          {contactState.entries.map(entry => (
            <li key={entry.id}>
              <div className={css.managerCopy}><strong>{entry.label}</strong></div>
              <div className={css.listActions}>
                <button type="button" disabled={busy} onClick={() => { void openContactEditor(entry) }}>
                  {t('browser.edit')}
                </button>
                <button
                  type="button"
                  disabled={busy}
                  aria-label={`${t('browser.remove')} ${entry.label}`}
                  onClick={() => { void deleteContact(entry.id) }}
                >
                  {t('browser.remove')}
                </button>
              </div>
            </li>
          ))}
        </ul>
      ) : null}
    </Modal>

    <Modal
      open={contactDraft !== undefined}
      onClose={() => { if (!busy) setContactDraft(undefined) }}
      title={t(contactDraft?.mode === 'edit' ? 'browser.editContact' : 'browser.addContact')}
      closeLabel={t('browser.close')}
      className={css.contactDialog ?? ''}
      contentClassName={css.managerContent ?? ''}
      footer={(
        <>
          <button type="button" className={css.action} disabled={busy} onClick={() => { setContactDraft(undefined) }}>
            {t('browser.cancel')}
          </button>
          <button
            type="submit"
            form="browser-contact-form"
            className={css.action}
            disabled={busy || contactDraft?.label.trim() === ''
                || !contactFields.some(([field]) => {
                  const value = contactDraft?.fields[field]
                  return value !== undefined && value.trim() !== ''
                })}
          >
            {busy ? t('browser.saving') : t('browser.save')}
          </button>
        </>
      )}
    >
      <form id="browser-contact-form" className={css.contactForm} onSubmit={(event) => { void submitContact(event) }}>
        <label className={css.fullField}>
          <span>{t('browser.contactLabel')}</span>
          <input data-hydra-control="field"
            value={contactDraft?.label ?? ''}
            disabled={busy}
            onChange={(event) => {
              const label = event.currentTarget.value
              setContactDraft(current => current === undefined ? current : { ...current, label })
            }}
          />
        </label>
        {contactFields.map(([field, key]) => (
          <label key={field}>
            <span>{t(key)}</span>
            <input data-hydra-control="field"
              value={contactDraft?.fields[field] ?? ''}
              disabled={busy}
              maxLength={field === 'countryCode' ? 2 : undefined}
              onChange={(event) => {
                const value = event.currentTarget.value
                setContactDraft(current => current === undefined ? current : {
                  ...current, fields: { ...current.fields, [field]: value },
                })
              }}
            />
          </label>
        ))}
        {contactDraftError !== undefined && <p className={`${css.error} ${css.fullField}`} role="alert">{contactDraftError}</p>}
      </form>
    </Modal>

  </>
}
