/** Reduces a CEF accessibility tree to versioned observations and action references. */

import { createHash, randomBytes } from 'node:crypto'

const CONTROL_ROLES = new Set(['button', 'link', 'textbox', 'searchbox', 'combobox', 'option', 'checkbox', 'radio', 'tab', 'menuitem', 'listbox', 'slider', 'spinbutton', 'switch', 'iframe'])
const REGION_ROLES = new Set(['main', 'navigation', 'region', 'dialog', 'alertdialog', 'form', 'table', 'heading', 'status', 'alert'])
const SELECTABLE_TEXT_ROLES = new Set(['StaticText', 'heading', 'alert', 'status', 'note'])
const TEXT_ROLES = new Set([...SELECTABLE_TEXT_ROLES, ...CONTROL_ROLES])
const MAX_NODES = 2_000
const MAX_TEXT = 240
const MAX_OBSERVATION_BYTES = 8_000

interface Entry {
  readonly node?: number
  readonly selectionOnly?: true
  readonly role: string
  readonly text: string
  readonly flags: readonly string[]
  readonly priority: number
}

/** Evidence retained for one addressable, currently observed page region. */
export interface Region {
  readonly key: string
  readonly label: string
  readonly fingerprint: string
  readonly entries: readonly Entry[]
}

function regionFingerprint(entries: readonly Entry[], includeFocus: boolean): string {
  return createHash('sha256').update(JSON.stringify(entries.map(entry => [entry.role, entry.text,
    includeFocus ? entry.flags : entry.flags.filter(flag => flag !== 'focused'),
  ]))).digest('hex')
}

/** Fingerprint the data used to verify evidence and recall across focus changes.
 * @param region - Current or captured source region.
 * @returns The fingerprint of the region's content and non-focus state.
 */
export function evidenceFingerprint(region: Region): string {
  return region.entries.some(entry => entry.flags.includes('focused'))
    ? regionFingerprint(region.entries, false) : region.fingerprint
}

/** A scrubbed page capture derived from one browser worker response. */
export interface Page {
  readonly tabId: number
  readonly frame?: number
  readonly document: number
  readonly url: string
  readonly title: string
  readonly settled: boolean
  readonly truncated: boolean
  readonly matches?: number
  readonly regions: readonly Region[]
  readonly dialog?: PageDialog
  readonly blocker?: string
}

interface PageDialog {
  readonly id: number
  readonly kind: 'alert' | 'confirm' | 'prompt' | 'before-unload'
  readonly origin: string
  readonly message: string
}

interface DisplayEntry { readonly ref?: string; readonly selectionRef?: string; readonly role: string; readonly text: string }
interface DisplayRegion {
  readonly key: string
  readonly label: string
  /** Zero-based position of a continuation within this region's priority-ordered entries. */
  readonly offset?: number
  readonly text: readonly DisplayEntry[]
}

/** Exact page material delivered to a browser child. */
export interface Observation {
  readonly status: 'full' | 'changed' | 'unchanged' | 'pending' | 'dialog'
  readonly tabId: number
  readonly frame?: number
  readonly revision: number
  readonly url: string
  readonly title: string
  readonly regions: readonly DisplayRegion[]
  readonly removed: readonly string[]
  /** Old to current refs for already displayed controls in unchanged regions. */
  readonly refUpdates?: Readonly<Record<string, string>>
  readonly truncated: boolean
  /** More regions, removals, or reference updates can be read with another observe. */
  readonly hasMore?: true
  readonly matches?: number
  readonly dialog?: Omit<PageDialog, 'id'> & { readonly ref: string }
  readonly blocker?: string
  /** A read failure after an acknowledged action. A new observation is required before acting. */
  readonly observationError?: string
}

function record(value: unknown): Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : {}
}

/** Strip common credential forms and cap data copied from an untrusted page.
 * @param input - page text or a page-derived label.
 * @param limit - maximum number of retained characters.
 * @returns bounded display text without recognized secrets.
 */
