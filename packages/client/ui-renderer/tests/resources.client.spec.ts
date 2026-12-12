import { afterEach, describe, expect, it, vi } from 'vitest'
import type { ResourceOpenContext, ResourceProvider, ResourceSnapshot } from '@hydraharness/harness-client-ui-slots'
import { ClientResourceRegistry } from '../src/client/resources.ts'

declare module '@hydraharness/harness-client-ui-slots' {
  interface ResourceProtocolMap {
    'kernel-feed': string
    'kernel-counter': number
  }
}

type Frame = ReturnType<ResourceProvider<'kernel-feed'>['open']> extends AsyncIterable<infer Item> ? Item : never
type Failure = NonNullable<ResourceSnapshot<unknown>['failure']>
type Step = { readonly frame: Frame } | { readonly error: unknown }
const ADDRESS = 'dsh-resource://kernel-feed/one'
const failure: Failure = { code: 'gateway/bad-request', message: 'refused', details: {} }

function createFeed(ctx: ResourceOpenContext) {
  const steps: Step[] = []
  let pending: ReturnType<typeof Promise.withResolvers<IteratorResult<Frame>>> | undefined
  let ended = false
  let returns = 0
  const closed = Promise.withResolvers<undefined>()
  const done = (): IteratorReturnResult<undefined> => ({ done: true, value: undefined })
  const deliver = (step: Step, waiter: NonNullable<typeof pending>): void => {
    if ('error' in step) waiter.reject(step.error)
    else waiter.resolve({ done: false, value: step.frame })
  }
  const push = (step: Step): void => {
    if (ended) return
    const waiter = pending
    if (waiter === undefined) steps.push(step)
    else { pending = undefined; deliver(step, waiter) }
  }
  const end = (): void => {
    ended = true
    pending?.resolve(done())
    pending = undefined
    closed.resolve(undefined)
  }
  const stream: AsyncIterableIterator<Frame> = {
    [Symbol.asyncIterator]() { return this },
    next() {
      if (ended) return Promise.resolve(done())
      const waiter = Promise.withResolvers<IteratorResult<Frame>>()
      const step = steps.shift()
      if (step === undefined) pending = waiter
      else deliver(step, waiter)
      return waiter.promise
    },
    return() { returns++; end(); return Promise.resolve(done()) },
  }
  return {
    ctx, stream, end, closed: closed.promise,
    push: (value: string) => { push({ frame: { ok: true, value } }) },
    fail: (error: Failure) => { push({ frame: { ok: false, error } }) },
    reject: (error: unknown) => { push({ error }) },
    get returns() { return returns },
  }
}

type Feed = ReturnType<typeof createFeed>
const cleanups: (() => void)[] = []
afterEach(async () => {
  for (const cleanup of cleanups.splice(0)) cleanup()
  await settle()
  vi.restoreAllMocks()
})

async function settle(): Promise<void> {
  for (let index = 0; index < 8; index++) await Promise.resolve()
}

function scripted(opened?: (context: ResourceOpenContext) => void) {
  const feeds: Feed[] = []
  const provider = {
    protocol: 'kernel-feed',
    open: vi.fn((_address: string, context: ResourceOpenContext) => {
      const feed = createFeed(context)
      feeds.push(feed)
      opened?.(context)
      return feed.stream
    }),
  } satisfies ResourceProvider<'kernel-feed'>
  cleanups.push(() => { for (const feed of feeds) feed.end() })
  const last = (): Feed => {
    const feed = feeds.at(-1)
    if (feed === undefined) throw new Error('The provider has not opened a stream.')
    return feed
  }
  return { provider, feeds, last }
}

function bench() {
  const registry = new ClientResourceRegistry()
  cleanups.push(() => { registry.dispose() })
  return { registry, ...scripted(), source: registry.source(ADDRESS) }
}

