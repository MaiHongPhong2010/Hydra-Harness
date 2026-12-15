/** Desktop tab host for workspace tools and per-workspace bottom terminals. */
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react'
import type { KeyboardEvent as ReactKeyboardEvent, ReactNode } from 'react'
import type { SessionId, WorkspaceId } from '@hydraharness/harness-client-runtime/client'
import type { PropsRenderSlots } from '@hydraharness/harness-client-ui-slots'
import {
  IconApiOutline14,
  IconChevronDownOutline14,
  IconChevronLeftOutline14,
  IconChevronRightOutline14,
  IconChevronUpOutline14,
  IconDotFill8,
  IconEllipsisOutline16,
  IconMinusOutline16,
  IconPlusOutline16,
  IconRefreshOutline14,
  IconStarFill16,
  IconStarOutline16,
  IconStopFill16,
  IconChecklistOutline14,
  IconCloseOutline16,
  IconFolderOpenOutline16,
  IconGlobeOutline14,
  IconNewChatOutline16,
  IconSearchOutline16,
} from '@hydraharness/harness-client-ui-primitives'
import { BrowserRecordsDialog, type BrowserRecordsKind } from './BrowserRecordsDialog.tsx'
import { DesktopFilesPanel, type DesktopFilesApi } from './DesktopFilesPanel.tsx'
import { DesktopTerminalPanel } from './DesktopTerminalPanel.tsx'
import { NativeBrowserPane, type NativeBrowserApi } from './NativeBrowserPane.tsx'
import css from './DesktopBrowserPanel.module.css'
import type { ResourceChatRequest } from './service.ts'

/** Placement of the browser page in the owning renderer's CSS pixels. */
export interface DesktopBrowserBounds {
  x: number
  y: number
  width: number
  height: number
  visible: boolean
  /** False once the panel holds no Browser tab, so the controller re-reveals it for the next agent action. */
  present: boolean
  /** A Rust Browser tab menu covers the native page and owns the tab shortcuts. */
  tabMenuOpen?: boolean
}

/** User policy applied by the native browser controller. */
export type BrowserPolicy = 'allow' | 'ask' | 'block'

/** Portion of the in-app browser data that Settings can clear. */
export type BrowserClearDataScope = 'all' | 'history' | 'site-data' | 'cache' | 'downloads'

/** Where a user-opened URL leaves the desktop application. */
export type BrowserDestination = 'hydra' | 'system'

/** Whether a browser annotation carries a bounded element screenshot. */
export type BrowserAnnotationScreenshots = 'include' | 'ask' | 'never'

/** Settings the desktop controller can enforce without the Host action gate. */
export interface BrowserNativeSettings {
  webDestination: BrowserDestination
  localDestination: BrowserDestination
  annotationScreenshots: BrowserAnnotationScreenshots
  downloadDirectory: string
  askWhereToSave: boolean
  navigationPolicy: BrowserPolicy
  downloadPolicy: BrowserPolicy
  uploadPolicy: BrowserPolicy
  fullCdpAccess: boolean
}

/** Effective native capabilities returned after Browser settings are applied. */
export interface BrowserNativeCapabilities {
  fullCdpAccessAllowed: boolean
  extendedSitePermissions?: boolean
}

/** One navigation record returned by the desktop browser. */
export interface BrowserHistoryEntry {
  id: string
  url: string
  title: string
  visitedAt: string
}

/** One download record returned by the desktop browser. */
export interface BrowserDownloadEntry {
  id: string
  url: string
  filename: string
  path: string
  state: string
  startedAt: string
  endedAt?: string | undefined
}

/** One browser-owned permission override, keyed by its canonical origin. */
export interface BrowserSitePermission {
  origin: string
  access: BrowserSiteDecision
  media: BrowserSiteDecision
  geolocation?: BrowserSiteDecision | undefined
  notifications?: BrowserSiteDecision | undefined
}

/** An explicit site decision or the browser's default for that permission. */
export type BrowserSiteDecision = 'default' | 'allow' | 'block'

/** Whether encrypted desktop autofill storage is usable. */
export interface BrowserAutofillStatus {
  available: boolean
  reason?: string | undefined
}

/** Password-free metadata shown by the login manager. */
export interface BrowserLoginMetadata {
  id: string
  origin: string
  username: string
  createdAt: string
  updatedAt: string
}

/** Login mutation accepted by the encrypted vault. */
export interface BrowserLoginInput {
  id?: string | undefined
  origin: string
  username: string
  /** Required for new records; omitted on edit to preserve the current secret. */
  password?: string | undefined
}

/** Exact contact field allowlist accepted by the encrypted vault. */
export interface BrowserContactFields {
  name?: string | undefined
  givenName?: string | undefined
  additionalName?: string | undefined
  familyName?: string | undefined
  organization?: string | undefined
  email?: string | undefined
  tel?: string | undefined
  addressLine1?: string | undefined
  addressLine2?: string | undefined
  city?: string | undefined
  region?: string | undefined
  postalCode?: string | undefined
  countryCode?: string | undefined
}

/** Metadata returned when contacts are listed. */
export interface BrowserContactMetadata {
  id: string
  label: string
  createdAt: string
  updatedAt: string
}

/** One contact returned only to the built-in management UI. */
export interface BrowserContact extends BrowserContactMetadata {
  fields: BrowserContactFields
}

/** Contact mutation accepted by the encrypted vault. */
export interface BrowserContactInput {
  id?: string | undefined
  label: string
  fields: BrowserContactFields
}

/** Resolved app colors used by the native browser chrome. */
export interface DesktopBrowserTheme {
  colorScheme: 'light' | 'dark'
  colors: {
    shell: string
    tabstrip: string
    surface: string
    text: string
    muted: string
    hover: string
    border: string
    accent: string
    accentText: string
    omnibox: string
    status: string
  }
}

/** Agent activity in the CEF lab, independent of the selected page. */
export interface DesktopBrowserLabStatus {
  active: boolean
  running: boolean
  tabId?: number
}

/** Browser tabs and the one selected for display. */
export interface DesktopBrowserLabTabs {
  activeTabId: number | null
  recoverableTabs?: number
  tabs: {
    id: number
    title: string
    url: string
    favicon?: string
    origin?: string | null
    canGoBack?: boolean
    canGoForward?: boolean
    loading?: boolean
    zoomPercent?: number
    source?: boolean
    sourceReady?: boolean
    devToolsOpen?: boolean
    muted?: boolean
    dialog?: LabPageDialog
    sitePermission?: LabSitePermission
  }[]
}

type DesktopBrowserLabNavigation = 'back' | 'forward' | 'reload' | 'stop'
type LabTabAction = 'duplicate' | 'mute' | 'close-others' | 'close-right' | 'restore'
type LabFindAction = 'search' | 'next' | 'previous' | 'clear'
type LabZoomAction = 'in' | 'out' | 'reset'
interface LabFindResult { count: number; ordinal: number }
interface LabBookmark { id: string; url: string; title: string; favicon?: string }
interface LabSiteInfo {
  origin?: string
  connection: 'http' | 'https' | 'internal' | 'unavailable'
}
type LabPageEvent = { action: 'find' | 'address' | BrowserRecordsKind; tabId: number }
  | { action: 'error'; tabId: number; message: string }
interface LabPageDialog {
  id: number
  kind: 'alert' | 'confirm' | 'prompt' | 'before-unload'
  origin: string
  message: string
  defaultPrompt?: string
}

type SitePermissionDecision = 'once' | 'always' | 'block' | 'dismiss'

type LabSitePermission = {
  id: number
  origin: string
  saving: boolean
} & ({ kind: 'geolocation' | 'notifications' } | { kind: 'media'; camera: boolean; microphone: boolean })

type LabDialogResponse = { tabId: number; dialogId: number } & (
  | { accept: boolean; promptText?: string }
  | { permissionDecision: SitePermissionDecision }
)

