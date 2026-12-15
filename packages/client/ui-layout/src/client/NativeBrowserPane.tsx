/** Trusted controls for pages hosted in separate native webviews. */
import { useCallback, useEffect, useId, useRef, useState, type RefObject } from 'react'
import {
  Button,
  IconChevronLeftOutline14, IconChevronRightOutline14, IconCloseOutline16,
  IconPlusOutline16, IconRefreshOutline14, IconSearchOutline16, Menu,
  IconGlobeOutline14, IconMinusOutline16, IconStarFill16, IconStarOutline16, IconVolumeOffOutline16, IconVolumeOutline16,
  type MenuEntry,
} from '@hydraharness/harness-client-ui-primitives'
import type { BrowserClearDataScope, BrowserDownloadEntry, BrowserHistoryEntry, DesktopBrowserBounds } from './DesktopBrowserPanel.tsx'
import css from './DesktopBrowserPanel.module.css'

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
  find: { query: string; count: number; index: number | null; limited: boolean } | null
}

interface BrowserState {
  active: number | null
  tabs: NativeTab[]
  downloadStatus?: string | null
  uploadStatus?: string | null
}

interface Bookmark {
  id: string
  url: string
  title: string
  favicon?: string
}

interface AgentProfiles {
  profiles: { id: string; modifiedAt?: number | null; selected: boolean; claimed: boolean }[]
  selected: string | null
}

type Request = { kind: 'state' | 'new' }
  | { kind: 'select' | 'close' | 'duplicate' | 'closeOthers' | 'closeRight' | 'back' | 'forward' | 'reload'; tab: number }
  | { kind: 'navigate'; tab: number; url: string }
  | { kind: 'agentPaused'; tab: number; paused: boolean }
  | { kind: 'openBookmark'; tab: number; id: string }
  | { kind: 'setBookmark'; tab: number; url: string; saved: boolean }
  | { kind: 'find'; tab: number; query: string }
  | { kind: 'findStep'; tab: number; backwards: boolean }
  | { kind: 'pageZoom'; tab: number; action: 'in' | 'out' | 'reset' }
  | { kind: 'setMuted'; tab: number; muted: boolean }

interface NativeBrowserNavigation {
  /** Bind Agent actions to the conversation displayed by this window. */
  bindSession?(session: string | null): Promise<void>
  /**
   * Read saved Agent logins for the natively bound current chat.
   * @returns opaque profile IDs, availability and the current selection without cookie values.
   */
  agentProfiles?(): Promise<AgentProfiles>
  /**
   * Switch the current chat's Agent login after closing its Agent tabs.
   * @param profile - an available saved login ID, or null for the current chat profile.
   * @returns the acknowledged selection and refreshed profile availability.
   */
  selectAgentProfile?(profile: string | null): Promise<AgentProfiles>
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
  /** Open a supported workspace file in an isolated preview tab. */
  openFile?: (path: string, root: string) => Promise<boolean>
  /** Track keyboard focus in the shell-rendered Browser controls. */
  setControlsFocus(focused: boolean): Promise<void>
  /** Position or hide the native page. */
  setBounds(bounds: DesktopBrowserBounds): void
}

interface NativeBrowserManagement {
  /** Select a local folder for future downloads, or cancel. */
  pickDownloadDirectory(): Promise<string | null>
  /** Read the Browser profile's recent downloads. */
  downloads(): Promise<BrowserDownloadEntry[]>
  /** Open a completed entry's file with the desktop's associated application. */
  openDownload(id: string): Promise<void>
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
  const [state, setState] = useState<BrowserState>({ active: null, tabs: [] })
  const [address, setAddress] = useState('')
  const [bookmarks, setBookmarks] = useState<Bookmark[]>([])
  const [findOpen, setFindOpen] = useState(false)
  const [findText, setFindText] = useState('')
  const [error, setError] = useState<string>()
  const [tabMenu, setTabMenu] = useState<{ tab: number; button: HTMLButtonElement; point?: DOMRect }>()
  const [agentProfiles, setAgentProfiles] = useState<AgentProfiles>()
  const [profileDraft, setProfileDraft] = useState<string | null>(null)
  const [profilesOpen, setProfilesOpen] = useState(false)
  const [profileBusy, setProfileBusy] = useState<'load' | 'apply'>()
  const [profileError, setProfileError] = useState<string>()
  const profileOperation = useRef({ generation: 0, ready: false, busy: false })
  const profileField = useId()
  const editing = useRef(false)
  const pane = useRef<HTMLDivElement>(null)
  const field = useRef<HTMLInputElement>(null)
  const findField = useRef<HTMLInputElement>(null)
  const findToggle = useRef<HTMLButtonElement>(null)
  const reportFocus = useCallback((focused: boolean) => {
    void api.setControlsFocus(focused).catch((reason: unknown) => { setError(String(reason)) })
  }, [api])
  const tab = state.tabs.find(entry => entry.id === state.active)
  const menuTab = active ? state.tabs.find(entry => entry.id === tabMenu?.tab) : undefined
  const bookmarked = bookmarks.some(entry => entry.url === tab?.url)
  const findTab = findOpen && active && tab?.url && !tab.loading && !tab.loadFailed ? tab.id : undefined
  const query = findText.trim()
  const matches = tab?.find?.query === query ? tab.find : null
  const profileUnavailable = profileDraft !== null && !agentProfiles?.profiles.some(profile =>
    profile.id === profileDraft && (!profile.claimed || profile.selected))
  const matchLabel = query === '' ? '0/0' : matches === null ? '…'
    : matches.count === 0 ? '0/0' : matches.limited ? `${matches.count}+ matches`
      : matches.index === null ? `${matches.count} matches` : `${matches.index}/${matches.count}`

