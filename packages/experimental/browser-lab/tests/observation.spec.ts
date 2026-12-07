/** Real worker-format captures exercise ref lifetime and persistent recall. */

import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { describe, expect, it, vi } from 'vitest'
import { BrowserMemory, type MemoryScope } from '../src/memory.ts'
import { evidenceFingerprint, evidenceUrl, Observations, projectPage } from '../src/observation.ts'

function page(amount = '17', node = 10, settled = true, document = 2, focused = false) {
  return projectPage({ tabId: 1, document, url: 'http://shop.test/orders?token=secret', title: 'Orders', settled, nodes: [
    { nodeId: 'root', role: { value: 'main' }, name: { value: 'Order summary' }, childIds: ['amount', 'details'] },
    { nodeId: 'amount', role: { value: 'status' }, name: { value: `Total is ${amount}` } },
    { nodeId: 'details', backendDOMNodeId: node, role: { value: 'button' }, name: { value: 'Open details' },
      properties: focused ? [{ name: 'focused', value: { value: true } }] : [] },
  ] }, 'Read order total')
}

describe('Browser lab observation', () => {
  it.each([undefined, {}, { tabId: 0 }, { tabId: 1, document: 0 }, { tabId: 1, document: 1, nodes: {} }])
  ('rejects an incomplete worker observation %j', (value) => {
    expect(() => projectPage(value, 'Read')).toThrow('incomplete page observation')
  })

  it.each([undefined, 'x'.repeat(8193), 'invalid', 'file:///private', 'https://user@example.test/', 'https://:secret@example.test/'])
  ('refuses unsafe evidence URLs %s', (url) => { expect(evidenceUrl(url)).toBe('') })

  it('redacts long URL path tokens without retaining the query or fragment', () => {
    expect(evidenceUrl(`https://example.test/${'a'.repeat(32)}/details?token=private#secret`))
      .toBe('https://example.test/[redacted]/details')
  })

  it.each(['alert', 'confirm', 'prompt', 'before-unload'])('projects the %s dialog without a supplied origin', (kind) => {
    const current = projectPage({ tabId: 1, document: 2, nodes: [], url: 'https://example.test/page',
      dialog: { id: 1, kind, message: 'Continue?' } }, 'Read')
    expect(current.dialog).toEqual({ id: 1, kind, origin: '', message: 'Continue?' })
  })

  it.each([{ id: 0, kind: 'alert' }, { id: 1, kind: 'unsupported' }])('rejects a malformed worker dialog %j', (dialog) => {
    expect(() => projectPage({ tabId: 1, document: 2, nodes: [], dialog }, 'Read')).toThrow('invalid page dialog')
  })

  it('filters malformed and disabled AX controls while retaining their meaningful state', () => {
    const current = projectPage({ tabId: 1, document: 2, url: 'https://example.test/', settled: true, matches: 0,
      blocker: 'Need password=private-value', nodes: [
        null, {}, { nodeId: 'ignored', ignored: true, role: { value: 'main' }, name: { value: 'Hidden' } },
        { nodeId: 'root', role: { value: 'main' }, childIds: ['control', 'empty', 'blank', 17, 'missing'] },
        { nodeId: 'empty', role: { value: 'StaticText' }, name: { value: '' } },
        { nodeId: 'control', role: { value: 'checkbox' }, backendDOMNodeId: 3, name: { value: 'Remember' }, childIds: ['leaf'],
          properties: [{ name: 17 }, { name: 'disabled', value: { value: true } }, { name: 'checked', value: { value: 'mixed' } },
            { name: 'focused', value: { value: 'true' } }, { name: 'expanded', value: { value: false } }] },
        { nodeId: 'leaf', role: { value: 'StaticText' }, name: { value: 'Remember' } },
        { nodeId: 'blank', role: { value: 'button' }, backendDOMNodeId: 4 },
        { nodeId: 'extra', role: { value: 'generic' }, name: { value: 'Matched explanatory context' } },
        { nodeId: 'no-role', name: { value: 'No role' } },
        { nodeId: 'blank-context', role: { value: 'generic' } },
      ] }, '-', 'search')
    const observation = new Observations().publish(current)
    expect(observation).toMatchObject({ matches: 0, blocker: 'Need [redacted]' })
    expect(current.regions.find(region => region.label === 'main')).toBeDefined()
    const entries = observation.regions.flatMap(region => region.text)
    expect(entries.filter(entry => entry.text.startsWith('Remember'))).toEqual([
      { role: 'checkbox', text: 'Remember · checked · disabled · focused' },
    ])
    expect(entries.find(entry => entry.role === 'button')?.ref).toBeDefined()
    expect(entries.find(entry => entry.text === 'Matched explanatory context')).toBeDefined()
    expect(JSON.stringify(entries)).not.toMatch(/Hidden|No role/)
    for (const matches of [-1, 0.5, '2']) {
      expect(projectPage({ tabId: 1, document: 2, nodes: [], matches }, '-')).not.toHaveProperty('matches')
    }
    expect(projectPage({ tabId: 1, document: 2, nodes: Array.from({ length: 2001 }, () => ({})) }, '-').truncated).toBe(true)
  })

  it('publishes a successful post-action read and gives a bounded fallback for non-error failures', async () => {
    const state = new Observations()
    const signal = new AbortController().signal
    await expect(state.publishAfterAction(async () => page(), { tabId: 1 }, signal, true)).resolves.toHaveProperty('status', 'full')
    for (const error of ['read failed', new Error('')]) {
      // oxlint-disable-next-line typescript/prefer-promise-reject-errors -- Capture callbacks can reject with an untyped non-Error value.
      await expect(state.publishAfterAction(() => Promise.reject(error), { tabId: 1 }, signal, false))
        .resolves.toMatchObject({ status: 'pending', observationError: 'The Browser could not read the page after the action.' })
    }
  })

  it('rereads only an explicitly selected region after full delivery', () => {
    const state = new Observations()
    const current = page()
    state.publish(current)
    const region = current.regions[0]!
    const scoped = state.publish(current, { region: region.key })
    expect(scoped).toMatchObject({ status: 'full', truncated: false, regions: [{ key: region.key }] })
    expect(scoped.regions).toHaveLength(1)
    expect(state.publish(current, { region: 'missing' }).regions).toEqual([])
  })

  it('continues a region whose first entry could not fit after an earlier complete region', () => {
    const controls = Array.from({ length: 24 }, (_, index) => ({
      nodeId: `control-${index}`, backendDOMNodeId: index + 1, role: { value: 'button' }, name: { value: 'A'.repeat(240) },
    }))
    const current = projectPage({ tabId: 1, document: 2, url: 'https://example.test/', settled: true, nodes: [
      { nodeId: 'first', role: { value: 'main' }, name: { value: 'First region' }, childIds: controls.map(node => node.nodeId) },
      ...controls,
      { nodeId: 'second', role: { value: 'region' }, name: { value: 'Second region' }, childIds: ['last'] },
      { nodeId: 'last', backendDOMNodeId: 100, role: { value: 'button' }, name: { value: '界'.repeat(240) } },
    ] }, 'Read')
    const state = new Observations()
    const first = state.publish(current)
    expect(first.regions).toHaveLength(1)
    expect(first.regions[0]?.text).toHaveLength(24)
    expect(first.hasMore).toBe(true)
    const next = state.publish(current)
    expect(next.regions[0]).toMatchObject({ label: 'Second region', text: [{ text: '界'.repeat(240) }] })
    expect(next.hasMore).toBeUndefined()
    expect(Buffer.byteLength(JSON.stringify(first))).toBeLessThanOrEqual(8000)
  })

  it('renews text-selection refs when another region changes', () => {
    const capture = (amount: string) => projectPage({ tabId: 1, document: 2, url: 'https://example.test/', settled: true, nodes: [
      { nodeId: 'selected', backendDOMNodeId: 7, matched: true, role: { value: 'StaticText' }, name: { value: 'Invoice terms' } },
      { nodeId: 'status', role: { value: 'status' }, name: { value: amount } },
    ] }, 'Read invoice', 'invoice')
    const state = new Observations()
    const first = state.publish(capture('17'))
    const old = first.regions.flatMap(region => region.text).find(entry => entry.selectionRef)?.selectionRef
    expect(old).toBeDefined()
    const current = capture('19')
    const refreshed = state.publish(current).refUpdates?.[old!]
    expect(refreshed).toBeDefined()
    expect(state.target(refreshed!, current, true)).toBe(7)
  })

  it('reports a focus change while retaining the source evidence fingerprint', () => {
    const focused = page('17', 10, true, 2, true)
    const unfocused = page()
    const source = (capture: typeof focused) => capture.regions.find(region => region.entries.some(entry => entry.role === 'button'))!
    const state = new Observations()
    expect(state.publish(focused).regions.flatMap(region => region.text).find(entry => entry.role === 'button')?.text).toContain('focused')
    expect(state.publish(unfocused)).toMatchObject({ status: 'changed', regions: [{ text: [{ text: 'Open details' }] }] })
    expect(evidenceFingerprint(source(focused))).toBe(evidenceFingerprint(source(unfocused)))
  })

  it('emits only changed regions, issues refs from a complete read, and strips URL secrets', () => {
    const state = new Observations()
    const first = state.publish(page())
    const ref = first.regions.flatMap(region => region.text).find(entry => entry.role === 'button')?.ref
    expect(ref).toBeDefined()
    expect(first.url).toBe('http://shop.test/orders')
    expect(state.target(ref!, page())).toBe(10)
    expect(state.publish(page()).status).toBe('unchanged')
    const second = state.publish(page('19'))
    expect(second.status).toBe('changed')
    expect(JSON.stringify(second.regions)).toContain('Total is 19')
    expect(JSON.stringify(second.regions)).not.toContain('Open details')
    expect(() => state.target(ref!, page('19'))).toThrow('expired')
    const refreshed = second.refUpdates?.[ref!]
    expect(refreshed).toBeDefined()
    expect(refreshed).not.toBe(ref)
    expect(state.target(refreshed!, page('19'))).toBe(10)
    expect(state.publish(page('19', 11)).refUpdates).toBeUndefined()
  })

  it('rejects a replacement with identical text and resets the diff after an unfinished load', () => {
    const state = new Observations()
    const original = state.publish(page())
    const ref = original.regions.flatMap(region => region.text).find(entry => entry.ref)?.ref
    expect(() => state.target(ref!, page('17', 11))).toThrow('expired')
    expect(state.publish(page('17', 11, false)).status).toBe('pending')
    expect(state.publish(page('17', 11, true, 3)).status).toBe('full')
  })

  it('rejects a control reference from another session on the same tab and document', () => {
    const samePage = page()
    const original = new Observations().publish(samePage)
    const second = new Observations()
    const current = second.publish(samePage)
    const getRef = (capture: typeof original) => capture.regions.flatMap(region => region.text).find(entry => entry.ref)?.ref
    expect(second.target(getRef(current)!, samePage)).toBe(10)
    expect(() => second.target(getRef(original)!, samePage)).toThrow('expired')
  })

  it('expires old refs when an action encounters pending state before it is published', () => {
    const state = new Observations()
    const ready = page()
    const original = state.publish(ready)
    const ref = original.regions.flatMap(region => region.text).find(entry => entry.ref)?.ref
    expect(ref).toBeDefined()
    expect(() => state.target(ref!, page('17', 10, false))).toThrow('expired')
    expect(() => state.target(ref!, ready)).toThrow('expired')
    const next = state.publish(ready)
    expect(next.status).toBe('full')
    const fresh = next.regions.flatMap(region => region.text).find(entry => entry.ref)?.ref
    expect(fresh).not.toBe(ref)
    expect(state.target(fresh!, ready)).toBe(10)
  })

  it('requires a fresh observation after a document changes during the post-action read', async () => {
    const state = new Observations()
    const ready = page()
    const original = state.publish(ready)
    const ref = original.regions.flatMap(region => region.text).find(entry => entry.ref)?.ref
    const error = new Error('The document changed during observation')
    const pending = await state.publishAfterAction(() => Promise.reject(error), { tabId: 1 }, new AbortController().signal, false)
    expect(pending).toMatchObject({ status: 'pending', tabId: 1, revision: original.revision + 1, url: '', regions: [],
      observationError: error.message })
    expect(() => state.target(ref!, ready)).toThrow('expired')
    expect(state.publish(ready).status).toBe('full')
  })

  it('propagates cancellation during a post-action read', async () => {
    const state = new Observations()
    const controller = new AbortController()
    const reason = new Error('Browser task stopped')
    const read = state.publishAfterAction(async () => {
      controller.abort(reason)
      return page()
    }, { tabId: 1 }, controller.signal, false)
    await expect(read).rejects.toBe(reason)
  })

  it('issues selection-only refs for matched text and expires one when its backing node is replaced', () => {
    const state = new Observations()
    const capture = (id: number, scope?: string) => projectPage({ tabId: 1, document: 2, url: 'http://shop.test/', settled: true, nodes: [
      { nodeId: 'quote', backendDOMNodeId: id, matched: true, role: { value: 'StaticText' }, name: { value: 'Invoice terms' } },
      { nodeId: 'context', backendDOMNodeId: 9, matched: false, role: { value: 'StaticText' }, name: { value: 'Nearby price' } },
    ] }, 'Read invoice terms', scope)
    expect(state.publish(capture(7)).regions[0]?.text.every(entry => entry.selectionRef === undefined)).toBe(true)
    const first = capture(7, 'invoice')
    const text = state.publish(first).regions[0]?.text ?? []
    const ref = text.find(entry => entry.text === 'Invoice terms')?.selectionRef
    expect(ref).toBeDefined()
    expect(text.find(entry => entry.text === 'Nearby price')?.selectionRef).toBeUndefined()
    expect(state.target(ref!, first, true)).toBe(7)
    expect(() => state.target(ref!, first)).toThrow('select_text')
    expect(() => state.target(ref!, capture(8, 'invoice'), true)).toThrow('expired')
  })

  it('publishes iframe owners and expires references when the frame view changes', () => {
    const state = new Observations()
    const raw = { tabId: 1, document: 2, url: 'http://shop.test/orders', settled: true, nodes: [
      { nodeId: 'owner', backendDOMNodeId: 9, role: { value: 'Iframe' }, name: { value: 'Order form' } },
    ] }
    const first = projectPage({ ...raw, frame: 10 }, 'Read order form')
    const second = projectPage({ ...raw, frame: 11 }, 'Read order form')
    const observation = state.publish(first)
    const entry = observation.regions[0]?.text[0]
    expect(observation.frame).toBe(10)
    expect(entry).toMatchObject({ role: 'iframe', text: 'Order form' })
    expect(state.target(entry!.ref!, first)).toBe(9)
    expect(() => state.target(entry!.ref!, second)).toThrow('expired')
    expect(state.publish(second)).toMatchObject({ status: 'full', frame: 11 })
  })

  it('reports a dialog without exposing its default response or keeping page references active', () => {
    const state = new Observations()
    const original = state.publish(page())
    const ref = original.regions.flatMap(region => region.text).find(entry => entry.ref)?.ref
    const withDialog = projectPage({ tabId: 1, document: 3, url: 'http://shop.test/orders', title: 'Orders', nodes: [],
      dialog: { id: 7, kind: 'prompt', origin: 'http://shop.test', message: 'Verify password=private-value', defaultPrompt: 'secret-default' },
    }, 'Read order total')
    expect(() => state.targetDialog('d7', withDialog)).toThrow('expired')
    const opened = state.publish(withDialog)
    expect(opened.status).toBe('dialog')
    const { ref: dialogRef, ...details } = opened.dialog!
    expect(details).toEqual({ kind: 'prompt', origin: 'http://shop.test/', message: 'Verify [redacted]' })
    expect(opened.regions).toEqual([])
    expect(state.targetDialog(dialogRef, withDialog)).toBe(7)
    const second = new Observations()
    second.publish(withDialog)
    expect(() => second.targetDialog(dialogRef, withDialog)).toThrow('expired')
    expect(() => state.target(ref!, withDialog)).toThrow('expired')
    expect(state.publish(page('17', 10, true, 3)).status).toBe('full')
  })

  it('delivers the rest of a large Unicode region without repeating previously delivered entries', () => {
    const state = new Observations()
    const raw = {
      tabId: 1, document: 2, url: 'http://shop.test/', title: 'Page', settled: true,
      nodes: Array.from({ length: 170 }, (_, index) => ({
        nodeId: `${index}`, backendDOMNodeId: index + 1, role: { value: 'button' },
        name: { value: `${index} ${'界'.repeat(210)}` },
      })),
    }
    const capture = projectPage(raw, 'Read')
    let batch = state.publish(capture)
    expect(batch).toMatchObject({ status: 'full', truncated: true, hasMore: true })
    const delivered: string[] = []
    for (let read = 0; read < raw.nodes.length; read++) {
      expect(Buffer.byteLength(JSON.stringify(batch))).toBeLessThanOrEqual(8_000)
      expect(batch.regions[0]?.offset ?? 0).toBe(delivered.length)
      delivered.push(...(batch.regions[0]?.text.map(entry => entry.text) ?? []))
      if (!batch.hasMore) break
      batch = state.publish(capture)
      expect(batch.status).toBe('changed')
    }
    expect(delivered).toEqual(raw.nodes.map(node => node.name.value))
    expect(batch.truncated).toBe(false)
    expect(state.publish(capture)).toMatchObject({ status: 'unchanged', regions: [] })
    expect(state.publish(capture, { full: true })).not.toHaveProperty('hasMore')
  })

  it('delivers removals for previously shown regions across bounded observations', () => {
    const state = new Observations()
    const view = { tabId: 1, document: 2, url: 'http://shop.test/', settled: true }
    const nodes = Array.from({ length: 40 }, (_, index) => ({ nodeId: `${index}`, role: { value: 'status' }, name: { value: `Order ${index}` } }))
    const first = state.publish(projectPage({ ...view, nodes }, 'Read'))
    const empty = projectPage({ ...view, nodes: [] }, 'Read')
    const removals = state.publish(empty)
    expect(removals).toMatchObject({ status: 'changed', hasMore: true })
    expect(removals.removed).toHaveLength(24)
    const rest = state.publish(empty)
    expect([...removals.removed, ...rest.removed]).toEqual(first.regions.map(region => region.key))
    expect(rest.truncated).toBe(false)
    expect(state.publish(empty).status).toBe('unchanged')
  })

  it('budgets replacement refs with the delta and renews only previously delivered refs', () => {
    const state = new Observations()
    const controls = Array.from({ length: 150 }, (_, index) => ({
      nodeId: `${index}`, backendDOMNodeId: index + 20, role: { value: 'button' }, name: { value: `Open order ${index}` },
    }))
    const capture = (label: string, truncated = false) => {
      const details = label === 'Settled' ? Array.from({ length: 18 }, (_, index) => ({
        nodeId: `detail-${index}`, role: { value: 'StaticText' }, name: { value: `Update ${index} ${'界'.repeat(90)}` },
      })) : []
      return projectPage({ tabId: 1, document: 2, url: 'http://shop.test/', settled: true, truncated, nodes: [
        { nodeId: 'status', role: { value: 'status' }, name: { value: label }, childIds: details.map(node => node.nodeId) },
        ...details, ...controls,
      ] }, 'Read status')
    }
    const first = state.publish(capture('Starting'))
    expect(first.truncated).toBe(true)
    const emitted = new Set(first.regions.flatMap(region => region.text.flatMap(item => item.ref === undefined ? [] : [item.ref])))
    const second = state.publish(capture('Settled'))
    const updated = Object.entries(second.refUpdates ?? {})
    expect(updated.length).toBeGreaterThan(0)
    expect(updated.length).toBeLessThan(emitted.size)
    expect(updated.every(([old, replacement]) => emitted.has(old) && old !== replacement)).toBe(true)
    expect(second.truncated).toBe(true)
    const abandoned = new Observations()
    abandoned.publish(capture('Starting'))
    abandoned.publish(capture('Settled'))
    const withoutControls = { ...capture('Settled'), regions: capture('Settled').regions.filter(region => region.label !== 'Page') }
    expect(abandoned.publish(withoutControls).refUpdates).toBeUndefined()
    expect(Buffer.byteLength(JSON.stringify(second))).toBeLessThanOrEqual(8_000)
    const withoutRef = [...emitted].find(ref => second.refUpdates?.[ref] === undefined)!
    expect(() => state.target(withoutRef, capture('Settled'))).toThrow('expired')
    const continuation = state.publish(capture('Settled'))
    expect(continuation.refUpdates?.[withoutRef]).toBeDefined()
    expect(state.target(continuation.refUpdates![withoutRef]!, capture('Settled'))).toBeGreaterThanOrEqual(20)
    expect(state.publish(capture('Partial', true)).refUpdates).toBeUndefined()
  })
})