describe('resource protocol ownership and addresses', () => {
  it('admits exactly one provider and makes old disposers harmless after replacement', () => {
    const { registry, provider } = bench()
    const dispose = registry.register(provider)
    expect(() => registry.register(scripted().provider)).toThrow('already has a provider')
    dispose(); dispose()
    const replacement = scripted()
    registry.register(replacement.provider)
    dispose()
    registry.source(ADDRESS).subscribe(vi.fn())
    expect(replacement.provider.open).toHaveBeenCalledTimes(1)
  })

  it('recognizes only dsh-resource URL hosts and preserves exact full-address identities', () => {
    const b = bench()
    b.registry.register(b.provider)
    for (const address of ['', '/a/b', 'sidebar://guide', 'file://kernel-feed/a', 'hydra-resource://kernel-feed/a', 'dsh-resource:///no-host']) {
      const source = b.registry.source(address)
      expect(source.getSnapshot()).toEqual({ status: 'none', value: undefined, failure: undefined })
      source.subscribe(vi.fn())()
    }
    expect(b.provider.open).not.toHaveBeenCalled()
    b.registry.source('DSH-RESOURCE://Kernel-Feed/a').subscribe(vi.fn())
    expect(b.provider.open).toHaveBeenCalledWith('DSH-RESOURCE://Kernel-Feed/a', { signal: expect.any(AbortSignal) as AbortSignal })
    expect(b.registry.source(ADDRESS)).toBe(b.source)
    expect(b.registry.source(`${ADDRESS}?v=2`)).not.toBe(b.source)
  })

  it('turns already-sourced idle records loading without opening them and attaches held records only for its protocol', () => {
    const b = bench()
    const held = b.registry.source(`${ADDRESS}/held`)
    const other = b.registry.source('dsh-resource://other/one')
    held.subscribe(vi.fn()); other.subscribe(vi.fn())
    b.registry.register(b.provider)
    expect(b.source.getSnapshot().status).toBe('loading')
    expect(held.getSnapshot().status).toBe('loading')
    expect(other.getSnapshot().status).toBe('none')
    expect(b.provider.open).toHaveBeenCalledExactlyOnceWith(`${ADDRESS}/held`, { signal: expect.any(AbortSignal) as AbortSignal })
  })

  it('detaches a removed provider, clears its data, and returns its stale iterator', async () => {
    const b = bench()
    const dispose = b.registry.register(b.provider)
    b.source.subscribe(vi.fn())
    const feed = b.last()
    feed.push('old'); await settle()
    dispose()
    expect(feed.ctx.signal.aborted).toBe(true)
    expect(b.source.getSnapshot()).toEqual({ status: 'none', value: undefined, failure: undefined })
    feed.push('late'); await settle()
    expect(feed.returns).toBe(1)
    expect(b.source.getSnapshot().status).toBe('none')
  })
})