  useEffect(() => {
    const reset = () => {
      profileOperation.current.generation += 1
      profileOperation.current.ready = false
      profileOperation.current.busy = false
      setAgentProfiles(undefined)
      setProfileDraft(null)
      setProfilesOpen(false)
      setProfileBusy(undefined)
      setProfileError(undefined)
    }
    reset()
    window.addEventListener('hydra:browser-agent-session-changed', reset)
    return () => {
      profileOperation.current.generation += 1
      profileOperation.current.ready = false
      window.removeEventListener('hydra:browser-agent-session-changed', reset)
    }
  }, [api])

  const loadAgentProfiles = async () => {
    if (!api.agentProfiles || profileOperation.current.busy) return
    const generation = ++profileOperation.current.generation
    profileOperation.current.busy = true
    profileOperation.current.ready = false
    setProfileBusy('load')
    setProfileError(undefined)
    setProfilesOpen(true)
    try {
      const profiles = await api.agentProfiles()
      if (generation !== profileOperation.current.generation) return
      setAgentProfiles(profiles)
      setProfileDraft(profiles.selected)
      profileOperation.current.ready = true
      setProfilesOpen(profiles.profiles.length > 0)
    } catch (reason: unknown) {
      if (generation === profileOperation.current.generation) setProfileError(String(reason))
    } finally {
      if (generation === profileOperation.current.generation) {
        profileOperation.current.busy = false
        setProfileBusy(undefined)
      }
    }
  }

  const applyAgentProfile = async () => {
    if (!api.selectAgentProfile || !profileOperation.current.ready || profileOperation.current.busy) return
    const candidate = agentProfiles?.profiles.find(profile => profile.id === profileDraft)
    if (profileDraft !== null && (!candidate || candidate.claimed && !candidate.selected)) return
    const generation = ++profileOperation.current.generation
    profileOperation.current.busy = true
    setProfileBusy('apply')
    setProfileError(undefined)
    try {
      const profiles = await api.selectAgentProfile(profileDraft)
      if (generation !== profileOperation.current.generation) return
      setAgentProfiles(profiles)
      setProfileDraft(profiles.selected)
      setProfilesOpen(profiles.profiles.length > 0)
      const snapshot = await api.request({ kind: 'state' })
      if (generation === profileOperation.current.generation) setState(snapshot)
    } catch (reason: unknown) {
      if (generation === profileOperation.current.generation) setProfileError(String(reason))
    } finally {
      if (generation === profileOperation.current.generation) {
        profileOperation.current.busy = false
        setProfileBusy(undefined)
      }
    }
  }

