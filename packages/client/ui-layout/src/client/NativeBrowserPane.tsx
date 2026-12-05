/** Trusted controls for pages hosted in separate native webviews. */
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react'
import {
  IconChevronLeftOutline14, IconChevronRightOutline14, IconCloseOutline16,
  IconPlusOutline16, IconRefreshOutline14, IconSearchOutline16, Menu,
  type MenuEntry,
} from '@hydraharness/harness-client-ui-primitives'
import type { BrowserClearDataScope, BrowserDownloadEntry, BrowserHistoryEntry, DesktopBrowserBounds } from './DesktopBrowserPanel.tsx'
import type { BrowserAutofillManagement } from './BrowserSection.tsx'
import css from './DesktopBrowserPanel.module.css'
import type { NativeSiteSettingsApi } from './NativeSiteSettings.tsx'
import { NativeBrowserDialog, type NativeDialog } from './NativeBrowserDialog.tsx'

interface NativeTab {
  id: number
  url: string
  title: string
  favicon?: string
  loading: boolean
  loadFailed: boolean
  zoomPercent: number
  muted: boolean
  playingAudio: boolean
  canGoBack: boolean
  canGoForward: boolean
  document: number
  agent?: boolean
  agentPaused?: boolean
  dialog?: NativeDialog | null
  find: { query: string; count: number; index: number | null; limited: boolean } | null
}

interface BrowserState {
  active: number | null
  tabs: NativeTab[]
  revision?: number
  downloadStatus?: string | null
  uploadStatus?: string | null
  canAnnotate?: boolean
}

interface Bookmark {
  id: string
  url: string
  title: string
  favicon?: string
}

type Request = { kind: 'state' | 'new' }
  | { kind: 'select' | 'close' | 'duplicate' | 'closeOthers' | 'closeRight' | 'back' | 'forward'; tab: number }
  | { kind: 'reload'; tab: number; bypassCache?: true }
  | { kind: 'navigate'; tab: number; url: string; activeOnly?: true }
  | { kind: 'agentPaused'; tab: number; paused: boolean }
  | { kind: 'handleUserDialog'; tab: number; document: number; id: string; accept: boolean; promptText?: string }
  | { kind: 'openBookmark'; tab: number; id: string }
  | { kind: 'setBookmark'; tab: number; url: string; saved: boolean }
  | { kind: 'find'; tab: number; query: string }
  | { kind: 'findStep'; tab: number; backwards: boolean }
  | { kind: 'pageZoom'; tab: number; action: 'in' | 'out' | 'reset' }
  | { kind: 'setMuted'; tab: number; muted: boolean }

interface NativeBrowserNavigation {
  /** Find, page zoom, tab audio and favicon state supplied by the native runtime. */
  pageControls?: true
  /** Browser-owned keyboard actions in the Windows page and its focused controls. */
  keyboardShortcuts?: true
  /** Personal bookmarks available independently of other profile managers. */
  bookmarks?: NativeBrowserManagement['bookmarks']
  /** Remove a bookmark from the shared personal profile. */
  removeBookmark?: NativeBrowserManagement['removeBookmark']
  /** Manage exact-origin access rules enforced by the native Browser. */
  siteSettings?: NativeSiteSettingsApi

