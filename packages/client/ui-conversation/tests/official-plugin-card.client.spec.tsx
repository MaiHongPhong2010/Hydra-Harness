// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { ClientConnectionRpc } from '@hydraharness/harness-client-connection/client'
import type { SessionId } from '@hydraharness/harness-client-runtime/client'
import { OfficialPluginCard } from '../src/client/action-cards/OfficialPluginCard.tsx'
import type { OfficialPluginCardProps } from '../src/client/action-cards/OfficialPluginCard.tsx'
import { createOfficialPluginLookup } from '../src/client/action-cards/official-plugin-api.ts'
import type { OfficialPluginInfo } from '../src/client/action-cards/official-plugin-api.ts'
import { en } from '../src/client/action-cards/official-plugin-locales.ts'
import type { ActionCardId, ActionCardResult } from '../src/client/action-cards/types.ts'

afterEach(cleanup)
const sessionId = 'root-session' as SessionId
const cardId = 'native-card' as ActionCardId
const available: Extract<OfficialPluginInfo, { status: 'available' }> = {
  status: 'available', title: 'Tool result pruner', description: 'Retain useful tool output within the context budget.',
  enabled: false, restartRequired: false,
}
function props(overrides: Partial<OfficialPluginCardProps> = {}): OfficialPluginCardProps {
  return {
    sessionId,
    proposal: { cardId, turn: 1, action: 'enable_official_plugin', title: 'Suggested action', brief: 'Use a smaller context.', details: { name: 'hydra-native:tool-result-pruner' } },
    decision: undefined,
    act: vi.fn(async () => ({ status: 'refused', reason: 'unavailable' } as const)),
    fallbackLabels: { dismiss: 'Not now', dismissed: 'Dismissed', unavailable: 'Unavailable', transport: 'Unconfirmed' },
    describe: vi.fn(async () => available),
    t: (key: keyof typeof en) => en[key],
    ...overrides,
  } as OfficialPluginCardProps
}

