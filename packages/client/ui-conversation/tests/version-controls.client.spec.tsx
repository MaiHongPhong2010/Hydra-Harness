// @vitest-environment jsdom
/** Shared version controls retain focus, navigation locks and recoverable failures. */
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, cleanup, fireEvent, render, renderHook, waitFor } from '@testing-library/react'
import type { ComponentProps } from 'react'
import type { ConversationVersion, SessionId } from '@hydraharness/harness-client-runtime/client'
import type { SessionVersionId } from '@hydraharness/harness-session/types'
import { makeTranslate } from '@hydraharness/harness-client-test-runtime'
import { en as commonEn } from '@hydraharness/harness-client-locale/src/locales/en.ts'
import { en } from '../src/client/locales.ts'
import { PromptVersionMenu } from '../src/client/PromptVersionMenu.tsx'
import { useVersionNavigation } from '../src/client/useVersionNavigation.ts'

const originalId = 'original' as SessionId
const editedId = 'edited' as SessionId
const original: ConversationVersion = { id: originalId, displayTitle: 'Original', running: false, blank: false, updatedAt: 0 }
const revision = { sessionId: editedId, conversationId: originalId, previousSessionId: originalId, turn: 2, createdAt: 1 }
const edited: ConversationVersion = { ...original, id: editedId, selected: true, revision }
const translate = makeTranslate(en, commonEn)

afterEach(() => { cleanup(); vi.restoreAllMocks() })

function menu(overrides: Partial<ComponentProps<typeof PromptVersionMenu>> = {}) {
  const openVersion = vi.fn<(id: ConversationVersion['id']) => void | Promise<void>>()
  const props: ComponentProps<typeof PromptVersionMenu> = { versions: [original, edited], sessionId: originalId,
    openVersion, children: 'Versions', className: undefined, t: translate, ...overrides }
  const view = render(<PromptVersionMenu {...props} />)
  const trigger = view.getByRole('button', { name: 'See versions' })
  return { ...view, trigger, openVersion }
}

