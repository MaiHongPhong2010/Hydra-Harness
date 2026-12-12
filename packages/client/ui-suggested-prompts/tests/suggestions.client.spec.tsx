// @vitest-environment jsdom
/** Suggested choices stay drafts and remain owned by the receiving empty chat. */
import { Context, FiberState } from '@hydraharness/cordis'
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { LocaleRuntime } from '@hydraharness/harness-client-locale/client'
import { SlotRegistry, type SessionId, type SettingsScopeSnapshot } from '@hydraharness/harness-client-runtime/client'
import { resolveSlotLabel, type GlobalStandardProps, type PropsLocale, type SessionStandardProps } from '@hydraharness/harness-client-ui-slots'
import { apply as settingsApply, inject as settingsInject } from '@hydraharness/harness-client-ui-settings/client'
import { apply, inject } from '../src/client/index.ts'
import { Suggestions, SuggestedPreferenceRow, type SuggestedPreferenceInjected, type SuggestionsInjected } from '../src/client/Suggestions.tsx'
import * as Host from '../src/index.ts'

afterEach(cleanup)
const preference = (enabled = true): SettingsScopeSnapshot<{ enabled: boolean }> => ({
  status: 'ready', value: { enabled }, base: undefined, user: undefined, revision: 0, writable: true, mode: 'host',
})
const unused = (): never => { throw new Error('unused') }
const kit: GlobalStandardProps & Omit<SessionStandardProps, 'inputActions'> & PropsLocale<'suggestions'> = {
  useResource: unused, useSessions: unused, useWorkspaces: unused, useSession: unused,
  sessionId: 'suggestions' as SessionId, useProjection: unused, useInput: unused, t: key => key,
}

it('fills a draft from a suggestion and refreshes only on explicit request', async () => {
  const load = vi.fn<SuggestionsInjected['load']>()
    .mockResolvedValueOnce({ items: ['Inspect the workspace'] }).mockResolvedValueOnce({ items: ['Review the result'] })
  const setDraft = vi.fn()
  render(<Suggestions {...kit} usePreferences={select => select(preference())} save={async () => {}}
    inputActions={{ setDraft } as never} load={load} />)
  fireEvent.click(await screen.findByRole('button', { name: 'Inspect the workspace' }))
  expect(setDraft).toHaveBeenCalledExactlyOnceWith('Inspect the workspace')
  expect(load).toHaveBeenCalledExactlyOnceWith(false)
  fireEvent.click(screen.getByRole('button', { name: 'refresh' }))
  expect(screen.getByRole<HTMLButtonElement>('button', { name: 'loading' }).disabled).toBe(true)
  await screen.findByRole('button', { name: 'Review the result' })
  expect(load.mock.calls).toEqual([[false], [true]])
})

it.each([new Error('Generation refused'), 'Generation refused'])('reports a generation failure and allows retry: %s', async (failure) => {
  const load = vi.fn<SuggestionsInjected['load']>().mockRejectedValueOnce(failure).mockResolvedValueOnce({ items: ['Try again'] })
  render(<Suggestions {...kit} usePreferences={select => select(preference())} save={async () => {}}
    inputActions={{ setDraft: vi.fn() } as never} load={load} />)
  expect((await screen.findByRole('alert')).textContent).toBe('Generation refused')
  fireEvent.click(screen.getByRole('button', { name: 'refresh' }))
  await screen.findByRole('button', { name: 'Try again' })
  expect(screen.queryByRole('alert')).toBeNull()
})

it.each(['resolve', 'reject'] as const)('ignores generation after its feature is disabled: %s', async (outcome) => {
  const pending = Promise.withResolvers<Awaited<ReturnType<SuggestionsInjected['load']>>>()
  const load = vi.fn(() => pending.promise)
  const props = { ...kit, save: async () => {}, inputActions: { setDraft: vi.fn() } as never, load }
  const view = render(<Suggestions {...props} usePreferences={select => select(preference())} />)
  view.rerender(<Suggestions {...props} usePreferences={select => select(preference(false))} />)
  await act(async () => {
    if (outcome === 'resolve') pending.resolve({ items: ['Stale choice'] })
    else pending.reject(new Error('Old generation failed'))
    await pending.promise.catch(() => undefined)
  })
  expect(screen.queryByRole('button')).toBeNull()
  expect(screen.queryByRole('alert')).toBeNull()
  expect(load).toHaveBeenCalledOnce()
})