describe('Browser lab memory', () => {
  const scope = { workspace: 'w1', profile: 'p1', sessionId: 'session-1' as MemoryScope['sessionId'] }

  async function recall(store: BrowserMemory, owner: MemoryScope, current: ReturnType<typeof page>, query: string) {
    const rows = await store.recall(owner, { page: current, source: undefined, read: () => { throw new Error('Unexpected page read') } }, query)
    return rows.map(row => row.evidence)
  }

  async function durable(check: (store: BrowserMemory, database: DatabaseSync) => Promise<void>) {
    const folder = await mkdtemp(join(tmpdir(), 'hydra-browser-memory-'))
    const path = join(folder, 'memory.sqlite')
    const store = new BrowserMemory(path)
    const database = new DatabaseSync(path)
    try { await check(store, database) }
    finally { database.close(); store.close(); await rm(folder, { recursive: true, force: true }) }
  }

  function totalRegion(current: ReturnType<typeof page>) {
    return current.regions.find(region => region.entries.some(entry => entry.text.startsWith('Total is ')))!
  }

  it('rejects incomplete, absent and redacted evidence and does not retain secret search text', async () => {
    await durable(async (store, database) => {
      const current = page()
      const region = totalRegion(current)
      expect(store.save(scope, { ...current, settled: false }, region.key)).toBeUndefined()
      expect(store.save(scope, { ...current, truncated: true }, region.key)).toBeUndefined()
      expect(store.save(scope, { ...current, url: '' }, region.key)).toBeUndefined()
      expect(store.save(scope, current, 'missing')).toBeUndefined()
      const empty = { ...current, regions: [{ ...region, label: '', entries: [] }] }
      expect(store.save(scope, empty, region.key)).toBeUndefined()
      const secret = { ...current, regions: [{ ...region, label: 'password=private-value' }] }
      expect(store.save(scope, secret, region.key)).toBeUndefined()
      store.save(scope, current, region.key, [], { regex: 'password=private-value' })
      expect(database.prepare('SELECT source FROM browser_memory').get()?.source).toBeNull()
      expect(await recall(store, scope, { ...current, settled: false }, 'total')).toEqual([])
      expect(await recall(store, scope, { ...current, url: '' }, 'total')).toEqual([])
      expect(await recall(store, scope, current, '-')).toEqual([])
    })
  })

  it('replays a retained regular expression in its original source scope', async () => {
    await durable(async (store) => {
      const current = page()
      const source = { regex: 'total.*17' }
      const read = vi.fn(async () => current)
      store.save(scope, current, totalRegion(current).key, [], source)
      const results = await store.recall(scope, { page: { ...current, regions: [] }, source: undefined, read }, 'total')
      expect(results).toHaveLength(1)
      expect(results[0]?.source).toEqual(source)
      expect(read).toHaveBeenCalledExactlyOnceWith(source)
    })
  })

  it.each(['{"regex":17}', '{"text":17}', '{"text":"total","regex":"x"}', '[]', '42'])
  ('rejects a malformed retained search %s', async (source) => {
    await durable(async (store, database) => {
      const current = page()
      store.save(scope, current, totalRegion(current).key)
      database.prepare('UPDATE browser_memory SET source=?').run(source)
      await expect(recall(store, scope, current, 'total')).rejects.toThrow('Invalid retained Browser search')
    })
  })

  it.each(['{}', '[17]'])('rejects malformed retained steps %s', async (steps) => {
    await durable(async (store, database) => {
      const current = page()
      store.save(scope, current, totalRegion(current).key)
      database.prepare('UPDATE browser_memory SET steps=?').run(steps)
      await expect(recall(store, scope, current, 'total')).rejects.toThrow('Invalid retained browser steps')
    })
  })

  it.each([false, true])('discards evidence deleted by another connection during revalidation, changed=%s', async (changed) => {
    await durable(async (store, database) => {
      const current = page()
      const source = { text: 'total' }
      store.save(scope, current, totalRegion(current).key, [], source)
      const read = vi.fn(async () => {
        database.exec('DELETE FROM browser_memory')
        return changed ? page('19') : current
      })
      expect(await store.recall(scope, { page: { ...current, regions: [] }, source: undefined, read }, 'total')).toEqual([])
      expect(read).toHaveBeenCalledOnce()
    })
  })

  it('closes a store rejected for an unsupported schema version', async () => {
    const folder = await mkdtemp(join(tmpdir(), 'hydra-browser-memory-'))
    const path = join(folder, 'memory.sqlite')
    const database = new DatabaseSync(path)
    try { database.exec('PRAGMA user_version = 99;') } finally { database.close() }
    try { expect(() => new BrowserMemory(path)).toThrow('Unsupported Browser memory format') }
    finally { await rm(folder, { recursive: true, force: true }) }
  })

  it('reopens a durable store and recalls only current evidence in the owning partition', async () => {
    const folder = await mkdtemp(join(tmpdir(), 'hydra-browser-memory-'))
    const path = join(folder, 'memory.sqlite')
    const original = page('17', 10, true, 2, true)
    let store = new BrowserMemory(path)
    try {
      for (const region of original.regions) store.save(scope, original, region.key, ['click Open details'])
      store.close()
      store = new BrowserMemory(path)
      const recalled = await recall(store, scope, original, 'total')
      expect(recalled).toHaveLength(1)
      expect(recalled[0]?.excerpt).toContain('Total is 17')
      expect(recalled[0]?.steps).toEqual(['click Open details'])
      expect((await recall(store, scope, page(), 'details'))[0]?.excerpt).toContain('Open details')
      expect(await recall(store, { ...scope, workspace: 'w2' }, original, 'total')).toEqual([])
      expect(await recall(store, { ...scope, profile: 'p2' }, original, 'total')).toEqual([])
      const second = { ...scope, sessionId: 'session-2' as MemoryScope['sessionId'] }
      expect(await recall(store, second, original, 'total')).toEqual([])
      for (const region of original.regions) store.save(second, original, region.key, ['Inspect stock'])
      expect(await recall(store, scope, page('19'), 'total')).toEqual([])
      expect(await recall(store, scope, original, 'total')).toEqual([])
      expect((await recall(store, second, original, 'total'))[0]?.steps).toEqual(['Inspect stock'])
      const revised = page('19')
      for (const region of revised.regions) store.save(scope, revised, region.key)
      expect((await recall(store, scope, revised, 'total'))[0]?.excerpt).toContain('Total is 19')
      store.forget(scope, 'http://shop.test')
      expect(await recall(store, scope, revised, 'total')).toEqual([])
      expect(await recall(store, second, original, 'total')).toEqual([])
    } finally {
      store.close()
      await rm(folder, { recursive: true, force: true })
    }
  })

  it('replays the saved search while preserving evidence on incomplete or superseded reads', async () => {
    const store = new BrowserMemory(':memory:')
    const first = page('17')
    const source = { text: 'inventory total' }
    const active = { ...first, regions: [] }
    const region = first.regions.find(block => block.entries.some(entry => entry.text === 'Total is 17'))!
    const read = vi.fn(async () => first)
    const view = { page: active, source: { text: 'shipping address' }, read }
    try {
      store.save(scope, first, region.key, [], source)
      read.mockResolvedValueOnce({ ...first, regions: [], truncated: true })
      expect(await store.recall(scope, view, 'total')).toEqual([])
      read.mockResolvedValueOnce({ ...first, document: first.document + 1 })
      expect(await store.recall(scope, view, 'total')).toEqual([])
      const [match] = await store.recall(scope, view, 'total')
      expect(match?.evidence.excerpt).toContain('Total is 17')
      expect(match?.source).toEqual(source)
      expect(read.mock.calls).toEqual([[source], [source], [source]])
      read.mockResolvedValueOnce(page('19'))
      expect(await store.recall(scope, view, 'total')).toEqual([])
      expect(await store.recall(scope, view, 'total')).toEqual([])
      expect(read).toHaveBeenCalledTimes(4)
    } finally { store.close() }
  })

  it('returns new evidence from a changed saved search without retaining its old actions', async () => {
    const store = new BrowserMemory(':memory:')
    const source = { text: 'inventory total' }
    const capture = (amount: string) => projectPage({ tabId: 1, document: 2, url: 'http://shop.test/orders', settled: true, nodes: [
      { nodeId: 'region', role: { value: 'region' }, name: { value: 'Inventory' }, childIds: ['amount'] },
      { nodeId: 'amount', role: { value: 'StaticText' }, name: { value: `Inventory total is ${amount}` } },
    ] }, 'Read inventory', JSON.stringify(source))
    const original = capture('17')
    const revised = capture('19')
    const key = original.regions[0]!.key
    const read = vi.fn(async () => revised)
    const view = { page: { ...original, regions: [] }, source: undefined, read }
    try {
      store.save(scope, original, key, ['Recount previous inventory'], source)
      const [refreshed] = await store.recall(scope, view, 'inventory total')
      expect(read).toHaveBeenCalledExactlyOnceWith(source)
      expect(refreshed?.evidence.excerpt).toContain('Inventory total is 19')
      expect(refreshed?.evidence.refreshed).toBe(true)
      expect(refreshed?.evidence.steps).toBeUndefined()
      expect(await store.recall(scope, view, 'inventory total')).toEqual([])
      store.save(scope, revised, key, [], source)
      const [verified] = await store.recall(scope, view, 'inventory total')
      expect(verified?.evidence.refreshed).toBeUndefined()
      read.mockResolvedValueOnce(capture('secret=synthetic-test-token'))
      expect(await store.recall(scope, view, 'inventory total')).toEqual([])
      expect(await store.recall(scope, view, 'inventory total')).toEqual([])
    } finally { store.close() }
  })

  it('learns the source of a v3 record after verifying its region in the original search', async () => {
    const folder = await mkdtemp(join(tmpdir(), 'hydra-browser-memory-'))
    const path = join(folder, 'memory.sqlite')
    const original = page()
    const region = original.regions.find(block => block.entries.some(entry => entry.text === 'Total is 17'))!
    const source = { text: 'total' }
    const read = vi.fn(async () => original)
    const other = { page: { ...original, regions: [] }, source: { text: 'other' }, read }
    let store = new BrowserMemory(path)
    try {
      store.save(scope, original, region.key, [], source)
      store.close()
      const legacy = new DatabaseSync(path)
      try { legacy.exec('ALTER TABLE browser_memory DROP COLUMN source; PRAGMA user_version = 3;') }
      finally { legacy.close() }
      store = new BrowserMemory(path)
      expect(await store.recall(scope, other, 'total')).toEqual([])
      expect(read).not.toHaveBeenCalled()
      expect(await store.recall(scope, { page: original, source, read }, 'total')).toHaveLength(1)
      expect(await store.recall(scope, other, 'total')).toHaveLength(1)
      expect(read).toHaveBeenCalledExactlyOnceWith(source)
    } finally {
      store.close()
      await rm(folder, { recursive: true, force: true })
    }
  })

  it.each([1, 2])('retains v%i evidence for site deletion without assigning it to any session', async (version) => {
    const folder = await mkdtemp(join(tmpdir(), 'hydra-browser-memory-'))
    const path = join(folder, 'memory.sqlite')
    const original = page()
    const region = original.regions.find(block => block.entries.some(entry => entry.text === 'Total is 17'))!
    try {
      const legacy = new DatabaseSync(path)
      try {
        legacy.exec(`
          CREATE TABLE browser_memory (
            id INTEGER PRIMARY KEY, workspace TEXT NOT NULL, profile TEXT NOT NULL, origin TEXT NOT NULL,
            url TEXT NOT NULL, region TEXT NOT NULL, fingerprint TEXT NOT NULL, excerpt TEXT NOT NULL,
            verified_at TEXT NOT NULL ${version === 2 ? ", steps TEXT NOT NULL DEFAULT '[]'" : ''},
            UNIQUE(workspace, profile, origin, url, region)
          );
          CREATE VIRTUAL TABLE browser_memory_search USING fts5(excerpt, content='browser_memory', content_rowid='id');
          CREATE TRIGGER browser_memory_insert AFTER INSERT ON browser_memory BEGIN
            INSERT INTO browser_memory_search(rowid, excerpt) VALUES(new.id, new.excerpt);
          END;
          CREATE TRIGGER browser_memory_delete AFTER DELETE ON browser_memory BEGIN SELECT 1; END;
          CREATE TRIGGER browser_memory_update AFTER UPDATE ON browser_memory BEGIN SELECT 1; END;
          PRAGMA user_version = ${version};
        `)
        legacy.prepare(`INSERT INTO browser_memory(workspace, profile, origin, url, region, fingerprint, excerpt, verified_at)
          VALUES (?, ?, ?, ?, ?, ?, ?, ?)`).run(scope.workspace, scope.profile, 'http://shop.test', original.url,
          region.key, region.fingerprint, 'Total is 17', '2026-12-03T00:00:00Z')
      } finally {
        legacy.close()
      }
      const store = new BrowserMemory(path)
      const inspect = new DatabaseSync(path, { readOnly: true })
      try {
        expect(await recall(store, scope, original, 'total')).toEqual([])
        expect(inspect.prepare('SELECT session_id FROM browser_memory').get()?.session_id).toBe('')
        expect(store.save(scope, original, region.key)?.excerpt).toContain('Total is 17')
        expect(await recall(store, scope, original, 'total')).toHaveLength(1)
        expect(store.forgetSession(scope, 'http://shop.test')).toBe(1)
        expect(inspect.prepare('SELECT count(*) AS count FROM browser_memory').get()?.count).toBe(1)
        expect(store.forget(scope, 'http://shop.test')).toBe(1)
        expect(store.forget(scope, 'http://shop.test')).toBe(0)
        expect(inspect.prepare('SELECT count(*) AS count FROM browser_memory').get()?.count).toBe(0)
      } finally {
        inspect.close()
        store.close()
      }
    } finally {
      await rm(folder, { recursive: true, force: true })
    }
  })
})