export function pageText(input: unknown, limit = MAX_TEXT): string {
  if (typeof input !== 'string') return ''
  return input.slice(0, 4_096)
    .replace(/\b(?:bearer\s+\S+|(?:sk-|ghp_|github_pat_|AKIA)[\w-]{10,})/giu, '[redacted]')
    .replace(/\b(?:password|passwd|access[_ -]?token|api[_ -]?key|authorization|secret)\s*[:=]\s*[^\s,;]+/giu, '[redacted]')
    .replace(/\b[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{12,}\b/gu, '[redacted]')
    .replace(/[\u0000-\u001f\u007f]/gu, ' ').replace(/\s+/gu, ' ').trim().slice(0, limit)
}

/** Strip URL credentials, query data, and fragments before retaining provenance.
 * @param value - source URL from the browser.
 * @returns a safe HTTP(S) URL or the empty string for a non-page target.
 */
export function evidenceUrl(value: unknown): string {
  if (typeof value !== 'string' || value.length > 8_192) return ''
  const url = URL.parse(value)
  if (url === null || !['http:', 'https:'].includes(url.protocol) || url.username || url.password) return ''
  url.search = ''
  url.hash = ''
  return url.href.replace(/\/([a-z\d_-]{32,})(?=\/|$)/giu, '/[redacted]')
}

function terms(value: string): string[] {
  return [...new Set(value.toLowerCase().match(/[\p{L}\p{N}]{2,}/gu) ?? [])].slice(0, 12)
}

function positiveInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0
}

/** Normalize the private worker's bounded AX snapshot and separate content from action identity.
 * @param response - JSON returned by the selected worker.
 * @param goal - task text used to rank page regions.
 * @param searchScope - identity of the worker's search projection, when present.
 * @returns the live page regions and their content hashes.
 */
export function projectPage(response: unknown, goal: string, searchScope?: string): Page {
  const input = record(response)
  if (!positiveInteger(input.tabId) || !positiveInteger(input.document) || !Array.isArray(input.nodes)) {
    throw new Error('The browser returned an incomplete page observation')
  }
  const address = { tabId: input.tabId, document: input.document, ...(positiveInteger(input.frame) ? { frame: input.frame } : {}) }
  const dialog = record(input.dialog)
  if (input.dialog !== undefined) {
    const { id, kind } = dialog
    if (!positiveInteger(id) || (kind !== 'alert' && kind !== 'confirm' && kind !== 'prompt' && kind !== 'before-unload')) {
      throw new Error('The browser returned an invalid page dialog')
    }
    return {
      ...address, url: evidenceUrl(input.url), title: pageText(input.title),
      settled: false, truncated: false, regions: [],
      dialog: { id, kind, origin: evidenceUrl(dialog.origin), message: pageText(dialog.message, 900) },
    }
  }
  const keywords = terms(goal)
  const groups = new Map<string, { label: string; entries: Entry[] }>()
  groups.set('page', { label: 'Page', entries: [] })
  const nodes = new Map<string, Record<string, unknown>>()
  const bound = input.nodes.slice(0, MAX_NODES)
  for (const raw of bound) {
    const node = record(raw)
    if (typeof node.nodeId === 'string') nodes.set(node.nodeId, node)
  }
  const parents = new Map<string, string>()
  for (const [id, node] of nodes) {
    if (!Array.isArray(node.childIds)) continue
    for (const child of node.childIds) if (typeof child === 'string' && nodes.has(child)) parents.set(child, id)
  }
  const regionByNode = new Map<string, string>()
  const regionCounts = new Map<string, number>()
  for (const [id, node] of nodes) {
    const role = record(node.role).value
    const label = pageText(record(node.name).value)
    if (node.ignored === true || typeof role !== 'string' || !REGION_ROLES.has(role)) continue
    const kind = `${role}:${label.toLowerCase()}`
    const occurrence = (regionCounts.get(kind) ?? 0) + 1
    regionCounts.set(kind, occurrence)
    const key = createHash('sha256').update(`${kind}:${occurrence}`).digest('hex').slice(0, 16)
    regionByNode.set(id, key)
    groups.set(key, { label: label || role, entries: [] })
  }
  for (const [id, node] of nodes) {
    if (node.ignored === true) continue
    const nativeRole = record(node.role).value
    const role = nativeRole === 'Iframe' || nativeRole === 'IframePresentational' ? 'iframe' : nativeRole
    const text = pageText(record(node.name).value)
    if (typeof role !== 'string' || (!TEXT_ROLES.has(role) && (searchScope === undefined || !text))) continue
    if (text === '' && !CONTROL_ROLES.has(role)) continue
    let key = 'page'
    let cursor: string | undefined = id
    for (let depth = 0; cursor !== undefined && depth < 64; depth++) {
      const region = regionByNode.get(cursor)
      if (region !== undefined) { key = region; break }
      cursor = parents.get(cursor)
    }
    const group = groups.get(key)
    if (group === undefined) continue
    const properties = Array.isArray(node.properties) ? node.properties.map(record) : []
    const flags = properties.flatMap((property) => {
      const name = property.name
      const value = record(property.value).value
      if (typeof name !== 'string') return []
      if (['focused', 'expanded', 'invalid', 'disabled', 'selected', 'checked'].includes(name) && (value === true || value === 'true' || (name === 'checked' && value === 'mixed'))) return [name]
      return []
    }).sort()
    const backend = node.backendDOMNodeId
    const selectionOnly = searchScope !== undefined && node.matched === true && SELECTABLE_TEXT_ROLES.has(role)
    const nodeId = positiveInteger(backend) && (selectionOnly || (CONTROL_ROLES.has(role) && !flags.includes('disabled'))) ? backend : undefined
    const priority = (flags.includes('focused') || flags.includes('invalid') ? 8 : 0)
      + (role === 'alert' || role === 'status' ? 6 : 0)
      + keywords.filter(word => `${group.label} ${text}`.toLowerCase().includes(word)).length * 2
      + (nodeId === undefined ? 0 : 1)
    // AX leaf text repeats control names. The action-bearing entry owns that text.
    if (role === 'StaticText' && CONTROL_ROLES.has(String(record(nodes.get(parents.get(id) ?? '')?.role).value))) continue
    group.entries.push({
      ...(nodeId === undefined ? {} : { node: nodeId, ...(selectionOnly ? { selectionOnly: true } : {}) }),
      role, text, flags, priority,
    })
  }
  return {
    ...address, url: evidenceUrl(input.url), title: pageText(input.title),
    settled: input.settled === true, truncated: input.truncated === true || input.nodes.length > MAX_NODES,
    ...(typeof input.matches === 'number' && Number.isSafeInteger(input.matches) && input.matches >= 0 ? { matches: input.matches } : {}),
    ...(typeof input.blocker === 'string' ? { blocker: pageText(input.blocker) } : {}),
    regions: [...groups].filter(([, group]) => group.entries.length > 0).map(([key, { label, entries }]) => ({
      key: searchScope === undefined ? key : createHash('sha256').update(`${searchScope}\0${key}`).digest('hex').slice(0, 16),
      label, entries, fingerprint: regionFingerprint(entries, true),
    })),
  }
}