describe('version picker', () => {
  it('focuses the selected version, supports keyboard traversal, and returns focus on Escape', async () => {
    const view = menu()
    fireEvent.keyDown(view.trigger, { key: 'ArrowDown' })
    expect(view.queryByRole('menu')).toBeNull()
    fireEvent.click(view.trigger)
    const first = view.getByRole('menuitem', { name: /Version 1.*Original conversation/ })
    const last = view.getByRole('menuitem', { name: /Version 2.*Latest.*Viewing.*Prompt 2.*From version 1/ })
    await waitFor(() => { expect(document.activeElement).toBe(last) })
    fireEvent.keyDown(last, { key: 'Home' })
    expect(document.activeElement).toBe(first)
    fireEvent.keyDown(first, { key: 'End' })
    expect(document.activeElement).toBe(last)
    fireEvent.keyDown(last, { key: 'ArrowDown' })
    expect(document.activeElement).toBe(first)
    fireEvent.keyDown(first, { key: 'ArrowUp' })
    expect(document.activeElement).toBe(last)
    fireEvent.keyDown(last, { key: 'Tab' })
    expect(view.getByRole('menu')).toBeTruthy()
    fireEvent.keyDown(last, { key: 'Escape' })
    expect(view.queryByRole('menu')).toBeNull()
    expect(document.activeElement).toBe(view.trigger)
    expect(view.openVersion).not.toHaveBeenCalled()
  })

  it('navigates once, disables the picker while waiting, and permits a retry after failure', async () => {
    const navigation = Promise.withResolvers<undefined>()
    const openVersion = vi.fn(() => navigation.promise)
    const view = menu({ openVersion })
    fireEvent.click(view.trigger)
    fireEvent.click(view.getByRole('menuitem', { name: /Version 1/ }))
    await waitFor(() => { expect(openVersion).toHaveBeenCalledWith(originalId) })
    expect(view.trigger.hasAttribute('disabled')).toBe(true)
    fireEvent.click(view.trigger)
    expect(view.queryByRole('menu')).toBeNull()
    await act(async () => { navigation.reject(new Error('History is offline')) })
    expect(view.getByRole('alert').textContent).toBe('History is offline')
    expect(view.trigger.hasAttribute('disabled')).toBe(false)
    openVersion.mockResolvedValue(undefined)
    fireEvent.click(view.trigger)
    fireEvent.click(view.getByRole('menuitem', { name: /Version 1/ }))
    await waitFor(() => { expect(openVersion).toHaveBeenCalledTimes(2) })
    await waitFor(() => { expect(view.queryByRole('alert')).toBeNull() })
  })

  it('keeps the current version selected without requesting navigation, using the session fallback', async () => {
    const view = menu({ versions: [original], disabled: false })
    fireEvent.click(view.trigger)
    const item = view.getByRole('menuitem', { name: /Version 1.*Latest.*Viewing.*Original conversation/ })
    await waitFor(() => { expect(document.activeElement).toBe(item) })
    fireEvent.click(item)
    await waitFor(() => { expect(view.trigger.hasAttribute('disabled')).toBe(false) })
    expect(view.openVersion).not.toHaveBeenCalled()
    expect(document.activeElement).toBe(view.trigger)
  })

  it('adds a version reference and reports success without navigating away', async () => {
    const referenceVersion = vi.fn(() => Promise.resolve())
    const view = menu({ referenceVersion })
    fireEvent.click(view.trigger)
    fireEvent.click(view.getByRole('menuitem', { name: 'Reference version 1' }))
    await waitFor(() => { expect(referenceVersion).toHaveBeenCalledWith(originalId) })
    await waitFor(() => { expect(view.getByRole('status').textContent).toBe('Version 1 added to the next prompt') })
    expect(view.openVersion).not.toHaveBeenCalled()
    expect(document.activeElement).toBe(view.trigger)
  })

  it('reports non-Error reference failures and respects an unavailable picker', async () => {
    const referenceVersion = vi.fn().mockRejectedValue('Reference is unavailable')
    const view = menu({ referenceVersion })
    fireEvent.click(view.trigger)
    fireEvent.click(view.getByRole('menuitem', { name: 'Reference version 2' }))
    await waitFor(() => { expect(view.getByRole('alert').textContent).toBe('Reference is unavailable') })
    view.unmount()
    const disabled = menu({ disabled: true })
    fireEvent.click(disabled.trigger)
    expect(disabled.queryByRole('menu')).toBeNull()
  })

  it('recognizes ancestry stored as version IDs and retry revision IDs', () => {
    const firstRevision = { ...edited, id: 'first-attempt' as SessionId,
      revision: { ...revision, revisionId: 'stable-revision' as SessionId } }
    const retry = { ...edited, id: 'retry' as SessionId,
      revision: { ...revision, previousSessionId: 'stable-revision' as SessionId } }
    const next = { ...edited, id: 'next' as SessionId,
      revision: { ...revision, previousSessionId: 'retry' as SessionId, previousVersionId: 'retry' as SessionVersionId } }
    const view = menu({ versions: [original, firstRevision, retry, next] })
    fireEvent.click(view.trigger)
    expect(view.getByRole('menuitem', { name: /Version 3.*From version 2/ })).toBeTruthy()
    expect(view.getByRole('menuitem', { name: /Version 4.*From version 3/ })).toBeTruthy()
  })
})

describe('version navigation', () => {
  it('serializes rapid selections and releases the lock after success', async () => {
    const gate = Promise.withResolvers<undefined>()
    const open = vi.fn(() => gate.promise)
    const { result } = renderHook(() => useVersionNavigation(open))
    let first: Promise<void> | undefined
    act(() => { first = result.current.navigate(originalId); void result.current.navigate(editedId) })
    expect(result.current.pending).toBe(true)
    expect(open).toHaveBeenCalledExactlyOnceWith(originalId)
    await act(async () => { gate.resolve(undefined); await first })
    expect(result.current.pending).toBe(false)
    await act(async () => { await result.current.navigate(editedId) })
    expect(open).toHaveBeenLastCalledWith(editedId)
    expect(result.current.error).toBeNull()
  })

  it.each([new Error('Version is offline'), 'Version is offline'])('publishes failures and clears them on retry (%s)', async (failure) => {
    const open = vi.fn().mockRejectedValueOnce(failure).mockResolvedValue(undefined)
    const { result } = renderHook(() => useVersionNavigation(open))
    await act(async () => { await result.current.navigate(originalId) })
    expect(result.current).toMatchObject({ pending: false, error: 'Version is offline' })
    await act(async () => { await result.current.navigate(editedId) })
    expect(result.current).toMatchObject({ pending: false, error: null })
    expect(open).toHaveBeenCalledTimes(2)
  })
})