describe('resource holders', () => {
  it('opens once for subscribers and pins, and aborts only after the last idempotent release', async () => {
    const b = bench()
    b.registry.register(b.provider)
    const listener = vi.fn()
    const first = b.source.subscribe(listener)
    const second = b.source.subscribe(listener)
    const pin = new AbortController()
    b.registry.pin(ADDRESS, pin.signal)
    expect(b.provider.open).toHaveBeenCalledTimes(1)
    b.last().push('v1'); await settle()
    expect(listener).toHaveBeenCalledTimes(2)
    first(); first(); second()
    expect(b.last().ctx.signal.aborted).toBe(false)
    pin.abort()
    expect(b.last().ctx.signal.aborted).toBe(true)
    expect(b.source.getSnapshot()).toEqual({ status: 'loading', value: undefined, failure: undefined })
  })

  it('hands remounts the latest value while pinned and reopens fresh after the last holder leaves', async () => {
    const b = bench()
    b.registry.register(b.provider)
    const pin = new AbortController()
    b.registry.pin(ADDRESS, pin.signal)
    const unsubscribe = b.source.subscribe(vi.fn())
    b.last().push('v1'); await settle()
    unsubscribe()
    b.last().push('v2'); await settle()
    const listener = vi.fn()
    const release = b.source.subscribe(listener)
    expect(b.source.getSnapshot().value).toBe('v2')
    expect(listener).not.toHaveBeenCalled()
    pin.abort(); release()
    b.source.subscribe(listener)
    expect(b.provider.open).toHaveBeenCalledTimes(2)
    expect(b.source.getSnapshot()).toEqual({ status: 'loading', value: undefined, failure: undefined })
  })

  it('holds nothing for an aborted pin and handles a pin aborted synchronously inside open', () => {
    const registry = new ClientResourceRegistry()
    cleanups.push(() => { registry.dispose() })
    const pin = new AbortController()
    const s = scripted(() => { pin.abort() })
    registry.register(s.provider)
    const aborted = new AbortController(); aborted.abort()
    registry.pin(ADDRESS, aborted.signal)
    expect(s.provider.open).not.toHaveBeenCalled()
    registry.pin(ADDRESS, pin.signal)
    expect(s.last().ctx.signal.aborted).toBe(true)
    expect(s.last().returns).toBe(1)
    const release = registry.source(ADDRESS).subscribe(vi.fn())
    expect(s.provider.open).toHaveBeenCalledTimes(2)
    release()
  })

  it('opens complete addresses independently and preserves snapshots between updates', async () => {
    const b = bench()
    b.registry.register(b.provider)
    const other = b.registry.source(`${ADDRESS}?variant=2`)
    const first = b.source.subscribe(vi.fn())
    const firstFeed = b.last()
    const second = other.subscribe(vi.fn())
    const secondFeed = b.last()
    firstFeed.push('one'); secondFeed.push('two'); await settle()
    const snapshot = other.getSnapshot()
    expect(other.getSnapshot()).toBe(snapshot)
    expect(snapshot.value).toBe('two')
    first()
    expect(firstFeed.ctx.signal.aborted).toBe(true)
    expect(secondFeed.ctx.signal.aborted).toBe(false)
    second()
  })
})

describe('resource frames and stream generations', () => {
  it('keeps the last success through failure frames and clears failure on recovery', async () => {
    const b = bench()
    b.registry.register(b.provider)
    b.source.subscribe(vi.fn())
    b.last().fail(failure); await settle()
    expect(b.source.getSnapshot()).toEqual({ status: 'failed', value: undefined, failure })
    b.last().push('v1'); await settle()
    b.last().fail(failure); await settle()
    expect(b.source.getSnapshot()).toEqual({ status: 'failed', value: 'v1', failure })
    b.last().push('v2'); await settle()
    expect(b.source.getSnapshot()).toEqual({ status: 'live', value: 'v2', failure: undefined })
  })

  it.each(['empty', 'live', 'failed'] as const)('keeps the %s state after natural end without reopening while held', async (state) => {
    const b = bench()
    b.registry.register(b.provider)
    const release = b.source.subscribe(vi.fn())
    if (state !== 'empty') b.last().push('value')
    await settle()
    if (state === 'failed') { b.last().fail(failure); await settle() }
    const snapshot = b.source.getSnapshot()
    b.last().end(); await settle()
    const second = b.source.subscribe(vi.fn())
    expect(b.source.getSnapshot()).toBe(snapshot)
    expect(b.provider.open).toHaveBeenCalledTimes(1)
    release(); second()
    expect(b.source.getSnapshot().status).toBe('loading')
  })

  it.each(['value', 'failure'] as const)('drops stale %s after release and reopen, returning the old iterator once', async (kind) => {
    const b = bench()
    b.registry.register(b.provider)
    const release = b.source.subscribe(vi.fn())
    const old = b.last()
    old.push('old'); await settle()
    release()
    b.source.subscribe(vi.fn())
    b.last().push('current'); await settle()
    const current = b.source.getSnapshot()
    if (kind === 'value') old.push('late')
    else old.fail(failure)
    await settle()
    expect(old.returns).toBe(1)
    expect(b.source.getSnapshot()).toBe(current)
  })

  it('drops an old provider frame after a replacement has yielded', async () => {
    const b = bench()
    const remove = b.registry.register(b.provider)
    b.source.subscribe(vi.fn())
    const old = b.last()
    remove()
    const replacement = scripted()
    b.registry.register(replacement.provider)
    replacement.last().push('replacement'); await settle()
    const current = b.source.getSnapshot()
    old.fail(failure); await settle()
    expect(old.returns).toBe(1)
    expect(b.source.getSnapshot()).toBe(current)
  })

  it('supports another declared value type', async () => {
    const b = bench()
    b.registry.register({ protocol: 'kernel-counter', async *open() { yield { ok: true, value: 42 } } })
    const source = b.registry.source('dsh-resource://kernel-counter/one')
    source.subscribe(vi.fn()); await settle()
    expect(source.getSnapshot()).toEqual({ status: 'live', value: 42, failure: undefined })
  })
})