function entryIdentity(entry: Entry | undefined): string | number | null {
  if (entry?.node === undefined) return null
  return entry.selectionOnly ? `s${entry.node}` : entry.node
}

function identities(page: Page): string {
  return JSON.stringify(page.regions.map(region => [region.key, region.label, region.fingerprint, region.entries.map(entryIdentity)]))
}

interface IssuedRef { readonly node: number; readonly region: string; readonly selectionOnly: boolean }
interface RefUpdate { readonly stale: string; readonly entry: IssuedRef }

function regionChanged(previous: Region | undefined, region: Region): boolean {
  return previous === undefined || previous.label !== region.label || previous.fingerprint !== region.fingerprint
    || previous.entries.some((entry, index) => entryIdentity(entry) !== entryIdentity(region.entries[index]))
}

/** Tracks one child session's captures and issued references for its assigned tab. */
export class Observations {
  private readonly sessionTag = randomBytes(8).toString('base64url')
  private previous?: Page
  private dialogRef?: string
  private revision = 0
  private refs = new Map<string, IssuedRef>()
  private readonly delivered = new Map<string, number>()
  private readonly pendingRemovals = new Set<string>()
  private readonly pendingRefs = new Map<string, RefUpdate>()

  private resetDelivery(): void {
    this.delivered.clear()
    this.pendingRemovals.clear()
    this.pendingRefs.clear()
  }

