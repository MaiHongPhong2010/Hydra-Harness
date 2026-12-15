/**
 * Three-column shell frame, registered into the built-in 'root' slot (the web
 * shell renders only 'root'). Owns the grid tracks (sidebar | center |
 * details), the drag handles (pointer capture + rAF throttle), the column
 * solver (columns.ts), and the child-slot render decisions: the sidebar slot
 * renders HERE with live parameters from the column solve, and the
 * session-aware occupants render in fixed column positions; strict entries
 * gate themselves on current-session availability while session-maybe
 * entries retain identity. Pure component: everything arrives
 * through the three framework shares — zero cordis or framework imports,
 * zero self-made hooks.
 */
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { CSSProperties, ReactNode } from 'react'
import type { SessionId, WorkspaceId } from '@hydraharness/harness-client-runtime/client'
import type { InjectFace, HostObservable, PropsRenderSlots, PropsRuntime, PropsStore } from '@hydraharness/harness-client-ui-slots'
import type { SettingsScopeSnapshot } from '@hydraharness/harness-client-runtime/client'
import type { DesktopPreferences } from '../preferences.ts'
import { IconNewChatOutline16, IconPanelLeftOutline16, useDialogFocus } from '@hydraharness/harness-client-ui-primitives'
import {
  computeColumns, DETAILS_COLLAPSE_BELOW,
  SIDEBAR_AUTO_COLLAPSE, SIDEBAR_COLLAPSE_BELOW, SIDEBAR_DEFAULT,
} from './columns.ts'
import type { createLayoutStore } from './stores.ts'
import { DesktopBrowserPanel, DesktopPanelControls } from './DesktopBrowserPanel.tsx'
import { DesktopTitleBar } from './DesktopTitleBar.tsx'
import { NativeWindowTitleBar } from './NativeWindowTitleBar.tsx'
import type { DesktopTitleBarAction } from './DesktopTitleBar.tsx'
import type { ResourceChatRequest } from './service.ts'
import { ResourceChat } from './ResourceChat.tsx'
import css from './AppFrame.module.css'

/** Dragging (or stepping) the right panel narrower than this closes it instead. */
const DESKTOP_BROWSER_COLLAPSE_BELOW = 240
const DESKTOP_TERMINAL_MIN = 240

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value))
}

/** Full composed props: runtime share + child-slot render share + store share. */
export type AppFrameProps =
  & PropsRuntime<'root'>
  & PropsRenderSlots<'sidebar' | 'conversation' | 'details' | 'review' | 'shell.overlay' | 'layout.rightTools.actions'>
  & PropsStore<ReturnType<typeof createLayoutStore>>
  & InjectFace<{ hooks: {
    desktopPreferences: HostObservable<SettingsScopeSnapshot<DesktopPreferences>>
    resourceChatRequest: HostObservable<ResourceChatRequest | undefined>
  } }>
  & { consumeResourceChatRequest: (sequence: number) => void }
  & { createSideSession: () => Promise<SessionId>; startSession?: () => void; openFolder?: () => Promise<void> }

/** Center column grid item (session-body building block). */
function CenterColumn(props: { children?: ReactNode }) {
  return <div className={css.centerCol}>{props.children}</div>
}

/** Details column grid item; width 0 keeps the subtree mounted (never unmount on close). */
function DetailsColumn(props: { children?: ReactNode; mobile: boolean; open: boolean; onClose: () => void }) {
  const panel = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => { panel.current?.toggleAttribute('inert', props.mobile && !props.open) }, [props.mobile, props.open])
  useDialogFocus(props.mobile && props.open, panel, props.onClose)
  return <div ref={panel} className={css.detailsCol}
    hidden={props.mobile && !props.open}
    role={props.mobile && props.open ? 'dialog' : undefined}
    aria-modal={props.mobile && props.open ? true : undefined}
    aria-label={props.mobile ? 'Details' : undefined}
    tabIndex={props.mobile && props.open ? -1 : undefined}>{props.children}</div>
}