export interface DesktopBrowserApi {
  setBounds(bounds: DesktopBrowserBounds): void
  labStatus?(): Promise<DesktopBrowserLabStatus>
  onLabStatus?(listener: (status: DesktopBrowserLabStatus) => void): () => void
  labTabs?(): Promise<DesktopBrowserLabTabs>
  onLabTabs?(listener: (tabs: DesktopBrowserLabTabs) => void): () => void
  newLabTab?(): Promise<void>
  selectLabTab?(tabId: number): Promise<void>
  closeLabTab?(tabId: number): Promise<void>
  /** Apply a tab action. Bulk actions and crash recovery preserve the agent assignment. */
  actOnLabTab?(tabId: number, action: LabTabAction): Promise<void>
  navigateLabTab?(tabId: number, action: DesktopBrowserLabNavigation): Promise<void>
  respondLabDialog?(response: LabDialogResponse): Promise<void>
  setLabAnnotationSession?(sessionId: SessionId | null): Promise<void>
  toggleLabAnnotation?(tabId: number): Promise<void>
  onLabAnnotation?(listener: (tabId: number | null) => void): () => void
  /** Search the visible page or step through its matches. A cleared or canceled search resolves to null. */
  findLabPage?(this: void, tabId: number, action: LabFindAction, text?: string): Promise<LabFindResult | null>
  /** Adjust the selected website's zoom and return its resulting percentage. */
  zoomLabPage?(tabId: number, action: LabZoomAction): Promise<number>
  /** Read connection information for the displayed tab at the given address. */
  readLabSiteInfo?(this: void, tabId: number, url: string): Promise<LabSiteInfo>
  printLabPage?(this: void, tabId: number, url: string): Promise<void>
  saveLabPdf?(this: void, tabId: number, url: string): Promise<void>
  viewLabSource?(this: void, tabId: number, url: string): Promise<void>
  /** Toggle the detached inspector for the displayed user document. */
  toggleLabDevTools?(this: void, tabId: number, url: string): Promise<void>
  labBookmarks?(): Promise<readonly LabBookmark[]>
  /** Toggle the bookmark for the selected page if its address still matches. */
  toggleLabBookmark?(tabId: number, url: string): Promise<void>
  /** Open a saved address in the selected user tab or in a new tab when the agent owns the selection. */
  openLabBookmark?(tabId: number, id: string): Promise<void>
  removeLabBookmark?(id: string): Promise<void>
  onLabBookmarks?(listener: (bookmarks: readonly LabBookmark[]) => void): () => void
  onLabPageEvent?(listener: (event: LabPageEvent) => void): () => void
  stopLabTask?(): Promise<void>
  emitAnnotation?(annotation: unknown): void
  onAnnotation?(listener: (annotation: unknown) => void): () => void
  /**
   * Apply the renderer's resolved palette to native browser chrome.
   * @param theme - Resolved app colors, or null to restore the OS palette.
   */
  setTheme?(theme: DesktopBrowserTheme | null): void
  /** Optional only so layout-only tests and an older preload can expose bounds without claiming management support. */
  configure?(settings: BrowserNativeSettings): Promise<BrowserNativeCapabilities>
  /** Show the native risk confirmation required before enabling Full CDP. */
  confirmFullCdpAccess?(): Promise<boolean>
  clearData?(scope: BrowserClearDataScope): Promise<void>
  openUrl?(url: string): Promise<void>
  history?(): Promise<BrowserHistoryEntry[]>
  removeHistory?(id: string): Promise<void>
  downloads?(): Promise<BrowserDownloadEntry[]>
  removeDownload?(id: string): Promise<void>
  openDownload?(id: string): Promise<void>
  /** Select a completed download in its native file manager. */
  revealDownload?(id: string): Promise<void>
  sites?(): Promise<BrowserSitePermission[]>
  setSite?(site: BrowserSitePermission): Promise<void>
  removeSite?(origin: string): Promise<void>
  autofillStatus?(): Promise<BrowserAutofillStatus>
  autofillListLogins?(): Promise<BrowserLoginMetadata[]>
  autofillSaveLogin?(login: BrowserLoginInput): Promise<BrowserLoginMetadata>
  autofillRemoveLogin?(id: string): Promise<boolean>
  autofillListContacts?(): Promise<BrowserContactMetadata[]>
  autofillGetContact?(id: string): Promise<BrowserContact | null>
  autofillSaveContact?(contact: BrowserContactInput): Promise<BrowserContactMetadata>
  autofillRemoveContact?(id: string): Promise<boolean>
}

function WebsiteIcon() {
  return <span aria-hidden="true"><IconGlobeOutline14 className={css.websiteFavicon} /></span>
}

const SITE_CONNECTION_LABEL = {
  http: 'This page uses an unencrypted HTTP connection.',
  https: 'This page uses an encrypted HTTPS connection.',
  internal: 'This browser page uses no website connection.',
  unavailable: 'Connection information is unavailable.',
} as const satisfies Record<LabSiteInfo['connection'], string>

function LabSiteInformation({ tabId, url, read }: {
  tabId: number
  url: string
  read: NonNullable<DesktopBrowserApi['readLabSiteInfo']>
}) {
  const button = useRef<HTMLButtonElement>(null)
  const details = useId()
  const [open, setOpen] = useState(false)
  const [info, setInfo] = useState<LabSiteInfo>()
  useEffect(() => {
    if (!open) return
    let current = true
    void read(tabId, url).then((value) => {
      if (current) setInfo(value)
    }, () => {
      if (current) setInfo({ connection: 'unavailable' })
    })
    return () => { current = false }
  }, [open, read, tabId, url])

  function close() {
    setOpen(false)
    setInfo(undefined)
    button.current?.focus()
  }

  return <>
    <button ref={button} type="button" className={css.labAction} aria-label="Site information" title="Site information"
      aria-expanded={open} aria-controls={open ? details : undefined}
      onClick={() => { if (open) close(); else setOpen(true) }}
      onKeyDown={(event) => { if (open && event.key === 'Escape') { event.stopPropagation(); close() } }}>
      <IconGlobeOutline14 />
    </button>
    {open && <div id={details} className={css.labSiteInfo} role="group" aria-label="Site information"
      onKeyDown={(event) => { if (event.key === 'Escape') { event.stopPropagation(); close() } }}>
      <div>
        {info?.origin && <strong>{info.origin}</strong>}
        <div aria-live="polite">{info ? SITE_CONNECTION_LABEL[info.connection] : 'Checking connection…'}</div>
      </div>
      <button type="button" className={css.labAction} aria-label="Close site information" onClick={close}><IconCloseOutline16 size={14} /></button>
    </div>}
  </>
}

function LabFindBar({ tabId, find, close, error, focusVersion }: {
  tabId: number
  find: NonNullable<DesktopBrowserApi['findLabPage']>
  close: () => void
  error: (message: string) => void
  focusVersion: number
}) {
  const input = useRef<HTMLInputElement>(null)
  const version = useRef(0)
  const [text, setText] = useState('')
  const [result, setResult] = useState<LabFindResult | null>(null)
  const [pending, setPending] = useState(false)
  useLayoutEffect(() => {
    input.current?.focus()
    input.current?.select()
  }, [focusVersion])
  useEffect(() => () => {
    version.current += 1
    void find(tabId, 'clear').catch(() => {})
  }, [find, tabId])

  async function run(action: LabFindAction, value?: string) {
    const request = ++version.current
    setPending(action !== 'clear')
    if (action === 'search' || action === 'clear') setResult(null)
    try {
      const next = await find(tabId, action, value)
      if (request === version.current) setResult(next)
    } catch (failure) {
      if (request === version.current) error(failure instanceof Error ? failure.message : String(failure))
    } finally {
      if (request === version.current) setPending(false)
    }
  }

  const canStep = !pending && result !== null && result.count > 0
  return <div className={css.labToolbar} role="search" aria-label="Find in page">
    <input ref={input} type="search" aria-label="Find text on this page" data-hydra-control="compact" maxLength={1024} value={text}
      onChange={(event) => {
        const query = event.target.value
        setText(query)
        void run(query === '' ? 'clear' : 'search', query)
      }} onKeyDown={(event) => {
        if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); close() }
        if (event.key === 'Enter') { event.preventDefault(); if (canStep) void run(event.shiftKey ? 'previous' : 'next') }
      }} />
    <span role="status">{pending && result === null ? 'Searching…' : result?.count === 0 ? 'No matches'
      : result === null ? '' : `${result.ordinal} of ${result.count}`}</span>
    <button type="button" className={css.labAction} aria-label="Previous match" disabled={!canStep} onClick={() => { void run('previous') }}><IconChevronUpOutline14 /></button>
    <button type="button" className={css.labAction} aria-label="Next match" disabled={!canStep} onClick={() => { void run('next') }}><IconChevronDownOutline14 /></button>
    <button type="button" className={css.labAction} aria-label="Close find in page" onClick={close}><IconCloseOutline16 size={14} /></button>
  </div>
}

function LabDialogForm(props: { dialog: LabPageDialog; respond: (accept: boolean, promptText?: string) => Promise<void> }) {
  const { dialog } = props
  const label = useId()
  const description = useId()
  const [input, setInput] = useState(dialog.defaultPrompt ?? '')
  const [pending, setPending] = useState(false)

  async function respond(accept: boolean) {
    if (pending) return
    setPending(true)
    try { await props.respond(accept, accept && dialog.kind === 'prompt' ? input : undefined) }
    finally { setPending(false) }
  }

  return (
    <form role="dialog" aria-labelledby={label} aria-describedby={description} className={css.labDialog} onSubmit={(event) => {
      event.preventDefault()
      void respond(true)
    }}>
      <strong id={label}>Page dialog</strong>
      {dialog.origin !== '' && <span className={css.labDialogOrigin}>{dialog.origin}</span>}
      <p id={description}>{dialog.message}</p>
      {dialog.kind === 'prompt' && <input aria-label="Page response" data-hydra-control="compact" maxLength={2_048} value={input}
        onChange={(event) => { setInput(event.target.value) }} disabled={pending} />}
      <div className={css.labDialogActions}>
        {dialog.kind !== 'alert' && <button type="button" className={css.labAction} disabled={pending}
          onClick={() => { void respond(false) }}>{dialog.kind === 'before-unload' ? 'Stay' : 'Cancel'}</button>}
        <button type="submit" className={css.labAction} disabled={pending}>{dialog.kind === 'before-unload' ? 'Continue' : 'OK'}</button>
      </div>
    </form>
  )
}

function LabSitePermissionForm({ prompt, busy, respond }: {
  prompt: LabSitePermission
  busy: boolean
  respond: (decision: SitePermissionDecision) => void
}) {
  const title = useId()
  const description = useId()
  const media = prompt.kind === 'media'
  const device = media ? prompt.camera && prompt.microphone ? 'Camera and microphone' : prompt.camera ? 'Camera' : 'Microphone' : undefined
  const label = device ?? (prompt.kind === 'geolocation' ? 'Location' : 'Notification')
  const message = device === undefined
    ? (prompt.kind === 'geolocation' ? 'Allow this site to access your location?' : 'Allow this site to send notifications?')
    : `Allow this site to use your ${device.toLowerCase()}?`
  const disabled = busy || prompt.saving
  return <div role="dialog" aria-labelledby={title} aria-describedby={description} className={css.labDialog}
    onKeyDown={(event) => {
      if (event.key !== 'Escape' || disabled) return
      event.stopPropagation()
      event.preventDefault()
      respond('dismiss')
    }}>
    <strong id={title}>{label} permission</strong>
    <span className={css.labDialogOrigin}>{prompt.origin}</span>
    <p id={description}>{message}</p>
    <div className={css.labDialogActions}>
      <button type="button" className={css.labAction} disabled={disabled} onClick={() => { respond('dismiss') }}>Dismiss</button>
      <button type="button" className={css.labAction} disabled={disabled} onClick={() => { respond('block') }}>Block this site</button>
      <button type="button" className={css.labAction} disabled={disabled} onClick={() => { respond('always') }}>
        {media ? 'Always allow camera and microphone' : 'Allow this site'}
      </button>
      {media && <button type="button" className={css.labAction} disabled={disabled} onClick={() => { respond('once') }}>Allow once</button>}
    </div>
  </div>
}

