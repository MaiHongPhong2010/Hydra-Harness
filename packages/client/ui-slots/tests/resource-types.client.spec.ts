/** Protocol owners narrow the global Resource hook without importing provider implementations. */
import { describe, expect, it } from 'vitest'
import type {
  ClientResources, PropsRuntime, ResourceProvider, ResourceSnapshot, UseResource,
} from '@hydraharness/harness-client-ui-slots'

declare module '@hydraharness/harness-client-ui-slots' {
  interface ResourceProtocolMap { 'slot-note': { text: string } }
  interface SlotMap {
    'resource.type.root': { kind: 'single'; scope: 'root' }
    'resource.type.session': { kind: 'single'; scope: 'session' }
    'resource.type.optional': { kind: 'single'; scope: 'session-maybe' }
  }
}

function samples(
  root: PropsRuntime<'resource.type.root'>,
  session: PropsRuntime<'resource.type.session'>,
  optional: PropsRuntime<'resource.type.optional'>,
  resources: ClientResources,
): void {
  const hooks: readonly UseResource[] = [root.useResource, session.useResource, optional.useResource]
  const note = root.useResource<'slot-note'>('dsh-resource://slot-note/one')
  const text: string | undefined = note.value?.text
  const same: ResourceSnapshot<{ text: string }> = note
  const provider: ResourceProvider<'slot-note'> = { protocol: 'slot-note', async *open(_address, { signal }) {
    if (!signal.aborted) yield { ok: true, value: { text: 'current' } }
    yield { ok: false, error: { code: 'unavailable', message: 'offline', details: {} } }
  } }
  const dispose: () => void = resources.register(provider)
  // @ts-expect-error a protocol's value remains its declared type
  const wrong: number | undefined = note.value?.text
  // @ts-expect-error unregistered protocol names cannot select a value type
  root.useResource<'unregistered-protocol'>('dsh-resource://unregistered-protocol/one')
  void [hooks, text, same, wrong, dispose]
}

describe('Resource public types', () => {
  it('keeps protocol and global-scope samples available to the type gate', () => {
    expect(samples).toBeTypeOf('function')
  })
})