  /** Password-free management callbacks supplied by the Windows encrypted vault. */
  autofill?: {
    status: BrowserAutofillManagement['autofillStatus']
    logins: BrowserAutofillManagement['logins']
    saveLogin: BrowserAutofillManagement['saveLogin']
    removeLogin: BrowserAutofillManagement['removeLogin']
    contacts: BrowserAutofillManagement['contacts']
    getContact: BrowserAutofillManagement['getContact']
    saveContact: BrowserAutofillManagement['saveContact']
    removeContact: BrowserAutofillManagement['removeContact']
  }
  /** Supported profile data scopes are cleared after the Settings confirmation. */
  data?: {
    scopes: readonly BrowserClearDataScope[]
    clear(scope: BrowserClearDataScope): Promise<void>
  }
  /** Saved personal visits in the native Browser profile. */
  history?: {
    list(): Promise<BrowserHistoryEntry[]>
    open(id: string): Promise<void>
    remove(id: string): Promise<void>
    clear(): Promise<void>
  }
  /** Host-approved file selection through the Windows session-owned Browser connection. */
  agentUploads?: true
  /** Read-only CDP metrics are available on the session-owned Browser connection. */
  agentCdpDiagnostics?: true
  /** Bind Agent actions to the conversation displayed by this window. */
  bindSession?(session: string | null): Promise<void>
  /**
   * Read or change tabs belonging to this window.
   * @param request - requested user browser action.
   * @returns the current tab inventory and navigation state.
   */
  request(request: Request): Promise<BrowserState>
  /**
   * Open a clicked link in a fresh tab or delegate an authorization link to the system browser.
   * @param url - absolute link target.
   * @returns whether a tab opened in this window.
   */
  openLink(url: string): Promise<boolean>
  /** Track keyboard focus in the shell-rendered Browser controls. */
  setControlsFocus(focused: boolean): Promise<void>
  /** Position or hide the native page. */
  setBounds(bounds: DesktopBrowserBounds): void
  /** Manual selections on the Browser page visible in this shell. */
  annotations?: {
    begin(tab: number): Promise<string>
    quick(ticket: string): Promise<string>
    poll(ticket: string): Promise<{ pending: boolean; annotation?: unknown }>
    cancel(ticket: string): Promise<void>
    deliver(annotation: unknown): void
  }
  /** Feed native selections into the current chat's draft attachments. */
  onAnnotation?(listener: (annotation: unknown) => void): () => void
  /** Download choices and receipts owned by the personal Browser profile. */
  downloadManagement?: Pick<NativeBrowserManagement,
    'pickDownloadDirectory' | 'downloads' | 'openDownload' | 'revealDownload' | 'removeDownload' | 'clearDownloads'>
}

interface NativeBrowserManagement {
  /** Select a local folder for future downloads, or cancel. */
  pickDownloadDirectory(): Promise<string | null>
  /** Read the Browser profile's recent downloads. */
  downloads(): Promise<BrowserDownloadEntry[]>
  /** Open a completed entry's file with the desktop's associated application. */
  openDownload(id: string): Promise<void>
  /** Select a completed entry's existing file in the system file manager when supported. */
  revealDownload?(id: string): Promise<void>
  /** Remove one entry from the download history. */
  removeDownload(id: string): Promise<void>
  /** Remove all entries from the download history. */
  clearDownloads(): Promise<void>
  /** Read the Browser profile's recent visits. */
  visits(): Promise<BrowserHistoryEntry[]>
  /** Open a recorded visit in the current window. */
  openVisit(id: string): Promise<void>
  /** Remove a recorded visit. */
  removeVisit(id: string): Promise<void>
  /** Clear the Browser profile's saved visits. */
  clearVisits(): Promise<void>
  /** Clear the selected category from the embedded Browser profile. */
  clearData(scope: BrowserClearDataScope): Promise<void>
  /** Read the shared Browser bookmark list. */
  bookmarks(): Promise<Bookmark[]>
  /** Remove a saved bookmark by its ID. */
  removeBookmark(id: string): Promise<void>
}

/** Native tab operations for the window that owns these controls. */
export type NativeBrowserApi = NativeBrowserNavigation & (
  { basicNavigation: true } | ({ basicNavigation?: false } & NativeBrowserManagement)
)

interface Props {
  api: NativeBrowserApi
  active: boolean
  viewport: RefObject<HTMLDivElement>
  onEmpty: () => void
}

/**
 * Render browser controls and reserve a region for the native page.
 * @param props - the owning window's browser bridge, visibility, viewport and close action.
 * @returns trusted tab strip, address form and page viewport.
 */