export type DesktopTerminalEvent =
  | { type: 'data'; data: string }
  | { type: 'exit'; code: number | null }

/** Terminal placement and creation ordinal, validated by the native IPC handlers. */
export type DesktopTerminalId =
  | 'bottom'
  | 'right'
  | `${'bottom' | 'right' | 'term'}-${number}`
  | `${'bottom' | 'right' | 'term'}-${number}-${number}`
  | `bottom-${number}-${number}-${number}`

export interface DesktopTerminalApi {
  /**
   * Start in the registered workspace root, or reattach to the same workspace's live PTY.
   * @param terminalId - Independent terminal instance.
   * @param size - Initial or updated character dimensions.
   * @param workspaceId - Owning workspace; omitted for a workspace-free terminal in the desktop launch directory.
   * @returns Running state; rejects an unavailable workspace or a different owner for a live terminal.
   */
  start(terminalId: DesktopTerminalId, size: { cols: number; rows: number }, workspaceId?: WorkspaceId,
    cwd?: string): Promise<{ running: boolean }>
  /**
   * Stop the terminal and wait for its process to exit.
   * @param terminalId - Independent terminal instance.
   * @returns Resolves for an exited or absent terminal; rejects when termination fails.
   */
  stop(terminalId: DesktopTerminalId): Promise<void>
  write(terminalId: DesktopTerminalId, data: string): void
  resize(terminalId: DesktopTerminalId, size: { cols: number; rows: number }): void
  list?(): Promise<Array<{ id: DesktopTerminalId; pid?: number; shell: string }>>
  onEvent(terminalId: DesktopTerminalId, listener: (event: DesktopTerminalEvent) => void): () => void
}

export type DesktopPanelShortcut = RightPanelKind

export interface DesktopPanelApi {
  open?(kind: DesktopPanelShortcut): Promise<void>
  onShortcut(listener: (shortcut: DesktopPanelShortcut) => void): () => void
  /** The native browser closed itself, as when the user closes its last tab. */
  onClose(listener: (kind: DesktopPanelShortcut) => void): () => void
}

export interface DesktopChromeApi {
  dispatch(action: 'undo' | 'redo' | 'cut' | 'copy' | 'paste' | 'delete' | 'select-all' | 'zoom-in' | 'zoom-out' | 'reset-zoom' | 'toggle-fullscreen' | 'close' | 'quit'): Promise<void>
  setTheme?(theme: { color: string; symbolColor: string } | null): void
}

declare global {
  interface Window {
    /** Terminal bridge scoped to the owning Rust desktop window. */
    hydraTerminal?: DesktopTerminalApi
    /** Workspace file operations exposed by the Rust main window. */
    hydraFiles?: DesktopFilesApi
    /** User-controlled browser tabs exposed by the native desktop. */
    hydraBrowser?: NativeBrowserApi
    /** Native preferences exposed by trusted Rust desktop windows. */
    hydraNativeSettings?: import('./desktop-preferences.ts').NativeSettingsApi
    hydraDesktop?: {
      browser: DesktopBrowserApi
      terminal?: DesktopTerminalApi
      files?: DesktopFilesApi
      panels?: DesktopPanelApi
      chrome?: DesktopChromeApi
      preferences?: import('./desktop-preferences.ts').NativePreferencesApi
    }
  }
}

type RightPanelKind = 'files' | 'side-chat' | 'browser' | 'terminal' | 'review'

type RightPanelTab = {
  id: string
  label: string
} & ({
  kind: 'terminal'
  number: number
  terminalId: DesktopTerminalId
  workspaceId: WorkspaceId | undefined
  cwd?: string | undefined
} | {
  kind: Exclude<RightPanelKind, 'terminal'>
  sessionId?: SessionId | undefined
  resourceAddress?: string | undefined
})

const INITIAL_TAB: RightPanelTab = { id: 'browser', kind: 'browser', label: 'Browser' }

const PANEL_OPTIONS = [
  { kind: 'files', label: 'Files', icon: <IconFolderOpenOutline16 size={16} />, description: 'Browse and edit workspace files.', shortcut: 'Control+P', shortcutLabel: 'Ctrl+P' },
  { kind: 'side-chat', label: 'Side chat', icon: <IconNewChatOutline16 size={16} />, description: 'Start a separate conversation.', shortcut: 'Control+Alt+S', shortcutLabel: 'Ctrl+Alt+S' },
  { kind: 'browser', label: 'Browser', icon: <IconGlobeOutline14 size={16} />, description: 'Browse alongside your agent.', shortcut: 'Control+Shift+B', shortcutLabel: 'Ctrl+Shift+B' },
  { kind: 'terminal', label: 'Terminal', icon: <IconApiOutline14 size={16} />, description: 'Run commands in a terminal.', shortcut: 'Control+Backquote', shortcutLabel: 'Ctrl+`' },
  { kind: 'review', label: 'Review', icon: <IconChecklistOutline14 size={16} />, description: 'Inspect and undo agent file changes.' },
] as const

/** Every panel kind, always visible: opening one is a single click. */
function PanelOptions(props: {
  activeKind?: RightPanelKind | undefined
  creating: boolean
  cards?: boolean
  terminalOnly?: boolean
  workspaceOnly?: boolean
  filesAvailable?: boolean
  terminalAvailable?: boolean
  browserAvailable?: boolean
  chatOnly?: boolean | undefined
  onSelect: (kind: RightPanelKind) => void
}) {
  return (
    <div className={props.cards ? css.optionCards : css.options} role="group" aria-label="Open panel">
      {PANEL_OPTIONS.filter(({ kind }) =>
        (!props.chatOnly || kind === 'side-chat') && (!props.terminalOnly || kind === 'terminal')
          && (!props.workspaceOnly || ((kind !== 'browser' || props.browserAvailable) && (kind !== 'files' || props.filesAvailable)
            && (kind !== 'terminal' || props.terminalAvailable))),
      ).map(option => (
        <button
          key={option.kind}
          type="button"
          className={css.option}
          aria-label={option.label}
          aria-keyshortcuts={'shortcut' in option ? option.shortcut : undefined}
          aria-pressed={option.kind === 'side-chat' || props.cards ? undefined : props.activeKind === option.kind}
          aria-busy={option.kind === 'side-chat' && props.creating ? true : undefined}
          data-active={props.activeKind === option.kind || undefined}
          title={'shortcutLabel' in option ? `${option.label} (${option.shortcutLabel})` : option.label}
          disabled={option.kind === 'side-chat' && props.creating}
          onClick={() => { props.onSelect(option.kind) }}
        >
          <span aria-hidden="true" className={css.optionIcon}>{option.icon}</span>
          <span className={css.optionText}>{option.label}</span>
          {props.cards && <span className={css.optionDescription}>{option.description}</span>}
          {props.cards && 'shortcutLabel' in option && <kbd>{option.shortcutLabel}</kbd>}
        </button>
      ))}
    </div>
  )
}

function IconButton(props: {
  label: string
  active: boolean
  children: ReactNode
  onClick: () => void
}) {
  return (
    <button
      type="button"
      className={css.iconButton}
      aria-label={props.label}
      aria-pressed={props.active}
      title={props.label}
      data-active={props.active || undefined}
      onClick={props.onClick}
    >
      {props.children}
    </button>
  )
}

function PanelIcon({ panel }: { panel: 'expanded' | 'bottom' | 'right' }) {
  if (panel === 'expanded') {
    return <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3 6V3h3M10 3h3v3M13 10v3h-3M6 13H3v-3" /></svg>
  }
  if (panel === 'bottom') {
    return <svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2.5" y="3" width="11" height="10" rx="1.5" /><path d="M3 9.5h10" /></svg>
  }
  return <svg viewBox="0 0 16 16" aria-hidden="true"><rect x="2.5" y="3" width="11" height="10" rx="1.5" /><path d="M9 3v10" /></svg>
}

/** Always-visible desktop layout controls; right panel and bottom Terminal stay independent. */
export function DesktopPanelControls(props: {
  browserOpen: boolean
  terminalOpen: boolean
  browserExpanded: boolean
  bottomControl?: boolean
  onToggleBrowser: () => void
  onToggleTerminal: () => void
  onToggleExpanded: () => void
}) {
  return (
    <div className={css.panelControls} aria-label="Desktop panels">
      <IconButton label="Expand right panel" active={props.browserExpanded} onClick={props.onToggleExpanded}>
        <PanelIcon panel="expanded" />
      </IconButton>
      {props.bottomControl !== false && <IconButton label="Toggle bottom terminal" active={props.terminalOpen} onClick={props.onToggleTerminal}>
        <PanelIcon panel="bottom" />
      </IconButton>}
      <IconButton label="Toggle right panel" active={props.browserOpen} onClick={props.onToggleBrowser}>
        <PanelIcon panel="right" />
      </IconButton>
    </div>
  )
}

