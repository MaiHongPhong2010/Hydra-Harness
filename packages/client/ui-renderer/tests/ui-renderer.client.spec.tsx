// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from 'vitest'
import { act, cleanup, waitFor } from '@testing-library/react'
import { Context } from '@hydraharness/cordis'
import { SlotRegistry } from '@hydraharness/harness-client-runtime/client'
import { TestSessions, TestWorkspaces } from '@hydraharness/harness-client-test-runtime'
import type { Stabilizer } from '@hydraharness/harness-client-test-runtime'
import { apply as nodeApply } from '@hydraharness/harness-client-ui-renderer'
import * as UiRenderer from '../src/client/index.ts'
import type {
  PropsRenderSlots, ResourceSnapshot, SessionProviderComponent, UseResource,
} from '@hydraharness/harness-client-ui-slots'

declare module '@hydraharness/harness-client-ui-slots' {
  interface ResourceProtocolMap {
    'renderer-wire': { text: string }
  }
  interface SlotMap {
    'resource-test.root': { kind: 'single'; scope: 'root' }
    'resource-test.session': { kind: 'single'; scope: 'session' }
    'resource-test.optional': { kind: 'single'; scope: 'session-maybe' }
  }
}

const mounted: (() => void)[] = []

afterEach(() => {
  act(() => { for (const unmount of mounted.splice(0)) unmount() })
  vi.restoreAllMocks()
  cleanup()
  document.body.innerHTML = ''
})

const stabilize: Stabilizer = async (fn) => { await act(async () => { await fn() }) }

async function bench() {
  const ctx = new Context()
  await ctx.plugin(SlotRegistry).await()
  const slots = ctx.get('slots') as SlotRegistry
  ctx.provide('sessions', new TestSessions(stabilize, ctx))
  ctx.provide('workspaces', new TestWorkspaces(stabilize))
  const fiber = ctx.plugin({ inject: [...UiRenderer.inject], apply: UiRenderer.apply })
  await fiber.await()
  return { ctx, slots, fiber }
}

function container(): HTMLElement {
  const el = document.createElement('div')
  document.body.append(el)
  return el
}