describe('native plugin Action Card body', () => {
  it('waits for eligible catalog facts and enables only once after a click, then shows the durable restart outcome', async () => {
    let resolveLookup!: (value: OfficialPluginInfo) => void
    let resolveAction!: (value: ActionCardResult) => void
    const describe = vi.fn(() => new Promise<OfficialPluginInfo>((resolve) => { resolveLookup = resolve }))
    const action = vi.fn(() => new Promise<ActionCardResult>((resolve) => { resolveAction = resolve }))
    const initial = props({ describe, act: action })
    const view = render(<OfficialPluginCard {...initial} />)
    expect(view.getByRole('button', { name: 'Enable' }).hasAttribute('disabled')).toBe(true)
    expect(action).not.toHaveBeenCalled()
    expect(describe).toHaveBeenCalledWith(sessionId, cardId)
    await act(async () => { resolveLookup(available) })
    expect(view.getByText(available.title)).toBeTruthy()
    expect(view.getByText(available.description)).toBeTruthy()
    expect(view.queryByText('hydra-native:tool-result-pruner')).toBeNull()
    const enable = view.getByRole('button', { name: 'Enable' })
    fireEvent.click(enable)
    fireEvent.click(enable)
    expect(action).toHaveBeenCalledExactlyOnceWith('enable')
    const decision = { cardId, action: 'enable_official_plugin', phase: 'enabled', data: { application: 'restart-required' } }
    await act(async () => { resolveAction({ status: 'settled', decision }) })
    describe.mockResolvedValue({ ...available, enabled: true, restartRequired: true })
    view.rerender(<OfficialPluginCard {...initial} decision={decision} />)
    await waitFor(() => { expect(view.getByText(en.restartRequired)).toBeTruthy() })
    expect(view.queryByRole('button', { name: 'Enable' })).toBeNull()
    expect(view.queryByRole('button', { name: 'Not now' })).toBeNull()
    expect(action).toHaveBeenCalledTimes(1)
  })

  it('keeps saved enablement separate from runtime application and never acts on mount', async () => {
    const initial = props({ describe: vi.fn(async () => ({ ...available, enabled: true, restartRequired: true })) })
    const view = render(<OfficialPluginCard {...initial} />)
    await view.findByText(en.restartRequired)
    expect(view.queryByRole('button', { name: 'Enable' })).toBeNull()
    expect(view.queryByRole('button', { name: 'Not now' })).toBeNull()
    expect(initial.act).not.toHaveBeenCalled()
    view.rerender(<OfficialPluginCard {...initial} decision={{ cardId, action: 'enable_official_plugin', phase: 'dismissed' }} />)
    await view.findByText(en.dismissed)
    expect(view.queryByText(en.restartRequired)).toBeNull()
  })

  it('offers a lookup retry and dismissal after lookup loss, and never enables a refused catalog target', async () => {
    const describe = vi.fn<OfficialPluginCardProps['describe']>().mockRejectedValueOnce(new Error('offline')).mockResolvedValue({ status: 'refused', reason: 'unavailable' })
    const initial = props({ describe })
    const view = render(<OfficialPluginCard {...initial} />)
    await view.findByRole('alert')
    expect(view.getByRole('button', { name: 'Not now' })).toBeTruthy()
    expect(view.queryByRole('button', { name: 'Enable' })).toBeNull()
    fireEvent.click(view.getByRole('button', { name: 'Try again' }))
    await view.findByText(en.unavailable)
    expect(describe).toHaveBeenCalledTimes(2)
    expect(view.queryByRole('button', { name: 'Enable' })).toBeNull()
    expect(initial.act).not.toHaveBeenCalled()
  })

  it('uses the dismiss-only fallback for invalid proposal details without reading or mutating plugin settings', async () => {
    const initial = props()
    const view = render(<OfficialPluginCard {...initial} proposal={{ ...initial.proposal, details: { name: 42 } }} />)
    expect(view.queryByRole('button', { name: 'Enable' })).toBeNull()
    expect(initial.describe).not.toHaveBeenCalled()
    fireEvent.click(view.getByRole('button', { name: 'Not now' }))
    await waitFor(() => { expect(initial.act).toHaveBeenCalledExactlyOnceWith('dismiss') })
  })

  it('refreshes authoritative metadata after an unconfirmed retry without automatically repeating the mutation', async () => {
    const describe = vi.fn<OfficialPluginCardProps['describe']>().mockResolvedValueOnce(available).mockResolvedValue({ ...available, enabled: true, restartRequired: true })
    const action = vi.fn(async () => undefined)
    const view = render(<OfficialPluginCard {...props({ describe, act: action, decision: { cardId, action: 'enable_official_plugin', phase: 'unconfirmed' } })} />)
    await waitFor(() => { expect(view.getByRole('button', { name: 'Retry enabling' }).hasAttribute('disabled')).toBe(false) })
    fireEvent.click(view.getByRole('button', { name: 'Retry enabling' }))
    await view.findByText(en.restartRequired)
    expect(action).toHaveBeenCalledExactlyOnceWith('enable')
    expect(view.queryByRole('button', { name: 'Retry enabling' })).toBeNull()
    expect(view.queryByRole('alert')).toBeNull()
  })
})

describe('native plugin catalog carrier', () => {
  it('describes the exact logged card through shared RPC and preserves pending restart state', async () => {
    const call = vi.fn(async () => ({ ok: true, value: { status: 'available', title: { en: available.title }, description: { en: available.description }, enabled: true, restartRequired: true } }))
    const lookup = createOfficialPluginLookup({ call } as unknown as ClientConnectionRpc)
    expect(await lookup(sessionId, cardId)).toEqual({ ...available, enabled: true, restartRequired: true })
    expect(call).toHaveBeenCalledExactlyOnceWith('/api', 'pluginRecommendations/describe', { args: { sessionId, cardId } })
  })

  it('rejects malformed successful metadata instead of inventing an eligible plugin', async () => {
    const call = vi.fn()
    const lookup = createOfficialPluginLookup({ call })
    for (const value of [
      { status: 'available', title: { en: 'Tool' }, description: { en: 'Description' }, enabled: 'false' },
      { status: 'available', title: 'hydra-native:unknown', description: {}, enabled: false },
      { status: 'available', title: { en: '' }, description: { en: 'Description' }, enabled: false },
      { status: 'available', title: { en: 'Tool' }, description: { en: 'Description' }, enabled: false, restartRequired: null },
      { status: 'installable', title: { en: 'Connector' } },
    ]) {
      call.mockResolvedValue({ ok: true, value })
      await expect(lookup(sessionId, cardId)).rejects.toThrow('Invalid native plugin metadata response.')
    }
    call.mockResolvedValue({ ok: false, error: { code: 'access-denied' } })
    expect(await lookup(sessionId, cardId)).toEqual({ status: 'refused', reason: 'access-denied' })
  })
})