export function NativeBrowserPane({ api, active, viewport, onEmpty }: Props) {
  const pageControls = !api.basicNavigation || api.pageControls === true
  const [state, setState] = useState<BrowserState>({ active: null, tabs: [] })
  const [addressDraft, setAddressDraft] = useState<{ tabId: number; value: string }>()
  const [bookmarks, setBookmarks] = useState<Bookmark[]>([])
  const [findOpen, setFindOpen] = useState(false)
  const [findText, setFindText] = useState('')
  const [error, setError] = useState<string>()
  const [annotationTicket, setAnnotationTicket] = useState<string>()
  const [startingAnnotation, setStartingAnnotation] = useState(false)
  const [tabMenu, setTabMenu] = useState<{ tab: number; button: HTMLButtonElement; point?: DOMRect }>()
  const editing = useRef(false)
  const latestRevision = useRef(0)
  const addressFocusTab = useRef<number | null>(null)
  const pane = useRef<HTMLDivElement>(null)
  const field = useRef<HTMLInputElement>(null)
  const findField = useRef<HTMLInputElement>(null)
  const findToggle = useRef<HTMLButtonElement>(null)
  const reportFocus = useCallback((focused: boolean) => {
    void api.setControlsFocus(focused).catch((reason: unknown) => { setError(String(reason)) })
  }, [api])
  const focusAddress = useCallback(() => {
    field.current?.focus()
    field.current?.select()
  }, [])
  const acceptSnapshot = useCallback((snapshot: BrowserState, focusNewTab = false) => {
    if (snapshot.revision !== undefined) {
      if (snapshot.revision < latestRevision.current) return
      latestRevision.current = snapshot.revision
    }
    if (focusNewTab) {
      editing.current = false
      addressFocusTab.current = snapshot.active
    }
    setState(snapshot)
  }, [])
  useLayoutEffect(() => {
    if (active && addressFocusTab.current !== null && state.active === addressFocusTab.current) focusAddress()
    addressFocusTab.current = null
  }, [active, state, focusAddress])
  const tab = state.tabs.find(entry => entry.id === state.active)
  const address = addressDraft !== undefined && addressDraft.tabId === tab?.id
    ? addressDraft.value : tab?.url ?? ''
  const annotations = api.annotations
  const menuTab = active ? state.tabs.find(entry => entry.id === tabMenu?.tab) : undefined
  const bookmarked = bookmarks.some(entry => entry.url === tab?.url)
  const manualPage = !tab?.agent || tab.agentPaused === true
  const findTab = findOpen && active && manualPage && tab?.url && !tab.loading && !tab.loadFailed ? tab.id : undefined
  const query = findText.trim()
  const matches = tab?.find?.query === query ? tab.find : null
  const matchLabel = query === '' ? '0/0' : matches === null ? '…'
    : matches.count === 0 ? '0/0' : matches.limited ? `${matches.count}+ matches`
      : matches.index === null ? `${matches.count} matches` : `${matches.index}/${matches.count}`

  useEffect(() => {
    if (!active || !api.bookmarks) return
    const listBookmarks = api.bookmarks
    let latest = 0
    const refresh = () => {
      const request = ++latest
      void listBookmarks().then((entries) => {
        if (request === latest) setBookmarks(entries)
      }).catch((reason: unknown) => { if (request === latest) setError(String(reason)) })
    }
    window.addEventListener('hydra:browser-bookmarks-changed', refresh)
    refresh()
    return () => {
      latest += 1
      window.removeEventListener('hydra:browser-bookmarks-changed', refresh)
    }
  }, [active, api])

  useEffect(() => {
    let cancelled = false
    void api.request({ kind: 'state' }).then((snapshot) => {
      if (cancelled) return
      return snapshot.tabs.length === 0 ? api.request({ kind: 'new' }) : snapshot
    }).then((snapshot) => {
      if (!cancelled && snapshot !== undefined) acceptSnapshot(snapshot)
    }).catch((reason: unknown) => { if (!cancelled) setError(String(reason)) })
    return () => { cancelled = true }
  }, [api, acceptSnapshot])

  useEffect(() => {
    if (!active) return
    let cancelled = false
    let timer: ReturnType<typeof setTimeout>
    const schedule = () => {
      clearTimeout(timer)
      if (!cancelled) timer = setTimeout(refresh, 300)
    }
    const refresh = () => {
      clearTimeout(timer)
      void api.request({ kind: 'state' }).then((snapshot) => {
        if (!cancelled) acceptSnapshot(snapshot)
      }, (reason: unknown) => {
        if (!cancelled) setError(String(reason))
      }).finally(schedule)
    }
    schedule()
    window.addEventListener('hydra:browser-tab-state-changed', refresh)
    return () => {
      cancelled = true
      clearTimeout(timer)
      window.removeEventListener('hydra:browser-tab-state-changed', refresh)
    }
  }, [active, api, acceptSnapshot])

  useEffect(() => {
    setAddressDraft(draft => editing.current && draft?.tabId === tab?.id ? draft : undefined)
  }, [tab?.id, tab?.url])

  useEffect(() => {
    if (annotations === undefined || annotationTicket === undefined) return
    if (!active) {
      void annotations.cancel(annotationTicket).catch((reason: unknown) => { setError(String(reason)) })
      setAnnotationTicket(undefined)
      return
    }
    let stopped = false
    let timer: ReturnType<typeof setTimeout>
    const poll = async () => {
      try {
        const result = await annotations.poll(annotationTicket)
        if (stopped) return
        if (result.pending) {
          timer = setTimeout(() => { void poll() }, 120)
          return
        }
        if (result.annotation !== undefined) annotations.deliver(result.annotation)
        setAnnotationTicket(undefined)
      } catch (reason: unknown) {
        if (stopped) return
        setError(String(reason))
        setAnnotationTicket(undefined)
      }
    }
    void poll()
    return () => {
      stopped = true
      clearTimeout(timer)
      void annotations.cancel(annotationTicket).catch(() => {
        // The owning tab or Browser window can close before cancellation arrives.
      })
    }
  }, [active, annotationTicket, annotations])

  const annotate = async () => {
    if (annotations === undefined || tab === undefined) return
    if (annotationTicket !== undefined) {
      setAnnotationTicket(undefined)
      return
    }
    setStartingAnnotation(true)
    setError(undefined)
    try { setAnnotationTicket(await annotations.begin(tab.id)) }
    catch (reason: unknown) { setError(String(reason)) }
    finally { setStartingAnnotation(false) }
  }

  useEffect(() => {
    if (!active || annotations === undefined) return
    const quick = (event: Event) => {
      if (!(event instanceof CustomEvent) || typeof event.detail !== 'string') return
      setError(undefined)
      void annotations.quick(event.detail).then(setAnnotationTicket, (reason: unknown) => { setError(String(reason)) })
    }
    window.addEventListener('hydra:quick-annotation', quick)
    return () => { window.removeEventListener('hydra:quick-annotation', quick) }
  }, [active, annotations])

  useEffect(() => {
    if (!active) return
    const onFocus = () => { reportFocus(pane.current?.contains(document.activeElement) ?? false) }
    const onBlur = () => { reportFocus(false) }
    window.addEventListener('focus', onFocus)
    window.addEventListener('blur', onBlur)
    return () => {
      window.removeEventListener('focus', onFocus)
      window.removeEventListener('blur', onBlur)
    }
  }, [active, reportFocus])

  useEffect(() => {
    if (!active) return
    const focusNewTab = (event: Event) => {
      if (!(event instanceof CustomEvent)) return
      const snapshot = event.detail as BrowserState | null
      if (!snapshot || !Number.isSafeInteger(snapshot.revision)
        || !Number.isSafeInteger(snapshot.active) || !Array.isArray(snapshot.tabs)) return
      acceptSnapshot(snapshot, true)
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.ctrlKey || event.altKey || event.shiftKey || event.metaKey || event.key.toLowerCase() !== 'l') return
      event.preventDefault()
      focusAddress()
    }
    window.addEventListener('keydown', onKeyDown)
    window.addEventListener('hydra:focus-browser-address', focusAddress)
    window.addEventListener('hydra:browser-tab-opened', focusNewTab)
    window.addEventListener('hydra:browser-tabs-empty', onEmpty)
    return () => {
      window.removeEventListener('keydown', onKeyDown)
      window.removeEventListener('hydra:focus-browser-address', focusAddress)
      window.removeEventListener('hydra:browser-tab-opened', focusNewTab)
      window.removeEventListener('hydra:browser-tabs-empty', onEmpty)
    }
  }, [active, onEmpty, focusAddress, acceptSnapshot])

  const act = async (request: Request) => {
    setError(undefined)
    try {
      const snapshot = await api.request(request)
      acceptSnapshot(snapshot, request.kind === 'new' && api.keyboardShortcuts === true)
      if (request.kind === 'close' && snapshot.tabs.length === 0) onEmpty()
    } catch (reason: unknown) {
      setError(String(reason))
    }
  }

  const closeTabMenu = () => {
    if (document.activeElement?.closest('[role="menu"]')) tabMenu?.button.focus()
    setTabMenu(undefined)
  }
  const onTabMenuSelect = (kind: string) => {
    closeTabMenu()
    if (menuTab === undefined) return
    editing.current = false
    switch (kind) {
      case 'new': void act({ kind }); break
      case 'setMuted': void act({ kind, tab: menuTab.id, muted: !menuTab.muted }); break
      case 'reload':
      case 'duplicate':
      case 'close':
      case 'closeOthers':
      case 'closeRight':
        void act({ kind, tab: menuTab.id })
        break
    }
  }
  const anchorTabMenu = useCallback(() => tabMenu?.point ?? tabMenu?.button.getBoundingClientRect() ?? null, [tabMenu])
  useEffect(() => { if (!active) setTabMenu(undefined) }, [active])
  useEffect(() => {
    if (menuTab === undefined) return
    const menuShortcut = (event: Event) => {
      if (event instanceof CustomEvent && typeof event.detail === 'string') onTabMenuSelect(event.detail)
    }
    window.addEventListener('hydra:browser-tab-menu-shortcut', menuShortcut)
    return () => { window.removeEventListener('hydra:browser-tab-menu-shortcut', menuShortcut) }
  })
  const tabMenuEntries: MenuEntry[] = menuTab === undefined ? [] : [
    { id: 'new', label: 'New tab', ...(!api.basicNavigation ? { hint: 'Ctrl+T' } : {}) },
    { id: 'reload', label: 'Reload tab', ...(!api.basicNavigation ? { hint: 'Ctrl+R' } : {}) },
    { id: 'duplicate', label: 'Duplicate tab' },
    ...(pageControls ? [{ id: 'setMuted', label: menuTab.muted ? 'Unmute tab' : 'Mute tab' }] : []),
    { type: 'separator', id: 'close-separator' },
    { id: 'close', label: 'Close tab', ...(!api.basicNavigation ? { hint: 'Ctrl+W' } : {}) },
    { id: 'closeOthers', label: 'Close other tabs', disabled: state.tabs.length === 1 },
    { id: 'closeRight', label: 'Close tabs to the right', disabled: state.tabs.at(-1)?.id === menuTab.id },
  ]

  const bookmarkRequest = (saved: boolean) => {
    if (api.bookmarks && tab?.url && !tab.loading && !tab.loadFailed) {
      void act({ kind: 'setBookmark', tab: tab.id, url: tab.url, saved })
    }
  }

  useEffect(() => {
    if (!active) return
    const togglePage = () => { bookmarkRequest(!bookmarked) }
    window.addEventListener('hydra:bookmark-page', togglePage)
    return () => { window.removeEventListener('hydra:bookmark-page', togglePage) }
  })

  const removeBookmark = (id: string) => {
    if (!api.removeBookmark) return
    setError(undefined)
    void api.removeBookmark(id).catch((reason: unknown) => { setError(String(reason)) })
  }

  const openFind = () => {
    if (!manualPage) return
    setFindOpen(true)
    findField.current?.focus()
    findField.current?.select()
  }

  const closeFind = () => {
    setFindOpen(false)
    findToggle.current?.focus()
  }

  useEffect(() => {
    if (!active || !pageControls) return
    window.addEventListener('hydra:find-page', openFind)
    return () => { window.removeEventListener('hydra:find-page', openFind) }
  }, [active, api, pageControls])

  useEffect(() => {
    if (!findOpen || !active) return
    findField.current?.focus()
    findField.current?.select()
  }, [findOpen, active])

  useEffect(() => {
    if (findTab === undefined) return
    return () => { void api.request({ kind: 'find', tab: findTab, query: '' }).catch(() => {}) }
  }, [api, findTab])

  useEffect(() => {
    if (findTab === undefined) return
    let cancelled = false
    void api.request({ kind: 'find', tab: findTab, query }).then((snapshot) => {
      if (!cancelled) acceptSnapshot(snapshot)
    }).catch((reason: unknown) => { if (!cancelled) setError(String(reason)) })
    return () => { cancelled = true }
  }, [api, findTab, tab?.document, query, acceptSnapshot])

  const stepFind = (backwards: boolean) => {
    if (findTab !== undefined && matches && matches.count > 0) void act({ kind: 'findStep', tab: findTab, backwards })
  }

  const status = state.uploadStatus ?? state.downloadStatus
  return <div className={css.nativeBrowser} ref={pane}
    data-native-browser-shortcuts={active && api.keyboardShortcuts ? true : undefined}
    onKeyDownCapture={(event) => {
      if (!active || !api.keyboardShortcuts || event.altKey || event.metaKey || event.nativeEvent.isComposing) return
      const key = event.key.toLowerCase()
      const reload = key === 'f5' || (event.ctrlKey && key === 'r')
      if (reload) {
        event.preventDefault()
        event.stopPropagation()
        const bypassCache = event.shiftKey || (key === 'f5' && event.ctrlKey)
        if (!event.repeat && tab?.url && manualPage) {
          void act({ kind: 'reload', tab: tab.id, ...(bypassCache && { bypassCache: true }) })
        }
        return
      }
      if (!event.ctrlKey) return
      const numberedTab = /^[1-9]$/u.test(key)
      if (key !== 'tab' && (event.shiftKey || (!numberedTab && !['t', 'w', 'l', 'd'].includes(key)))) return
      event.preventDefault()
      event.stopPropagation()
      if (event.repeat) return
      if (key === 'l') { field.current?.focus(); field.current?.select(); return }
      if (key === 't') { editing.current = false; void act({ kind: 'new' }); return }
      if (tab === undefined) return
      if (key === 'w') { editing.current = false; void act({ kind: 'close', tab: tab.id }); return }
      if (key === 'd') { if (manualPage) bookmarkRequest(!bookmarked); return }
      const index = state.tabs.findIndex(entry => entry.id === tab.id)
      const next = numberedTab ? state.tabs[Number(key) - 1]
        : state.tabs[(index + state.tabs.length + (event.shiftKey ? -1 : 1)) % state.tabs.length]
      if (next !== undefined) { editing.current = false; void act({ kind: 'select', tab: next.id }) }
    }}
    onFocus={(event) => { if (!event.currentTarget.contains(event.relatedTarget)) reportFocus(true) }}
    onBlur={(event) => { if (!event.currentTarget.contains(event.relatedTarget)) reportFocus(false) }}>
    <div className={css.nativeBrowserTabs} aria-label="Browser tabs">
      {state.tabs.map((entry) => {
        const title = entry.title || entry.url || 'New tab'
        const label = entry.agent ? `Agent · ${title}` : title
        return <div key={entry.id} className={css.tab} data-active={entry.id === state.active || undefined}
          onContextMenu={(event) => {
            event.preventDefault()
            const button = event.currentTarget.querySelector('button')
            if (button) setTabMenu({ tab: entry.id, button, point: new DOMRect(event.clientX, event.clientY, 0, 0) })
          }}>
          <button className={css.tabSelect} type="button" title={label} data-hydra-control="action"
            aria-pressed={entry.id === state.active} aria-haspopup="menu" aria-expanded={menuTab?.id === entry.id}
            onKeyDown={(event) => {
              if (event.key !== 'ContextMenu' && !(event.shiftKey && event.key === 'F10')) return
              event.preventDefault()
              setTabMenu({ tab: entry.id, button: event.currentTarget })
            }}
            onClick={() => { editing.current = false; void act({ kind: 'select', tab: entry.id }) }}>
            {entry.favicon && <img className={css.nativeFavicon} src={entry.favicon} alt="" />}
            <span className={css.nativeBrowserLabel}>{label}</span>
          </button>
          {pageControls && <button className={`${css.tabClose} ${css.tabMute}`} type="button"
            aria-label={`${entry.muted ? 'Unmute' : 'Mute'} browser tab ${label}`}
            title={entry.muted ? 'Unmute tab' : 'Mute tab'} data-audible={entry.playingAudio || undefined} data-muted={entry.muted || undefined}
            onClick={() => { void act({ kind: 'setMuted', tab: entry.id, muted: !entry.muted }) }}>
            <span aria-hidden="true">{entry.muted ? '🔇' : '🔊'}</span>
          </button>}
          <button className={css.tabClose} type="button" aria-label={'Close browser tab ' + label}
            onClick={() => { editing.current = false; void act({ kind: 'close', tab: entry.id }) }}>
            <IconCloseOutline16 size={14} />
          </button>
        </div>
      })}
      <button className={css.iconButton} type="button" aria-label="New browser tab" title={api.basicNavigation ? 'New tab' : 'New tab (Ctrl+T)'}
        onClick={() => { editing.current = false; void act({ kind: 'new' }) }}>
        <IconPlusOutline16 size={16} />
      </button>
    </div>
    {menuTab !== undefined && <span data-browser-tab-menu hidden>
      <Menu open anchor={null} items={tabMenuEntries} onSelect={onTabMenuSelect} onClose={closeTabMenu}
        getAnchorRect={anchorTabMenu} portal compact autoFocus />
    </span>}
    <form className={css.nativeBrowserAddress} onSubmit={(event) => {
      event.preventDefault()
      if (tab === undefined || address.trim() === '') return
      editing.current = false
      void act({ kind: 'navigate', tab: tab.id, url: address,
        ...api.keyboardShortcuts === true ? { activeOnly: true } : {} })
    }}>
      <button className={css.iconButton} type="button" aria-label="Browser back" title="Back" disabled={!tab?.canGoBack}
        onClick={() => { if (tab !== undefined) void act({ kind: 'back', tab: tab.id }) }}>
        <IconChevronLeftOutline14 size={14} />
      </button>
      <button className={css.iconButton} type="button" aria-label="Browser forward" title="Forward" disabled={!tab?.canGoForward}
        onClick={() => { if (tab !== undefined) void act({ kind: 'forward', tab: tab.id }) }}>
        <IconChevronRightOutline14 size={14} />
      </button>
      <button className={css.iconButton} type="button" aria-label="Reload browser page"
        title={api.basicNavigation ? 'Reload' : 'Reload (Ctrl+R)'} disabled={tab === undefined}
        onClick={() => { if (tab !== undefined) void act({ kind: 'reload', tab: tab.id }) }}>
        <IconRefreshOutline14 size={14} />
      </button>
      <input ref={field} aria-label="Browser address" data-hydra-control="field"
        placeholder="Search Google or enter an address"
        spellCheck={false} value={address} disabled={tab === undefined}
        onFocus={() => { editing.current = true }} onBlur={() => { editing.current = false }}
        onChange={(event) => {
          if (tab === undefined) return
          editing.current = true
          setAddressDraft({ tabId: tab.id, value: event.currentTarget.value })
        }} />
      <button className={css.iconButton} type="submit" aria-label="Open browser address" title="Open address"
        disabled={tab === undefined || address.trim() === ''}><IconChevronRightOutline14 size={14} /></button>
      {tab?.agent && <button type="button" data-hydra-control="action"
        onClick={() => { void act({ kind: 'agentPaused', tab: tab.id, paused: !tab.agentPaused }) }}>
        {tab.agentPaused ? 'Return control' : 'Take over'}
      </button>}
      {annotations !== undefined && <button type="button" data-hydra-control="action"
        aria-pressed={annotationTicket !== undefined}
        disabled={startingAnnotation || !state.canAnnotate || !tab?.url || tab.loading || (tab.agent && !tab.agentPaused)}
        onClick={() => { void annotate() }}>
        {annotationTicket === undefined ? 'Annotate' : 'Cancel annotation'}
      </button>}
      {api.bookmarks && <button className={css.iconButton} type="button" aria-label="Bookmark this page" title={api.basicNavigation ? 'Bookmark this page' : 'Bookmark this page (Ctrl+D)'}
        aria-pressed={bookmarked} disabled={!tab?.url || tab.loading || tab.loadFailed} onClick={() => { bookmarkRequest(!bookmarked) }}>
        <span aria-hidden="true">{bookmarked ? '★' : '☆'}</span>
      </button>}
      {pageControls && <button ref={findToggle} className={css.iconButton} type="button" aria-label="Find in page" title="Find in page (Ctrl+F)"
        aria-expanded={findOpen} disabled={!manualPage || !tab?.url || tab.loadFailed} onClick={findOpen ? closeFind : openFind}>
        <IconSearchOutline16 size={14} />
      </button>}
      {pageControls && tab !== undefined && <div className={css.pageZoom} role="group" aria-label="Browser page zoom">
        <button type="button" className={css.iconButton} title="Zoom out (Ctrl+-)" aria-label="Zoom out browser page"
          disabled={!manualPage || tab.zoomPercent <= 30} onClick={() => { void act({ kind: 'pageZoom', tab: tab.id, action: 'out' }) }}>−</button>
        <button type="button" className={css.pageZoomReset} title="Reset page zoom (Ctrl+0)" aria-label="Reset browser page zoom"
          disabled={!manualPage} onClick={() => { void act({ kind: 'pageZoom', tab: tab.id, action: 'reset' }) }}>{tab.zoomPercent}%</button>
        <button type="button" className={css.iconButton} title="Zoom in (Ctrl+=)" aria-label="Zoom in browser page"
          disabled={!manualPage || tab.zoomPercent >= 300} onClick={() => { void act({ kind: 'pageZoom', tab: tab.id, action: 'in' }) }}>+</button>
      </div>}
    </form>
    {bookmarks.length > 0 && <div className={css.nativeBookmarks} role="group" aria-label="Browser bookmarks">
      {bookmarks.map(bookmark => <div key={bookmark.id} className={css.nativeBookmark}>
        <button className={css.bookmarkLabel} type="button" title={bookmark.url} disabled={tab === undefined}
          onClick={() => {
            editing.current = false
            if (tab !== undefined) void act({ kind: 'openBookmark', tab: tab.id, id: bookmark.id })
          }}
          onContextMenu={(event) => { event.preventDefault(); removeBookmark(bookmark.id) }}>
          {bookmark.favicon && <img className={css.nativeFavicon} src={bookmark.favicon} alt="" />}
          <span className={css.nativeBrowserLabel}>{bookmark.title}</span>
        </button>
        <button className={css.tabClose} type="button" aria-label={`Remove bookmark ${bookmark.title}`}
          onClick={() => { removeBookmark(bookmark.id) }}><IconCloseOutline16 size={14} /></button>
      </div>)}
    </div>}
    {findOpen && <div className={css.nativeBrowserAddress} role="search" aria-label="Find in the browser page">
      <input ref={findField} data-hydra-control="field" aria-label="Find in page" placeholder="Find in page"
        value={findText} maxLength={256} spellCheck={false} onChange={(event) => { setFindText(event.currentTarget.value) }}
        onKeyDown={(event) => {
          if (event.nativeEvent.isComposing) return
          if (event.key === 'Enter') { event.preventDefault(); stepFind(event.shiftKey) }
          if (event.key === 'Escape') { event.stopPropagation(); closeFind() }
        }} />
      <span className={css.findCount} role="status" aria-label="Find results">{matchLabel}</span>
      <button type="button" className={css.iconButton} aria-label="Previous match" title="Previous match (Shift+Enter)"
        disabled={!matches?.count} onClick={() => { stepFind(true) }}><IconChevronLeftOutline14 size={14} /></button>
      <button type="button" className={css.iconButton} aria-label="Next match" title="Next match (Enter)"
        disabled={!matches?.count} onClick={() => { stepFind(false) }}><IconChevronRightOutline14 size={14} /></button>
      <button type="button" className={css.iconButton} aria-label="Close find bar" title="Close find bar (Esc)"
        onClick={closeFind}><IconCloseOutline16 size={14} /></button>
    </div>}
    {tab?.dialog && <NativeBrowserDialog key={tab.dialog.id} dialog={tab.dialog} disabled={!tab.agentPaused}
      respond={async (accept, promptText) => {
        if (!tab.dialog) return
        const snapshot = await api.request({
          kind: 'handleUserDialog', tab: tab.id, document: tab.dialog.document, id: tab.dialog.id, accept,
          ...promptText === undefined ? {} : { promptText },
        })
        acceptSnapshot(snapshot)
      }} />}
    {error !== undefined
      ? <div className={css.panelError} role="alert">{error}</div>
      : tab?.loadFailed && !tab.loading && <div className={css.panelError} role="alert">Page could not load. Reload to try again.</div>}
    {status != null && <div className={css.panelStatus} role="status">{status}</div>}
    <div ref={viewport} aria-label="Browser page" aria-busy={tab?.loading || undefined} className={css.nativeBrowserViewport} />
  </div>
}