/**
 * One drag handle: pointer capture, rAF-throttled delta reports against the drag-start origin.
 * `side` keys the hover-reveal CSS to the owning column.
 */
function DragHandle(props: {
  side: 'sidebar' | 'details' | 'browser' | 'terminal'
  axis?: 'x' | 'y'
  left?: number
  label?: string
  min?: number
  max?: number
  value?: number
  onStart: () => void
  onDrag: (delta: number) => void
  onEnd?: () => void
  onStep?: (delta: number) => void
}) {
  const [dragging, setDragging] = useState(false)
  const origin = useRef(0)
  const latest = useRef(0)
  const frame = useRef<number | null>(null)
  const axis = props.axis ?? 'x'
  const desktop = props.side === 'browser' || props.side === 'terminal'
  const callbacks = useRef({ onStart: props.onStart, onDrag: props.onDrag, onEnd: props.onEnd, onStep: props.onStep })
  callbacks.current = { onStart: props.onStart, onDrag: props.onDrag, onEnd: props.onEnd, onStep: props.onStep }
  const position = useCallback((event: React.PointerEvent<HTMLDivElement>) => axis === 'x' ? event.clientX : event.clientY, [axis])

  const onPointerDown = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault()
    e.currentTarget.setPointerCapture(e.pointerId)
    origin.current = position(e)
    latest.current = position(e)
    callbacks.current.onStart()
    setDragging(true)
  }, [position])
  const onPointerMove = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (!e.currentTarget.hasPointerCapture(e.pointerId)) return
    latest.current = position(e)
    frame.current ??= requestAnimationFrame(() => {
      frame.current = null
      callbacks.current.onDrag(latest.current - origin.current)
    })
  }, [position])
  const onPointerUp = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (!e.currentTarget.hasPointerCapture(e.pointerId)) return
    e.currentTarget.releasePointerCapture(e.pointerId)
    if (frame.current !== null) { cancelAnimationFrame(frame.current); frame.current = null }
    callbacks.current.onDrag(latest.current - origin.current)
    setDragging(false)
    callbacks.current.onEnd?.()
  }, [])
  const onKeyDown = useCallback((event: React.KeyboardEvent<HTMLDivElement>) => {
    const step = event.shiftKey ? 32 : 8
    const direction = axis === 'x'
      ? event.key === 'ArrowLeft' ? 1 : event.key === 'ArrowRight' ? -1 : 0
      : event.key === 'ArrowUp' ? 1 : event.key === 'ArrowDown' ? -1 : 0
    if (direction === 0 || callbacks.current.onStep === undefined) return
    event.preventDefault()
    callbacks.current.onStep(direction * step)
  }, [axis])

  return (
    <div
      className={desktop ? css.desktopResizeHandle : css.handle}
      style={props.left === undefined ? undefined : { left: props.left }}
      data-side={props.side}
      data-dragging={dragging || undefined}
      role="separator"
      aria-label={props.label}
      aria-orientation={axis === 'x' ? 'vertical' : 'horizontal'}
      aria-valuemin={props.min}
      aria-valuemax={props.max}
      aria-valuenow={props.value}
      tabIndex={0}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onKeyDown={onKeyDown}
    />
  )
}

