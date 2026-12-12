/**
 * client-hmr, browser half: hot-reload driver for client plugin entries.
 *
 * Follows the Host's plugin event channel; on a
 * `rebuilt` frame it reloads the entry's bundle and swaps the cordis
 * fiber in place. Every graph entry is a plugin bundle
 * — `immediately` rows differ only in stage-one prefetch (a boot
 * optimization), so all rostered plugin packages share these reload semantics;
 * normal packages (react family, cordis, shell, pure libs) are not entries
 * and shell changes still mean a page reload. Cascade is zero-touch:
 * downstream fibers key their activation epoch on provider fiber uids
 * (vendor/cordis/src/fiber.ts `_refresh`), so replacing a provider fiber
 * re-cascades natively — reloading a data-layer plugin (connection/runtime)
 * cascades into its UI dependents with no HMR-side bookkeeping.
 *
 * Reload order (lazy CJS table): invalidate (drop the stale factory and
 * materialized record) → prefetch (load and register the fresh
 * factory) → registry-first teardown → drain old fiber unload → remove
 * owned `<style data-plugin>` tags → `entry.refresh()` materializes the new
 * factory. Invalidate MUST precede prefetch: a live factory makes prefetch
 * a no-op, and re-executing a bundle over an undeleted registration is a
 * loud duplicate. The swap is safe because execution is pure registration
 * under the lazy model — every module side effect (CSS injection included)
 * lives in the factory closure and runs at materialization, inside
 * refresh(). That also keeps the CSS ordering guarantee: owned styles are
 * removed after the old fiber's disposers drained (SlotCore one-owner
 * unregister) and before materialization re-injects tags under the same
 * stable tag ids.
 * Removed native Creator entries drain their fiber before discarding their
 * factory, materialized exports, and owned styles; Restore imports them afresh.
 *
 * Failure window: if prefetch rejects after invalidate, the module is left
 * unregistered while the OLD fiber keeps running untouched (teardown never
 * started) — degraded but recoverable, the next rebuilt frame retries from
 * scratch. Consistent with the no-rollback policy below. Known dev-only
 * race: a rebuilt frame overlapping a still-in-flight boot arrival shares
 * that arrival's task and may materialize the pre-rebuild bytes; the next
 * rebuilt frame self-heals.
 *
 * Why not the naive `entry.fiber.dispose()` → `entry.refresh()` path:
 * 1. `Entry.fiber` is never cleared on dispose (vendor/loader/src/config/
 *    entry.ts assigns it only in `_init`), so `refresh()` hits its
 *    `if (this.fiber) return` guard and no-ops.
 * 2. A bare `fiber.dispose()` lands in Loader's self-dispose branch
 *    (vendor/loader/src/index.ts `internal/plugin` case 4: the registry
 *    still holds the runtime at emit time), which flags the entry
 *    `disabled: true` — permanently.
 * vendor/hmr's reload skeleton documents the fix: delete the runtime record
 * FIRST (`registry.delete` → case 4 returns early, the entry stays enabled),
 * then rebuild. `entry.fiber` is additionally cleared so
 * `entry.refresh()` re-imports and re-plugins through the Loader's own
 * `_init` (entry-resolved config, automatic `fiber.entry` rebinding) instead
 * of hand-rolling `registry.plugin`. Client entries have exactly one fiber
 * per runtime, so `registry.delete` never collaterally disposes siblings.
 *
 * Self-reload: this plugin is itself a graph entry, so a rebuilt frame may
 * name it. The in-flight reload keeps running in the old bundle's closure
 * (its event channel closes with the old fiber's effects); the new bundle's
 * apply opens a fresh channel. Frames arriving during the gap are lost —
 * acceptable for the dev channel, the next rebuild renotifies.
 *
 * Failure policy: no rollback. An import failure leaves the entry
 * fiberless (the next rebuilt frame retries from scratch); an apply failure
 * leaves a FAILED fiber for the shell's status projection. Both log loudly.
 */
import type { Context } from '@hydraharness/cordis'
import type { Entry, Loader } from '@hydraharness/cordis-plugin-loader'
import type { PluginsEventFrame } from '../events.ts'
import { EVENTS_ENDPOINT } from '../events.ts'

export type { PluginsEventFrame } from '../events.ts'
export { EVENTS_ENDPOINT } from '../events.ts'

