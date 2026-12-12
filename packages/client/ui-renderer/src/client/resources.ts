/** Protocol-owned resource streams shared by subscribers and lifetime pins. */
import type {
  ClientResources, HostObservable, ResourceProtocol, ResourceProvider, ResourceSnapshot,
} from '@hydraharness/harness-client-ui-slots'

type RuntimeProvider = ResourceProvider<ResourceProtocol>
type Frame = ReturnType<RuntimeProvider['open']> extends AsyncIterable<infer Item> ? Item : never

interface Registration {
  readonly provider: RuntimeProvider
}

interface Stream {
  readonly registration: Registration
  readonly controller: AbortController
}

interface Holder {
  active: boolean
  readonly notify?: () => void
  readonly cleanup?: () => void
}

interface ResourceRecord {
  readonly address: string
  readonly protocol: string | undefined
  readonly source: HostObservable<ResourceSnapshot<unknown>>
  readonly holders: Map<symbol, Holder>
  snapshot: ResourceSnapshot<unknown>
  stream: Stream | undefined
}

function protocolOf(address: string): string | undefined {
  let parsed: URL
  try { parsed = new URL(address) }
  catch { return undefined } // Malformed addresses name no resource.
  if (parsed.protocol !== 'dsh-resource:' || parsed.hostname === '') return undefined
  return parsed.hostname.toLowerCase()
}

function idle(available: boolean): ResourceSnapshot<unknown> {
  return { status: available ? 'loading' : 'none', value: undefined, failure: undefined }
}

/** One provider per protocol, with reference-stable observable sources for the renderer lifetime. */
export class ClientResourceRegistry implements ClientResources {
  private readonly providers = new Map<string, Registration>()
  private readonly records = new Map<string, ResourceRecord>()
  private disposed = false

  /**
   * Register one protocol provider and open its already-held addresses.
   * @param provider - owner of the protocol's live RemoteResult frames.
   * @returns idempotent disposer that aborts this registration's streams.
   * @throws when the protocol already has a provider or the registry was disposed.
   */
  register<P extends ResourceProtocol>(provider: ResourceProvider<P>): () => void {
    if (this.disposed) throw new Error('resources: registry is disposed')
    const protocol = provider.protocol
    if (this.providers.has(protocol)) throw new Error(`resources: protocol "${protocol}" already has a provider`)
    const registration: Registration = { provider }
    this.providers.set(protocol, registration)
    for (const record of [...this.records.values()]) {
      if (this.providers.get(protocol) !== registration) break
      if (record.protocol === protocol) this.refresh(record)
    }
    return () => {
      if (this.providers.get(protocol) !== registration) return
      this.providers.delete(protocol)
      for (const record of [...this.records.values()]) {
        if (record.protocol === protocol) this.refresh(record)
      }
    }
  }

  /**
   * Hold an address without subscribing until its signal aborts.
   * @param address - complete dsh-resource URL, including any scope or query.
   * @param signal - pin lifetime; an already-aborted signal holds nothing.
   */
  pin(address: string, signal: AbortSignal): void {
    if (this.disposed || signal.aborted) return
    const record = this.record(address)
    const token = Symbol('resource pin')
    const release = (): void => { this.release(record, token, holder) }
    const cleanup = (): void => { signal.removeEventListener('abort', release) }
    const holder: Holder = { active: true, cleanup }
    signal.addEventListener('abort', release, { once: true })
    // Install abort handling before the first holder can invoke provider code.
    record.holders.set(token, holder)
    this.refresh(record)
  }

  /**
   * Obtain the same bare observable for every read of this exact address.
   * @param address - complete address; unsupported addresses remain none.
   * @returns a source that opens only while subscribed or pinned.
   */
  source(address: string): HostObservable<ResourceSnapshot<unknown>> {
    return this.record(address).source
  }

  /**
   * Invalidate all streams and release their holders before abort callbacks run.
   * Pending noncooperative iterators are returned after their next result; teardown never waits for them.
   */
  dispose(): void {
    if (this.disposed) return
    this.disposed = true
    this.providers.clear()
    const streams: Stream[] = []
    const cleanups: (() => void)[] = []
    const listeners: Holder[] = []
    for (const record of this.records.values()) {
      if (record.stream !== undefined) streams.push(record.stream)
      record.stream = undefined
      record.snapshot = idle(false)
      for (const holder of record.holders.values()) {
        if (holder.cleanup !== undefined) cleanups.push(holder.cleanup)
        if (holder.notify !== undefined) listeners.push(holder)
        else holder.active = false
      }
      record.holders.clear()
    }
    for (const cleanup of cleanups) cleanup()
    for (const stream of streams) stream.controller.abort()
    for (const holder of listeners) {
      if (!holder.active) continue
      holder.active = false
      if (holder.notify !== undefined) this.notify(holder.notify)
    }
  }

