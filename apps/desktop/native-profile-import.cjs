'use strict'

const { mkdir, readFile, unlink } = require('node:fs/promises')
const { join } = require('node:path')
const { createBookmarkStore, importBookmarks, initializeBrowserProfileFile, normalizeBookmarks } = require('./native-bookmarks.cjs')

const PROFILE_FILE = 'cef-hydra-profile.json'
const PENDING_FILE = 'cef-electron-import.json'
const MAX_HISTORY = 1000
const MAX_SITES = 500

async function readOptional(path) {
  let text
  try { text = await readFile(path, 'utf8') }
  catch (error) { if (error.code === 'ENOENT') return undefined; throw error }
  return JSON.parse(text)
}

function validate(data) {
  if (data?.version !== 1 || !Array.isArray(data.history) || !data.sites
    || typeof data.sites !== 'object' || Array.isArray(data.sites)) throw new Error('Unsupported CEF browser profile format')
  return data
}

function http(value) {
  if (typeof value !== 'string' || value.length > 2048) return null
  const url = URL.parse(value)
  return url && ['https:', 'http:'].includes(url.protocol) && !url.username && !url.password ? url : null
}

function normalizeSource(source) {
  const history = []
  const ids = new Set()
  for (const item of (Array.isArray(source.history) ? source.history : []).slice(0, MAX_HISTORY)) {
    const url = http(item?.url)
    if (!url || typeof item?.id !== 'string' || !item.id || item.id.length > 100 || ids.has(item.id)
      || typeof item.title !== 'string' || typeof item.visitedAt !== 'string' || !Number.isFinite(Date.parse(item.visitedAt))) continue
    url.hash = ''
    if (url.href.length > 2048 || history.at(-1)?.url === url.href) continue
    ids.add(item.id)
    const title = !item.title || item.title === item.url ? url.href : item.title
    history.push({ id: item.id, url: url.href, title: title.slice(0, 512), visitedAt: new Date(item.visitedAt).toISOString() })
  }
  const sites = Object.fromEntries(Object.entries(source.sites ?? {}).slice(0, MAX_SITES).flatMap(([origin, rule]) => {
    if (http(origin)?.origin !== origin || !['allow', 'block'].includes(rule?.access) || !['allow', 'block'].includes(rule?.media)) return []
    return [[origin, { access: rule.access, media: rule.media }]]
  }))
  return { version: 1, history, sites, bookmarks: normalizeBookmarks(source.bookmarks) }
}

/** Initialize missing CEF files or stage a merge for the next Host startup. */
async function importElectronProfile(profile, source, mergeExisting) {
  const pendingPath = join(profile, PENDING_FILE)
  const { withFileLock } = await import('@hydraharness/harness-atomic-write')
  await mkdir(profile, { recursive: true, mode: 0o700 })
  const { bookmarks, ...data } = normalizeSource(source)
  return await withFileLock(pendingPath, async () => {
    if (await readOptional(pendingPath) !== undefined) return undefined
    const path = join(profile, PROFILE_FILE)
    if (mergeExisting) {
      const current = await readOptional(path)
      if (current !== undefined && validate(current).electronImported === true
        && await createBookmarkStore(profile).hasElectronImport()) return undefined
      const staged = await initializeBrowserProfileFile(pendingPath, { ...data, bookmarks })
      return staged ? { pending: true } : undefined
    }
    const initialized = await initializeBrowserProfileFile(path, { ...data, electronImported: true })
    const added = await importBookmarks(profile, bookmarks)
    if (!initialized && added === undefined) return undefined
    return { history: initialized ? data.history.length : 0,
      sites: initialized ? Object.keys(data.sites).length : 0, bookmarks: added ?? 0 }
  })
}

function mergeHistory(current, source) {
  const ids = new Set(current.map(entry => entry.id))
  const key = entry => JSON.stringify([entry.url, entry.visitedAt])
  const visits = new Set(current.map(key))
  const added = []
  for (const entry of source) {
    if (current.length + added.length >= MAX_HISTORY) break
    const visit = key(entry)
    if (ids.has(entry.id) || visits.has(visit)) continue
    ids.add(entry.id)
    visits.add(visit)
    added.push(entry)
  }
  return added.length === 0 ? current : [...current, ...added].sort((left, right) =>
    String(right.visitedAt).localeCompare(String(left.visitedAt)))
}

/** Apply a staged import before loading History or site rules into the CEF Host. */
async function applyPendingElectronImport(profile) {
  const pendingPath = join(profile, PENDING_FILE)
  if (await readOptional(pendingPath) === undefined) return
  const { withFileLock, writeFileAtomic } = await import('@hydraharness/harness-atomic-write')
  await withFileLock(pendingPath, async () => {
    const staged = await readOptional(pendingPath)
    if (staged === undefined) return
    validate(staged)
    if (!Array.isArray(staged.bookmarks)) throw new Error('Unsupported staged Electron bookmarks')
    const pending = normalizeSource(staged)
    const path = join(profile, PROFILE_FILE)
    const stored = await readOptional(path)
    const current = stored === undefined ? { version: 1, history: [], sites: {} } : validate(stored)
    if (current.electronImported !== true) {
      const available = Math.max(0, MAX_SITES - Object.keys(current.sites).length)
      const added = Object.entries(pending.sites)
        .filter(([origin]) => !Object.hasOwn(current.sites, origin)).slice(0, available)
      const sites = { ...current.sites, ...Object.fromEntries(added) }
      const history = mergeHistory(current.history, pending.history)
      await writeFileAtomic(path, JSON.stringify({ ...current, history, sites, electronImported: true }), { mode: 0o600 })
    }
    await createBookmarkStore(profile).mergeElectronImport(pending.bookmarks)
    await unlink(pendingPath)
  })
}

module.exports = { applyPendingElectronImport, importElectronProfile }
