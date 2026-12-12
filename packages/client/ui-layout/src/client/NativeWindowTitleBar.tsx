/** Windows window chrome backed by the Desktop's native command and popup owner. */
import { useEffect, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import css from './NativeWindowTitleBar.module.css'

declare global {
  interface Window {
    /** Available only when the native Desktop can replace its Windows titlebar. */
    hydraWindowChrome?: {
      ready(): Promise<void>
      action(action: 'drag' | 'minimize' | 'toggle-maximize' | 'close'): Promise<void>
      /** Popup anchor in physical client pixels, including WebView zoom and monitor scale. */
      menu(menu: 'file' | 'edit' | 'view', x: number, y: number): Promise<void>
    }
  }
}

const MENUS = ['file', 'edit', 'view'] as const
type NativeMenu = typeof MENUS[number]

function reportError(error: unknown) {
  console.warn('Hydra window chrome:', error)
}

/** Single-row native menus, panel controls and window actions; the sidebar owns branding. */
export function NativeWindowTitleBar({ bridge, children }: {
  bridge: NonNullable<Window['hydraWindowChrome']>
  children?: ReactNode
}) {
  const triggers = useRef<Array<HTMLButtonElement | null>>([])
  const [openMenu, setOpenMenu] = useState<NativeMenu | null>(null)

  useEffect(() => {
    void bridge.ready().catch(reportError)
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.repeat || event.ctrlKey || event.metaKey) return
      const index = MENUS.findIndex(menu => event.altKey && menu[0] === event.key.toLowerCase())
      if (index !== -1) {
        event.preventDefault()
        triggers.current[index]?.focus()
        triggers.current[index]?.click()
      } else if (event.key === 'F10' && !event.shiftKey && !event.altKey) {
        event.preventDefault()
        triggers.current[0]?.focus()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => { window.removeEventListener('keydown', onKeyDown) }
  }, [bridge])

  const showMenu = (menu: NativeMenu, trigger: HTMLButtonElement) => {
    const bounds = trigger.getBoundingClientRect()
    setOpenMenu(menu)
    void bridge.menu(menu, Math.round(bounds.left * window.devicePixelRatio), Math.round(bounds.bottom * window.devicePixelRatio))
      .catch(reportError)
      .finally(() => { setOpenMenu(null) })
  }

  return (
    <header className={css.bar} data-desktop-titlebar data-native-window-titlebar data-testid="native-window-titlebar">
      <span className={css.title} title="Hydra Harness">Hydra Harness</span>
      <nav className={css.menus} aria-label="Application menu">
        {MENUS.map((menu, index) => (
          <button
            key={menu}
            ref={(element) => { triggers.current[index] = element }}
            type="button"
            data-hydra-control="action"
            data-testid={`native-window-menu-${menu}`}
            className={css.menuTrigger}
            aria-haspopup="menu"
            aria-expanded={openMenu === menu}
            onClick={(event) => { showMenu(menu, event.currentTarget) }}
            onKeyDown={(event) => {
              if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
                event.preventDefault()
                showMenu(menu, event.currentTarget)
              } else if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
                event.preventDefault()
                triggers.current[(index + (event.key === 'ArrowRight' ? 1 : MENUS.length - 1)) % MENUS.length]?.focus()
              }
            }}
          >
            {menu[0]?.toUpperCase()}{menu.slice(1)}
          </button>
        ))}
      </nav>
      <div
        className={css.drag}
        data-testid="native-window-drag"
        onMouseDown={(event) => {
          if (!event.isTrusted || event.button !== 0 || event.detail > 1) return
          event.preventDefault()
          void bridge.action('drag').catch(reportError)
        }}
        onDoubleClick={(event) => {
          if (event.isTrusted && event.button === 0) void bridge.action('toggle-maximize').catch(reportError)
        }}
      />
      <div className={css.panels} data-testid="native-window-panels">{children}</div>
      <div className={css.windowControls} aria-label="Window controls">
        <button type="button" data-hydra-control="action" className={css.windowButton} data-testid="native-window-minimize" aria-label="Minimize window" title="Minimize window" onClick={() => { void bridge.action('minimize').catch(reportError) }}>
          <svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="M1 6.5h10" /></svg>
        </button>
        <button type="button" data-hydra-control="action" className={css.windowButton} data-testid="native-window-toggle-maximize" aria-label="Maximize or restore window" title="Maximize or restore window" onClick={() => { void bridge.action('toggle-maximize').catch(reportError) }}>
          <svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><rect x="1.5" y="1.5" width="9" height="9" /></svg>
        </button>
        <button type="button" data-hydra-control="action" className={`${css.windowButton} ${css.close}`} data-testid="native-window-close" aria-label="Close window" title="Close window" onClick={() => { void bridge.action('close').catch(reportError) }}>
          <svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d="m1.5 1.5 9 9m0-9-9 9" /></svg>
        </button>
      </div>
    </header>
  )
}