  /** Publish the page after an acknowledged action, retiring refs if the read fails.
   * @param capture - read the currently assigned page.
   * @param target - tab and optional frame that received the action.
   * @param signal - cancellation for the active assignment.
   * @param full - request a full observation.
   * @returns the fresh observation or pending status without page content.
   */
  async publishAfterAction(
    capture: () => Promise<Page>, target: Pick<Page, 'tabId' | 'frame'>, signal: AbortSignal, full: boolean,
  ): Promise<Observation> {
    let page: Page
    try {
      page = await capture()
    } catch (error) {
      signal.throwIfAborted()
      delete this.previous
      delete this.dialogRef
      this.refs.clear()
      this.resetDelivery()
      const observationError = pageText(error instanceof Error ? error.message : '') || 'The Browser could not read the page after the action.'
      return { ...target, revision: ++this.revision, url: '', title: '', status: 'pending', regions: [], removed: [],
        truncated: false, observationError }
    }
    signal.throwIfAborted()
    return this.publish(page, { full })
  }

  /** Publish a full view, bounded delta, or pending status for the current tab.
   * @param page - newly projected page capture.
   * @param mode - request a full observation or select a region by key.
   * @returns the exact model-visible observation.
   */
  publish(page: Page, mode?: { full?: boolean; region?: string }): Observation {
    const previous = this.previous
    const sameDocument = previous?.tabId === page.tabId && previous.document === page.document
      && previous.url === page.url && previous.frame === page.frame
    const changedVersion = !page.settled || !sameDocument || identities(previous) !== identities(page)
    const retired = sameDocument && changedVersion ? this.refs : undefined
    if (changedVersion) {
      this.revision++
      this.refs = new Map()
    }
    const header = { tabId: page.tabId, ...(page.frame === undefined ? {} : { frame: page.frame }),
      revision: this.revision, url: page.url, title: page.title, removed: [] as string[],
      ...(page.matches === undefined ? {} : { matches: page.matches }),
      ...(page.blocker === undefined ? {} : { blocker: page.blocker }) }
    if (page.dialog !== undefined) {
      delete this.previous
      this.resetDelivery()
      const { id, ...details } = page.dialog
      this.dialogRef = `${this.sessionTag}.d${id}`
      return { ...header, status: 'dialog', regions: [], truncated: false, dialog: { ...details, ref: this.dialogRef } }
    }
    delete this.dialogRef
    if (!page.settled) {
      delete this.previous
      this.resetDelivery()
      return { ...header, status: 'pending', regions: [], truncated: page.truncated }
    }
    const prior = new Map(sameDocument ? previous.regions.map(region => [region.key, region]) : [])
    const keys = new Set(page.regions.map(region => region.key))
    const scope = mode?.region
    const full = mode?.full === true || !sameDocument || previous.truncated || page.truncated
    const changed = new Set(page.regions.filter(region => regionChanged(prior.get(region.key), region)).map(region => region.key))
    if (full) {
      this.resetDelivery()
    } else {
      for (const key of this.delivered.keys()) {
        if (!keys.has(key)) this.pendingRemovals.add(key)
        if (!keys.has(key) || changed.has(key)) this.delivered.delete(key)
      }
      for (const key of changed) this.pendingRemovals.delete(key)
      for (const [control, { entry }] of this.pendingRefs) {
        if (!keys.has(entry.region) || changed.has(entry.region)) this.pendingRefs.delete(control)
      }
      if (retired !== undefined) {
        for (const [stale, entry] of retired) {
          if (keys.has(entry.region) && !changed.has(entry.region)) {
            const control = `${entry.region}:${entry.selectionOnly ? 's' : ''}${entry.node}`
            this.pendingRefs.set(control, { stale, entry })
          }
        }
      }
    }
    const results: DisplayRegion[] = []
    const removed: string[] = []
    let bytes = Buffer.byteLength(JSON.stringify({ ...header, status: 'unchanged', regions: [], removed, truncated: false, hasMore: true }))
    if (scope === undefined) {
      for (const key of this.pendingRemovals) {
        if (removed.length === 24) break
        bytes += Buffer.byteLength(JSON.stringify(key)) + 1
        removed.push(key)
        this.pendingRemovals.delete(key)
      }
    }
    const reference = (identity: string | number) => `${this.sessionTag}.${this.revision}.${identity}`
    const priority = (region: Region) => Math.max(...region.entries.map(entry => entry.priority))
    const selected = page.regions.filter(region => scope === undefined || region.key === scope)
    const queued = selected.filter(region => scope !== undefined || (this.delivered.get(region.key) ?? 0) < region.entries.length)
      .sort((a, b) => priority(b) - priority(a))
    function immediate(region: Region): boolean { return full || scope !== undefined || changed.has(region.key) }
    const append = (region: Region): void => {
      const received = this.delivered.get(region.key) ?? 0
      const offset = scope !== undefined && received === region.entries.length ? 0 : received
      if (offset === region.entries.length) return
      const text: DisplayEntry[] = []
      const display = { key: region.key, label: region.label, ...(offset ? { offset } : {}), text }
      let regionBytes = Buffer.byteLength(JSON.stringify(display)) + 1
      for (const entry of [...region.entries].sort((a, b) => b.priority - a.priority).slice(offset)) {
        const identity = entryIdentity(entry)
        const ref = identity === null ? undefined : reference(identity)
        const item = { ...(ref === undefined ? {} : entry.selectionOnly ? { selectionRef: ref } : { ref }),
          role: entry.role, text: [entry.text, ...entry.flags].filter(Boolean).join(' · ') }
        const itemBytes = Buffer.byteLength(JSON.stringify(item)) + 1
        if (bytes + regionBytes + itemBytes > MAX_OBSERVATION_BYTES) break
        regionBytes += itemBytes
        text.push(item)
        if (ref !== undefined && entry.node !== undefined) {
          this.refs.set(ref, { node: entry.node, region: region.key, selectionOnly: entry.selectionOnly === true })
        }
      }
      if (text.length > 0) {
        bytes += regionBytes
        results.push(display)
        this.delivered.set(region.key, offset + text.length)
      }
    }
    for (const region of queued.filter(immediate)) append(region)
    const refUpdates: Record<string, string> = {}
    if (scope === undefined) {
      let headerBytes = ',"refUpdates":{}'.length
      for (const [control, { stale, entry }] of this.pendingRefs) {
        const fresh = reference(entry.selectionOnly ? `s${entry.node}` : entry.node)
        const updateBytes = headerBytes + Buffer.byteLength(JSON.stringify({ [stale]: fresh })) - 1
        if (bytes + updateBytes > MAX_OBSERVATION_BYTES) break
        bytes += updateBytes
        headerBytes = 0
        refUpdates[stale] = fresh
        this.refs.set(fresh, entry)
        this.pendingRefs.delete(control)
      }
    }
    for (const region of queued.filter(region => !immediate(region))) append(region)
    const remaining = selected.some(region => (this.delivered.get(region.key) ?? 0) < region.entries.length)
      || (scope === undefined && (this.pendingRemovals.size > 0 || this.pendingRefs.size > 0))
    const hasMore = remaining && mode?.full !== true && !page.truncated
    const refreshed = Object.keys(refUpdates).length !== 0
    const initial = full || (scope !== undefined && results[0]?.offset === undefined)
    this.previous = page
    return { ...header, status: initial ? 'full' : results.length || removed.length || refreshed ? 'changed' : 'unchanged',
      regions: results, removed, truncated: page.truncated || remaining, ...(hasMore ? { hasMore: true } : {}),
      ...(refreshed ? { refUpdates } : {}) }
  }