/** The three-column frame; its desktop-only right panel starts closed (see module doc). */
export function AppFrame({
  useStore,
  useSessions,
  useWorkspaces,
  useDesktopPreferences,
  useResourceChatRequest,
  useResource,
  consumeResourceChatRequest,
  actions,
  renderSlot,
  SessionProvider,
  createSideSession,
  startSession,
  openFolder,
}: AppFrameProps) {
  const panels = useStore(s => s)
  const preferences = useDesktopPreferences(s => s.value)
  const resourceChatRequest = useResourceChatRequest(request => request)
  const [resourceChatsOpen, setResourceChatsOpen] = useState(false)
  const currentSessionId = useSessions(s => s.current)
  useEffect(() => {
    void window.hydraBrowser?.bindSession?.(currentSessionId ?? null)
      .catch((error: unknown) => { console.warn('Hydra Browser session:', error) })
  }, [currentSessionId])
  const currentSessionTitle = useSessions((s) => {
    const current = s.current
    if (current === undefined) return undefined
    const session = s.byId[current]
    return session?.title || session?.displayTitle
  })
  const detailsSession = useSessions((s) => {
    const current = s.current
    return current !== undefined && s.byId[current]?.blank === false ? current : undefined
  })
  const workspaceId = useWorkspaces(state => currentSessionId === undefined
    ? state.recentWorkspaceId
    : state.items.find(workspace => workspace.sessionIds.includes(currentSessionId))?.workspaceId)
  const selectedProjectId = useWorkspaces(state => state.items.find(workspace => workspace.workspaceId === workspaceId && workspace.kind !== 'task')?.workspaceId)
  const frameRef = useRef<HTMLDivElement | null>(null)
  const [viewport, setViewport] = useState(() => window.innerWidth)
  const [desktopViewport, setDesktopViewport] = useState(() => ({
    height: window.innerHeight,
    width: window.innerWidth,
  }))
  const terminalMax = Math.max(DESKTOP_TERMINAL_MIN, Math.floor(desktopViewport.height / 2))
  const [browserOpen, setBrowserOpen] = useState(false)
  const rustDesktop = window.hydraDesktop === undefined && window.hydraTerminal !== undefined
  const desktopControlsAvailable = window.hydraWindowChrome !== undefined || window.hydraDesktop !== undefined || rustDesktop
  const mobile = !desktopControlsAvailable && window.hydraNativeSettings === undefined && desktopViewport.width <= 600
  const [mobileSidebarOpen, setMobileSidebarOpen] = useState(false)
  const mobileNavigationButton = useRef<HTMLButtonElement>(null)
  const mobileSidebar = useRef<HTMLDivElement>(null)
  const previousMobileSidebarOpen = useRef(false)
  useLayoutEffect(() => {
    if (!mobileSidebarOpen && previousMobileSidebarOpen.current) mobileNavigationButton.current?.focus()
    previousMobileSidebarOpen.current = mobileSidebarOpen
  }, [mobileSidebarOpen])
  const closeMobileSidebar = useCallback(() => { setMobileSidebarOpen(false) }, [])
  useDialogFocus(mobile && mobileSidebarOpen, mobileSidebar, closeMobileSidebar)
  useEffect(() => { setMobileSidebarOpen(false) }, [currentSessionId, mobile])
  const [terminalOpen, setTerminalOpen] = useState(false)
  const [terminalRequest, setTerminalRequest] = useState<{ sequence: number; cwd?: string | undefined }>({ sequence: 0 })
  const openBottomTerminal = useCallback((cwd?: string) => {
    setTerminalRequest(current => ({ sequence: current.sequence + 1, cwd }))
    setTerminalOpen(true)
  }, [])
  const [terminalWorkspaces, setTerminalWorkspaces] = useState<Array<WorkspaceId | undefined>>([])
  const [browserExpanded, setBrowserExpanded] = useState(false)
  const fullSessions = useRef(new Map<SessionId, boolean>())
  if (currentSessionId !== undefined && preferences !== undefined && !fullSessions.current.has(currentSessionId)) {
    fullSessions.current.set(currentSessionId, preferences.fullView)
  }
  const fullView = (desktopControlsAvailable || window.hydraNativeSettings !== undefined)
    && currentSessionId !== undefined && fullSessions.current.get(currentSessionId) === true && !resourceChatsOpen
  const [browserWidth, setBrowserWidth] = useState<number>()
  const [terminalHeight, setTerminalHeight] = useState(() =>
    clamp(Math.round(window.innerHeight * 0.36), DESKTOP_TERMINAL_MIN, terminalMax))

  // A window resize is a rendering constraint, not a user preference. Keep
  // the preferred dimensions so a panel returns to its previous size when the
  // window grows again. The right panel has no drag ceiling, only the
  // physical cap of the window itself.
  // Follow viewport changes until an explicit drag or keyboard step sets a preference.
  const defaultBrowserWidth = Math.max(DESKTOP_BROWSER_COLLAPSE_BELOW, Math.round(desktopViewport.width * 0.42))
  const renderedBrowserWidth = Math.min(browserWidth ?? defaultBrowserWidth, desktopViewport.width)
  const renderedTerminalHeight = Math.min(terminalHeight, terminalMax)

  useEffect(() => {
    if (!terminalOpen) return
    setTerminalWorkspaces(current => current.includes(workspaceId) ? current : [...current, workspaceId])
  }, [terminalOpen, workspaceId])
  useEffect(() => {
    const preferences = window.hydraDesktop?.preferences ?? window.hydraNativeSettings
    preferences?.setContext?.(selectedProjectId)
  }, [selectedProjectId])

  useEffect(() => {
    const onResize = () => {
      setDesktopViewport({ height: window.innerHeight, width: window.innerWidth })
    }
    window.addEventListener('resize', onResize)
    return () => { window.removeEventListener('resize', onResize) }
  }, [])

  const lastSession = useRef(detailsSession)
  useLayoutEffect(() => {
    if (detailsSession === undefined) return
    if (lastSession.current !== undefined && lastSession.current !== detailsSession) {
      actions.closeDetails()
    }
    lastSession.current = detailsSession
  }, [actions, detailsSession])

  // Track the frame's own box (not the window): rAF-throttled ResizeObserver.
  useEffect(() => {
    const el = frameRef.current
    /* v8 ignore next -- the ref is always attached by effect time: the frame div renders unconditionally. */
    if (el === null) return
    let raf: number | null = null
    const observer = new ResizeObserver(() => {
      raf ??= requestAnimationFrame(() => {
        raf = null
        const width = el.getBoundingClientRect().width
        if (width > 0) setViewport(width)
      })
    })
    observer.observe(el)
    return () => {
      observer.disconnect()
      if (raf !== null) cancelAnimationFrame(raf)
    }
  }, [])

  // Narrow viewports auto-collapse the sidebar; the store mirror keeps
  // toggleSidebar's semantics right (narrow toggles flip the manual
  // re-expand override, stores.ts). Collapsed is decided here, so the
  // solver stays breakpoint-free: a narrow re-expand passes the preference
  // (or the default when the wide preference is closed) and the center
  // absorbs the squeeze.
  const narrow = viewport < SIDEBAR_AUTO_COLLAPSE
  useEffect(() => { if (!mobile) actions.setNarrow(narrow) }, [actions, narrow, mobile])
  const sidebarCollapsed = narrow ? !panels.narrowExpanded : panels.sidebar === 0
  const sidebarPreference = sidebarCollapsed
    ? 0
    : panels.sidebar === 0 ? SIDEBAR_DEFAULT : panels.sidebar
  const cols = computeColumns(viewport, sidebarPreference, detailsSession === undefined ? 0 : panels.details)
  const mobileDetailsOpen = mobile && detailsSession !== undefined && panels.details > 0
  const colsRef = useRef(cols)
  colsRef.current = cols

  // The drag base is the rendered width captured at drag start (grabbing a
  // viewport-clamped panel must not jump back to the stored preference);
  // it stays frozen for the whole gesture so dx deltas do not compound.
  const sidebarBase = useRef(0)
  const detailsBase = useRef(0)
  const browserBase = useRef(0)
  const terminalBase = useRef(0)
  // Track-level transitions pause for the whole gesture: eased tracks would
  // detach the column edge from the pointer (AppFrame.module.css).
  const [dragging, setDragging] = useState(false)
  const onDragEnd = useCallback(() => { setDragging(false) }, [])
  const onSidebarStart = useCallback(() => { sidebarBase.current = colsRef.current.sidebar; setDragging(true) }, [])
  const onDetailsStart = useCallback(() => { detailsBase.current = colsRef.current.details; setDragging(true) }, [])
  const onSidebarDrag = useCallback((dx: number) => {
    actions.setSidebar(sidebarBase.current + dx)
  }, [actions])
  const onDetailsDrag = useCallback((dx: number) => {
    actions.setDetails(detailsBase.current - dx)
  }, [actions])
  const onBrowserStart = useCallback(() => { browserBase.current = renderedBrowserWidth }, [renderedBrowserWidth])
  const onTerminalStart = useCallback(() => { terminalBase.current = renderedTerminalHeight }, [renderedTerminalHeight])
  const onBrowserDrag = useCallback((dx: number) => {
    const next = browserBase.current - dx
    if (next < DESKTOP_BROWSER_COLLAPSE_BELOW) { setBrowserOpen(false); return }
    setBrowserWidth(next)
  }, [])
  const onTerminalDrag = useCallback((dy: number) => {
    setTerminalHeight(clamp(terminalBase.current - dy, DESKTOP_TERMINAL_MIN, terminalMax))
  }, [terminalMax])

  const frame = (
    <div
      ref={frameRef}
      data-layout-frame
      data-mobile={mobile || undefined}
      className={css.frame}
      style={{ gridTemplateColumns: mobile ? '0px minmax(0, 1fr) 0px' : `${cols.sidebar}px minmax(0, 1fr) ${cols.details}px` }}
      data-sidebar-collapsed={sidebarCollapsed || undefined}
      data-details-collapsed={cols.details === 0 || undefined}
      data-dragging={dragging || undefined}
    >
      {mobile && mobileSidebarOpen && <div className={css.mobileBackdrop} aria-hidden="true" onClick={closeMobileSidebar} />}
      <div ref={mobileSidebar} className={css.sidebarCol} data-navigation-open={mobileSidebarOpen || undefined}
        role={mobile && mobileSidebarOpen ? 'dialog' : undefined} aria-modal={mobile && mobileSidebarOpen ? true : undefined}
        aria-label={mobile ? 'Navigation' : undefined} tabIndex={mobile && mobileSidebarOpen ? -1 : undefined}>
        {/* Render-site slot call with live column-solve output: a closed
            sidebar keeps the mounted slot at the compact-rail width, and the
            component sees its rendered state as owner params decided here
            (collapsed follows the resolved rail, so a derived auto-collapse
            renders the rail UI too). */}
        {renderSlot('sidebar', {
          collapsed: mobile ? false : sidebarCollapsed,
          width: mobile ? Math.min(320, desktopViewport.width - 48) : cols.sidebar,
          ...mobile ? { onToggleSidebar: closeMobileSidebar, onNavigate: closeMobileSidebar } : {},
        })}
      </div>
      <>
        {/* Both column occupants stay at fixed tree positions from first
            paint — no loading gate: a bare status line reads worse than
            the shell's own pending rendering. The conversation
            is session-maybe; the strict details entry naturally renders
            empty while no session is current. */}
        <CenterColumn>
          {mobile && <div className={css.mobileTopBar}>
            <button ref={mobileNavigationButton} type="button" className={css.mobileAction} aria-label="Open navigation" aria-haspopup="dialog" aria-expanded={mobileSidebarOpen} onClick={() => { setMobileSidebarOpen(true) }}><IconPanelLeftOutline16 size={22} /></button>
            <button type="button" className={css.mobileAction} aria-label="New chat" onClick={() => { startSession?.(); closeMobileSidebar() }}><IconNewChatOutline16 size={22} /></button>
          </div>}
          {fullView ? null : renderSlot('conversation', mobile ? { mobile: true } : {})}
        </CenterColumn>
        {mobileDetailsOpen && <div className={css.mobileDetailsBackdrop} aria-hidden="true" onClick={actions.closeDetails} />}
        <DetailsColumn mobile={mobile} open={mobileDetailsOpen} onClose={actions.closeDetails}>{renderSlot('details', {})}</DetailsColumn>
      </>
      <div className={css.overlayLayer} data-shell-overlay>
        {renderSlot('shell.overlay', {})}
      </div>
      {/* The collapsed rail is fixed-width: no resize handle while closed. */}
      {/* Keyboard steps start from the rendered width like a drag does, so a
          viewport-clamped column does not jump: ArrowRight grows the sidebar
          and ArrowLeft grows details, whose drag delta is inverted. Neither
          panel has a drag ceiling; min/max here are accessibility hints only
          (the collapse threshold, and the room the current viewport allows). */}
      {!mobile && !sidebarCollapsed && (
        <DragHandle
          side="sidebar"
          left={cols.sidebar}
          label="Resize sidebar"
          min={SIDEBAR_COLLAPSE_BELOW}
          max={viewport}
          value={cols.sidebar}
          onStart={onSidebarStart}
          onDrag={onSidebarDrag}
          onEnd={onDragEnd}
          onStep={(delta) => { actions.setSidebar(cols.sidebar - delta) }}
        />
      )}
      {!mobile && cols.details > 0 && (
        <DragHandle
          side="details"
          left={viewport - cols.details}
          label="Resize details panel"
          min={DETAILS_COLLAPSE_BELOW}
          max={viewport}
          value={cols.details}
          onStart={onDetailsStart}
          onDrag={onDetailsDrag}
          onEnd={onDragEnd}
          onStep={(delta) => { actions.setDetails(cols.details + delta) }}
        />
      )}
    </div>
  )
  const toggleBrowser = useCallback(() => {
    if (browserOpen) setBrowserExpanded(false)
    setBrowserOpen(!browserOpen)
  }, [browserOpen])
  useEffect(() => {
    if (!rustDesktop) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.repeat || !event.ctrlKey || event.altKey || event.shiftKey || event.metaKey || event.key.toLowerCase() !== 't') return
      event.preventDefault()
      event.stopPropagation()
      toggleBrowser()
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => { window.removeEventListener('keydown', onKeyDown, true) }
  }, [rustDesktop, toggleBrowser])
  const toggleExpanded = () => {
    if (!browserOpen) setBrowserOpen(true)
    setBrowserExpanded(!browserExpanded)
  }
  const onTitleBarAction = useCallback((action: DesktopTitleBarAction) => {
    switch (action) {
      case 'new-chat': startSession?.(); return
      case 'open-folder': void openFolder?.(); return
      case 'toggle-sidebar': actions.toggleSidebar(); return
      case 'toggle-bottom-panel': setTerminalOpen(open => !open); return
      case 'open-terminal':
        if (preferences?.terminalLocation === 'right') { setBrowserOpen(true); void window.hydraDesktop?.panels?.open?.('terminal') }
        else openBottomTerminal()
        return
      case 'open-browser': setBrowserOpen(true); return
      case 'settings': document.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')?.click(); return
      case 'undo': case 'redo': case 'cut': case 'copy': case 'paste': case 'delete': case 'select-all':
      case 'zoom-in': case 'zoom-out': case 'reset-zoom': case 'toggle-fullscreen': case 'close': case 'quit':
        void window.hydraDesktop?.chrome?.dispatch(action)
        return
      default: return
    }
  }, [actions, openFolder, startSession, preferences?.terminalLocation, openBottomTerminal])

  useEffect(() => {
    if (!rustDesktop) return
    const onDesktopAction = (event: Event) => {
      const action = (event as CustomEvent<unknown>).detail
      if (action === 'new-chat' || action === 'toggle-sidebar' || action === 'toggle-bottom-panel') onTitleBarAction(action)
    }
    window.addEventListener('hydra:desktop-action', onDesktopAction)
    return () => { window.removeEventListener('hydra:desktop-action', onDesktopAction) }
  }, [rustDesktop, onTitleBarAction])

  const desktopControls = (
    <DesktopPanelControls
      browserOpen={browserOpen}
      terminalOpen={terminalOpen}
      browserExpanded={browserExpanded}
      bottomControl={preferences?.bottomPanelControl ?? true}
      onToggleBrowser={toggleBrowser}
      onToggleTerminal={() => { setTerminalOpen(open => !open) }}
      onToggleExpanded={toggleExpanded}
    />
  )

  return (
    <div
      className={css.desktopShell}
      style={{
        '--desktop-browser-width': `${renderedBrowserWidth}px`,
        '--desktop-terminal-height': `${renderedTerminalHeight}px`,
        '--desktop-sidebar-width': `${cols.sidebar}px`,
      } as CSSProperties}
      data-browser-open={(browserOpen && !fullView) || undefined}
      data-full-view={fullView || undefined}
      data-terminal-open={terminalOpen || undefined}
      data-browser-expanded={browserExpanded || undefined}
    >
      {window.hydraWindowChrome !== undefined ? <NativeWindowTitleBar bridge={window.hydraWindowChrome}>
        {desktopControls}
      </NativeWindowTitleBar> : window.hydraDesktop !== undefined ? <DesktopTitleBar onAction={onTitleBarAction}>
        {desktopControls}
      </DesktopTitleBar> : rustDesktop && <div className={css.nativePanelControls} data-desktop-panel-controls>{desktopControls}</div>}
      <div className={css.desktopApp} data-desktop-shell>{frame}</div>
      <DesktopBrowserPanel
        open={browserOpen || fullView}
        chatOnly={!desktopControlsAvailable}
        resourceChatRequest={resourceChatRequest}
        onResourceChatRequestConsumed={consumeResourceChatRequest}
        onResourceChatsChange={setResourceChatsOpen}
        onEmpty={desktopControlsAvailable ? undefined : () => { setBrowserOpen(false) }}
        renderResourceChat={address => <ResourceChat address={address} useResource={useResource} SessionProvider={SessionProvider}
          renderChat={() => renderSlot('conversation', { secondary: true })} />}
        fullView={fullView}
        mainSessionId={fullView ? currentSessionId : undefined}
        annotationSessionId={currentSessionId}
        renderMainChat={() => renderSlot('conversation', {})}
        terminalLocation={preferences?.terminalLocation ?? 'bottom'}
        onBottomTerminal={openBottomTerminal}
        fileDestination={preferences?.fileOpenDestination ?? 'editor'}
        workspaceId={workspaceId}
        sessionTitle={currentSessionTitle}
        createSideSession={createSideSession}
        renderSideChat={sessionId => (
          <SessionProvider sessionId={sessionId}>
            {() => renderSlot('conversation', { secondary: true })}
          </SessionProvider>
        )}
        renderReview={() => renderSlot('review', {})}
        {...desktopControlsAvailable ? { renderSlot } : {}}
        onOpen={() => { setBrowserOpen(true) }}
      />
      {terminalWorkspaces.map((owner, index) => (
        <DesktopBrowserPanel
          key={owner ?? 'no-workspace'}
          terminalGroup={index + 1}
          workspaceId={owner}
          terminalRequest={owner === workspaceId ? terminalRequest : undefined}
          open={terminalOpen && !browserExpanded && owner === workspaceId}
          sessionTitle={currentSessionTitle}
          onOpen={() => { setTerminalOpen(true) }}
        />
      ))}
      {browserOpen && !browserExpanded && !fullView && (
        <DragHandle
          side="browser"
          label="Resize right panel"
          min={DESKTOP_BROWSER_COLLAPSE_BELOW}
          max={desktopViewport.width}
          value={renderedBrowserWidth}
          onStart={onBrowserStart}
          onDrag={onBrowserDrag}
          onStep={(delta) => {
            const next = renderedBrowserWidth + delta
            if (next < DESKTOP_BROWSER_COLLAPSE_BELOW) { setBrowserOpen(false); return }
            setBrowserWidth(next)
          }}
        />
      )}
      {terminalOpen && !browserExpanded && (
        <DragHandle
          side="terminal"
          axis="y"
          label="Resize Terminal panel"
          min={DESKTOP_TERMINAL_MIN}
          max={terminalMax}
          value={renderedTerminalHeight}
          onStart={onTerminalStart}
          onDrag={onTerminalDrag}
          onStep={(delta) => {
            setTerminalHeight(clamp(renderedTerminalHeight + delta, DESKTOP_TERMINAL_MIN, terminalMax))
          }}
        />
      )}
    </div>
  )
}