/** Cordis plugin name. */
export const name = 'client-hmr'

/** Required services: the vendored Loader (entry governance) and the client module system (boot provide, service name `modules`). */
export const inject = ['loader', 'modules']

const BOOTSTRAP_MODULE = '@hydraharness/harness-client-modules'

/** Find the loader entry whose module specifier is `id` (entry tree ids are random; the package name lives in `options.name`). */
function findEntry(loader: Loader, id: string): Entry | undefined {
  for (const entry of loader.entries()) {
    if (entry.options.name === id) return entry
  }
  return undefined
}

/** Remove every `<style data-plugin>` tag owned by `id` (attribute compared verbatim — no CSS-selector escaping pitfalls). */
function removeOwnedStyles(id: string): void {
  for (const el of document.querySelectorAll('style[data-plugin]')) {
    if (el.getAttribute('data-plugin') === id) el.remove()
  }
}

/** Own the native channel and its reconnect timer until the plugin unloads. */
function followNative(receive: (data: string) => void): () => void {
  const endpoint = new URL(EVENTS_ENDPOINT, location.href)
  endpoint.protocol = endpoint.protocol === 'https:' ? 'wss:' : 'ws:'
  let stopped = false
  let socket: WebSocket | undefined
  let timer: ReturnType<typeof setTimeout> | undefined
  let retryMs = 500

  const reconnect = (): void => {
    if (stopped) return
    timer = setTimeout(connect, retryMs)
    retryMs = Math.min(retryMs * 2, 5000)
  }
  const connect = (): void => {
    timer = undefined
    if (stopped) return
    let active: WebSocket
    try {
      active = new WebSocket(endpoint)
    } catch {
      reconnect()
      return
    }
    socket = active
    active.onmessage = (event: MessageEvent<unknown>) => {
      if (stopped || socket !== active || typeof event.data !== 'string') return
      retryMs = 500
      receive(event.data)
    }
    active.onclose = () => {
      if (stopped || socket !== active) return
      active.onmessage = null
      active.onclose = null
      socket = undefined
      reconnect()
    }
  }
  connect()
  return () => {
    stopped = true
    clearTimeout(timer)
    if (socket !== undefined) {
      socket.onmessage = null
      socket.onclose = null
      socket.close()
      socket = undefined
    }
  }
}

/**
 * Mount the HMR driver: follow the selected Host channel and hot-swap
 * rebuilt entries.
 * @param ctx - plugin context with `loader` and `modules` available.
 */