describe('UI renderer plugin', () => {
  it('provides no host-side behavior', () => {
    expect(() => { nodeApply() }).not.toThrow()
  })

  it('installs the renderer and mounts the assembled application', async () => {
    const { ctx, slots } = await bench()
    slots.register({ name: 'root' }, () => <div data-testid="root-probe" />)
    const renderer = ctx.get('uiRenderer')
    expect(renderer).toBeDefined()
    const el = container()
    act(() => { mounted.push(renderer!.mount(el)) })
    expect(el.querySelector('[data-testid="root-probe"]')).toBeTruthy()
  })

  it('hydrates the boot page before switching to the assembled application', async () => {
    const { ctx, slots } = await bench()
    slots.register({ name: 'root' }, () => <div data-testid="root-probe" />)
    const el = container()
    el.innerHTML = '<div class="boot" data-hydra-boot=""><div><div class="spinner" data-hydra-boot-spinner="" style="--hydra-boot-arc: 180deg"></div><div>Loading plugins…</div></div></div>'
    const boot = el.firstElementChild
    const observer = new MutationObserver(() => {})
    observer.observe(el, { childList: true, subtree: true })
    const error = vi.spyOn(console, 'error').mockImplementation(() => {})

    act(() => { mounted.push(ctx.get('uiRenderer')!.mount(el)) })

    const records = observer.takeRecords()
    observer.disconnect()
    expect(error).not.toHaveBeenCalled()
    error.mockRestore()
    expect(el.querySelector('[data-testid="root-probe"]')).toBeTruthy()
    expect(records.some(record => record.target === boot)).toBe(false)
  })

  it('returns an unmount disposer', async () => {
    const { ctx, slots } = await bench()
    slots.register({ name: 'root' }, () => <div data-testid="root-probe" />)
    const el = container()
    let unmount: () => void = () => {}
    act(() => { unmount = ctx.get('uiRenderer')!.mount(el) })
    act(() => { unmount() })
    expect(el.querySelector('[data-testid="root-probe"]')).toBeNull()
  })

  it('retracts the service and renderer with its fiber', async () => {
    const { ctx, slots, fiber } = await bench()
    await stabilize(() => fiber.dispose())
    expect(ctx.get('uiRenderer')).toBeUndefined()
    expect(ctx.get('resources')).toBeUndefined()
    expect(() => slots.renderSlot('root', {})).toThrow('not installed')
  })

  it('provides one resource service and the same live hook to every scope, then aborts pinned streams with its fiber', async () => {
    const { ctx, slots, fiber } = await bench()
    const resources = ctx.get('resources')!
    const sessions = ctx.get('sessions') as TestSessions
    const starts = vi.fn()
    const aborted = vi.fn()
    const hooks: UseResource[] = []
    const reads = new Map<string, ResourceSnapshot<{ text: string }>>()
    const address = 'dsh-resource://renderer-wire/shared'
    const provider = ctx.plugin({ inject: ['resources'], apply(scope: Context) {
      scope.effect(() => scope.resources.register({ protocol: 'renderer-wire', async *open(_address, { signal }) {
        starts()
        signal.addEventListener('abort', aborted, { once: true })
        yield { ok: true, value: { text: 'Shared value' } }
        await new Promise<void>((resolve) => { signal.addEventListener('abort', () => { resolve() }, { once: true }) })
      } }))
    } })
    await provider.await()
    const pin = new AbortController()
    resources.pin(address, pin.signal)
    const Probe = ({ useResource, label }: { useResource: UseResource; label: string }) => {
      const snapshot = useResource<'renderer-wire'>(address)
      hooks.push(useResource)
      reads.set(label, snapshot)
      return <p data-resource-scope={label}>{snapshot.status}:{snapshot.value?.text}</p>
    }
    slots.register({ name: 'root', children: {
      'resource-test.root': { kind: 'single', scope: 'root' },
      'resource-test.session': { kind: 'single', scope: 'session' },
      'resource-test.optional': { kind: 'single', scope: 'session-maybe' },
    } }, (props: PropsRenderSlots<'resource-test.root' | 'resource-test.session' | 'resource-test.optional'>
      & { useResource: UseResource; SessionProvider: SessionProviderComponent }) => <>
      <Probe useResource={props.useResource} label="root" />
      {props.renderSlot('resource-test.root', {})}
      {props.renderSlot('resource-test.optional', {})}
      <props.SessionProvider>{() => props.renderSlot('resource-test.session', {})}</props.SessionProvider>
    </>)
    slots.register({ name: 'resource-test.root' }, (props: { useResource: UseResource }) => <Probe {...props} label="root-child" />)
    slots.register({ name: 'resource-test.session' }, (props: { useResource: UseResource }) => <Probe {...props} label="session" />)
    slots.register({ name: 'resource-test.optional' }, (props: { useResource: UseResource }) => <Probe {...props} label="optional" />)
    const el = container()
    let unmount: () => void = () => {}
    act(() => { unmount = ctx.get('uiRenderer')!.mount(el) })
    await waitFor(() => { expect(reads.get('optional')?.status).toBe('live') })
    expect(reads.get('session')).toBeUndefined()
    await sessions.add({ id: 'session' })
    await waitFor(() => { expect(reads.get('session')?.value).toEqual({ text: 'Shared value' }) })
    expect(new Set(hooks).size).toBe(1)
    expect(starts).toHaveBeenCalledOnce()
    expect(reads.get('root')).toBe(reads.get('session'))
    act(() => { unmount() })
    expect(aborted).not.toHaveBeenCalled()
    await stabilize(() => fiber.dispose())
    expect(aborted).toHaveBeenCalledOnce()
    expect(resources.source(address).getSnapshot()).toEqual({ status: 'none', value: undefined, failure: undefined })
    expect(ctx.get('resources')).toBeUndefined()
    expect(ctx.get('uiRenderer')).toBeUndefined()
    pin.abort()
    await provider.dispose()
  })
})