it('hides an unavailable preference and waits for its owner to accept a change', async () => {
  const save = vi.fn(async () => {})
  const view = render(<SuggestedPreferenceRow {...kit}
    usePreferences={select => select({ ...preference(), value: undefined })} save={save} />)
  expect(screen.queryByRole('switch')).toBeNull()
  view.rerender(<SuggestedPreferenceRow {...kit} usePreferences={select => select(preference(false))} save={save} />)
  fireEvent.click(screen.getByRole('switch', { name: 'title' }))
  await screen.findByText('applies')
  expect(save).toHaveBeenCalledExactlyOnceWith(true)
  expect(screen.getByRole('switch').getAttribute('aria-checked')).toBe('false')
})

it('binds acknowledged settings and keeps request callbacks scoped to each receiving session', async () => {
  const ctx = new Context()
  let enabled = false
  const namespace = () => ({ ns: 'suggested-prompts', schema: { uid: 2, refs: {
    1: { type: 'boolean' }, 2: { type: 'object', dict: { enabled: 1 } },
  } }, value: { enabled }, revision: 1, applies: 'live', secrets: [] })
  const mutate = vi.fn(async (request: { ops: { value: boolean }[] }) => {
    enabled = request.ops[0]!.value
    return { result: { ok: true, value: namespace() } }
  })
  const suggestions = vi.fn().mockResolvedValueOnce({ result: { ok: true, value: { items: ['Read the project'] } } })
    .mockResolvedValueOnce({ result: { ok: false, error: { message: 'Session closed' } } })
  ctx.provide('connection', { isLoopback: true, api: { sessions: { suggestions }, settings: {
    describe: async () => ({ result: { ok: true, value: { writable: true, hasDocument: true, namespaces: [namespace()] } } }), mutate,
  } } } as never)
  ctx.provide('remote', { $on: () => () => {} } as never)
  await ctx.plugin(SlotRegistry).await()
  ctx.provide('locale', new LocaleRuntime(ctx))
  await ctx.plugin({ inject: [...settingsInject], apply: settingsApply }).await()
  ctx.slots.register({ name: 'root', children: {
    'settings.general.general.item': { kind: 'list', scope: 'root' },
    'conversation.hero.suggestions': { kind: 'list', scope: 'session' },
  } } as never, () => null)
  const fiber = ctx.plugin({ inject: [...inject], apply })
  await fiber.await()
  const entry = ctx.slots.entries('settings.general.general.item')[0]!
  expect(resolveSlotLabel(entry.options.label)).toBe('Suggested prompts')
  const factory = ctx.slots.entries('conversation.hero.suggestions')[0]!.inject as unknown as
    (sessionId: string) => SuggestionsInjected
  const first = factory('first')
  const second = factory('second')
  expect(factory('first').load).toBe(first.load)
  expect(second.load).not.toBe(first.load)
  await expect(first.load(false)).resolves.toEqual({ items: ['Read the project'] })
  await expect(second.load(true)).rejects.toThrow('Session closed')
  expect(suggestions.mock.calls).toEqual([[{ sessionId: 'first', refresh: false }], [{ sessionId: 'second', refresh: true }]])
  const settings = (entry.inject as unknown as () => SuggestedPreferenceInjected)()
  await waitFor(() => { expect(settings.hooks.preferences.getSnapshot().status).toBe('ready') })
  mutate.mockResolvedValueOnce({ result: { ok: true, value: namespace() } })
  await expect(settings.save(true)).rejects.toThrow('Could not save suggested prompts. Try again.')
  await settings.save(true)
  expect(settings.hooks.preferences.getSnapshot().value?.enabled).toBe(true)
  await fiber.dispose()
  expect(ctx.slots.entries('conversation.hero.suggestions')).toHaveLength(0)
  await ctx.fiber.dispose()
})

it('loads the Host carrier without any presentation services', async () => {
  const ctx = new Context()
  const fiber = ctx.plugin(Host)
  await fiber.await()
  expect(fiber.state).toBe(FiberState.ACTIVE)
  await ctx.fiber.dispose()
})
