// @vitest-environment jsdom
import { createElement, useSyncExternalStore, type ComponentProps, type MouseEvent } from 'react'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { createSnapshotStore } from '@hydraharness/harness-client-runtime/client'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import { TeamDisableConfirmation } from '../src/client/TeamMode.tsx'
import { TeamBoardAction } from '../src/client/TeamBoard.tsx'
import { en } from '../src/client/locales.ts'

const capture = vi.hoisted(() => ({ clicks: new Map<string, () => void>() }))
vi.mock('../src/client/TeamBoard.module.css', () => ({ default: {} }))
vi.mock('@hydraharness/harness-client-ui-primitives', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@hydraharness/harness-client-ui-primitives')>()
  return { ...actual, Button: (props: ComponentProps<typeof actual.Button>) => {
    capture.clicks.set(typeof props.children === 'string' ? props.children : '', () => { props.onClick?.({} as MouseEvent<HTMLButtonElement>) })
    return createElement(actual.Button, props)
  } }
})
afterEach(() => { cleanup(); capture.clicks.clear() })
const t = ((key: keyof typeof en) => en[key]) as ComponentProps<typeof TeamBoardAction>['t']

it('refuses a duplicate disable callback until its first request settles', async () => {
  const source = createSnapshotStore<SessionId | null>('root' as SessionId)
  const unused = (): never => { throw new Error('unused standard hook') }
  let finish!: () => void
  const disable = vi.fn(() => new Promise<void>((resolve) => { finish = resolve }))
  const cancel = vi.fn()
  render(<TeamDisableConfirmation
    useDisableRequest={selector => selector(useSyncExternalStore(listener => source.subscribe(listener), () => source.getSnapshot()))}
    disable={disable} cancel={cancel} t={t} useResource={unused} useSessions={unused} useWorkspaces={unused} />)
  fireEvent.click(screen.getByRole('button', { name: en.disable }))
  await waitFor(() => { expect(screen.getByRole<HTMLButtonElement>('button', { name: en.disable }).disabled).toBe(true) })
  capture.clicks.get(en.disable)?.()
  expect(disable).toHaveBeenCalledTimes(1)
  finish()
  await waitFor(() => { expect(cancel).toHaveBeenCalledTimes(1) })
})

it('keeps an enabled failure board usable when optional CSS class mappings are absent', () => {
  const unused = (): never => { throw new Error('unused standard hook') }
  const props = { sessionId: 'root', useCapability: (selector: (value: { available: boolean }) => unknown) => selector({ available: true }),
    useSession: (selector: (value: { subagent: null }) => unknown) => selector({ subagent: null }),
    useSessions: (selector: (value: { byId: object }) => unknown) => selector({ byId: {} }),
    useProjection: () => ({ enabled: true, tasks: [], failure: 'Retry root task' }), t,
    useResource: unused, useWorkspaces: unused, useInput: unused, inputActions: {},
  } as unknown as ComponentProps<typeof TeamBoardAction>
  render(<TeamBoardAction {...props} />)
  fireEvent.click(screen.getByRole('button', { name: en.tasks }))
  expect(screen.getByRole('dialog', { name: en.tasks }).className).not.toContain('undefined')
  expect(screen.getByRole('alert').textContent).toBe(en.failure)
})
