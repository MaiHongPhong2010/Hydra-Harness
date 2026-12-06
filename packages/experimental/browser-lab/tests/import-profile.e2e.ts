import { execFile } from 'node:child_process'
import { mkdtempSync } from 'node:fs'
import { mkdir, readFile, readdir, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { expect, it as test } from 'vitest'
import { importProfile } from '../import-profile.mjs'

const it = test.skipIf(process.env.HYDRA_EXAMPLE_MODE !== 'lib')

const { createBookmarkStore } = createRequire(import.meta.url)('../../../../apps/desktop/native-bookmarks.cjs') as {
  createBookmarkStore: (profile: string) => {
    list(): Promise<{ title: string }[]>
    toggle(bookmark: { url: string; title: string }): Promise<unknown>
    fillFavicon(id: string, url: string, value: string): Promise<unknown>
    remove(id: string): Promise<unknown>
  }
}
const { applyPendingElectronImport } = createRequire(import.meta.url)('../../../../apps/desktop/native-profile-import.cjs') as {
  applyPendingElectronImport: (profile: string) => Promise<void>
}

const favicon = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAFElEQVR4nGOUzj/OgA0wYRUdtBIACxEBYdJR1C4AAAAASUVORK5CYII='
const completedDownload = { id: 'download', url: 'https://example.com/report.txt', filename: 'report.txt',
  path: 'C:\\Downloads\\report.txt', state: 'completed', startedAt: '2026-12-03T10:00:00.000Z' }

it('publishes the first compatible import without copying the Electron profile', async () => {
  const root = mkdtempSync(join(tmpdir(), 'hydra-cef-profile-'))
  try {
    const electron = join(root, 'electron')
    const cef = join(root, 'cef')
    await mkdir(electron)
    const path = join(electron, 'browser-management.json')
    const createdAt = '2026-12-03T10:00:00.000Z'
    const visit = 'https://example.com/?view=recent'
    const previousAddress = `${visit}#fixture-fragment`
    await writeFile(path, JSON.stringify({ version: 1,
      history: [
        { id: '1', title: previousAddress, url: previousAddress, visitedAt: createdAt },
        { id: 'earlier-section', title: 'Hydra', url: `${visit}#earlier`, visitedAt: '2026-12-03T09:00:00.000Z' },
        { id: '2', title: 'Local', url: 'file:///C:/private.txt', visitedAt: '2026-12-03T10:00:00.000Z' },
      ],
      sites: { 'https://example.com': { access: 'block', media: 'block' } },
      bookmarks: [
        { id: 'saved', url: 'https://example.com/library?view=latest#books', title: 'Library', createdAt, favicon },
        { id: 'duplicate', url: 'https://example.com/library?view=latest#books', title: 'Duplicate', createdAt },
        { id: 'credentials', url: 'https://user:password@example.com/', title: 'Private', createdAt },
        { id: 'local', url: 'file:///C:/private.txt', title: 'Local', createdAt },
      ],
      downloads: [completedDownload, { ...completedDownload, id: 'duplicate-download' }, { path: 'private.txt' }],
    }))
    const originalSource = await readFile(path, 'utf8')
    const imports = await Promise.all([importProfile(electron, cef), importProfile(electron, cef)])
    for (const field of ['history', 'sites', 'bookmarks', 'downloads'] as const) {
      expect(imports.reduce((total, result) => total + (result?.[field] ?? 0), 0)).toBe(1)
    }
    const destination = join(cef, 'cef-hydra-profile.json')
    const data: unknown = JSON.parse(await readFile(destination, 'utf8'))
    expect(data).toMatchObject({ history: [{ id: '1', url: visit, title: visit, visitedAt: createdAt }],
      sites: { 'https://example.com': { access: 'block' } } })
    expect(data).toHaveProperty('downloads', [completedDownload])
    expect(await createBookmarkStore(cef).list()).toEqual([
      { id: 'saved', url: 'https://example.com/library?view=latest#books', title: 'Library', createdAt, favicon },
    ])
    expect(await readFile(path, 'utf8')).toBe(originalSource)
    await writeFile(path, JSON.stringify({ version: 1, history: [] }))
    expect(await importProfile(electron, cef)).toBeUndefined()
    expect(await importProfile(electron, cef, { mergeExisting: true })).toBeUndefined()
    expect(JSON.parse(await readFile(destination, 'utf8'))).toEqual(data)
  } finally { await rm(root, { recursive: true, force: true }) }
})

it('initializes the explicitly selected CEF environment through the CLI', async () => {
  const root = mkdtempSync(join(tmpdir(), 'hydra-cef-import-cli-'))
  try {
    const electron = join(root, 'desktop-electron', 'environments', encodeURIComponent('wsl:Hydra Fixture'))
    const cef = join(root, 'desktop-cef-lab', encodeURIComponent('wsl:Hydra Fixture'))
    const url = 'https://history.example.net/'
    await mkdir(electron, { recursive: true })
    await writeFile(join(electron, 'browser-management.json'), JSON.stringify({ version: 1, history: [
      { id: 'wsl-history', url, title: 'WSL History', visitedAt: '2026-12-03T10:00:00.000Z' },
    ] }))
    const script = fileURLToPath(new URL('../../../../apps/desktop/native-profile-import.cjs', import.meta.url))
    const execute = promisify(execFile)
    const args = [script, electron, cef]
    expect(JSON.parse((await execute(process.execPath, args)).stdout)).toEqual({ history: 1, sites: 0, bookmarks: 0, downloads: 0 })
    const profile: unknown = JSON.parse(await readFile(join(cef, 'cef-hydra-profile.json'), 'utf8'))
    expect(profile).toMatchObject({ history: [{ id: 'wsl-history', url }] })
    expect(JSON.parse((await execute(process.execPath, args)).stdout)).toEqual({ imported: false })
  } finally { await rm(root, { recursive: true, force: true }) }
})

it('rejects a target inside the Electron directory through a directory alias', async () => {
  const root = mkdtempSync(join(tmpdir(), 'hydra-cef-import-alias-'))
  try {
    const electron = join(root, 'electron')
    const alias = join(root, 'alias')
    await mkdir(electron)
    await writeFile(join(electron, 'browser-management.json'), JSON.stringify({ version: 1 }))
    await symlink(electron, alias, process.platform === 'win32' ? 'junction' : 'dir')
    await expect(importProfile(electron, alias)).rejects.toThrow('outside the Electron profile')
    await expect(importProfile(electron, join(alias, 'nested', 'cef'))).rejects.toThrow('outside the Electron profile')
    expect(await readdir(electron)).toEqual(['browser-management.json'])
  } finally { await rm(root, { recursive: true, force: true }) }
})

it('imports bookmarks into an existing CEF profile and preserves them through later imports', async () => {
  const root = mkdtempSync(join(tmpdir(), 'hydra-cef-bookmarks-'))
  try {
    const electron = join(root, 'electron')
    const cef = join(root, 'cef')
    await mkdir(electron)
    await mkdir(cef)
    const historyPath = join(cef, 'cef-hydra-profile.json')
    const originalHistory = JSON.stringify({ version: 1, history: [{ url: 'https://example.net/' }], sites: {} })
    await writeFile(historyPath, originalHistory)
    await writeFile(join(electron, 'browser-management.json'), JSON.stringify({ version: 1, bookmarks: [
      { id: 'saved', url: 'https://example.com/', title: 'Imported', createdAt: '2026-12-03T10:00:00.000Z', favicon: 'https://example.com/site-icon.png' },
    ] }))
    expect(await importProfile(electron, cef)).toEqual({ history: 0, sites: 0, bookmarks: 1, downloads: 0 })
    expect(await readFile(historyPath, 'utf8')).toBe(originalHistory)
    const store = createBookmarkStore(cef)
    expect((await store.list())[0]).not.toHaveProperty('favicon')
    await store.fillFavicon('saved', 'https://example.com/redirect', favicon)
    expect((await store.list())[0]).not.toHaveProperty('favicon')
    await store.fillFavicon('saved', 'https://example.com/', favicon)
    expect((await createBookmarkStore(cef).list())[0]).toMatchObject({ id: 'saved', title: 'Imported', favicon })
    await Promise.all([
      store.toggle({ url: 'https://example.net/notes', title: 'Notes' }),
      createBookmarkStore(cef).toggle({ url: 'https://example.net/library', title: 'Library' }),
      store.remove('saved'),
      store.fillFavicon('saved', 'https://example.com/', favicon),
    ])
    expect(await importProfile(electron, cef)).toBeUndefined()
    expect((await createBookmarkStore(cef).list()).map(entry => entry.title).sort()).toEqual(['Library', 'Notes'])
  } finally { await rm(root, { recursive: true, force: true }) }
})

it('merges the staged snapshot once and retains CEF history, site choices, and bookmarks', async () => {
  const root = mkdtempSync(join(tmpdir(), 'hydra-cef-import-merge-'))
  try {
    const electron = join(root, 'electron')
    const cef = join(root, 'cef')
    await Promise.all([mkdir(electron), mkdir(cef)])
    const sourcePath = join(electron, 'browser-management.json')
    const historyPath = join(cef, 'cef-hydra-profile.json')
    const pendingPath = join(cef, 'cef-electron-import.json')
    const time = '2026-12-03T11:00:00.000Z'
    const oldVisit = { id: 'existing', url: 'https://cef.example/', title: 'CEF visit', visitedAt: time }
    const incoming = { id: 'imported', url: 'https://electron.example/', title: 'Electron visit', visitedAt: '2026-12-03T12:00:00.000Z' }
    const userRule = { access: 'block', media: 'default', notifications: 'block' }
    const original = { version: 1, history: [oldVisit], sites: { 'https://cef.example': userRule }, downloads: [{ id: 'kept' }] }
    const bookmarks = createBookmarkStore(cef)
    await bookmarks.toggle({ url: oldVisit.url, title: 'CEF bookmark' })
    await writeFile(historyPath, JSON.stringify(original))
    const source = JSON.stringify({ version: 1,
      history: [incoming, { ...oldVisit, id: 'duplicate-visit' }],
      sites: { 'https://cef.example': { access: 'allow', media: 'allow' }, 'https://electron.example': { access: 'allow', media: 'block' } },
      bookmarks: [
        { id: 'duplicate-bookmark', url: oldVisit.url, title: 'Duplicate bookmark', createdAt: time },
        { id: 'imported-bookmark', url: incoming.url, title: 'Imported bookmark', createdAt: time },
      ],
    })
    await writeFile(sourcePath, source)
    const staged = await Promise.all([
      importProfile(electron, cef, { mergeExisting: true }),
      importProfile(electron, cef, { mergeExisting: true }),
    ])
    expect(staged.filter(Boolean)).toEqual([{ pending: true }])
    expect(JSON.parse(await readFile(historyPath, 'utf8'))).toEqual(original)
    await Promise.all([applyPendingElectronImport(cef), applyPendingElectronImport(cef)])
    await expect(readFile(pendingPath)).rejects.toMatchObject({ code: 'ENOENT' })
    const merged = JSON.parse(await readFile(historyPath, 'utf8')) as Record<string, unknown>
    expect(merged).toEqual({ ...original, electronImported: true, electronDownloadsImported: true, history: [incoming, oldVisit], sites: {
      'https://cef.example': userRule, 'https://electron.example': { access: 'allow', media: 'block' },
    } })
    expect((await bookmarks.list()).map(item => item.title)).toEqual(['CEF bookmark', 'Imported bookmark'])
    await bookmarks.remove('imported-bookmark')
    await writeFile(historyPath, JSON.stringify({ ...merged, history: [oldVisit], sites: original.sites }))
    expect(await importProfile(electron, cef, { mergeExisting: true })).toBeUndefined()
    expect((await bookmarks.list()).map(item => item.title)).toEqual(['CEF bookmark'])
    expect(JSON.parse(await readFile(historyPath, 'utf8'))).toHaveProperty('history', [oldVisit])
    expect(await readFile(sourcePath, 'utf8')).toBe(source)
  } finally { await rm(root, { recursive: true, force: true }) }
})

it('adds downloads once after an older Electron import and keeps the CEF ledger authoritative', async () => {
  const root = mkdtempSync(join(tmpdir(), 'hydra-cef-download-import-'))
  try {
    const electron = join(root, 'electron')
    const cef = join(root, 'cef')
    await Promise.all([mkdir(electron), mkdir(cef)])
    const profile = join(cef, 'cef-hydra-profile.json')
    const retained = { ...completedDownload, id: 'kept-cef', url: 'https://cef.example/report.txt' }
    const wsl = { ...completedDownload, id: 'wsl', url: 'blob:https://example.com/report',
      path: '\\\\wsl.localhost\\Kali\\home\\test\\report.txt' }
    const original = { version: 1, history: [], sites: {}, electronImported: true, downloads: [retained] }
    await writeFile(profile, JSON.stringify(original))
    await writeFile(join(cef, 'cef-hydra-bookmarks.json'), JSON.stringify({ version: 1, bookmarks: [], electronImported: true }))
    await writeFile(join(electron, 'browser-management.json'), JSON.stringify({ version: 1, downloads: [
      completedDownload,
      { ...retained, id: 'duplicate-cef' },
      { ...completedDownload, id: 'active', state: 'progressing' },
      wsl,
      { ...completedDownload, id: 'generated', url: 'data:text/plain,private-body', path: '\\\\server\\share\\report.txt' },
      { ...completedDownload, id: 'invalid-date', startedAt: 'invalid' },
    ] }))

    expect(await importProfile(electron, cef, { mergeExisting: true })).toEqual({ pending: true })
    await applyPendingElectronImport(cef)
    const merged = JSON.parse(await readFile(profile, 'utf8')) as Record<string, unknown>
    expect(merged).toEqual({ ...original, electronDownloadsImported: true, downloads: [
      retained, completedDownload,
      { ...completedDownload, id: 'active', state: 'interrupted', path: '' },
      wsl,
      { ...completedDownload, id: 'generated', url: 'data:', path: '' },
    ] })
    await writeFile(profile, JSON.stringify({ ...merged, downloads: [retained] }))
    expect(await importProfile(electron, cef, { mergeExisting: true })).toBeUndefined()
    expect(JSON.parse(await readFile(profile, 'utf8'))).toHaveProperty('downloads', [retained])
  } finally { await rm(root, { recursive: true, force: true }) }
})

it('resumes a staged import when the bookmark write fails after the history commit', async () => {
  const root = mkdtempSync(join(tmpdir(), 'hydra-cef-import-retry-'))
  try {
    const electron = join(root, 'electron')
    const cef = join(root, 'cef')
    await mkdir(electron)
    const bookmarkPath = join(cef, 'cef-hydra-bookmarks.json')
    const historyPath = join(cef, 'cef-hydra-profile.json')
    const createdAt = '2026-12-03T11:00:00.000Z'
    const bookmark = { id: 'saved', url: 'https://electron.example/', title: 'Imported', createdAt }
    await writeFile(join(electron, 'browser-management.json'), JSON.stringify({ version: 1,
      history: [{ id: 'visit', url: bookmark.url, title: bookmark.title, visitedAt: createdAt }], bookmarks: [bookmark],
    }))
    expect(await importProfile(electron, cef, { mergeExisting: true })).toEqual({ pending: true })
    await writeFile(bookmarkPath, JSON.stringify({ version: 99 }))
    await expect(applyPendingElectronImport(cef)).rejects.toThrow('Unsupported CEF bookmarks format')
    const committed = await readFile(historyPath, 'utf8')
    expect(JSON.parse(committed)).toMatchObject({ electronImported: true, history: [{ id: 'visit' }] })
    await writeFile(bookmarkPath, JSON.stringify({ version: 1, bookmarks: [] }))
    await applyPendingElectronImport(cef)
    expect(await readFile(historyPath, 'utf8')).toBe(committed)
    expect(await createBookmarkStore(cef).list()).toEqual([bookmark])
    expect(await importProfile(electron, cef, { mergeExisting: true })).toBeUndefined()
  } finally { await rm(root, { recursive: true, force: true }) }
})