describe('resource reentrancy and teardown', () => {
  it('clears a released value before synchronous abort callbacks read it', async () => {
    const b = bench()
    b.registry.register(b.provider)
    const release = b.source.subscribe(vi.fn())
    b.last().push('private old value'); await settle()
    const observed = vi.fn(() => b.source.getSnapshot())
    b.last().ctx.signal.addEventListener('abort', observed)
    release()
    expect(observed.mock.results[0]?.value).toEqual({ status: 'loading', value: undefined, failure: undefined })
  })

  it('preserves a replacement registered from the old stream abort callback', async () => {
    const b = bench()
    const remove = b.registry.register(b.provider)
    b.source.subscribe(vi.fn())
    const old = b.last()
    old.push('old'); await settle()
    const replacement = scripted()
    old.ctx.signal.addEventListener('abort', () => { b.registry.register(replacement.provider) })
    remove()
    expect(replacement.provider.open).toHaveBeenCalledTimes(1)
    expect(replacement.last().ctx.signal.aborted).toBe(false)
    replacement.last().push('new'); await settle()
    old.push('late'); await settle()
    expect(b.source.getSnapshot()).toEqual({ status: 'live', value: 'new', failure: undefined })
  })

  it('aborts before reset subscribers can reopen and suppresses reset notifications superseded during abort', async () => {
    const b = bench()
    const remove = b.registry.register(b.provider)
    const observed: boolean[] = []
    let replaced = false
    const replacement = scripted(() => { observed.push(old.ctx.signal.aborted) })
    b.source.subscribe(() => {
      if (replaced || b.source.getSnapshot().status !== 'none') return
      replaced = true
      observed.push(old.ctx.signal.aborted)
      b.registry.register(replacement.provider)
    })
    const old = b.last()
    remove()
    expect(observed).toEqual([true, true])
    const seen: string[] = []
    const second = bench()
    const removeSecond = second.registry.register(second.provider)
    second.source.subscribe(() => { seen.push(second.source.getSnapshot().status) })
    second.last().push('old'); await settle()
    const fresh = scripted()
    second.last().ctx.signal.addEventListener('abort', () => { second.registry.register(fresh.provider) })
    removeSecond()
    expect(seen).toEqual(['live', 'loading'])
  })

  it('preserves a new holder acquired synchronously during the old last-holder abort', () => {
    const b = bench()
    b.registry.register(b.provider)
    const release = b.source.subscribe(vi.fn())
    const old = b.last()
    old.ctx.signal.addEventListener('abort', () => { b.source.subscribe(vi.fn()) })
    release()
    expect(b.provider.open).toHaveBeenCalledTimes(2)
    expect(b.last().ctx.signal.aborted).toBe(false)
  })

  it('does not open a provider removed by a loading notification', () => {
    const b = bench()
    const replacement = scripted()
    b.source.subscribe(() => {
      if (b.source.getSnapshot().status === 'loading') b.registry.dispose()
    })
    b.registry.register(replacement.provider)
    expect(replacement.provider.open).not.toHaveBeenCalled()
    expect(b.source.getSnapshot().status).toBe('none')
  })

  it('contains subscriber exceptions without starving peers or converting them to remote failures', async () => {
    const reported = vi.spyOn(console, 'error').mockImplementation(() => {})
    const b = bench()
    b.registry.register(b.provider)
    b.source.subscribe(() => { throw new Error('listener defect') })
    const peer = vi.fn()
    b.source.subscribe(peer)
    b.last().push('live'); await settle()
    expect(peer).toHaveBeenCalledTimes(1)
    expect(b.source.getSnapshot().status).toBe('live')
    expect(reported).toHaveBeenCalledWith('resources: subscriber failed', 'listener defect')
  })

  it('reports provider exceptions without unhandled rejection and can reopen after release', async () => {
    const reported = vi.spyOn(console, 'error').mockImplementation(() => {})
    const b = bench()
    b.registry.register(b.provider)
    const release = b.source.subscribe(vi.fn())
    b.last().push('last good'); await settle()
    b.last().reject(new Error('provider defect')); await settle()
    expect(reported).toHaveBeenCalledWith('resources: provider stream failed', 'provider defect')
    expect(b.source.getSnapshot()).toEqual({ status: 'live', value: 'last good', failure: undefined })
    expect(b.last().returns).toBe(1)
    release()
    b.source.subscribe(vi.fn())
    expect(b.provider.open).toHaveBeenCalledTimes(2)
  })

  it('contains synchronous open defects and omits arbitrary thrown payloads from diagnostics', async () => {
    const reported = vi.spyOn(console, 'error').mockImplementation(() => {})
    const b = bench()
    b.registry.register({ protocol: 'kernel-feed', open() { throw { secret: 'private payload' } } })
    const release = b.source.subscribe(vi.fn())
    await settle()
    expect(reported).toHaveBeenCalledExactlyOnceWith('resources: provider stream failed', 'Non-Error exception')
    expect(b.source.getSnapshot()).toEqual({ status: 'loading', value: undefined, failure: undefined })
    release()
  })

  it('skips shutdown subscribers released by abort handlers or an earlier shutdown notification', () => {
    const b = bench()
    b.registry.register(b.provider)
    const abortedListener = vi.fn()
    const releaseAborted = b.source.subscribe(abortedListener)
    const laterListener = vi.fn()
    let releaseLater: () => void = () => {}
    b.source.subscribe(() => { releaseLater() })
    releaseLater = b.source.subscribe(laterListener)
    b.last().ctx.signal.addEventListener('abort', releaseAborted)
    b.registry.dispose()
    expect(abortedListener).not.toHaveBeenCalled()
    expect(laterListener).not.toHaveBeenCalled()
  })

  it('invalidates every source and pin before shutdown abort callbacks, and ignores late frames', async () => {
    const b = bench()
    b.registry.register(b.provider)
    const listener = vi.fn()
    const release = b.source.subscribe(listener)
    const pin = new AbortController()
    const removeListener = vi.spyOn(pin.signal, 'removeEventListener')
    b.registry.pin(`${ADDRESS}/pin`, pin.signal)
    const feeds = [...b.feeds]
    feeds[0]?.push('old'); await settle()
    for (const feed of feeds) {
      feed.ctx.signal.addEventListener('abort', () => {
        expect(b.source.getSnapshot().status).toBe('none')
        expect(b.registry.source(`${ADDRESS}/pin`).getSnapshot().status).toBe('none')
        b.registry.source(ADDRESS).subscribe(vi.fn())
      })
    }
    const seen = listener.mock.calls.length
    b.registry.dispose(); b.registry.dispose()
    expect(listener).toHaveBeenCalledTimes(seen + 1)
    expect(removeListener).toHaveBeenCalledWith('abort', expect.any(Function))
    expect(() => b.registry.register(scripted().provider)).toThrow('disposed')
    for (const feed of feeds) feed.push('late')
    await settle()
    expect(feeds.map(feed => feed.returns)).toEqual([1, 1])
    expect(b.source.getSnapshot()).toEqual({ status: 'none', value: undefined, failure: undefined })
    expect(b.registry.source(ADDRESS)).toBe(b.source)
    release(); pin.abort()
    expect(b.provider.open).toHaveBeenCalledTimes(2)
  })
})
