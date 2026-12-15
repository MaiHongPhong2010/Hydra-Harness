'use strict'

const { mkdir, readFile, realpath, stat, unlink } = require('node:fs/promises')
const { basename, dirname, isAbsolute, join, relative, resolve, sep, win32 } = require('node:path')
const { createBookmarkStore, importBookmarks, initializeBrowserProfileFile, normalizeBookmarks } = require('./native-bookmarks.cjs')

const PROFILE_FILE = 'cef-hydra-profile.json'
const PENDING_FILE = 'cef-electron-import.json'
const MAX_HISTORY = 1000
const MAX_SITES = 500
const MAX_DOWNLOADS = 500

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

function downloadUrl(value) {
  if (typeof value !== 'string' || value.length > 2048) return undefined
  const url = URL.parse(value)
  if (url?.protocol === 'data:') return 'data:'
  if (url?.protocol === 'blob:') return http(url.pathname) ? url.href : undefined
  return http(value)?.href
}

function downloadPath(value) {
  if (typeof value !== 'string' || value.length > 32_767 || /[\x00-\x1f]/u.test(value)) return ''
  const path = win32.normalize(value)
  const { root, base } = win32.parse(path)
  const local = /^[a-z]:\\$/iu.test(root)
  const distro = /^\\\\(?:wsl\.localhost|wsl\$)\\([^\\]+)\\$/iu.exec(root)?.[1]
  const wsl = distro !== undefined && distro !== '.' && distro !== '..'
  return (local || wsl) && base && !path.slice(root.length).includes(':') ? path : ''
}

function timestamp(value) {
  return typeof value === 'string' && value.length <= 64 && Number.isFinite(Date.parse(value))
    ? new Date(value).toISOString() : undefined
}

function downloadEntry(item) {
  const url = downloadUrl(item?.url)
  const startedAt = timestamp(item?.startedAt)
  if (url === undefined || startedAt === undefined || typeof item?.id !== 'string' || !item.id || item.id.length > 100
    || typeof item.filename !== 'string' || !item.filename || item.filename.length > 512
    || !['completed', 'cancelled', 'interrupted', 'progressing'].includes(item.state)) return undefined
  const state = item.state === 'progressing' ? 'interrupted' : item.state
  const path = state === 'completed' ? downloadPath(item.path) : ''
  const endedAt = timestamp(item.endedAt)
  return { id: item.id, url, filename: item.filename, path, state, startedAt,
    ...endedAt === undefined ? {} : { endedAt } }
}

const downloadKey = entry => JSON.stringify([entry.url, entry.filename, entry.path, entry.startedAt])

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
  const records = Array.isArray(source.downloads) ? source.downloads.slice(0, MAX_DOWNLOADS).flatMap(item => downloadEntry(item) ?? []) : []
  const downloads = mergeRecords([], records, MAX_DOWNLOADS, downloadKey, 'startedAt')
  return { version: 1, history, sites, downloads, bookmarks: normalizeBookmarks(source.bookmarks) }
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
      if (current !== undefined && validate(current).electronImported === true && current.electronDownloadsImported === true
        && await createBookmarkStore(profile).hasElectronImport()) return undefined
      const staged = await initializeBrowserProfileFile(pendingPath, { ...data, bookmarks })
      return staged ? { pending: true } : undefined
    }
    const initialized = await initializeBrowserProfileFile(path, { ...data, electronImported: true, electronDownloadsImported: true })
    const added = await importBookmarks(profile, bookmarks)
    if (!initialized && added === undefined) return undefined
    return { history: initialized ? data.history.length : 0, downloads: initialized ? data.downloads.length : 0,
      sites: initialized ? Object.keys(data.sites).length : 0, bookmarks: added ?? 0 }
  })
}