  useEffect(() => {
    if (!active || api.basicNavigation) return
    let latest = 0
    const refresh = () => {
      const request = ++latest
      void api.bookmarks().then((entries) => {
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
      if (!cancelled && snapshot !== undefined) setState(snapshot)
    }).catch((reason: unknown) => { if (!cancelled) setError(String(reason)) })
    return () => { cancelled = true }
  }, [api])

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
        if (!cancelled) setState(snapshot)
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
  }, [active, api])

  useEffect(() => {
    if (!editing.current) setAddress(tab?.url ?? '')
  }, [tab?.id, tab?.url])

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
    const focusAddress = () => {
      field.current?.focus()
      field.current?.select()
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.ctrlKey || event.altKey || event.shiftKey || event.metaKey || event.key.toLowerCase() !== 'l') return
      event.preventDefault()
      focusAddress()
    }
    window.addEventListener('keydown', onKeyDown)
    window.addEventListener('hydra:focus-browser-address', focusAddress)
    window.addEventListener('hydra:browser-tabs-empty', onEmpty)
    return () => {
      window.removeEventListener('keydown', onKeyDown)
      window.removeEventListener('hydra:focus-browser-address', focusAddress)
      window.removeEventListener('hydra:browser-tabs-empty', onEmpty)
    }
  }, [active, onEmpty])

  const act = async (request: Request) => {
    setError(undefined)
    try {
      const snapshot = await api.request(request)
      setState(snapshot)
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
    ...(!api.basicNavigation ? [{ id: 'setMuted', label: menuTab.muted ? 'Unmute tab' : 'Mute tab' }] : []),
    { type: 'separator', id: 'close-separator' },
    { id: 'close', label: 'Close tab', ...(!api.basicNavigation ? { hint: 'Ctrl+W' } : {}) },
    { id: 'closeOthers', label: 'Close other tabs', disabled: state.tabs.length === 1 },
    { id: 'closeRight', label: 'Close tabs to the right', disabled: state.tabs.at(-1)?.id === menuTab.id },
  ]

  const bookmarkRequest = (saved: boolean) => {
    if (!api.basicNavigation && tab?.url && !tab.loading && !tab.loadFailed) {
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
    if (api.basicNavigation) return
    setError(undefined)
    void api.removeBookmark(id).catch((reason: unknown) => { setError(String(reason)) })
  }

  const openFind = () => {
    setFindOpen(true)
    findField.current?.focus()
    findField.current?.select()
  }

  const closeFind = () => {
    setFindOpen(false)
    findToggle.current?.focus()
  }

  useEffect(() => {
    if (!active || api.basicNavigation) return
    window.addEventListener('hydra:find-page', openFind)
    return () => { window.removeEventListener('hydra:find-page', openFind) }
  }, [active, api])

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
      if (!cancelled) setState(snapshot)
    }).catch((reason: unknown) => { if (!cancelled) setError(String(reason)) })
    return () => { cancelled = true }
  }, [api, findTab, tab?.document, query])

  const stepFind = (backwards: boolean) => {
    if (findTab !== undefined && matches && matches.count > 0) void act({ kind: 'findStep', tab: findTab, backwards })
  }

  const status = state.uploadStatus ?? state.downloadStatus
  return <div className={css.nativeBrowser} ref={pane}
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
            <span aria-hidden="true"><IconGlobeOutline14 className={css.nativeFavicon} /></span>
            <span className={css.nativeBrowserLabel}>{label}</span>
          </button>
          {!api.basicNavigation && <button className={`${css.tabClose} ${css.tabMute}`} type="button"
            aria-label={`${entry.muted ? 'Unmute' : 'Mute'} browser tab ${label}`} aria-pressed={entry.muted}
            title={entry.muted ? 'Unmute tab' : 'Mute tab'} data-audible={entry.playingAudio || undefined} data-muted={entry.muted || undefined}
            onClick={() => { void act({ kind: 'setMuted', tab: entry.id, muted: !entry.muted }) }}>
            <span aria-hidden="true">{entry.muted ? <IconVolumeOffOutline16 size={14} /> : <IconVolumeOutline16 size={14} />}</span>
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
      if (tab === undefined) return
      editing.current = false
      void act({ kind: 'navigate', tab: tab.id, url: address })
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
        onChange={(event) => { editing.current = true; setAddress(event.currentTarget.value) }} />
      <button className={css.iconButton} type="submit" aria-label="Open browser address" title="Open address"
        disabled={tab === undefined || address.trim() === ''}><IconChevronRightOutline14 size={14} /></button>
      {tab?.agent && <Button size="sm" variant="outline"
        onClick={() => { void act({ kind: 'agentPaused', tab: tab.id, paused: !tab.agentPaused }) }}>
        {tab.agentPaused ? 'Return control' : 'Take over'}
      </Button>}
      {!api.basicNavigation && <button className={css.iconButton} type="button" aria-label="Bookmark this page" title="Bookmark this page (Ctrl+D)"
        aria-pressed={bookmarked} disabled={!tab?.url || tab.loading || tab.loadFailed} onClick={() => { bookmarkRequest(!bookmarked) }}>
        <span aria-hidden="true">{bookmarked ? <IconStarFill16 /> : <IconStarOutline16 />}</span>
      </button>}
      {!api.basicNavigation && <button ref={findToggle} className={css.iconButton} type="button" aria-label="Find in page" title="Find in page (Ctrl+F)"
        aria-expanded={findOpen} disabled={!tab?.url || tab.loadFailed} onClick={findOpen ? closeFind : openFind}>
        <IconSearchOutline16 size={14} />
      </button>}
      {!api.basicNavigation && tab !== undefined && <div className={css.pageZoom} role="group" aria-label="Browser page zoom">
        <button type="button" className={css.iconButton} title="Zoom out (Ctrl+-)" aria-label="Zoom out browser page"
          disabled={tab.zoomPercent <= 30} onClick={() => { void act({ kind: 'pageZoom', tab: tab.id, action: 'out' }) }}><IconMinusOutline16 /></button>
        <button type="button" className={css.pageZoomReset} title="Reset page zoom (Ctrl+0)" aria-label="Reset browser page zoom"
          onClick={() => { void act({ kind: 'pageZoom', tab: tab.id, action: 'reset' }) }}>{tab.zoomPercent}%</button>
        <button type="button" className={css.iconButton} title="Zoom in (Ctrl+=)" aria-label="Zoom in browser page"
          disabled={tab.zoomPercent >= 300} onClick={() => { void act({ kind: 'pageZoom', tab: tab.id, action: 'in' }) }}><IconPlusOutline16 /></button>
      </div>}
    </form>
    {api.agentProfiles && api.selectAgentProfile
      && (agentProfiles === undefined || agentProfiles.profiles.length > 0) && <div className={css.labToolbar}>
      <Button size="sm" variant="outline" aria-expanded={profilesOpen} aria-controls={`${profileField}-chooser`}
        disabled={profileBusy !== undefined} onClick={() => {
          if (profilesOpen) setProfilesOpen(false)
          else void loadAgentProfiles()
        }}>Restore Agent login</Button>
    </div>}
    {profilesOpen && <form id={`${profileField}-chooser`} className={css.labDialog} aria-label="Restore Agent login"
      onSubmit={(event) => { event.preventDefault(); void applyAgentProfile() }}>
      <p id={`${profileField}-help`}>Choose a saved Agent login. Applying closes the Agent tabs for this chat.</p>
      {agentProfiles !== undefined && <label className={css.agentProfileField} htmlFor={profileField}>
        Agent login
        <select id={profileField} data-hydra-control="compact" aria-describedby={`${profileField}-help`}
          value={profileDraft ?? ''} disabled={profileBusy !== undefined}
          onChange={(event) => { setProfileDraft(event.currentTarget.value || null); setProfileError(undefined) }}>
          <option value="">Current chat profile</option>
          {agentProfiles.profiles.map((profile, index) => <option key={profile.id} value={profile.id}
            disabled={profile.claimed && !profile.selected}>
            {`Saved login ${index + 1}${profile.modifiedAt == null ? '' : ` – ${new Date(profile.modifiedAt).toLocaleDateString()}`}${profile.claimed && !profile.selected ? ' — In use by another chat' : ''}`}
          </option>)}
        </select>
      </label>}
      {profileBusy !== undefined && <span role="status">{profileBusy === 'load' ? 'Loading saved logins…' : 'Applying login…'}</span>}
      {profileError !== undefined && <div className={css.panelError} role="alert">{profileError}</div>}
      <div className={css.labDialogActions}>
        <Button size="sm" variant="outline" disabled={profileBusy !== undefined} onClick={() => { setProfilesOpen(false) }}>Cancel</Button>
        <Button size="sm" variant="primary" type="submit" disabled={profileBusy !== undefined || agentProfiles === undefined || profileUnavailable || profileDraft === agentProfiles.selected}>Apply</Button>
      </div>
    </form>}
    {bookmarks.length > 0 && <div className={css.nativeBookmarks} role="group" aria-label="Browser bookmarks">
      {bookmarks.map(bookmark => <div key={bookmark.id} className={css.nativeBookmark}>
        <button className={css.bookmarkLabel} type="button" title={bookmark.url} disabled={tab === undefined}
          onClick={() => {
            editing.current = false
            if (tab !== undefined) void act({ kind: 'openBookmark', tab: tab.id, id: bookmark.id })
          }}
          onContextMenu={(event) => { event.preventDefault(); removeBookmark(bookmark.id) }}>
          <span aria-hidden="true"><IconGlobeOutline14 className={css.nativeFavicon} /></span>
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
    {error !== undefined
      ? <div className={css.panelError} role="alert">{error}</div>
      : tab?.loadFailed && !tab.loading && <div className={css.panelError} role="alert">Page could not load. Reload to try again.</div>}
    {status != null && <div className={css.panelStatus} role="status">{status}</div>}
    <div ref={viewport} aria-label="Browser page" aria-busy={tab?.loading || undefined} className={css.nativeBrowserViewport} />
  </div>
}