  /** Resolve an issued ref against a fresh capture at the point of execution.
   * @param ref - ref from a delivered observation.
   * @param page - freshly projected page from the same tab.
   * @param selectText - allow refs issued exclusively for text selection.
   * @returns the live CEF backend node id.
   */
  target(ref: string, page: Page, selectText = false): number {
    if (!page.settled) {
      delete this.previous
      this.refs.clear()
      this.resetDelivery()
    }
    const previous = this.previous
    const entry = this.refs.get(ref)
    if (previous === undefined || entry === undefined || !page.settled || previous.document !== page.document
      || previous.tabId !== page.tabId || previous.frame !== page.frame || previous.url !== page.url
      || identities(previous) !== identities(page)) {
      throw new Error('Browser reference expired. Observe the page again.')
    }
    if (entry.selectionOnly && !selectText) throw new Error('Use this browser reference with select_text')
    return entry.node
  }

  /** Resolve an issued dialog reference against the live dialog on the leased tab.
   * @param ref - reference delivered in a dialog observation.
   * @param page - freshly projected page from the leased tab.
   * @returns the active CEF dialog id.
   */
  targetDialog(ref: string, page: Page): number {
    if (page.dialog === undefined || ref !== this.dialogRef || ref !== `${this.sessionTag}.d${page.dialog.id}`) {
      throw new Error('Browser dialog expired. Observe the tab again.')
    }
    return page.dialog.id
  }
}