function mergeRecords(current, source, limit, key, dateField) {
  const ids = new Set(current.map(entry => entry.id))
  const records = new Set(current.map(key))
  const added = []
  for (const entry of source) {
    if (current.length + added.length >= limit) break
    const identity = key(entry)
    if (ids.has(entry.id) || records.has(identity)) continue
    ids.add(entry.id)
    records.add(identity)
    added.push(entry)
  }
  return added.length === 0 ? current : [...current, ...added].sort((left, right) =>
    String(right[dateField]).localeCompare(String(left[dateField])))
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
    const next = { ...current }
    if (current.electronImported !== true) {
      const available = Math.max(0, MAX_SITES - Object.keys(current.sites).length)
      const added = Object.entries(pending.sites)
        .filter(([origin]) => !Object.hasOwn(current.sites, origin)).slice(0, available)
      next.sites = { ...current.sites, ...Object.fromEntries(added) }
      next.history = mergeRecords(current.history, pending.history, MAX_HISTORY,
        entry => JSON.stringify([entry.url, entry.visitedAt]), 'visitedAt')
      next.electronImported = true
    }
    const downloadsPending = Array.isArray(staged.downloads) && current.electronDownloadsImported !== true
    if (downloadsPending) {
      next.downloads = mergeRecords(Array.isArray(current.downloads) ? current.downloads : [],
        pending.downloads, MAX_DOWNLOADS, downloadKey, 'startedAt')
      next.electronDownloadsImported = true
    }
    if (current.electronImported !== true || downloadsPending) await writeFileAtomic(path, JSON.stringify(next), { mode: 0o600 })
    await createBookmarkStore(profile).mergeElectronImport(pending.bookmarks)
    await unlink(pendingPath)
  })
}

async function canonicalDestination(path) {
  try { return await realpath(path) }
  catch (error) {
    if (error.code !== 'ENOENT' || dirname(path) === path) throw error
    return join(await canonicalDestination(dirname(path)), basename(path))
  }
}

/** Stage or initialize a CEF Browser profile from a bounded Electron management file.
 * @param {string} sourceDirectory - absolute path to the Electron Browser profile.
 * @param {string} destinationDirectory - a distinct absolute CEF profile outside the Electron directory.
 * @param {{ mergeExisting?: boolean }} options - stage the merge for the next CEF Desktop startup when enabled.
 * @returns imported record counts, a pending receipt, or undefined for a completed import.
 */
async function importProfile(sourceDirectory, destinationDirectory, options = {}) {
  if (!isAbsolute(sourceDirectory) || !isAbsolute(destinationDirectory)) {
    throw new Error('Use distinct absolute Electron and CEF profile directories')
  }
  const [sourcePath, target] = await Promise.all([realpath(sourceDirectory), canonicalDestination(resolve(destinationDirectory))])
  const withinSource = relative(sourcePath, target)
  if (!isAbsolute(withinSource) && withinSource !== '..' && !withinSource.startsWith(`..${sep}`)) {
    throw new Error('Use a CEF profile outside the Electron profile directory')
  }
  const incoming = join(sourcePath, 'browser-management.json')
  if ((await stat(incoming)).size > 16 * 1024 * 1024) throw new Error('Electron Browser profile exceeds the import size limit')
  const source = JSON.parse(await readFile(incoming, 'utf8'))
  if (source?.version !== 1) throw new Error('Unsupported Electron browser profile format')
  return await importElectronProfile(target, source, options.mergeExisting === true)
}

async function runProfileImport(args, defaultDestination) {
  const mergeExisting = args.at(-1) === '--merge-existing'
  const [source, target = defaultDestination, ...extra] = mergeExisting ? args.slice(0, -1) : args
  if (!source || !target || extra.length > 0) {
    throw new Error('Usage: node native-profile-import.cjs <absolute Electron profile> <absolute CEF profile> [--merge-existing]')
  }
  console.log(JSON.stringify(await importProfile(source, target, { mergeExisting }) ?? { imported: false }))
}

if (require.main === module) void runProfileImport(process.argv.slice(2))

module.exports = { applyPendingElectronImport, importElectronProfile, importProfile, runProfileImport }
