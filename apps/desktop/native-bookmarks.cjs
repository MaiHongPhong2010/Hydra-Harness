'use strict'

const { randomUUID } = require('node:crypto')
const { link, mkdir, readFile, unlink, writeFile } = require('node:fs/promises')
const { basename, dirname, join } = require('node:path')

const MAX_BOOKMARKS = 500
const BOOKMARKS_FILE = 'cef-hydra-bookmarks.json'
const PNG_SIGNATURE = Buffer.from('89504e470d0a1a0a', 'hex')
const ICON_PREFIX = 'data:image/png;base64,'
const MAX_ICON_BYTES = 2048

function bookmarkUrl(value) {
  if (typeof value !== 'string' || value.length > 2048) return undefined
  const url = URL.parse(value)
  if (!url || !['http:', 'https:'].includes(url.protocol) || url.username || url.password || url.href.length > 2048) return undefined
  return url.href
}

function bookmarkFavicon(value) {
  if (typeof value !== 'string' || !value.startsWith(ICON_PREFIX)
    || value.length > ICON_PREFIX.length + 4 * Math.ceil(MAX_ICON_BYTES / 3)) return undefined
  const encoded = value.slice(ICON_PREFIX.length)
  const png = Buffer.from(encoded, 'base64')
  if (png.length < 33 || png.length > MAX_ICON_BYTES || png.toString('base64') !== encoded
    || !png.subarray(0, 8).equals(PNG_SIGNATURE) || png.readUInt32BE(8) !== 13 || png.toString('ascii', 12, 16) !== 'IHDR') return undefined
  const width = png.readUInt32BE(16)
  const height = png.readUInt32BE(20)
  return width > 0 && width <= 32 && height > 0 && height <= 32 ? value : undefined
}

function normalizeBookmarks(raw) {
  const ids = new Set()
  const urls = new Set()
  return (Array.isArray(raw) ? raw : []).slice(0, MAX_BOOKMARKS).flatMap(entry => {
    const url = bookmarkUrl(entry?.url)
    const id = entry?.id
    const created = typeof entry?.createdAt === 'string' ? Date.parse(entry.createdAt) : NaN
    if (url === undefined || typeof id !== 'string' || id.length === 0 || id.length > 100
      || !Number.isFinite(created) || ids.has(id) || urls.has(url)) return []
    ids.add(id)
    urls.add(url)
    const title = typeof entry.title === 'string' ? entry.title.trim().slice(0, 512) : ''
    const favicon = bookmarkFavicon(entry.favicon)
    return [{ id, url, title: title || url, createdAt: new Date(created).toISOString(), ...(favicon && { favicon }) }]
  })
}

/** Publish one profile file atomically while preserving a competing initializer's data. */
async function initializeBrowserProfileFile(path, value) {
  const directory = dirname(path)
  const temporary = join(directory, `${basename(path)}.${randomUUID()}.tmp`)
  await mkdir(directory, { recursive: true, mode: 0o700 })
  await writeFile(temporary, JSON.stringify(value), { flag: 'wx', mode: 0o600 })
  try {
    await link(temporary, path)
    return true
  } catch (error) {
    if (error.code !== 'EEXIST') throw error
    return false
  } finally {
    await unlink(temporary)
  }
}

/** Import the Electron bookmarks once, including into an existing CEF history profile. */
async function importBookmarks(profile, source) {
  const bookmarks = normalizeBookmarks(source)
  const initialized = await initializeBrowserProfileFile(join(profile, BOOKMARKS_FILE), { version: 1, bookmarks, electronImported: true })
  return initialized ? bookmarks.length : undefined
}