/** Shared tab lifecycle for right workspace tools and bottom terminal groups. */
export function DesktopBrowserPanel(props: {
  open: boolean
  workspaceId?: WorkspaceId | undefined
  sessionTitle?: string | undefined
  onOpen: () => void
  fullView?: boolean | undefined
  mainSessionId?: SessionId | undefined
  annotationSessionId?: SessionId | undefined
  renderMainChat?: (() => ReactNode) | undefined
  terminalLocation?: 'bottom' | 'right' | undefined
  onBottomTerminal?: ((cwd?: string) => void) | undefined
  terminalRequest?: { sequence: number; cwd?: string | undefined } | undefined
  fileDestination?: 'editor' | 'terminal' | 'system' | undefined
  /** Web exposes conversation tabs without native tool launchers. */
  chatOnly?: boolean | undefined
  resourceChatRequest?: ResourceChatRequest | undefined
  onResourceChatRequestConsumed?: ((sequence: number) => void) | undefined
  onResourceChatsChange?: ((open: boolean) => void) | undefined
  renderResourceChat?: ((address: string) => ReactNode) | undefined
  onEmpty?: (() => void) | undefined
} & Partial<PropsRenderSlots<'layout.rightTools.actions'>> & ({
  /** Stable bottom workspace ordinal; each terminal tab has its own ordinal within it. */
  terminalGroup: number
} | {
  terminalGroup?: undefined
  createSideSession: () => Promise<SessionId>
  renderSideChat: (sessionId: SessionId) => ReactNode
  renderReview: () => ReactNode
})) {
  const { onOpen, terminalGroup } = props
  const createSideSession = terminalGroup === undefined ? props.createSideSession : undefined
  const nativeBrowser = terminalGroup === undefined ? window.hydraBrowser : undefined
  const api = terminalGroup === undefined ? window.hydraDesktop?.browser : undefined
  const browserBounds = api ?? nativeBrowser
  const browserAvailable = browserBounds !== undefined
  const terminalAvailable = window.hydraTerminal !== undefined
  const workspaceOnly = window.hydraDesktop === undefined && (terminalAvailable || window.hydraNativeSettings !== undefined)
  const filesAvailable = window.hydraFiles !== undefined
  const panelKey = terminalGroup === undefined ? 'right' : `bottom-${terminalGroup}`
  const panelRef = useRef<HTMLElement | null>(null)
  const viewportRef = useRef<HTMLDivElement | null>(null)
  const sideChatNumber = useRef(0)
  const terminalNumber = useRef(terminalGroup === undefined ? 1 : 2)
  const [{ tabs, activeId }, setPanel] = useState<{ tabs: RightPanelTab[]; activeId: string }>(() => {
    if (terminalGroup === undefined && (workspaceOnly || props.chatOnly)) return { tabs: [], activeId: '' }
    const first: RightPanelTab = terminalGroup === undefined ? INITIAL_TAB : {
      id: 'terminal', kind: 'terminal', label: 'Terminal', number: 1,
      terminalId: `bottom-${terminalGroup}-1`, workspaceId: props.workspaceId, cwd: props.terminalRequest?.cwd,
    }
    return { tabs: [first], activeId: first.id }
  })
  const [creating, setCreating] = useState(false)
  const [closingTerminals, setClosingTerminals] = useState<ReadonlySet<DesktopTerminalId>>(new Set())
  const terminalClosePending = useRef(new Set<DesktopTerminalId>())
  const [panelError, setPanelError] = useState<string>()
  const [lab, setLab] = useState<DesktopBrowserLabStatus>({ active: false, running: false })
  const [labTabs, setLabTabs] = useState<DesktopBrowserLabTabs>()
  const [tabMenuId, setTabMenuId] = useState<number>()
  const tabMenuFirst = useRef<HTMLButtonElement>(null)
  const tabMenuAnchor = useRef<HTMLButtonElement | null>(null)
  const [labAddress, setLabAddress] = useState('')
  const labAddressInput = useRef<HTMLInputElement>(null)
  const [labSubmitting, setLabSubmitting] = useState(false)
  const [annotatingTabId, setAnnotatingTabId] = useState<number | null>(null)
  const [labBookmarks, setLabBookmarks] = useState<readonly LabBookmark[]>([])
  const [bookmarksOpen, setBookmarksOpen] = useState(false)
  const bookmarksButton = useRef<HTMLButtonElement>(null)
  const [findPage, setFindPage] = useState<string>()
  const [documentMenuPage, setDocumentMenuPage] = useState<string>()
  const [records, setRecords] = useState<BrowserRecordsKind>()
  const actionsButton = useRef<HTMLButtonElement>(null)
  const [zoomTabId, setZoomTabId] = useState<number>()
  const [findFocus, setFindFocus] = useState(0)
  const findButton = useRef<HTMLButtonElement>(null)
  const visibleLabTab = labTabs?.tabs.find(tab => tab.id === labTabs.activeTabId)
  const tabMenu = labTabs?.tabs.find(tab => tab.id === tabMenuId)
  const bookmarked = visibleLabTab !== undefined && labBookmarks.some(bookmark => bookmark.url === visibleLabTab.url)
  const visibleDialog = visibleLabTab?.dialog
  const visibleSitePermission = visibleLabTab?.sitePermission
  const labCanOpen = !lab.running || labTabs !== undefined
  const [filesFocus, setFilesFocus] = useState(0)
  const [filesDirty, setFilesDirty] = useState(false)
  const [filesSaving, setFilesSaving] = useState(false)
  const [filesWorkspaceId, setFilesWorkspaceId] = useState(props.workspaceId)
  const activeTab = tabs.find(tab => tab.id === activeId)
  const operablePage = props.open && activeTab?.kind === 'browser' && visibleLabTab?.origin
    && visibleLabTab.id !== lab.tabId && visibleDialog === undefined && visibleLabTab.loading !== true
    ? visibleLabTab : undefined
  const findablePage = operablePage ?? (props.open && activeTab?.kind === 'browser' && visibleLabTab?.sourceReady === true
    && visibleLabTab.loading !== true ? visibleLabTab : undefined)
  const pageKey = operablePage === undefined ? undefined : `${operablePage.id}:${operablePage.zoomPercent}:${operablePage.url}`
  const findPageKey = findablePage === undefined ? undefined : `${findablePage.id}:${findablePage.zoomPercent}:${findablePage.url}`
  const findOpen = findPageKey !== undefined && findPage === findPageKey
  const hasHistory = api?.history !== undefined
  const hasDownloads = api?.downloads !== undefined
  const actionsKey = pageKey ?? (visibleLabTab !== undefined && (hasHistory || hasDownloads)
    ? `${visibleLabTab.id}:${visibleLabTab.url}` : undefined)
  const documentMenuOpen = actionsKey !== undefined && documentMenuPage === actionsKey
  const zoomOpen = operablePage !== undefined && zoomTabId === operablePage.id
  const selectionRevision = useRef(0)
  const creatingRef = useRef(false)
  const tabRefs = useRef<(HTMLButtonElement | null)[]>([])
  const focusTabAfterClose = useRef(false)
  const browserPresent = tabs.some(tab => tab.kind === 'browser')

  useEffect(() => {
    if (!api?.labStatus) return undefined
    let live = true
    let updated = false
    const dispose = api.onLabStatus?.((status) => { updated = true; setLab(status) })
    void api.labStatus().then((status) => { if (live && !updated) setLab(status) }, () => {})
    return () => { live = false; dispose?.() }
  }, [api])

  useEffect(() => {
    if (!lab.active || !api?.labTabs) return undefined
    let live = true
    let updated = false
    const dispose = api.onLabTabs?.((tabs) => { updated = true; setLabTabs(tabs) })
    void api.labTabs().then((tabs) => { if (live && !updated) setLabTabs(tabs) }, () => {})
    return () => { live = false; dispose?.() }
  }, [api, lab.active])

  useEffect(() => {
    const url = visibleLabTab?.url ?? ''
    setLabAddress(url === 'about:blank' ? '' : url)
  }, [visibleLabTab?.id, visibleLabTab?.url])

  useEffect(() => { setTabMenuId(undefined) }, [activeTab?.kind, labTabs?.activeTabId, props.open])
  useLayoutEffect(() => { if (tabMenuId !== undefined) tabMenuFirst.current?.focus() }, [tabMenuId])

  useEffect(() => api?.onLabAnnotation?.(setAnnotatingTabId), [api])

  useEffect(() => {
    if (!lab.active || !api?.labBookmarks || !props.open || activeTab?.kind !== 'browser') return undefined
    let live = true
    let updated = false
    const dispose = api.onLabBookmarks?.((entries) => { updated = true; setLabBookmarks(entries) })
    void api.labBookmarks().then((entries) => { if (live && !updated) setLabBookmarks(entries) }, () => {})
    return () => { live = false; dispose?.() }
  }, [api, lab.active, props.open, activeTab?.kind])

  useEffect(() => {
    setFindPage(previous => previous === findPageKey ? previous : undefined)
  }, [findPageKey])

  useEffect(() => {
    setDocumentMenuPage(previous => previous === actionsKey ? previous : undefined)
  }, [actionsKey])

  useEffect(() => {
    setZoomTabId(previous => previous === operablePage?.id ? previous : undefined)
  }, [operablePage?.id])

  const openRecords = useCallback((kind: BrowserRecordsKind) => {
    if (!props.open || activeTab?.kind !== 'browser' || !(kind === 'history' ? hasHistory : hasDownloads)) return
    actionsButton.current?.focus()
    setDocumentMenuPage(undefined)
    setRecords(kind)
  }, [props.open, activeTab?.kind, hasHistory, hasDownloads])

  useEffect(() => api?.onLabPageEvent?.((event) => {
    if (event.tabId !== visibleLabTab?.id) return
    if (event.action === 'error') { setPanelError(event.message); return }
    if (event.action === 'history' || event.action === 'downloads') { openRecords(event.action); return }
    if (event.action === 'address') {
      const address = labAddressInput.current
      if (address && !address.disabled && props.open && activeTab?.kind === 'browser') {
        address.focus()
        address.select()
      }
      return
    }
    if (findPageKey === undefined) return
    setFindPage(findPageKey)
    setZoomTabId(undefined)
    setFindFocus(version => version + 1)
  }), [api, visibleLabTab?.id, findPageKey, props.open, activeTab?.kind, openRecords])

  useEffect(() => {
    if (!lab.active || !api?.setLabAnnotationSession) return undefined
    const sessionId = props.open && activeTab?.kind === 'browser' ? props.annotationSessionId : undefined
    void api.setLabAnnotationSession(sessionId ?? null).catch(() => {})
    return () => { void api.setLabAnnotationSession?.(null).catch(() => {}) }
  }, [api, lab.active, props.open, activeTab?.kind, props.annotationSessionId])

  async function runLabCommand(operation: (() => Promise<void>) | undefined, trackPending = true): Promise<void> {
    if (!operation) return
    if (trackPending) setLabSubmitting(true)
    setPanelError(undefined)
    try { await operation() }
    catch (error) { setPanelError(error instanceof Error ? error.message : String(error)) }
    finally { if (trackPending) setLabSubmitting(false) }
  }

  function openFind() {
    if (findPageKey === undefined || api?.findLabPage === undefined) return
    setFindPage(findPageKey)
    setZoomTabId(undefined)
    setFindFocus(version => version + 1)
  }

  function closeFind() {
    setFindPage(undefined)
    findButton.current?.focus()
  }

  function zoomPage(action: LabZoomAction) {
    if (operablePage === undefined || api?.zoomLabPage === undefined) return
    if (findOpen) setFindPage(undefined)
    void runLabCommand(async () => { await api.zoomLabPage?.(operablePage.id, action) })
  }

  function toggleBookmark() {
    if (operablePage === undefined || !api?.toggleLabBookmark || labSubmitting) return
    void runLabCommand(() => api.toggleLabBookmark?.(operablePage.id, operablePage.url) ?? Promise.resolve())
  }

  function closeTabMenu(action?: () => Promise<void>) {
    setTabMenuId(undefined)
    tabMenuAnchor.current?.focus()
    if (action) void runLabCommand(action)
  }

  function documentCommand(command: DesktopBrowserApi['printLabPage']) {
    if (operablePage === undefined || labSubmitting || command === undefined) return
    setDocumentMenuPage(undefined)
    void runLabCommand(() => command(operablePage.id, operablePage.url))
  }

  const selectTab = useCallback((id: string) => {
    selectionRevision.current += 1
    setPanel(current => ({ ...current, activeId: id }))
    setPanelError(undefined)
  }, [])

  useEffect(() => {
    if (filesWorkspaceId === props.workspaceId || filesSaving) return
    if (filesDirty && !window.confirm('Discard unsaved file changes and switch Workspace?')) return
    setFilesWorkspaceId(props.workspaceId)
  }, [filesDirty, filesSaving, filesWorkspaceId, props.workspaceId])

  const selectPanel = useCallback((kind: RightPanelKind, cwd?: string) => {
    if (kind === 'terminal' && terminalGroup === undefined && !workspaceOnly
      && props.terminalLocation === 'bottom' && props.onBottomTerminal !== undefined) {
      props.onBottomTerminal(cwd)
      return
    }
    if (kind === 'side-chat' && creatingRef.current) return
    onOpen()
    setPanelError(undefined)
    const revision = ++selectionRevision.current
    if (kind === 'files') setFilesFocus(current => current + 1)
    if (kind === 'side-chat') {
      if (createSideSession === undefined) return
      creatingRef.current = true
      setCreating(true)
      void createSideSession().then((sessionId) => {
        sideChatNumber.current += 1
        const number = sideChatNumber.current
        const tab: RightPanelTab = {
          id: `side-chat:${sessionId}`,
          kind,
          label: number === 1 ? 'Side chat' : `Side chat ${number}`,
          sessionId,
        }
        const selectCreated = selectionRevision.current === revision
        setPanel(current => ({
          tabs: [...current.tabs, tab],
          activeId: selectCreated ? tab.id : current.activeId,
        }))
      }).catch((reason: unknown) => {
        setPanelError(String(reason))
      }).finally(() => {
        creatingRef.current = false
        setCreating(false)
      })
      return
    }
    if (kind === 'terminal') {
      const ordinal = terminalNumber.current++
      setPanel((current) => {
        const usedNumbers = new Set(current.tabs.flatMap(tab => tab.kind === 'terminal' ? [tab.number] : []))
        let number = 1
        while (usedNumbers.has(number)) number += 1
        const tab: RightPanelTab = {
          id: ordinal === 1 ? 'terminal' : `terminal:${ordinal}`,
          kind,
          number,
          label: number === 1 ? 'Terminal' : `Terminal ${number}`,
          terminalId: terminalGroup === undefined
            ? ordinal === 1 ? 'right' : `right-${ordinal}`
            : `bottom-${terminalGroup}-${ordinal}`,
          workspaceId: props.workspaceId,
          cwd,
        }
        return { tabs: [...current.tabs, tab], activeId: tab.id }
      })
      return
    }
    setPanel(current => ({
      tabs: current.tabs.some(tab => tab.kind === kind) ? current.tabs
        : [...current.tabs, { id: kind, kind, label: kind.charAt(0).toUpperCase() + kind.slice(1) }],
      activeId: kind,
    }))
  }, [createSideSession, onOpen, props.workspaceId, terminalGroup, workspaceOnly, props.terminalLocation, props.onBottomTerminal])
  useEffect(() => {
    if (nativeBrowser === undefined) return
    const openLink = (event: MouseEvent) => {
      if (!event.isTrusted || event.defaultPrevented || event.button !== (event.type === 'click' ? 0 : 1)) return
      const link = event.target instanceof Element && event.target.closest('a[href]:not([download])')
      if (!(link instanceof HTMLAnchorElement) || link.origin === location.origin
        || (link.protocol !== 'http:' && link.protocol !== 'https:')) return
      event.preventDefault()
      void nativeBrowser.openLink(link.href).then((opened) => {
        if (opened) selectPanel('browser')
      }).catch((reason: unknown) => {
        onOpen()
        setPanelError(String(reason))
      })
    }
    const openNativeBrowser = () => { selectPanel('browser') }
    window.addEventListener('hydra:open-native-browser', openNativeBrowser)
    window.addEventListener('click', openLink)
    window.addEventListener('auxclick', openLink)
    return () => {
      window.removeEventListener('hydra:open-native-browser', openNativeBrowser)
      window.removeEventListener('click', openLink)
      window.removeEventListener('auxclick', openLink)
    }
  }, [nativeBrowser, onOpen, selectPanel])
  const terminalRequest = useRef(props.terminalRequest?.sequence)
  const resourceRequest = useRef<ResourceChatRequest>()
  useEffect(() => {
    const request = props.resourceChatRequest
    if (request === undefined || request === resourceRequest.current || terminalGroup !== undefined) return
    resourceRequest.current = request
    selectionRevision.current += 1
    onOpen()
    const id = `resource-chat:${request.address}`
    setPanel(current => ({
      tabs: current.tabs.some(tab => tab.id === id) ? current.tabs : [...current.tabs, {
        id, kind: 'side-chat', resourceAddress: request.address, label: 'Agent conversation',
      }],
      activeId: id,
    }))
    props.onResourceChatRequestConsumed?.(request.sequence)
  }, [props.resourceChatRequest, props.onResourceChatRequestConsumed, terminalGroup, onOpen])

  const previousTabCount = useRef(tabs.length)
  useEffect(() => {
    const hadTabs = previousTabCount.current > 0
    previousTabCount.current = tabs.length
    props.onResourceChatsChange?.(tabs.some(tab => tab.kind === 'side-chat' && tab.resourceAddress !== undefined))
    if (hadTabs && tabs.length === 0) props.onEmpty?.()
  }, [tabs, props.onResourceChatsChange, props.onEmpty])
  useEffect(() => {
    const request = props.terminalRequest
    if (request === undefined || request.sequence === terminalRequest.current || terminalGroup === undefined) return
    terminalRequest.current = request.sequence
    selectPanel('terminal', request.cwd)
  }, [props.terminalRequest, selectPanel, terminalGroup])

  useEffect(() => {
    const sessionId = props.mainSessionId
    if (sessionId === undefined || terminalGroup !== undefined) return
    const id = `chat:${sessionId}`
    setPanel(current => ({ tabs: current.tabs.some(tab => tab.id === id) ? current.tabs.map(tab => tab.id === id ? { ...tab, label: props.sessionTitle ?? 'Chat' } : tab)
      : [...current.tabs, { id, kind: 'side-chat', sessionId, label: props.sessionTitle ?? 'Chat' }],
    activeId: current.tabs.some(tab => tab.id === id) ? current.activeId : id }))
  }, [props.mainSessionId, props.sessionTitle, terminalGroup])

  useEffect(() => {
    if (terminalGroup !== undefined || props.chatOnly) return
    const openShortcut = (shortcut: RightPanelKind) => {
      if (shortcut === 'terminal' && props.terminalLocation === 'bottom' && props.onBottomTerminal !== undefined) props.onBottomTerminal()
      else selectPanel(shortcut)
    }
    if (!workspaceOnly) return window.hydraDesktop?.panels?.onShortcut(openShortcut)
    const openMenuPanel = (event: Event) => {
      const panel = (event as CustomEvent<unknown>).detail
      if ((panel === 'browser' && browserAvailable) || (panel === 'files' && filesAvailable)
        || (panel === 'terminal' && terminalAvailable)) openShortcut(panel)
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.repeat || !event.ctrlKey || event.metaKey) return
      const shortcut = event.shiftKey
        ? !event.altKey && browserAvailable && event.key.toLowerCase() === 'b' ? 'browser' : undefined
        : event.altKey
          ? event.key.toLowerCase() === 's' ? 'side-chat' : undefined
          : terminalAvailable && event.code === 'Backquote' ? 'terminal' : filesAvailable && event.key.toLowerCase() === 'p' ? 'files' : undefined
      if (shortcut === undefined) return
      event.preventDefault()
      event.stopPropagation()
      openShortcut(shortcut)
    }
    window.addEventListener('keydown', onKeyDown, true)
    window.addEventListener('hydra:open-desktop-panel', openMenuPanel)
    return () => {
      window.removeEventListener('keydown', onKeyDown, true)
      window.removeEventListener('hydra:open-desktop-panel', openMenuPanel)
    }
  }, [selectPanel, terminalGroup, workspaceOnly, filesAvailable, terminalAvailable, browserAvailable, props.chatOnly,
    props.terminalLocation, props.onBottomTerminal])

  // Closing the active tab unmounts the control holding focus; the tab that
  // takes over receives it instead of the document body.
  useEffect(() => {
    if (!focusTabAfterClose.current) return
    focusTabAfterClose.current = false
    const index = tabs.findIndex(tab => tab.id === activeId)
    const target = tabRefs.current[index] ?? panelRef.current?.querySelector<HTMLButtonElement>('[aria-label="Open panel"] button')
    target?.focus()
  }, [activeId, tabs])

  const removeTab = (id: string) => {
    selectionRevision.current += 1
    const focused = document.activeElement
    focusTabAfterClose.current = focused !== null && panelRef.current?.contains(focused) === true
      && (focused.closest('[data-panel-tab]')?.getAttribute('data-panel-tab') === id
        || focused.closest('[role="tabpanel"]')?.id === `hydra-${panelKey}-panel-surface-${id}`)
    setPanel((current) => {
      const index = current.tabs.findIndex(tab => tab.id === id)
      if (index === -1) return current
      const remaining = current.tabs.filter(tab => tab.id !== id)
      return {
        tabs: remaining,
        activeId: current.activeId === id ? remaining[Math.min(index, remaining.length - 1)]?.id ?? '' : current.activeId,
      }
    })
  }

  const closeTab = async (id: string) => {
    if (id === `chat:${props.mainSessionId ?? ''}`) return
    if (id === 'files' && filesSaving) return
    if (id === 'files' && filesDirty && !window.confirm('Discard unsaved file changes?')) return
    const closingTab = tabs.find(tab => tab.id === id)
    if (closingTab === undefined) return
    const terminalApi = window.hydraDesktop?.terminal ?? window.hydraTerminal
    if (closingTab.kind === 'terminal' && terminalApi !== undefined) {
      const terminalId = closingTab.terminalId
      if (terminalClosePending.current.has(terminalId)) return
      terminalClosePending.current.add(terminalId)
      setClosingTerminals(new Set(terminalClosePending.current))
      try {
        await terminalApi.stop(terminalId)
      } catch (reason: unknown) {
        setPanelError(`Could not close ${closingTab.label}: ${String(reason)}`)
        return
      } finally {
        terminalClosePending.current.delete(terminalId)
        setClosingTerminals(new Set(terminalClosePending.current))
      }
    }
    removeTab(id)
  }

  // The native browser closes its own panel when the user closes its last tab.
  const closePanel = useRef(closeTab)
  useEffect(() => { closePanel.current = closeTab })
  useEffect(() => terminalGroup === undefined ? window.hydraDesktop?.panels?.onClose((kind) => {
    if (kind === 'browser') void closePanel.current('browser')
  }) : undefined, [terminalGroup])

  // Roving tabindex: the selected tab is the strip's one tab stop, and the
  // arrow keys move both the selection and focus (wraparound, Home/End jump).
  const moveTab = (event: ReactKeyboardEvent, index: number) => {
    const last = tabs.length - 1
    let next: number
    switch (event.key) {
      case 'Delete':
        event.preventDefault()
        void closeTab((tabs[index] as RightPanelTab).id)
        return
      case 'ArrowRight': next = index === last ? 0 : index + 1; break
      case 'ArrowLeft': next = index === 0 ? last : index - 1; break
      case 'Home': next = 0; break
      case 'End': next = last; break
      default: return
    }
    event.preventDefault()
    const tab = tabs[next] as RightPanelTab
    selectTab(tab.id)
    const target = tabRefs.current[next] as HTMLButtonElement | null
    target?.focus()
  }

  useEffect(() => {
    if (!props.open) return
    const tab = tabRefs.current[tabs.findIndex(item => item.id === activeId)]
    if (typeof tab?.scrollIntoView === 'function') tab.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  }, [activeId, tabs, props.open])

  useLayoutEffect(() => {
    if (browserBounds === undefined) return
    const viewport = viewportRef.current
    if (viewport === null || !props.open || activeTab?.kind !== 'browser') {
      browserBounds.setBounds({ x: 0, y: 0, width: 0, height: 0, visible: false, present: browserPresent })
      return
    }
    let frame: number | undefined
    const report = () => {
      frame = undefined
      const rect = viewport.getBoundingClientRect()
      const tabMenuOpen = document.querySelector('[data-browser-tab-menu]') !== null
      const modalOpen = document.querySelector('[role="dialog"][aria-modal="true"]') !== null
      browserBounds.setBounds({
        x: Math.round(rect.left),
        y: Math.round(rect.top),
        width: Math.max(0, Math.round(rect.width)),
        height: Math.max(0, Math.round(rect.height)),
        visible: props.open && !modalOpen && !tabMenuOpen && rect.width > 0 && rect.height > 0,
        present: browserPresent,
        ...(nativeBrowser !== undefined ? { tabMenuOpen } : {}),
      })
    }
    const schedule = () => { frame ??= requestAnimationFrame(report) }
    const observer = new ResizeObserver(schedule)
    const overlays = () => [
      document.querySelector('[role="dialog"][aria-modal="true"]'),
      document.querySelector('[data-browser-tab-menu]'),
    ] as const
    let [modal, tabMenu] = overlays()
    const modalObserver = new MutationObserver(() => {
      const [nextModal, nextMenu] = overlays()
      if (nextModal === modal && nextMenu === tabMenu) return
      modal = nextModal
      tabMenu = nextMenu
      report()
    })
    observer.observe(viewport)
    modalObserver.observe(document.body, {
      attributes: true,
      attributeFilter: ['aria-modal', 'role'],
      childList: true,
      subtree: true,
    })
    const visualViewport = window.visualViewport
    window.addEventListener('resize', schedule)
    visualViewport?.addEventListener('resize', schedule)
    visualViewport?.addEventListener('scroll', schedule)
    schedule()
    return () => {
      observer.disconnect()
      modalObserver.disconnect()
      window.removeEventListener('resize', schedule)
      visualViewport?.removeEventListener('resize', schedule)
      visualViewport?.removeEventListener('scroll', schedule)
      if (frame !== undefined) cancelAnimationFrame(frame)
      browserBounds.setBounds({ x: 0, y: 0, width: 0, height: 0, visible: false, present: browserPresent })
    }
  }, [activeTab?.kind, browserBounds, browserPresent, nativeBrowser, props.open])

  return (
    <section
      ref={panelRef}
      className={css.panel}
      aria-label={terminalGroup === undefined ? 'Right panel' : 'Terminal'}
      data-desktop-panel={terminalGroup === undefined ? 'browser' : 'terminal'}
      hidden={!props.open}
      onKeyDown={(event) => {
        if (!lab.active || !props.open || activeTab?.kind !== 'browser' || records !== undefined || !event.ctrlKey
          || event.altKey || event.shiftKey || event.metaKey
          || !(event.target instanceof Node && panelRef.current?.contains(event.target))) return
        const key = event.key.toLowerCase()
        const kind = key === 'h' && hasHistory ? 'history' : key === 'j' && hasDownloads ? 'downloads' : undefined
        if (!kind) return
        event.preventDefault()
        event.stopPropagation()
        if (!event.repeat) openRecords(kind)
      }}
    >
      <header className={css.header} onKeyDown={(event) => {
        if (!lab.active || !props.open || activeTab?.kind !== 'browser' || event.altKey) return
        const devToolsKey = event.key === 'F12' && !event.ctrlKey && !event.shiftKey
          || event.key.toLowerCase() === 'i' && event.ctrlKey && event.shiftKey
        if (devToolsKey && pageKey !== undefined && api?.toggleLabDevTools !== undefined) {
          event.preventDefault()
          if (!event.repeat) documentCommand(api.toggleLabDevTools)
          return
        }
        if (!event.ctrlKey) return
        if (!event.shiftKey && (event.key.toLowerCase() === 't' || event.key.toLowerCase() === 'w')) {
          const open = event.key.toLowerCase() === 't'
          if (open ? api?.newLabTab !== undefined : visibleLabTab !== undefined && api?.closeLabTab !== undefined) {
            event.preventDefault()
            if (!event.repeat && (open || visibleLabTab?.id !== lab.tabId)) void runLabCommand(async () => {
              if (open) await api?.newLabTab?.()
              else if (visibleLabTab) await api?.closeLabTab?.(visibleLabTab.id)
            })
            return
          }
        }
        if (event.key.toLowerCase() === 'f' && api?.findLabPage !== undefined && findPageKey !== undefined) {
          event.preventDefault()
          openFind()
          return
        }
        if (pageKey === undefined) return
        if (event.key.toLowerCase() === 'd' && api?.toggleLabBookmark !== undefined) {
          event.preventDefault()
          if (!event.repeat) toggleBookmark()
        } else if (event.key.toLowerCase() === 'p' && api?.printLabPage !== undefined) {
          event.preventDefault()
          if (!event.repeat) documentCommand(api.printLabPage)
        } else if (event.key.toLowerCase() === 'u' && api?.viewLabSource !== undefined) {
          event.preventDefault()
          if (!event.repeat) documentCommand(api.viewLabSource)
        } else if (api?.zoomLabPage !== undefined && ['+', '=', '-', '0'].includes(event.key)) {
          event.preventDefault()
          zoomPage(event.key === '0' ? 'reset' : event.key === '-' ? 'out' : 'in')
        }
      }}>
        {terminalGroup === undefined && <div className={css.optionHeader}>
          {tabs.length > 0
            ? <PanelOptions activeKind={activeTab?.kind} creating={creating} workspaceOnly={workspaceOnly}
              chatOnly={props.chatOnly}
              filesAvailable={filesAvailable} terminalAvailable={terminalAvailable}
              browserAvailable={browserAvailable} onSelect={selectPanel} />
            : <span className={css.optionLabel}>Side panel</span>}
          {tabs.length > 0 && <div className={css.rightToolsActions} data-right-tools-actions>
            {props.renderSlot?.('layout.rightTools.actions', {})}
          </div>}
        </div>}
        {tabs.length > 0 && <div className={css.tabs} role="tablist" aria-label={terminalGroup === undefined ? 'Right panel tabs' : 'Bottom terminal tabs'}>
          {tabs.map((tab, index) => (
            <div className={css.tab} data-panel-tab={tab.id} data-active={tab.id === activeId || undefined} key={tab.id}>
              <button
                ref={(element) => { tabRefs.current[index] = element }}
                id={`hydra-${panelKey}-panel-tab-${tab.id}`}
                type="button"
                className={css.tabSelect}
                role="tab"
                aria-selected={tab.id === activeId}
                aria-description={tab.kind === 'files' && filesDirty ? 'Unsaved changes' : undefined}
                aria-controls={`hydra-${panelKey}-panel-surface-${tab.id}`}
                tabIndex={tab.id === activeId ? 0 : -1}
                title={tab.label}
                onClick={() => { selectTab(tab.id) }}
                onKeyDown={(event) => { moveTab(event, index) }}
              >
                {tab.kind === 'files' && <IconFolderOpenOutline16 size={13} />}
                {tab.kind === 'side-chat' && <IconNewChatOutline16 size={13} />}
                {tab.kind === 'browser' && <IconGlobeOutline14 size={13} />}
                {tab.kind === 'terminal' && <IconApiOutline14 size={13} />}
                {tab.kind === 'review' && <IconChecklistOutline14 size={13} />}
                <span>{tab.label}</span>
                {tab.kind === 'files' && filesDirty && <span className={css.dirtyMark} aria-hidden="true"><IconDotFill8 /></span>}
              </button>
              <button
                type="button"
                className={css.tabClose}
                aria-label={`Close ${tab.label}`}
                title={`Close ${tab.label} (Delete)`}
                disabled={tab.id === `chat:${props.mainSessionId ?? ''}` || (tab.kind === 'files' && filesSaving) || (tab.kind === 'terminal' && closingTerminals.has(tab.terminalId))}
                onClick={() => { void closeTab(tab.id) }}
              >
                <IconCloseOutline16 size={12} />
              </button>
            </div>
          ))}
        </div>}
        {lab.active && activeTab?.kind === 'browser' && labTabs !== undefined &&
          <div className={css.tabs} role="tablist" aria-label="Browser website tabs">
            {labTabs.tabs.map(tab => <div key={tab.id} className={css.tab} data-active={tab.id === labTabs.activeTabId || undefined}>
              <button type="button" role="tab" aria-selected={tab.id === labTabs.activeTabId} className={css.tabSelect}
                aria-expanded={api?.actOnLabTab === undefined ? undefined : tabMenuId === tab.id}
                onClick={() => { setTabMenuId(undefined); void runLabCommand(() => api?.selectLabTab?.(tab.id) ?? Promise.resolve()) }}
                onContextMenu={(event) => {
                  if (api?.actOnLabTab === undefined) return
                  event.preventDefault()
                  tabMenuAnchor.current = event.currentTarget
                  setTabMenuId(tab.id)
                }}
                onKeyDown={(event) => {
                  if (api?.actOnLabTab === undefined || (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey))) return
                  event.preventDefault()
                  tabMenuAnchor.current = event.currentTarget
                  setTabMenuId(tab.id)
                }}>
                <WebsiteIcon />
                <span>[{tab.id}] {tab.title}{tab.id === lab.tabId ? ' · Agent' : ''}{tab.dialog ? ' · Dialog' : ''}{tab.muted ? ' · Muted' : ''}</span>
              </button>
              <button type="button" className={css.tabClose} aria-label={`Close website tab ${tab.id}`}
                onClick={() => { void runLabCommand(() => api?.closeLabTab?.(tab.id) ?? Promise.resolve()) }}>
                <IconCloseOutline16 size={12} />
              </button>
            </div>)}
            <button type="button" className={css.tabClose} aria-label="New website tab" disabled={labSubmitting}
              onClick={() => { void runLabCommand(() => api?.newLabTab?.() ?? Promise.resolve()) }}><IconPlusOutline16 /></button>
          </div>}
        {lab.active && activeTab?.kind === 'browser' && tabMenu !== undefined && api?.actOnLabTab !== undefined && <div
          className={css.labToolbar} role="group" aria-label={`Actions for tab ${tabMenu.id}`}
          onKeyDown={(event) => { if (event.key === 'Escape') { event.preventDefault(); closeTabMenu() } }}>
          <button type="button" ref={tabMenuFirst} className={css.labAction} onClick={() => { closeTabMenu(async () => { await api.newLabTab?.() }) }}>New tab</button>
          <button type="button" className={css.labAction} disabled={tabMenu.id === lab.tabId || tabMenu.source === true}
            onClick={() => { closeTabMenu(async () => { await api.navigateLabTab?.(tabMenu.id, 'reload') }) }}>Reload tab</button>
          <button type="button" className={css.labAction} onClick={() => { closeTabMenu(async () => { await api.actOnLabTab?.(tabMenu.id, 'duplicate') }) }}>Duplicate tab</button>
          <button type="button" className={css.labAction} onClick={() => { closeTabMenu(async () => { await api.actOnLabTab?.(tabMenu.id, 'mute') }) }}>
            {tabMenu.muted ? 'Unmute tab' : 'Mute tab'}
          </button>
          <button type="button" className={css.labAction} onClick={() => { closeTabMenu(async () => { await api.closeLabTab?.(tabMenu.id) }) }}>Close tab</button>
          <button type="button" className={css.labAction} disabled={!labTabs?.tabs.some(tab => tab.id !== tabMenu.id && tab.id !== lab.tabId)}
            onClick={() => { closeTabMenu(async () => { await api.actOnLabTab?.(tabMenu.id, 'close-others') }) }}>Close other tabs</button>
          <button type="button" className={css.labAction} disabled={!labTabs?.tabs.some(tab => tab.id > tabMenu.id && tab.id !== lab.tabId)}
            onClick={() => { closeTabMenu(async () => { await api.actOnLabTab?.(tabMenu.id, 'close-right') }) }}>Close tabs to the right</button>
        </div>}
        {lab.active && activeTab?.kind === 'browser' && <form className={css.labToolbar} onSubmit={(event) => {
          event.preventDefault()
          if (api?.openUrl && labCanOpen) void runLabCommand(() => api.openUrl?.(labAddress.trim()) ?? Promise.resolve())
        }}>
          {visibleLabTab !== undefined && visibleLabTab.source !== true && api?.navigateLabTab !== undefined && <fieldset
            className={css.labNavigation} aria-label="Browser navigation"
            disabled={lab.running && visibleLabTab.id === lab.tabId}>
            {([
              ['back', 'Back', IconChevronLeftOutline14, visibleLabTab.canGoBack === true],
              ['forward', 'Forward', IconChevronRightOutline14, visibleLabTab.canGoForward === true],
              visibleLabTab.loading === true ? ['stop', 'Stop loading', IconStopFill16, true] as const : ['reload', 'Reload', IconRefreshOutline14, true] as const,
            ] as const).map(([action, label, Icon, enabled]) => (
              <button key={action} type="button" className={css.labAction} aria-label={label} title={label}
                disabled={!enabled || (labSubmitting && action !== 'stop')}
                onClick={() => { void runLabCommand(() => api.navigateLabTab?.(visibleLabTab.id, action) ?? Promise.resolve(), action !== 'stop') }}>
                <span aria-hidden="true"><Icon size={14} /></span>
              </button>
            ))}
          </fieldset>}
          {props.open && visibleLabTab !== undefined && visibleLabTab.loading !== true && api?.readLabSiteInfo !== undefined &&
            <LabSiteInformation key={`${visibleLabTab.id}:${visibleLabTab.url}`} tabId={visibleLabTab.id} url={visibleLabTab.url} read={api.readLabSiteInfo} />}
          <input ref={labAddressInput} aria-label="Website URL" type="url" data-hydra-control="compact" placeholder="https://example.com" value={labAddress}
            onChange={(event) => { setLabAddress(event.target.value) }} disabled={!labCanOpen || labSubmitting} required />
          {labCanOpen && <button type="submit" className={css.labAction} disabled={labSubmitting}>
            {visibleLabTab?.source === true || (lab.running && visibleLabTab?.id === lab.tabId) ? 'Open in new tab' : 'Open'}
          </button>}
          {api?.toggleLabBookmark !== undefined && <button type="button" className={css.labAction} aria-label="Bookmark this page"
            title={bookmarked ? 'Remove bookmark (Ctrl+D)' : 'Bookmark this page (Ctrl+D)'} aria-pressed={bookmarked}
            disabled={operablePage === undefined || labSubmitting} onClick={toggleBookmark}>
            <span aria-hidden="true">{bookmarked ? <IconStarFill16 /> : <IconStarOutline16 />}</span>
          </button>}
          {api?.labBookmarks !== undefined && <button type="button" ref={bookmarksButton} className={css.labAction} aria-expanded={bookmarksOpen}
            onClick={() => { setBookmarksOpen(open => !open) }}>Bookmarks</button>}
          {(hasHistory || hasDownloads || api?.printLabPage !== undefined || api?.saveLabPdf !== undefined
            || api?.viewLabSource !== undefined || api?.toggleLabDevTools !== undefined) && <button type="button" className={css.labAction}
            ref={actionsButton} aria-label="Page actions" title="Page actions" aria-expanded={documentMenuOpen} disabled={actionsKey === undefined}
            onClick={() => { setDocumentMenuPage(documentMenuOpen ? undefined : actionsKey) }}>
            <span aria-hidden="true"><IconEllipsisOutline16 /></span>
          </button>}
          {api?.findLabPage !== undefined && <button type="button" ref={findButton} className={css.labAction}
            aria-label="Find in page" title="Find in page (Ctrl+F)" aria-expanded={findOpen} disabled={findPageKey === undefined}
            onClick={() => { if (findOpen) closeFind(); else openFind() }}><IconSearchOutline16 size={14} /></button>}
          {api?.zoomLabPage !== undefined && visibleLabTab?.zoomPercent !== undefined && <button type="button" className={css.labAction}
            aria-label={`Page zoom, ${visibleLabTab.zoomPercent}%`} aria-expanded={zoomOpen} disabled={pageKey === undefined}
            onClick={() => { setFindPage(undefined); setZoomTabId(zoomOpen ? undefined : operablePage?.id) }}>
            {visibleLabTab.zoomPercent}%
          </button>}
          {visibleLabTab !== undefined && api?.toggleLabAnnotation !== undefined &&
            <button type="button" className={css.labAction} aria-pressed={annotatingTabId === visibleLabTab.id}
              disabled={labSubmitting || visibleLabTab.id === lab.tabId || visibleDialog !== undefined
                || !visibleLabTab.origin || props.annotationSessionId === undefined}
              onClick={() => { void runLabCommand(() => api.toggleLabAnnotation?.(visibleLabTab.id) ?? Promise.resolve()) }}>
              Annotate
            </button>}
          {lab.running && <>
            <span role="status">{lab.tabId === undefined ? 'Browser task running' : `Agent tab [${lab.tabId}]`}</span>
            <button type="button" className={css.labAction} disabled={labSubmitting}
              onClick={() => {
                if (api?.stopLabTask) void runLabCommand(() => api.stopLabTask?.() ?? Promise.resolve())
              }}>Stop and take over</button>
          </>}
        </form>}
        {documentMenuOpen && <div className={css.labToolbar} role="group" aria-label="Page actions">
          {hasHistory && <button type="button" className={css.labAction} title="History (Ctrl+H)" onClick={() => { openRecords('history') }}>
            History
          </button>}
          {hasDownloads && <button type="button" className={css.labAction} title="Downloads (Ctrl+J)" onClick={() => { openRecords('downloads') }}>
            Downloads
          </button>}
          {api?.printLabPage !== undefined && <button type="button" className={css.labAction} disabled={labSubmitting || pageKey === undefined}
            onClick={() => { documentCommand(api.printLabPage) }}>Print…</button>}
          {api?.saveLabPdf !== undefined && <button type="button" className={css.labAction} disabled={labSubmitting || pageKey === undefined}
            onClick={() => { documentCommand(api.saveLabPdf) }}>Save as PDF…</button>}
          {api?.viewLabSource !== undefined && <button type="button" className={css.labAction} disabled={labSubmitting || pageKey === undefined}
            onClick={() => { documentCommand(api.viewLabSource) }}>View page source</button>}
          {api?.toggleLabDevTools !== undefined && <button type="button" className={css.labAction} disabled={labSubmitting || pageKey === undefined}
            title="Developer Tools (F12)" aria-pressed={visibleLabTab?.devToolsOpen === true}
            onClick={() => { documentCommand(api.toggleLabDevTools) }}>Developer Tools</button>}
        </div>}
        {records !== undefined && api && (
          <BrowserRecordsDialog key={records} kind={records} source={api} close={() => { setRecords(undefined) }} />
        )}
        {lab.active && activeTab?.kind === 'browser' && bookmarksOpen && <div className={css.labBookmarks} role="region" aria-label="Saved bookmarks">
          {labBookmarks.length === 0 ? <span>No bookmarks yet</span> : labBookmarks.map(bookmark => (
            <div key={bookmark.id} className={css.labBookmark}>
              <button type="button" className={`${css.labAction} ${css.labBookmarkTitle}`} title={bookmark.url}
                disabled={visibleLabTab === undefined || labSubmitting} onClick={() => {
                  if (visibleLabTab === undefined) return
                  void runLabCommand(async () => {
                    await api?.openLabBookmark?.(visibleLabTab.id, bookmark.id)
                    setBookmarksOpen(false)
                  })
                }}>
                <WebsiteIcon />
                <span>{bookmark.title}</span>
              </button>
              <button type="button" className={css.labAction} aria-label={`Remove bookmark ${bookmark.title}`}
                disabled={labSubmitting} onClick={() => {
                  bookmarksButton.current?.focus()
                  void runLabCommand(async () => { await api?.removeLabBookmark?.(bookmark.id) })
                }}><IconCloseOutline16 size={12} /></button>
            </div>
          ))}
        </div>}
        {findOpen && findablePage !== undefined && api?.findLabPage !== undefined &&
          <LabFindBar tabId={findablePage.id} find={api.findLabPage} close={closeFind} error={setPanelError} focusVersion={findFocus} />}
        {zoomOpen && <div className={css.labToolbar} role="group" aria-label="Page zoom">
          <button type="button" className={css.labAction} aria-label="Zoom page out" disabled={labSubmitting || (operablePage.zoomPercent ?? 100) <= 30}
            onClick={() => { zoomPage('out') }}><IconMinusOutline16 /></button>
          <button type="button" className={css.labAction} aria-label="Reset page zoom" disabled={labSubmitting || operablePage.zoomPercent === 100}
            onClick={() => { zoomPage('reset') }}>Reset to 100%</button>
          <button type="button" className={css.labAction} aria-label="Zoom page in" disabled={labSubmitting || (operablePage.zoomPercent ?? 100) >= 300}
            onClick={() => { zoomPage('in') }}><IconPlusOutline16 /></button>
        </div>}
        {lab.active && activeTab?.kind === 'browser' && visibleLabTab !== undefined && visibleDialog !== undefined && api?.respondLabDialog !== undefined && (
          <LabDialogForm key={`${visibleLabTab.id}:${visibleDialog.id}`} dialog={visibleDialog}
            respond={async (accept, promptText) => {
              const response = { tabId: visibleLabTab.id, dialogId: visibleDialog.id, accept,
                ...(promptText === undefined ? {} : { promptText }) }
              await runLabCommand(() => api.respondLabDialog?.(response) ?? Promise.resolve(), false)
            }} />
        )}
        {lab.active && activeTab?.kind === 'browser' && visibleLabTab !== undefined && visibleDialog === undefined
          && visibleSitePermission !== undefined && api?.respondLabDialog !== undefined && (
          <LabSitePermissionForm key={`${visibleLabTab.id}:${visibleSitePermission.id}`} prompt={visibleSitePermission} busy={labSubmitting}
            respond={(permissionDecision) => {
              void runLabCommand(() => api.respondLabDialog?.({
                tabId: visibleLabTab.id, dialogId: visibleSitePermission.id, permissionDecision,
              }) ?? Promise.resolve())
            }} />
        )}
        {creating && <div className={css.panelStatus} role="status">Creating side chat…</div>}
        {lab.active && activeTab?.kind === 'browser' && (labTabs?.recoverableTabs ?? 0) > 0 && api?.actOnLabTab && (
          <div className={css.labToolbar} role="group" aria-label="Browser recovery">
            <span role="status">Browser restarted.</span>
            <button type="button" className={css.labAction}
              disabled={labSubmitting || visibleLabTab === undefined || visibleLabTab.id === lab.tabId}
              onClick={() => {
                if (visibleLabTab !== undefined) void runLabCommand(() => api.actOnLabTab?.(visibleLabTab.id, 'restore') ?? Promise.resolve())
              }}>Restore tabs</button>
          </div>
        )}
        {panelError !== undefined && <div className={css.panelError}>
          <span role="alert">{panelError}</span>
          <button type="button" className={css.tabClose} aria-label="Dismiss panel error" onClick={() => { setPanelError(undefined) }}><IconCloseOutline16 size={14} /></button>
        </div>}
      </header>
      <div className={css.panelBody}>
        {tabs.map(tab => (
          <div
            className={css.surface}
            id={`hydra-${panelKey}-panel-surface-${tab.id}`}
            role="tabpanel"
            aria-labelledby={`hydra-${panelKey}-panel-tab-${tab.id}`}
            hidden={tab.id !== activeId}
            data-panel-kind={tab.kind}
            data-resource-address={tab.kind === 'side-chat' ? tab.resourceAddress : undefined}
            key={tab.id}
          >
            {tab.kind === 'browser' && (nativeBrowser === undefined
              ? <div ref={viewportRef} className={css.viewport} aria-label="Browser page" />
              : <NativeBrowserPane api={nativeBrowser} active={props.open && tab.id === activeId}
                viewport={viewportRef} onEmpty={() => { removeTab(tab.id) }} />)}
            {tab.kind === 'files' && (
              <DesktopFilesPanel
                key={filesWorkspaceId ?? 'no-workspace'}
                workspaceId={filesWorkspaceId}
                active={props.open && tab.id === activeId}
                focusSearch={filesFocus}
                onDirtyChange={setFilesDirty}
                onSavingChange={setFilesSaving}
                destination={props.fileDestination}
                onOpenBrowser={nativeBrowser?.openFile}
                onOpenTerminal={(cwd) => {
                  if (props.terminalLocation === 'bottom' && props.onBottomTerminal !== undefined) props.onBottomTerminal(cwd)
                  else selectPanel('terminal', cwd)
                }}
              />
            )}
            {tab.kind === 'side-chat' && props.terminalGroup === undefined && (
              <div className={css.sideChat}>{tab.resourceAddress !== undefined
                ? props.renderResourceChat?.(tab.resourceAddress)
                : tab.sessionId === undefined ? null : tab.sessionId === props.mainSessionId && props.renderMainChat !== undefined
                  ? props.renderMainChat() : props.renderSideChat(tab.sessionId)}</div>
            )}
            {tab.kind === 'terminal' && <DesktopTerminalPanel
              open={props.open && tab.id === activeId && !closingTerminals.has(tab.terminalId)}
              terminalId={tab.terminalId}
              workspaceId={tab.workspaceId}
              cwd={tab.cwd}
              terminalLabel={tab.label.replace('Terminal', terminalGroup === undefined ? 'Right terminal' : 'Bottom terminal')}
              sessionTitle={props.sessionTitle}
              onNewTerminal={() => { selectPanel('terminal') }}
              onEmpty={() => { removeTab(tab.id) }}
              embedded
            />}
            {tab.kind === 'review' && props.terminalGroup === undefined && props.renderReview()}
          </div>
        ))}
        {tabs.length === 0 && (
          <div className={css.emptyPanel}>
            <strong>Choose a panel</strong>
            <span>No panel is open.</span>
            <PanelOptions
              chatOnly={props.chatOnly}
              cards terminalOnly={terminalGroup !== undefined}
              activeKind={activeTab?.kind} creating={creating} workspaceOnly={workspaceOnly} onSelect={selectPanel}
              filesAvailable={filesAvailable} terminalAvailable={terminalAvailable} browserAvailable={browserAvailable}
            />
            {terminalGroup === undefined && <div className={css.rightToolsActions} data-right-tools-actions>
              {props.renderSlot?.('layout.rightTools.actions', {})}
            </div>}
          </div>
        )}
      </div>
    </section>
  )
}