export function apply(ctx: Context): void {
  // Both are declared injections (typed Context merges: `modules` from the
  // client module loader package, `loader` from the vendored Loader).
  const modLoader = ctx.modules
  const loader: Loader = ctx.loader
  const boot = (globalThis as { __HYDRA_BOOT__?: unknown }).__HYDRA_BOOT__
  const native = boot !== null && typeof boot === 'object' && 'pluginEventsTransport' in boot
    && boot.pluginEventsTransport === 'websocket'
  const loadedVersions = new Map(modLoader.manifest.modules.map(row => [row.id, { rev: row.rev, url: row.url }]))

  async function reconcile(graph: unknown): Promise<void> {
    const previous = [...modLoader.manifest.plugins]
    const next = modLoader.updateGraph(graph)
    const wanted = new Set(next.plugins.map(row => row.id))
    for (const row of previous.toReversed()) {
      if (wanted.has(row.id)) continue
      await findEntry(loader, row.id)?.update({ disabled: true })
      if (native && row.id.startsWith('@dsh-local/')) {
        modLoader.invalidate(row.id)
        removeOwnedStyles(row.id)
        loadedVersions.delete(row.id)
      }
    }
    const present = new Set(previous.map(row => row.id))
    for (const row of next.plugins) {
      const module = next.modules.find(module => module.id === row.id)
      if (module === undefined) throw new Error('client-hmr: plugin ' + row.id + ' has no module entry')
      const loaded = loadedVersions.get(row.id)
      const changed = native && loaded !== undefined && (loaded.rev !== module.rev || loaded.url !== module.url)
      if (present.has(row.id)) {
        // Its parser-loaded factory owns this module table and requires a new page to replace it.
        if (native && row.id === BOOTSTRAP_MODULE) continue
        if (changed) {
          await reload(row.id)
          loadedVersions.set(row.id, { rev: module.rev, url: module.url })
        }
        if (!native || loaded !== undefined) continue
      }
      if (changed) modLoader.invalidate(row.id)
      await modLoader.prefetch(row.id)
      const entry = findEntry(loader, row.id)
      if (entry === undefined) await loader.create({ name: row.id })
      else await entry.update({ disabled: null })
      loadedVersions.set(row.id, { rev: module.rev, url: module.url })
    }
  }

  async function reload(id: string): Promise<void> {
    const entry = findEntry(loader, id)
    if (entry === undefined) {
      ctx.logger.warn(`client-hmr: rebuilt frame for unknown entry "${id}" (not in the loader tree)`)
      return
    }
    // Invalidate first (drop stale factory + record — a live factory makes
    // prefetch a no-op and re-registration a loud duplicate), then run the
    // async half while the old fiber still serves: script loading registers
    // the fresh factory with zero side effects (lazy CJS — module bodies run
    // at materialization, not execution).
    modLoader.invalidate(id)
    await modLoader.prefetch(id)

    const oldFiber = entry.fiber
    if (oldFiber !== undefined) {
      // Registry-first teardown (see module comment): the runtime record must
      // be gone before the fiber's disposer emits internal/plugin, or the
      // Loader flags the entry disabled.
      const runtime = oldFiber.runtime
      if (runtime !== null) entry.ctx.registry.delete(runtime.callback)
      // Drain the unload: effect disposers (slots, subscriptions) must finish
      // before the new bundle executes and the new apply re-registers.
      while (oldFiber.inertia !== undefined) await oldFiber.inertia
      delete entry.fiber
    }
    // Old owned styles go before materialization re-injects them (the CSS
    // idempotency guard keys on stable tag ids).
    removeOwnedStyles(id)
    // Re-init through the entry: fiber cleared above, so refresh() re-imports
    // — materializing the prefetched factory (CSS injects here) — and
    // re-plugins under the entry context. Import failures are logged by
    // Entry._init and leave the entry fiberless (retryable).
    await entry.refresh()
    // Surface apply failures loudly (no rollback, FAILED state stays).
    await entry.fiber?.await()
  }

  // Serialize reloads: frames can arrive faster than a swap completes, and
  // interleaved dispose/execute chains would corrupt the single-slot handoff.
  let queue: Promise<void> = Promise.resolve()
  const handle = (frame: PluginsEventFrame): void => {
    switch (frame.type) {
      case 'rebuilt':
        queue = queue.then(async () => {
          if (!native) return reload(frame.id)
          if (frame.id === BOOTSTRAP_MODULE) return
          const module = modLoader.manifest.modules.find(row => row.id === frame.id)
          if (module === undefined || module.rev !== frame.rev) return
          const loaded = loadedVersions.get(frame.id)
          if (loaded?.rev === module.rev && loaded.url === module.url) return
          await reload(frame.id)
          loadedVersions.set(frame.id, { rev: module.rev, url: module.url })
        }).catch((error: unknown) => {
          ctx.logger.error(`client-hmr: reload of "${frame.id}" failed`)
          ctx.logger.error(error)
        })
        break
      case 'graph':
        queue = queue.then(() => reconcile(frame.graph)).catch((error: unknown) => {
          ctx.logger.error(`client-hmr: contribution graph update failed: ${String(error)}`)
        })
        break
      default:
        // Merge-extensible frame union: unknown frame types from newer hosts
        // are ignored by design.
        break
    }
  }

  ctx.effect(() => {
    const receive = (data: string): void => {
      let frame: PluginsEventFrame
      try {
        const parsed: unknown = JSON.parse(data)
        if (parsed === null || typeof parsed !== 'object' || !('type' in parsed)) throw new Error('Invalid frame')
        if (parsed.type === 'rebuilt' && (!('id' in parsed) || typeof parsed.id !== 'string'
          || !('rev' in parsed) || typeof parsed.rev !== 'string')) throw new Error('Invalid rebuilt frame')
        frame = parsed as PluginsEventFrame
      } catch {
        ctx.logger.warn('client-hmr: invalid plugin event frame')
        return
      }
      handle(frame)
    }
    if (native) return followNative(receive)
    const source = new EventSource(EVENTS_ENDPOINT)
    source.addEventListener('message', (event: MessageEvent<string>) => { receive(event.data) })
    return () => { source.close() }
  }, 'client-hmr: plugin event channel')
}