function createBookmarkStore(profile) {
  const path = join(profile, BOOKMARKS_FILE)
  let writes = Promise.resolve()

  async function read() {
    let text
    try { text = await readFile(path, 'utf8') }
    catch (error) { if (error.code === 'ENOENT') return undefined; throw error }
    const data = JSON.parse(text)
    if (data?.version !== 1 || !Array.isArray(data.bookmarks)) throw new Error('Unsupported CEF bookmarks format')
    return { ...data, bookmarks: normalizeBookmarks(data.bookmarks) }
  }

  async function list() {
    await writes
    return (await read())?.bookmarks ?? []
  }

  function update(change) {
    const result = writes.then(async () => {
      const { withFileLock, writeFileAtomic } = await import('@hydraharness/harness-atomic-write')
      await mkdir(profile, { recursive: true, mode: 0o700 })
      return await withFileLock(path, async () => {
        let previous = await read()
        let current = previous?.bookmarks ?? []
        let bookmarks = change(current)
        if (bookmarks === current) return bookmarks
        if (previous === undefined) {
          if (await initializeBrowserProfileFile(path, { version: 1, bookmarks })) return bookmarks
          previous = await read()
          current = previous?.bookmarks ?? []
          bookmarks = change(current)
          if (bookmarks === current) return bookmarks
        }
        await writeFileAtomic(path, JSON.stringify({ ...previous, version: 1, bookmarks }), { mode: 0o600, dirMode: 0o700 })
        return bookmarks
      })
    })
    writes = result.then(() => {}, () => {})
    return result
  }

  function toggle(page) {
    const url = bookmarkUrl(page?.url)
    if (url === undefined) throw new Error('Only an HTTP(S) page can be bookmarked')
    const title = typeof page.title === 'string' ? page.title.trim().slice(0, 512) : ''
    const favicon = bookmarkFavicon(page.favicon)
    const entry = { id: randomUUID(), url, title: title || url, createdAt: new Date().toISOString(), ...(favicon && { favicon }) }
    return update(bookmarks => {
      if (bookmarks.some(bookmark => bookmark.url === url)) return bookmarks.filter(bookmark => bookmark.url !== url)
      if (bookmarks.length >= MAX_BOOKMARKS) throw new Error('Remove a bookmark before saving another page')
      return [...bookmarks, entry]
    })
  }

  function fillFavicon(id, url, value) {
    const favicon = bookmarkFavicon(value)
    if (favicon === undefined) return list()
    return update(bookmarks => {
      const index = bookmarks.findIndex(bookmark => bookmark.id === id && bookmark.url === url && bookmark.favicon === undefined)
      return index < 0 ? bookmarks : bookmarks.with(index, { ...bookmarks[index], favicon })
    })
  }

  function remove(id) {
    return update(bookmarks => bookmarks.some(bookmark => bookmark.id === id)
      ? bookmarks.filter(bookmark => bookmark.id !== id) : bookmarks)
  }

  async function hasElectronImport() {
    await writes
    return (await read())?.electronImported === true
  }

  async function mergeElectronImport(source) {
    const { withFileLock, writeFileAtomic } = await import('@hydraharness/harness-atomic-write')
    await withFileLock(path, async () => {
      const current = await read() ?? { version: 1, bookmarks: [] }
      if (current.electronImported === true) return
      const ids = new Set(current.bookmarks.map(bookmark => bookmark.id))
      const urls = new Set(current.bookmarks.map(bookmark => bookmark.url))
      const available = Math.max(0, MAX_BOOKMARKS - current.bookmarks.length)
      const added = normalizeBookmarks(source).filter(bookmark => !ids.has(bookmark.id) && !urls.has(bookmark.url)).slice(0, available)
      const bookmarks = [...current.bookmarks, ...added]
      await writeFileAtomic(path, JSON.stringify({ ...current, bookmarks, electronImported: true }), { mode: 0o600 })
    })
  }

  return { list, toggle, fillFavicon, remove, flush: () => writes, hasElectronImport, mergeElectronImport }
}

module.exports = { createBookmarkStore, importBookmarks, initializeBrowserProfileFile, normalizeBookmarks }
