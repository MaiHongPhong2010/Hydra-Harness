// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react'
import { NativeWindowTitleBar } from '@hydraharness/harness-client-ui-layout/src/client/NativeWindowTitleBar.tsx'

function bridge() {
  return { ready: vi.fn(async () => {}), action: vi.fn(async () => {}), menu: vi.fn(async () => {}) }
}

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('NativeWindowTitleBar', () => {
  it('announces mounted chrome and keeps panel controls in the same header', () => {
    const api = bridge()
    const view = render(<NativeWindowTitleBar bridge={api}><button type="button">Toggle right panel</button></NativeWindowTitleBar>)
    expect(api.ready).toHaveBeenCalledOnce()
    const header = view.getByTestId('native-window-titlebar')
    expect(header.hasAttribute('data-desktop-titlebar')).toBe(true)
    expect(header.textContent).toContain('Hydra Harness')
    expect(view.getByTestId('native-window-panels').contains(view.getByRole('button', { name: 'Toggle right panel' }))).toBe(true)
  })

  it('anchors the native popup in rounded physical client pixels until it closes', async () => {
    const api = bridge()
    let closeMenu!: () => void
    api.menu.mockImplementationOnce(() => new Promise<void>((resolve) => { closeMenu = resolve }))
    vi.stubGlobal('devicePixelRatio', 1.5)
    const view = render(<NativeWindowTitleBar bridge={api} />)
    const file = view.getByRole('button', { name: 'File' })
    vi.spyOn(file, 'getBoundingClientRect').mockReturnValue({ left: 10.25, bottom: 35.5 } as DOMRect)
    fireEvent.click(file)
    expect(api.menu).toHaveBeenCalledWith('file', 15, 53)
    expect(file.getAttribute('aria-expanded')).toBe('true')
    await act(async () => { closeMenu() })
    expect(file.getAttribute('aria-expanded')).toBe('false')
  })

  it('supports keyboard menu focus, popup invocation and listener cleanup', async () => {
    const api = bridge()
    const view = render(<NativeWindowTitleBar bridge={api} />)
    const file = view.getByRole('button', { name: 'File' })
    const viewMenu = view.getByRole('button', { name: 'View' })
    fireEvent.keyDown(window, { key: 'F10' })
    expect(document.activeElement).toBe(file)
    fireEvent.keyDown(file, { key: 'ArrowLeft' })
    expect(document.activeElement).toBe(viewMenu)
    fireEvent.keyDown(viewMenu, { key: 'ArrowRight' })
    expect(document.activeElement).toBe(file)
    fireEvent.keyDown(file, { key: 'ArrowDown' })
    expect(api.menu).toHaveBeenLastCalledWith('file', 0, 0)
    fireEvent.keyDown(window, { key: 'e', altKey: true })
    expect(document.activeElement).toBe(view.getByRole('button', { name: 'Edit' }))
    expect(api.menu).toHaveBeenLastCalledWith('edit', 0, 0)
    await act(async () => {})
    view.unmount()
    const calls = api.menu.mock.calls.length
    fireEvent.keyDown(window, { key: 'v', altKey: true })
    expect(api.menu).toHaveBeenCalledTimes(calls)
  })

  it('routes each window button without starting a drag', () => {
    const api = bridge()
    const view = render(<NativeWindowTitleBar bridge={api} />)
    fireEvent.click(view.getByRole('button', { name: 'Minimize window' }))
    fireEvent.click(view.getByRole('button', { name: 'Maximize or restore window' }))
    fireEvent.click(view.getByRole('button', { name: 'Close window' }))
    expect(api.action.mock.calls).toEqual([['minimize'], ['toggle-maximize'], ['close']])
  })

  it('refuses synthetic caption gestures', () => {
    const api = bridge()
    const view = render(<NativeWindowTitleBar bridge={api} />)
    const gap = view.getByTestId('native-window-drag')
    fireEvent.mouseDown(gap, { button: 0, detail: 1 })
    fireEvent.mouseDown(gap, { button: 2, detail: 1 })
    fireEvent.doubleClick(gap, { button: 0, detail: 2 })
    expect(api.action).not.toHaveBeenCalled()
  })

  it('reports rejected bridge operations without losing controls', async () => {
    const api = bridge()
    const error = new Error('Native command unavailable')
    api.ready.mockRejectedValueOnce(error)
    api.menu.mockRejectedValueOnce(error)
    api.action.mockRejectedValueOnce(error)
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const view = render(<NativeWindowTitleBar bridge={api} />)
    fireEvent.click(view.getByRole('button', { name: 'File' }))
    fireEvent.click(view.getByRole('button', { name: 'Minimize window' }))
    await waitFor(() => { expect(warn).toHaveBeenCalledTimes(3) })
    expect(warn).toHaveBeenCalledWith('Hydra window chrome:', error)
    expect(view.getByRole('button', { name: 'File' }).getAttribute('aria-expanded')).toBe('false')
  })
})
