// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, renderHook } from '@testing-library/react'
import { createRef } from 'react'
import { afterEach, expect, it, vi } from 'vitest'
import { useAnchoredMaxHeight } from '../src/useAnchoredMaxHeight.ts'
import { useDismissOnOutsidePointer } from '../src/useDismissOnOutsidePointer.ts'

afterEach(() => { cleanup(); vi.restoreAllMocks() })

it('fits an anchored surface on resize, scroll and anchor changes and releases listeners', () => {
  const element = document.createElement('div')
  let bottom = 100
  const measure = vi.spyOn(element, 'getBoundingClientRect').mockImplementation(() => ({ bottom }) as DOMRect)
  const ref = { current: element }
  const hook = renderHook(({ cap, signal }) => useAnchoredMaxHeight(ref, cap, signal), { initialProps: { cap: 200, signal: 0 } })
  expect(hook.result.current).toBe(88)
  bottom = 400
  act(() => { window.dispatchEvent(new Event('resize')) })
  expect(hook.result.current).toBe(200)
  bottom = 3
  act(() => { window.dispatchEvent(new Event('scroll')) })
  expect(hook.result.current).toBe(0)
  bottom = 200
  hook.rerender({ cap: 150, signal: 1 })
  expect(hook.result.current).toBe(150)
  hook.unmount()
  const count = measure.mock.calls.length
  window.dispatchEvent(new Event('resize'))
  window.dispatchEvent(new Event('scroll'))
  expect(measure).toHaveBeenCalledTimes(count)
})

it('leaves a closed surface at the requested cap without attaching measurement listeners', () => {
  const ref = createRef<HTMLElement>()
  const hook = renderHook(() => useAnchoredMaxHeight(ref, 180, false))
  expect(hook.result.current).toBe(180)
})

it('dismisses an open surface only for outside nodes and removes the listener when closed', () => {
  const root = createRef<HTMLElement>()
  const setOpen = vi.fn()
  function Surface({ open }: { open: boolean }) {
    useDismissOnOutsidePointer(root, open, setOpen)
    return <section ref={root}><button>Inside</button></section>
  }
  const view = render(<Surface open />)
  fireEvent.pointerDown(view.getByRole('button'))
  expect(setOpen).not.toHaveBeenCalled()
  document.dispatchEvent(new Event('pointerdown'))
  expect(setOpen).toHaveBeenCalledExactlyOnceWith(false)
  const event = new Event('pointerdown')
  Object.defineProperty(event, 'target', { value: window })
  document.dispatchEvent(event)
  expect(setOpen).toHaveBeenCalledOnce()
  view.rerender(<Surface open={false} />)
  fireEvent.pointerDown(document.body)
  expect(setOpen).toHaveBeenCalledOnce()
})

it('handles an outside pointer when the mounted surface has been withdrawn', () => {
  const root = createRef<HTMLElement>()
  const setOpen = vi.fn()
  renderHook(() => { useDismissOnOutsidePointer(root, true, setOpen) })
  fireEvent.pointerDown(document.body)
  expect(setOpen).toHaveBeenCalledExactlyOnceWith(false)
})