  private record(address: string): ResourceRecord {
    const existing = this.records.get(address)
    if (existing !== undefined) return existing
    const protocol = protocolOf(address)
    const record: ResourceRecord = {
      address, protocol, holders: new Map(), stream: undefined,
      snapshot: idle(!this.disposed && protocol !== undefined && this.providers.has(protocol)),
      source: {
        getSnapshot: () => record.snapshot,
        subscribe: (listener) => {
          if (this.disposed) return () => {}
          const token = Symbol('resource subscriber')
          const holder: Holder = { active: true, notify: listener }
          record.holders.set(token, holder)
          this.refresh(record)
          return () => { this.release(record, token, holder) }
        },
      },
    }
    this.records.set(address, record)
    return record
  }

  private providerOf(record: ResourceRecord): Registration | undefined {
    return record.protocol === undefined ? undefined : this.providers.get(record.protocol)
  }

  private release(record: ResourceRecord, token: symbol, holder: Holder): void {
    if (!holder.active) return
    holder.active = false
    if (record.holders.get(token) !== holder) return
    record.holders.delete(token)
    holder.cleanup?.()
    this.refresh(record)
  }

  private refresh(record: ResourceRecord): void {
    if (this.disposed) return
    const prior = record.stream
    if (prior !== undefined && (record.holders.size === 0 || prior.registration !== this.providerOf(record))) {
      record.stream = undefined
      const snapshot = idle(this.providerOf(record) !== undefined)
      record.snapshot = snapshot
      prior.controller.abort()
      this.notifySnapshot(record, snapshot)
    }
    // Abort handlers may have registered another provider or opened another stream.
    // oxlint-disable-next-line typescript/no-unnecessary-condition -- Abort listeners can synchronously dispose the registry.
    if (this.disposed || record.stream !== undefined) return
    const registration = this.providerOf(record)
    if (record.holders.size === 0 || registration === undefined) {
      const snapshot = idle(registration !== undefined)
      if (record.snapshot.status !== snapshot.status || record.snapshot.value !== undefined || record.snapshot.failure !== undefined) {
        this.publish(record, snapshot)
      }
      return
    }
    const stream: Stream = { registration, controller: new AbortController() }
    record.stream = stream
    if (record.snapshot.status !== 'loading' || record.snapshot.value !== undefined || record.snapshot.failure !== undefined) {
      this.publish(record, idle(true))
    }
    if (!this.current(record, stream)) return
    void this.consume(record, stream).catch((error: unknown) => {
      this.report('provider stream', error)
    })
  }

  private current(record: ResourceRecord, stream: Stream): boolean {
    return !this.disposed && record.stream === stream && !stream.controller.signal.aborted
      && record.holders.size > 0 && this.providerOf(record) === stream.registration
  }

  private publish(record: ResourceRecord, snapshot: ResourceSnapshot<unknown>): void {
    record.snapshot = snapshot
    this.notifySnapshot(record, snapshot)
  }

  private notifySnapshot(record: ResourceRecord, snapshot: ResourceSnapshot<unknown>): void {
    for (const [token, holder] of [...record.holders]) {
      if (record.snapshot !== snapshot) break
      if (record.holders.get(token) === holder && holder.notify !== undefined) this.notify(holder.notify)
    }
  }

  private notify(listener: () => void): void {
    try { listener() }
    catch (error) { this.report('subscriber', error) }
  }

  private report(owner: string, error: unknown): void {
    console.error(`resources: ${owner} failed`, error instanceof Error ? error.message : 'Non-Error exception')
  }

  private async consume(record: ResourceRecord, stream: Stream): Promise<void> {
    const iterable = stream.registration.provider.open(record.address, { signal: stream.controller.signal })
    const iterator: AsyncIterator<Frame> = iterable[Symbol.asyncIterator]()
    let ended = false
    try {
      while (this.current(record, stream)) {
        const next = await iterator.next()
        if (next.done === true) { ended = true; return }
        if (!this.current(record, stream)) break
        const frame = next.value
        this.publish(record, frame.ok
          ? { status: 'live', value: frame.value, failure: undefined }
          : { status: 'failed', value: record.snapshot.value, failure: frame.error })
      }
    } finally {
      if (!ended) await iterator.return?.()
    }
  }
}
