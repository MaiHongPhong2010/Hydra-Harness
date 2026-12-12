'use strict'

const { spawn } = require('node:child_process')
const { randomUUID } = require('node:crypto')
const { constants } = require('node:fs')
const { access, readFile, realpath, stat } = require('node:fs/promises')
const { isAbsolute, join, normalize } = require('node:path')
const { createInterface } = require('node:readline')
const { setTimeout: delay } = require('node:timers/promises')
const { Worker } = require('node:worker_threads')
const { createBookmarkStore } = require('./native-bookmarks.cjs')
const { createCefIdentity } = require('./native-browser-supervisor.cjs')

const WORKER_CLOSE_TIMEOUT_MS = 4_000
// The Desktop gives the Host 12 seconds to prepare, including the forced-exit wait.
const CEF_SHUTDOWN_TIMEOUT_MS = 10_000
const REGEX_TIMEOUT_MS = 500
const AUTOFILL_UNAVAILABLE = 'Secure autofill storage is unavailable'
const REGEX_WORKER_SOURCE = String.raw`
  const { parentPort, workerData } = require('node:worker_threads')
  const { pattern, subjects, selectorGroups } = workerData
  function matchSelector([source, flags, ownText, ...childTexts], expressions) {
    const key = JSON.stringify([source, flags])
    let expression = expressions.get(key)
    if (!expression) {
      expression = new RegExp(source, flags)
      expressions.set(key, expression)
    }
    expression.lastIndex = 0
    return expression.test(ownText) && !childTexts.some(text => expression.test(text))
  }
  try {
    const matches = []
    if (selectorGroups !== undefined) {
      const expressions = new Map()
      for (const [index, group] of selectorGroups.entries()) {
        if (matchSelector(group, expressions)) matches.push(index)
      }
    } else {
      const literal = /^\/(.*)\/([imsu]*)$/su.exec(pattern)
      const expression = new RegExp(literal?.[1] ?? pattern, literal?.[2])
      for (const [index, text] of subjects.entries()) {
        if (expression.test(text)) matches.push(index)
      }
    }
    parentPort.postMessage({ matches })
  }
  catch (error) {
    if (!(error instanceof SyntaxError)) throw error
    parentPort.postMessage({ error: 'Invalid Browser regular expression' })
  }
`

async function matchBrowserRegex(data, signal) {
  signal.throwIfAborted()
  const regexWorker = new Worker(REGEX_WORKER_SOURCE, {
    eval: true, workerData: data, env: {}, execArgv: [],
    resourceLimits: { maxOldGenerationSizeMb: 64, maxYoungGenerationSizeMb: 16, stackSizeMb: 4 },
  })
  const result = Promise.withResolvers()
  const aborted = () => result.reject(signal.reason)
  const deadline = setTimeout(() => result.reject(new Error('Browser regular expression evaluation timed out')), REGEX_TIMEOUT_MS)
  signal.addEventListener('abort', aborted, { once: true })
  regexWorker.once('message', result.resolve)
  regexWorker.once('error', () => result.reject(new Error('The Browser regular expression worker failed')))
  regexWorker.once('exit', () => result.reject(new Error('The Browser regular expression worker exited before replying')))
  try {
    return await result.promise
  } finally {
    clearTimeout(deadline)
    signal.removeEventListener('abort', aborted)
    await regexWorker.terminate()
  }
}

const rendererCommands = new Map([
  ['configure', 'configure_browser'], ['open-url', 'route_user_url'], ['history', 'browser_history'],
  ['clear-data', 'clear_browser_data'], ['remove-history', 'remove_browser_history'],
  ['downloads', 'browser_downloads'], ['remove-download', 'remove_browser_download'], ['open-download', 'open_browser_download'],
  ['sites', 'browser_sites'], ['set-site', 'set_browser_site'], ['remove-site', 'remove_browser_site'],
  ['autofill-status', 'autofill_status'], ['autofill-list-logins', 'autofill_list_logins'],
  ['autofill-save-login', 'autofill_save_login'], ['autofill-remove-login', 'autofill_remove_login'],
  ['autofill-list-contacts', 'autofill_list_contacts'], ['autofill-get-contact', 'autofill_get_contact'],
  ['autofill-save-contact', 'autofill_save_contact'], ['autofill-remove-contact', 'autofill_remove_contact'],
])

const cefPageActions = new Map([
  ['hydra-desktop:cef-show-find', 'find'], ['hydra-desktop:cef-page-error', 'error'],
  ['hydra-desktop:cef-focus-address', 'address'], ['hydra-desktop:cef-show-history', 'history'],
  ['hydra-desktop:cef-show-downloads', 'downloads'],
])

async function openAutofillVault(profile, crypt) {
  const { createAutofillVault } = require(join(
    require.resolve('@hydraharness/harness-browser-runtime/package.json'), '..', 'native', 'autofill-vault.cjs',
  ))
  const exchange = async (operation, bytes) => {
    try {
      const result = await crypt(operation, bytes.toString('base64'), AbortSignal.timeout(8_000))
      if (typeof result !== 'string' || result.length === 0) throw new Error(AUTOFILL_UNAVAILABLE)
      return Buffer.from(result, 'base64')
    } finally {
      if (operation === 'protect') bytes.fill(0)
    }
  }
  const safeStorage = {
    isEncryptionAvailable: () => true,
    encryptString: text => exchange('protect', Buffer.from(text, 'utf8')),
    async decryptString(encrypted) {
      const plaintext = await exchange('unprotect', encrypted)
      try { return plaintext.toString('utf8') } finally { plaintext.fill(0) }
    },
  }
  const probe = await safeStorage.encryptString('Hydra Autofill')
  if (await safeStorage.decryptString(probe) !== 'Hydra Autofill') throw new Error(AUTOFILL_UNAVAILABLE)
  const vault = createAutofillVault({ filename: join(profile, 'browser-autofill.json'), safeStorage })
  await vault.listLogins()
  return vault
}

async function validateNativeUpload(path) {
  if (typeof path !== 'string' || !isAbsolute(path) || path.includes('\0')) throw new Error('Upload file path must be absolute')
  try {
    const resolved = await realpath(path)
    if (normalize(resolved) !== normalize(path) || !(await stat(resolved)).isFile()) throw new Error('Upload source changed')
    await access(resolved, constants.R_OK)
  } catch {
    throw new Error('The approved upload must still be a readable regular file at the approved path')
  }
}

function dosSuffix(value) {
  return !/[\0-\x1f<>:"|?*/]/u.test(value) && !value.startsWith('\\')
    && value.split('\\').every((part, index, parts) => (part !== '' || index === parts.length - 1)
      && part !== '.' && part !== '..' && !/[. ]$/u.test(part)
      && !/^(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|COM[1-9¹²³]|LPT[1-9¹²³])$/iu.test(part.split('.')[0].replace(/ +$/u, '')))
}

async function cefDownloadSettings(settings, resolveVolumeRoot) {
  const directory = settings?.downloadDirectory
  if (typeof directory !== 'string' || !/^\\\\\?\\Volume/iu.test(directory)) return settings
  const volume = /^\\\\\?\\Volume\{[a-f\d]{8}-[a-f\d]{4}-[a-f\d]{4}-[a-f\d]{4}-[a-f\d]{12}\}\\/iu.exec(directory)?.[0]
  const suffix = volume === undefined ? '' : directory.slice(volume.length)
  if (volume === undefined || directory.length > 32_767 || !dosSuffix(suffix)) {
    throw new Error('The Windows download directory cannot be represented without changing its path')
  }
  if (typeof resolveVolumeRoot !== 'function') throw new Error('The native download volume resolver is unavailable')
  const root = await resolveVolumeRoot(volume)
  if (typeof root !== 'string' || !/^[A-Za-z]:\\/u.test(root) || !root.endsWith('\\') || !dosSuffix(root.slice(3))) {
    throw new Error('The native download volume resolver returned an invalid DOS root')
  }
  return { ...settings, downloadDirectory: root + suffix }
}

/** Supervise the browser worker independently of the native application shell. */
function createNativeBrowser(post, childEnv, profile, labExecutable, fixtureOrigin, openDownload, fixtureRedirectOrigin, nativeAutofill, confirmAnnotation, resolveVolumeRoot) {
  let worker
  let attachment
  let owner
  let pageAgentOwner
  let ownership = Promise.resolve()
  let agentSettingsWrite = Promise.resolve()
  let stopped = false
  let nextRequest = 0
  let config
  let theme
  let labRunning = false
  let labTabId
  const labDownloadReceipts = new Map()
  let labTabs = { activeTabId: null, tabs: [] }
  let tabRecovery
  let presentation = { visible: false, present: false }
  let annotation
  const annotationSessions = new Map()
  const pending = new Map()
  const historyVisits = new Map()
  const profileFile = join(profile, 'cef-hydra-profile.json')
  const bookmarks = labExecutable === undefined ? undefined : createBookmarkStore(profile)
  let bookmarkRevision = 0
  let bookmarkIconTicket
  let profileRead
  let profileWrite = Promise.resolve()
  let siteWrite = Promise.resolve()
  let autofill

  function labTabsForRenderer() {
    return tabRecovery === undefined ? labTabs : { ...labTabs, recoverableTabs: tabRecovery.urls.length }
  }

  function publishLabTabs() {
    post({ type: 'desktop-native-event', event: 'hydra-desktop:browser-lab-tabs', value: labTabsForRenderer() })
  }

  function rememberCrashedTabs() {
    if (tabRecovery?.restoring) return
    const urls = []
    let selected = 0
    for (const tab of labTabs.tabs) {
      if (tab.id === labTabs.agentTabId || tab.id === labTabId || tab.source) continue
      const url = URL.parse(tab.url)
      if (!url || !['http:', 'https:'].includes(url.protocol) || url.username || url.password) continue
      if (tab.id === labTabs.activeTabId) selected = urls.length
      urls.push(url.href)
    }
    if (urls.length > 0) tabRecovery = { urls, selected, restoring: false }
  }

  async function restoreCrashedTabs(tabId, windowKey) {
    requireVisibleTab(tabId, windowKey)
    const recovery = tabRecovery
    if (recovery === undefined || recovery.restoring || tabId === labTabId) {
      throw new Error('Browser tabs are unavailable for restoration')
    }
    recovery.restoring = true
    try {
      await request({ type: 'command', method: 'lab_tab_action', args: {
        tabId, windowKey, action: 'restore', urls: recovery.urls, selected: recovery.selected,
      } })
      if (tabRecovery === recovery) tabRecovery = undefined
    } finally {
      recovery.restoring = false
      publishLabTabs()
    }
  }

  function publishBookmarks(entries) {
    const { windowKey } = presentation
    if (windowKey !== undefined) {
      post({ type: 'desktop-native-event', windowKey, event: 'hydra-desktop:browser-lab-bookmarks', value: entries })
    }
  }

  function requireVisibleTab(tabId, windowKey) {
    if (!Number.isSafeInteger(tabId) || tabId < 1 || !Number.isSafeInteger(windowKey)
      || windowKey !== presentation.windowKey || !presentation.visible || tabId !== labTabs.activeTabId) {
      throw new Error('The selected Browser tab is unavailable')
    }
  }

  async function toggleBookmark(tabId, windowKey, url) {
    requireVisibleTab(tabId, windowKey)
    if (typeof url !== 'string' || url.length > 2048 || tabId === labTabId) throw new Error('This page is unavailable for bookmarking')
    const page = await request({ type: 'command', method: 'lab_bookmark_page', args: { tabId, windowKey, url } })
    if (stopped) return
    const entries = await bookmarks.toggle(page)
    bookmarkRevision += 1
    publishBookmarks(entries)
  }

  function fillOpenedBookmarkIcon() {
    const ticket = bookmarkIconTicket
    if (stopped || ticket?.tabId === undefined) return
    const tab = labTabs.tabs.find(item => item.id === labTabs.activeTabId)
    if (!presentation.visible || presentation.windowKey !== ticket.windowKey || tab?.id !== ticket.tabId
      || tab.controlled || labTabId === ticket.tabId) {
      bookmarkIconTicket = undefined
      return
    }
    if (tab.loading || tab.url !== ticket.url || typeof tab.favicon !== 'string') return
    bookmarkIconTicket = undefined
    void bookmarks.fillFavicon(ticket.id, ticket.url, tab.favicon).then(entries => {
      bookmarkRevision += 1
      if (!stopped) publishBookmarks(entries)
    }).catch(error => process.stderr.write(`CEF bookmark icon: ${error.message}\n`))
  }

  function annotationEvent(windowKey, event, value) {
    post({ type: 'desktop-native-event', windowKey, event: `hydra-desktop:browser-${event}`, value })
  }

  function clearAnnotation(entry, cancelWorker = false) {
    if (annotation !== entry) return
    annotation = undefined
    entry.controller.abort()
    annotationEvent(entry.windowKey, 'lab-annotation', null)
    if (cancelWorker && entry.child === worker) cancelAnnotation(entry.child, entry.ticket)
  }

  function cancelAnnotation(child, ticket) {
    void sendRequest(child.process, { type: 'command', method: 'lab_annotation_cancel', args: { ticket } }).catch(() => {})
  }

  function setAnnotationSession(windowKey, sessionId) {
    if (sessionId === annotationSessions.get(windowKey)) return
    if (sessionId === undefined) annotationSessions.delete(windowKey)
    else annotationSessions.set(windowKey, sessionId)
    if (annotation?.windowKey === windowKey) clearAnnotation(annotation, true)
  }

  async function handleAnnotation(child, { phase, tabId, ticket, origin, windowKey }) {
    if (!Number.isSafeInteger(ticket) || !Number.isSafeInteger(tabId)) return
    if (phase === 'started') {
      if (annotation) clearAnnotation(annotation)
      const sessionId = annotationSessions.get(windowKey)
      if (sessionId === undefined || windowKey !== presentation.windowKey || !presentation.visible
        || tabId !== labTabs.activeTabId || tabId === labTabId) {
        cancelAnnotation(child, ticket)
        return
      }
      annotation = { child, ticket, tabId, windowKey, sessionId, controller: new AbortController() }
      annotationEvent(windowKey, 'lab-annotation', tabId)
      return
    }
    const entry = annotation
    if (entry?.ticket !== ticket || entry.child !== child) return
    if (phase === 'ended') { clearAnnotation(entry); return }
    if (phase !== 'selected') return
    const current = () => annotation === entry && worker === child && presentation.visible
      && presentation.windowKey === entry.windowKey && labTabs.activeTabId === tabId && labTabId !== tabId
      && annotationSessions.get(entry.windowKey) === entry.sessionId
    try {
      const policy = config?.annotationScreenshots ?? 'include'
      let includeScreenshot = policy === 'include'
      if (policy === 'ask' && current()) {
        const signal = AbortSignal.any([entry.controller.signal, AbortSignal.timeout(120_000)])
        includeScreenshot = await confirmAnnotation(origin, entry.windowKey, signal).catch(() => false) === true
      }
      if (!current()) return
      const result = await sendRequest(child.process, { type: 'command', method: 'lab_annotation_finish', args: { ticket, includeScreenshot } })
      if (result && current()) annotationEvent(entry.windowKey, 'annotation', { ...result, sessionId: entry.sessionId })
    } finally {
      clearAnnotation(entry, true)
    }
  }

  function autofillVault() {
    return autofill ??= openAutofillVault(profile, nativeAutofill.crypt).catch(() => undefined)
  }

  async function publishAutofill(child) {
    if (child === undefined) return
    const vault = await autofillVault()
    const [logins, contacts] = vault ? await Promise.all([vault.listLogins(), vault.listContacts()]) : [[], []]
    if (worker !== child) return
    await sendRequest(child.process, { type: 'command', method: 'lab_autofill_catalog', args: {
      available: vault !== undefined,
      logins: logins.map(({ id, origin, username }) => ({ id, origin, label: username })),
      contacts: contacts.map(({ id, label }) => ({ id, label })),
    } })
  }

  async function fillAutofill(child, selection) {
    const { ticket, tabId, origin, kind, id } = selection ?? {}
    if (!Number.isSafeInteger(ticket) || !Number.isSafeInteger(tabId) || typeof id !== 'string'
      || (kind !== 'login' && kind !== 'contact')) return
    const current = () => worker === child && presentation.visible && labTabs.activeTabId === tabId
      && labTabId !== tabId && labTabs.tabs.some(tab => tab.id === tabId && tab.origin === origin)
    let data
    if (current()) {
      const vault = await autofillVault()
      if (vault && kind === 'login') {
        const record = await vault.resolveLogin(id)
        if (record?.origin === origin) data = { username: record.username, password: record.password }
      } else if (vault && await nativeAutofill.confirm(origin, AbortSignal.timeout(120_000)) === true && current()) {
        data = (await vault.resolveContact(id))?.fields
      }
    }
    if (worker === child) {
      await sendRequest(child.process, { type: 'command', method: 'lab_autofill_fill', args: { ticket, data: current() ? data : undefined } })
    }
  }

  async function autofillSettings(operation, value) {
    const vault = await autofillVault()
    if (operation === 'autofill-status') return vault ? { available: true } : { available: false, reason: AUTOFILL_UNAVAILABLE }
    if (!vault) throw new Error(AUTOFILL_UNAVAILABLE)
    try {
      switch (operation) {
        case 'autofill-list-logins': return await vault.listLogins()
        case 'autofill-save-login': return await vault.saveLogin(value)
        case 'autofill-remove-login': return await vault.removeLogin(value?.id)
        case 'autofill-list-contacts': return await vault.listContacts()
        case 'autofill-get-contact': return await vault.resolveContact(value?.id) ?? null
        case 'autofill-save-contact': return await vault.saveContact(value)
        case 'autofill-remove-contact': return await vault.removeContact(value?.id)
        default: throw new Error('Unsupported Autofill operation')
      }
    } catch (error) {
      if (error?.code === 'AUTOFILL_VAULT_UNAVAILABLE') autofill = Promise.resolve(undefined)
      throw error
    } finally {
      if (operation.startsWith('autofill-save-') || operation.startsWith('autofill-remove-')) {
        await publishAutofill(worker).catch(() => { /* The next worker loads the catalog when it attaches. */ })
      }
    }
  }

  function readLabProfile() {
    profileRead ??= readFile(profileFile, 'utf8').then(text => {
      const data = JSON.parse(text)
      if (data.version !== 1 || !Array.isArray(data.history) || typeof data.sites !== 'object' || data.sites === null) {
        throw new Error('Unsupported CEF browser profile format')
      }
      return { ...data, downloads: Array.isArray(data.downloads) ? data.downloads : [] }
    }, error => {
      if (error.code !== 'ENOENT') throw error
      return { version: 1, history: [], sites: {}, downloads: [] }
    })
    return profileRead
  }

  function writeLabProfile(change) {
    const write = profileWrite.then(async () => {
      const current = await readLabProfile()
      const next = change(current)
      if (next === current) return
      const { writeFileAtomic } = await import('@hydraharness/harness-atomic-write')
      await writeFileAtomic(profileFile, JSON.stringify(next), { mode: 0o600, dirMode: 0o700 })
      profileRead = Promise.resolve(next)
    })
    profileWrite = write.catch(error => process.stderr.write(`CEF profile: ${error.message}\n`))
    return write
  }

  async function readLabHistory() {
    await profileWrite
    return (await readLabProfile()).history
  }

  function updateLabHistory(value, updateTitle) {
    const url = typeof value?.url === 'string' ? URL.parse(value.url) : null
    if (!url || !['https:', 'http:'].includes(url.protocol) || url.username || url.password || url.href.length > 2_048) return
    const { tabId } = value
    if (!Number.isSafeInteger(tabId) || tabId < 1) return
    url.hash = ''
    const title = typeof value.title === 'string' && value.title !== '' ? value.title.slice(0, 512) : url.href.slice(0, 512)
    const visitedAt = new Date().toISOString()
    void writeLabProfile(data => {
      if (updateTitle) {
        const visit = historyVisits.get(tabId)
        if (visit?.url !== url.href || visit.title === title) return data
        const index = data.history.indexOf(visit)
        if (index < 0) return data
        const entry = { ...visit, title }
        const history = data.history.with(index, entry)
        historyVisits.set(tabId, entry)
        return { ...data, history }
      }
      const latest = data.history[0]
      const repeated = latest?.url === url.href
      const entry = { id: repeated ? latest.id : randomUUID(), url: url.href, title, visitedAt }
      if (labTabs.tabs.some(tab => tab.id === tabId)) historyVisits.set(tabId, entry)
      return { ...data, history: [entry, ...data.history.slice(repeated ? 1 : 0, repeated ? 1000 : 999)] }
    }).catch(() => { /* The serialized profile writer reports the error. */ })
  }

  async function searchLabHistory(args) {
    const query = typeof args?.query === 'string' ? args.query.trim().slice(0, 256).toLocaleLowerCase() : ''
    const limit = args?.limit
    if (!query) throw new Error('history query must contain 1 to 256 characters')
    if (!Number.isSafeInteger(limit) || limit < 1 || limit > 20) throw new Error('history search limit must be from 1 to 20')
    return (await readLabHistory())
      .filter(entry => `${entry.title}\n${entry.url}`.toLocaleLowerCase().includes(query))
      .slice(0, limit)
      .map(({ url, title, visitedAt }) => ({ url, title, visitedAt }))
  }

  function updateLabDownload(ids, value) {
    const { id, url, filename, state, path, agentTabId } = value ?? {}
    if (!Number.isSafeInteger(id) || id < 0 || typeof url !== 'string' || url.length > 2_048
      || typeof filename !== 'string' || !filename || filename.length > 512
      || !['progressing', 'completed', 'interrupted', 'cancelled'].includes(state)
      || typeof path !== 'string' || path.length > 32_767) return
    if (owner !== undefined && labRunning && agentTabId === labTabId) {
      if (state === 'progressing' || labDownloadReceipts.has(id)) {
        labDownloadReceipts.set(id, { id, filename, origin: URL.parse(url)?.origin ?? '', state,
          ...(state === 'completed' && path.length > 0 && path.length <= 4_096 ? { path } : {}) })
        if (labDownloadReceipts.size > 8) labDownloadReceipts.delete(labDownloadReceipts.keys().next().value)
      }
    }
    const current = ids.get(id)
    const entryId = current ?? randomUUID()
    if (state === 'progressing') ids.set(id, entryId)
    else ids.delete(id)
    const time = new Date().toISOString()
    void writeLabProfile(data => {
      const index = data.downloads.findIndex(item => item.id === entryId)
      const previous = data.downloads[index]
      const entry = { id: entryId, url, filename, path, state, startedAt: previous?.startedAt ?? time,
        ...state === 'progressing' ? {} : { endedAt: time } }
      if (index >= 0) return { ...data, downloads: data.downloads.with(index, entry) }
      if (current !== undefined) return data
      return { ...data, downloads: [entry, ...data.downloads.slice(0, 499)] }
    }).catch(() => { /* The serialized profile writer reports the error. */ })
  }

  function interruptLabDownloads(ids) {
    if (!ids.size) return
    const interrupted = new Set(ids.values())
    const endedAt = new Date().toISOString()
    void writeLabProfile(data => ({ ...data, downloads: data.downloads.map(item =>
      interrupted.has(item.id) && item.state === 'progressing' ? { ...item, state: 'interrupted', endedAt } : item),
    })).catch(() => { /* The serialized profile writer reports the error. */ })
  }

  async function readLabDownloads() {
    await profileWrite
    const live = new Set(worker?.downloadIds.values())
    return (await readLabProfile()).downloads.map(item => item.state === 'progressing' && !live.has(item.id)
      ? { ...item, state: 'interrupted' } : item)
  }

  function setLabRunning(running, tabId) {
    if (labRunning === running && labTabId === tabId) return
    labDownloadReceipts.clear()
    labRunning = running
    labTabId = running ? tabId : undefined
    post({ type: 'desktop-native-event', event: 'hydra-desktop:browser-lab-status', value: { active: true, running, tabId: labTabId } })
  }

  function toAgent(connectionId, type, payload = {}) {
    post({ type: 'desktop-native-browser-forward', frame: { type, connectionId, ...payload } })
  }

  function assignError(connectionId, error) {
    toAgent(connectionId, 'hydra-browser-error', { error: error.message })
    toAgent(connectionId, 'hydra-browser-close')
  }

  function write(child, frame) {
    if (child.stdin.destroyed || !child.stdin.writable) throw new Error('The controlled browser has exited')
    child.stdin.write(`${JSON.stringify(frame)}\n`)
  }

  async function labSiteRules() {
    await profileWrite
    const sites = Object.entries((await readLabProfile()).sites)
    return Object.fromEntries(['access', 'media', 'geolocation', 'notifications'].map(key => [
      key, Object.fromEntries(sites.flatMap(([origin, rule]) => ['allow', 'block'].includes(rule[key]) ? [[origin, rule[key]]] : [])),
    ]))
  }

  function writeLabSites(change) {
    const update = siteWrite.then(async () => {
      await writeLabProfile(change)
      if (worker !== undefined) await request({ type: 'command', method: 'lab_configure_sites', args: await labSiteRules() })
    })
    siteWrite = update.then(() => undefined, () => undefined)
    return update
  }

  function currentLabPermission(child, connectionId, { id, tabId, origin, kind, windowKey }) {
    if (worker !== child) return false
    if (windowKey === undefined) return connectionId !== undefined && owner === connectionId && tabId === labTabId
    if (!Number.isSafeInteger(windowKey) || !presentation.visible || windowKey !== presentation.windowKey
      || tabId === labTabId || tabId !== labTabs.activeTabId) return false
    const prompt = labTabs.tabs.find(tab => tab.id === tabId)?.sitePermission
    return prompt?.id === id && prompt.origin === origin && prompt.kind === kind
  }

  async function commitLabMedia(child, value) {
    const { id, tabId, origin, allow, windowKey } = value ?? {}
    if (!Number.isSafeInteger(id)) return
    const connectionId = owner
    const url = typeof origin === 'string' ? URL.parse(origin) : null
    const current = () => currentLabPermission(child, connectionId, { id, tabId, origin, kind: 'media', windowKey })
    let persisted = false
    try {
      if (current() && url !== null && url.origin === origin
        && ['http:', 'https:'].includes(url.protocol) && typeof allow === 'boolean') {
        await writeLabSites(data => {
          if (!current() || data.sites[origin]?.media === 'block') return data
          persisted = true
          const site = { access: windowKey === undefined ? 'block' : 'default', ...data.sites[origin], media: allow ? 'allow' : 'block' }
          const sites = { ...data.sites, [origin]: site }
          return { ...data, sites }
        })
      }
    } catch (error) {
      persisted = false
      process.stderr.write(`CEF media permission: ${error.message}\n`)
    }
    if (worker === child && child.process.stdin.writable) {
      write(child.process, { type: 'command', method: 'lab_media_committed', args: { id, allow: persisted && allow } })
    }
  }

  function commitLabSitePermission(child, value) {
    const { id, tabId, kind, origin, allow, windowKey } = value ?? {}
    if (!Number.isSafeInteger(id) || !['geolocation', 'notifications'].includes(kind)) return
    const connectionId = owner
    const url = typeof origin === 'string' ? URL.parse(origin) : null
    const current = () => currentLabPermission(child, connectionId, { id, tabId, origin, kind, windowKey })
    const update = siteWrite.then(async () => {
      let accepted
      try {
        if (current() && url !== null && url.origin === origin
          && ['https:', 'http:'].includes(url.protocol) && typeof allow === 'boolean') {
          await writeLabProfile(data => {
            if (!current() || data.sites[origin]?.[kind] === 'block') return data
            accepted = allow
            const site = { access: 'default', media: 'default', ...data.sites[origin], [kind]: allow ? 'allow' : 'block' }
            return { ...data, sites: { ...data.sites, [origin]: site } }
          })
        }
      } catch (error) {
        accepted = undefined
        process.stderr.write(`CEF site permission: ${error.message}\n`)
      }
      if (worker === child && child.process.stdin.writable) {
        write(child.process, { type: 'command', method: 'lab_site_permission_committed', args: { id, accepted } })
      }
    })
    siteWrite = update.catch(error => process.stderr.write(`CEF site permission: ${error.message}\n`))
  }

  function stopRegexJobs(child) {
    const jobs = [...child.regexJobs.values()]
    for (const job of jobs) job.controller.abort()
    return Promise.allSettled(jobs.map(job => job.result))
  }

  function evaluateRegex(child, frame) {
    const { id, tabId, pattern, subjects, selectorGroups } = frame
    if (!Number.isSafeInteger(id) || id < 1 || child.regexJobs.has(id)) return
    const connectionId = owner
    const reply = value => {
      if (stopped || worker !== child || child.process.stdin.writableEnded || child.process.stdin.destroyed) return
      write(child.process, { type: 'regex-result', id, ...value })
    }
    if (connectionId === undefined || tabId !== labTabId) {
      reply({ error: 'The Browser task no longer owns the tab' })
      return
    }
    const validInput = selectorGroups === undefined
      ? typeof pattern === 'string' && pattern.trim().length !== 0 && Buffer.byteLength(pattern) <= 2_048
        && Array.isArray(subjects) && subjects.length <= 4_000 && subjects.every(text => typeof text === 'string')
      : Array.isArray(selectorGroups) && selectorGroups.length <= 4_000 && selectorGroups.every(group =>
        Array.isArray(group) && group.length >= 3 && group.every(text => typeof text === 'string')
        && Buffer.byteLength(group[0]) <= 2_048 && group[1].length <= 8)
    if (!validInput || child.regexJobs.size >= 4) {
      reply({ error: 'The Browser regular expression request exceeds its input or concurrency limit' })
      return
    }
    const controller = new AbortController()
    const complete = value => {
      if (!controller.signal.aborted && owner === connectionId && labTabId === tabId) reply(value)
    }
    const result = matchBrowserRegex({ pattern, subjects, selectorGroups }, controller.signal)
      .then(complete, error => complete({ error: error.message }))
      .finally(() => child.regexJobs.delete(id))
    child.regexJobs.set(id, { controller, result })
  }

  async function start() {
    if (stopped) throw new Error('The controlled browser is shutting down')
    if (worker !== undefined) return await worker.ready
    if (typeof labExecutable !== 'string' || !isAbsolute(labExecutable)) {
      throw new Error('The CEF Browser requires an absolute worker executable')
    }
    const executable = process.env.HYDRA_DESKTOP_CEF_SUPERVISOR
    if (typeof executable !== 'string' || !isAbsolute(executable)) {
      throw new Error('The CEF Browser requires its matching native Desktop supervisor')
    }
    const args = ['--cef-worker-supervisor', labExecutable, profile]
    const env = childEnv()
    delete env.ELECTRON_RUN_AS_NODE
    delete env.HYDRA_DESKTOP_BROWSER_BRIDGE
    delete env.HYDRA_DESKTOP_BRIDGE_TOKEN
    delete env.HYDRA_CEF_LAB_TEST_MEDIA_DEVICES
    delete env.HYDRA_CEF_LAB_TEST_LOCATION
    delete env.HYDRA_CEF_LAB_TEST_PERMISSION_DIAGNOSTICS
    delete env.HYDRA_CEF_LAB_TEST_USER_INPUT
    delete env.HYDRA_CEF_SUPERVISOR_JOB
    const mediaFixture = process.env.HYDRA_DESKTOP_BROWSER_SMOKE === '1'
      || (fixtureOrigin !== undefined && process.env.HYDRA_CEF_LAB_LIFECYCLE_SMOKE === '1')
    if (labExecutable !== undefined && mediaFixture && process.env.HYDRA_CEF_LAB_SMOKE_MEDIA === '1') {
      env.HYDRA_CEF_LAB_TEST_MEDIA_DEVICES = '1'
    }
    if (labExecutable !== undefined && mediaFixture && process.env.HYDRA_CEF_LAB_SMOKE_SITE_PERMISSIONS === '1') {
      env.HYDRA_CEF_LAB_TEST_LOCATION = '1'
    }
    if (labExecutable !== undefined && process.env.HYDRA_DESKTOP_BROWSER_SMOKE === '1') {
      if (process.env.HYDRA_CEF_LAB_SMOKE_SITE_PERMISSION_POLICY === '1') env.HYDRA_CEF_LAB_TEST_PERMISSION_DIAGNOSTICS = '1'
      if (process.env.HYDRA_CEF_LAB_SMOKE_FILE_PICKER === '1') env.HYDRA_CEF_LAB_TEST_USER_INPUT = 'file-picker'
      else if (process.env.HYDRA_CEF_LAB_SMOKE_CONTEXT_MENU === '1') env.HYDRA_CEF_LAB_TEST_USER_INPUT = 'context-menu'
    }
    if (fixtureOrigin !== undefined) env.HYDRA_CEF_LAB_FIXTURE_ORIGIN = fixtureOrigin
    if (fixtureRedirectOrigin !== undefined) env.HYDRA_CEF_LAB_FIXTURE_REDIRECT_ORIGIN = fixtureRedirectOrigin
    const subprocess = spawn(executable, args, { env, stdio: ['pipe', 'pipe', 'inherit'], windowsHide: true })
    const identity = labExecutable === undefined ? undefined : createCefIdentity(subprocess.pid)
    const ready = Promise.withResolvers()
    const exited = Promise.withResolvers()
    const child = { process: subprocess, pid: identity === undefined ? subprocess.pid : undefined,
      ready: ready.promise, exited: exited.promise, downloadIds: new Map(), regexJobs: new Map(), cefShuttingDown: false }
    worker = child
    const startup = setTimeout(() => {
      ready.reject(new Error('The controlled browser did not attach within 20 seconds'))
      subprocess.stdin.end()
    }, 20_000)
    subprocess.stdin.on('error', () => {})
    const close = code => {
      if (worker !== child) return
      clearTimeout(startup)
      ready.reject(new Error('The controlled browser exited before attaching'))
      worker = undefined
      if (annotation?.child === child) clearAnnotation(annotation)
      attachment = undefined
      if (labExecutable !== undefined && !stopped && code !== 0) rememberCrashedTabs()
      labTabs = { activeTabId: null, tabs: [] }
      bookmarkIconTicket = undefined
      historyVisits.clear()
      interruptLabDownloads(child.downloadIds)
      if (labExecutable !== undefined) publishLabTabs()
      setLabRunning(false)
      post({ type: 'desktop-native-browser-detached', pid: child.pid })
      if (owner !== undefined) toAgent(owner, 'hydra-browser-close')
      owner = undefined
      for (const request of pending.values()) request.reject(new Error('The controlled browser has exited'))
      pending.clear()
      void stopRegexJobs(child).then(() => exited.resolve(code))
    }
    subprocess.once('close', close)
    subprocess.once('error', ready.reject)
    attachment = message => {
      if (child.pid === undefined || message.pid !== child.pid) return
      if (message.ok !== true) {
        clearTimeout(startup)
        ready.reject(new Error(message.error ?? 'The native window rejected the browser surface'))
        subprocess.stdin.end()
        return
      }
      void (async () => {
        if (labExecutable !== undefined) {
          const sites = await labSiteRules()
          if (worker !== child) throw new Error('The controlled browser exited while applying its site rules')
          await sendRequest(subprocess, { type: 'command', method: 'lab_configure_sites', args: sites })
          await publishAutofill(child)
        }
        if (config !== undefined) write(subprocess, { type: 'command', method: 'configure_browser', args: config })
        if (theme !== undefined) write(subprocess, { type: 'theme', value: theme })
        write(subprocess, { type: 'present', value: presentation })
        ready.resolve(subprocess)
      })().catch(error => { ready.reject(error); subprocess.stdin.end() }).finally(() => clearTimeout(startup))
    }
    createInterface({ input: subprocess.stdout }).on('line', line => {
      if (worker !== child || Buffer.byteLength(line) > 8 * 1024 * 1024) return
      let frame
      try { frame = JSON.parse(line) } catch { return }
      if (identity !== undefined) {
        try { identity.accept(frame); child.pid = identity.pid } catch (error) {
          ready.reject(error)
          if (subprocess.stdin.writable) write(subprocess, { type: 'cef-terminate' })
          subprocess.stdin.end()
          return
        }
      }
      if (frame.type === 'ready') post({ type: 'desktop-native-browser-window', pid: child.pid, handle: frame.handle })
      else if (frame.type === 'cef-shutdown' && labExecutable !== undefined) child.cefShuttingDown = true
      else if (frame.type === 'regex-evaluate' && labExecutable !== undefined) evaluateRegex(child, frame)
      else if (frame.type === 'regex-cancel' && labExecutable !== undefined) child.regexJobs.get(frame.id)?.controller.abort()
      else if (frame.type === 'event') {
        if (frame.event === 'hydra-desktop:cef-toggle-bookmark' && bookmarks !== undefined) {
          const { tabId, windowKey, url } = frame.value
          void toggleBookmark(tabId, windowKey, url).catch(error => {
            if (presentation.windowKey === windowKey && labTabs.activeTabId === tabId) {
              post({ type: 'desktop-native-event', windowKey, event: 'hydra-desktop:browser-lab-page-event',
                value: { tabId, action: 'error', message: error.message } })
            }
          })
          return
        }
        const action = cefPageActions.get(frame.event)
        if (labExecutable !== undefined && action !== undefined) {
          const { windowKey, tabId, message } = frame.value
          if (presentation.visible && presentation.windowKey === windowKey && labTabs.activeTabId === tabId
            && (action === 'address' || labTabId !== tabId)) {
            post({ type: 'desktop-native-event', windowKey, event: 'hydra-desktop:browser-lab-page-event',
              value: { tabId, action, ...action === 'error' ? { message } : {} } })
          }
          return
        }
        if (frame.event === 'hydra-desktop:cef-annotation' && labExecutable !== undefined) {
          void handleAnnotation(child, frame.value).catch(error => process.stderr.write(`CEF annotation: ${error.message}\n`))
          return
        }
        if (frame.event === 'hydra-desktop:cef-autofill' && labExecutable !== undefined) {
          void fillAutofill(child, frame.value).catch(() => undefined)
          return
        }
        if (frame.event === 'hydra-desktop:cef-media-decision' && labExecutable !== undefined) {
          void commitLabMedia(child, frame.value).catch(error => process.stderr.write(`CEF media decision: ${error.message}\n`))
          return
        }
        if (frame.event === 'hydra-desktop:cef-site-permission-decision' && labExecutable !== undefined) {
          commitLabSitePermission(child, frame.value)
          return
        }
        if (frame.event === 'hydra-desktop:cef-download') {
          updateLabDownload(child.downloadIds, frame.value)
          return
        }
        if (frame.event === 'hydra-desktop:cef-history-visit' || frame.event === 'hydra-desktop:cef-history-title') {
          updateLabHistory(frame.value, frame.event === 'hydra-desktop:cef-history-title')
          return
        }
        if (frame.event === 'hydra-desktop:browser-lab-tabs') {
          labTabs = frame.value
          for (const tabId of historyVisits.keys()) {
            if (!labTabs.tabs.some(tab => tab.id === tabId)) historyVisits.delete(tabId)
          }
          const tabId = labTabs.agentTabId
          if (owner !== undefined && Number.isSafeInteger(tabId)) setLabRunning(true, tabId)
          else setLabRunning(false)
          fillOpenedBookmarkIcon()
          publishLabTabs()
          return
        }
        if (frame.event === 'hydra-desktop:cef-renderer-exited' && frame.value?.tabId === labTabId) {
          void fromRenderer('lab-stop').catch(error => process.stderr.write(`controlled browser: ${error.message}\n`))
        }
        post({ type: 'desktop-native-event', event: frame.event, value: frame.value })
      }
      else if (frame.type === 'agent') {
        const mismatchedTab = labExecutable !== undefined && frame.message?.event === 'browser:permission'
          && frame.message.tabId !== labTabId
        const mismatchedPageAgent = labExecutable !== undefined && ['page-agent:llm', 'page-agent:llm-cancelled'].includes(frame.message?.event)
          && frame.message.pageAgentOwner !== pageAgentOwner
        if (owner !== undefined && !mismatchedTab && !mismatchedPageAgent) toAgent(owner, 'hydra-browser-line', { line: JSON.stringify(frame.message) })
        else if (!subprocess.stdin.writableEnded && !subprocess.stdin.destroyed) {
          if (frame.message?.event === 'browser:permission') {
            write(subprocess, { type: 'agent', message: { method: 'browser_permission_response', args: { id: frame.message.id } } })
          } else if (frame.message?.event === 'page-agent:llm') {
            write(subprocess, { type: 'agent', message: { method: 'page_agent_llm_response', args: { callId: frame.message.id, pageAgentOwner: frame.message.pageAgentOwner, ok: false, error: 'The browser owner disconnected' } } })
          }
        }
      } else {
        const request = pending.get(frame.id)
        if (request === undefined) return
        pending.delete(frame.id)
        if (typeof frame.error === 'string') request.reject(new Error(frame.error))
        else request.resolve(frame.value)
      }
    })
    return await ready.promise
  }

  async function request(frame, connectionId) {
    const child = await start()
    if (connectionId !== undefined && owner !== connectionId) throw new Error('The browser task no longer owns the tab')
    return await sendRequest(child, frame)
  }

  async function sendRequest(child, frame) {
    const id = ++nextRequest
    const response = Promise.withResolvers()
    pending.set(id, response)
    // The PDF request waits for the user to finish with the native Save As dialog.
    const deadline = frame.method === 'lab_save_pdf' ? undefined
      : setTimeout(() => response.reject(new Error('The controlled browser did not reply within 60 seconds')), 60_000)
    try {
      write(child, { ...frame, id })
      return await response.promise
    } finally { clearTimeout(deadline); pending.delete(id) }
  }

  function fromAgent(frame) {
    const { connectionId } = frame
    if (typeof connectionId !== 'string') return
    if (frame.type === 'hydra-browser-line') {
      if (owner !== connectionId) return
      let message
      try { message = JSON.parse(frame.line) } catch { return }
      const pageAgentCommand = labExecutable !== undefined && ['page_agent_run', 'page_agent_status', 'page_agent_stop', 'page_agent_llm_response'].includes(message.method)
      if (pageAgentCommand) message.args = { ...message.args, pageAgentOwner }
      if (labExecutable !== undefined && message.method === 'lab_downloads') {
        const scoped = labRunning && message.args?.tabId === labTabId
        const reply = scoped
          ? { ok: true, result: { tabId: labTabId, downloads: [...labDownloadReceipts.values()].reverse() } }
          : { ok: false, error: 'The browser task no longer owns the download tab' }
        toAgent(connectionId, 'hydra-browser-line', { line: JSON.stringify({ id: message.id, ...reply }) })
        return
      }
      if (labExecutable !== undefined && message.method === 'search_browser_history') {
        function reply(value) {
          if (owner === connectionId) toAgent(connectionId, 'hydra-browser-line', { line: JSON.stringify({ id: message.id, ...value }) })
        }
        void searchLabHistory(message.args).then(result => reply({ ok: true, result }), error => reply({ ok: false, error: error.message }))
        return
      }
      const visibleScreenshot = labExecutable !== undefined && message.method === 'browser_screenshot'
      const assignedScreenshot = labExecutable !== undefined && message.method === 'lab_screenshot'
      if (visibleScreenshot && Object.hasOwn(message.args ?? {}, 'tabId')) {
        toAgent(connectionId, 'hydra-browser-line', { line: JSON.stringify({ id: message.id, ok: false, error: 'browser_screenshot does not accept tabId' }) })
        return
      }
      if (assignedScreenshot && (!labRunning || message.args?.tabId !== labTabId)) {
        toAgent(connectionId, 'hydra-browser-line', { line: JSON.stringify({ id: message.id, ok: false, error: 'The Browser task does not own the screenshot tab' }) })
        return
      }
      const visualInput = labExecutable !== undefined && (message.method === 'lab_visual_click' || message.method === 'lab_visual_select')
      if (visualInput && (!labRunning || message.args?.tabId !== labTabId)) {
        toAgent(connectionId, 'hydra-browser-line', { line: JSON.stringify({ id: message.id, ok: false, error: 'The Browser task does not own the screenshot input tab' }) })
        return
      }
      const targetId = message.args?.tabId ?? labTabId ?? labTabs.activeTabId
      const settingsUpdate = labExecutable !== undefined && message.method === 'configure_browser'
      const inventoryOnly = (message.method === 'get_browser_state' && message.args?.inventoryOnly === true)
        || (pageAgentCommand && message.method !== 'page_agent_run')
      const allowed = labExecutable === undefined ? Promise.resolve() : agentSettingsWrite.then(async () => {
        if (settingsUpdate) {
          message.args = await cefDownloadSettings(message.args, resolveVolumeRoot)
          return
        }
        if (inventoryOnly) return
        const data = await readLabProfile()
        const origin = labTabs.tabs.find(tab => tab.id === targetId)?.origin
        if (origin && data.sites[origin]?.access === 'block') throw new Error('The user blocked agent access to this site')
        if (targetId !== null) message.args = { ...message.args, tabId: targetId }
      })
      const response = allowed.then(async () => {
        if (labExecutable !== undefined && (message.method === 'upload_file' || message.method === 'drop')) {
          const paths = message.method === 'upload_file' ? [message.args?.filePath] : message.args?.filePaths
          try {
            if (!Array.isArray(paths)) throw new Error('Drop requires an array of file paths')
            for (const path of paths) await validateNativeUpload(path)
          }
          catch (error) { return { id: message.id, ok: false, error: error.message } }
        }
        return await request({ type: 'agent', message }, connectionId)
      })
      if (settingsUpdate) agentSettingsWrite = response.then(() => undefined, () => undefined)
      void response.then(value => {
        if (owner === connectionId && value !== undefined) {
          if ((visibleScreenshot || assignedScreenshot) && value.ok === true) value.result.capturedAt = new Date().toISOString()
          if (labExecutable !== undefined && message.method === 'get_browser_state' && value.ok === true) {
            value.result.capturedAt = new Date().toISOString()
            value.result.activeTabId ??= 0
            if (Number.isSafeInteger(value.result.document)) value.result.snapshotFingerprint = `${connectionId}:${value.result.document}`
            value.result.tabs = value.result.tabs.map(({ id, url, title, status, active, controlled }) => ({
              id, url, title, status, active, ...(controlled ? { controlled: true } : {}),
            }))
          }
          toAgent(connectionId, 'hydra-browser-line', { line: JSON.stringify(value) })
        }
      }, error => { if (owner === connectionId) assignError(connectionId, error) })
      return
    }
    ownership = ownership.then(async () => {
      if (frame.type === 'hydra-browser-disconnect') {
        if (owner !== connectionId) return
        owner = undefined
        if (worker !== undefined) await request({ type: 'cancel' })
        setLabRunning(false)
        return
      }
      const previous = owner
      if (labRunning && previous !== undefined) throw new Error('The Browser task already owns the tab')
      owner = undefined
      if (previous !== undefined) {
        toAgent(previous, 'hydra-browser-close')
        await request({ type: 'cancel' })
        setLabRunning(false)
      }
      const settings = labExecutable === undefined ? frame.settings : await cefDownloadSettings({ ...frame.settings, cefAgentSettings: true }, resolveVolumeRoot)
      await request({ type: 'command', method: 'configure_browser', args: settings })
      agentSettingsWrite = Promise.resolve()
      owner = connectionId
      pageAgentOwner = typeof settings?.pageAgentSession === 'string' && /^[A-Za-z0-9_-]{1,160}$/u.test(settings.pageAgentSession)
        ? settings.pageAgentSession : connectionId
      const loading = typeof frame.settings?.homeUrl === 'string'
        ? request({ type: 'agent', message: { id: -1, method: 'navigate', args: { url: frame.settings.homeUrl } } }) : Promise.resolve()
      void loading.catch(() => {}).then(() => {
        if (owner === connectionId) toAgent(connectionId, 'hydra-browser-line', { line: '{"event":"ready"}' })
      })
    }).catch(error => { if (owner === connectionId) owner = undefined; assignError(connectionId, error) })
  }

  async function fromRenderer(operation, value, windowKey) {
    if (operation === 'lab-status') return { active: labExecutable !== undefined || fixtureOrigin !== undefined, running: labRunning, tabId: labTabId }
    if (operation === 'lab-stop') {
      if (labExecutable === undefined) throw new Error('The CEF Browser lab is unavailable')
      const previous = owner
      owner = undefined
      if (previous !== undefined) toAgent(previous, 'hydra-browser-close')
      try { if (worker !== undefined) await request({ type: 'cancel' }) }
      finally { setLabRunning(false) }
      return
    }
    if (labExecutable !== undefined) {
      if (operation === 'lab-smoke-site-permission-diagnostics'
        && process.env.HYDRA_DESKTOP_BROWSER_SMOKE === '1' && process.env.HYDRA_CEF_LAB_SMOKE_SITE_PERMISSION_POLICY === '1') {
        return await request({ type: 'command', method: 'lab_smoke_site_permission_diagnostics', args: value })
      }
      if (operation === 'lab-smoke-file-picker'
        && process.env.HYDRA_DESKTOP_BROWSER_SMOKE === '1' && process.env.HYDRA_CEF_LAB_SMOKE_FILE_PICKER === '1') {
        return await request({ type: 'command', method: 'lab_smoke_file_picker', args: value })
      }
      if (operation === 'lab-smoke-context-menu'
        && process.env.HYDRA_DESKTOP_BROWSER_SMOKE === '1' && process.env.HYDRA_CEF_LAB_SMOKE_CONTEXT_MENU === '1') {
        return await request({ type: 'command', method: 'lab_smoke_context_menu',
          args: { tabId: labTabs.activeTabId, label: value.label, mode: value.mode } })
      }
      if (operation === 'lab-site-info') {
        const { tabId, url } = value ?? {}
        requireVisibleTab(tabId, windowKey)
        if (typeof url !== 'string' || url.length > 2048) throw new Error('The selected page has no site information')
        return await request({ type: 'command', method: 'lab_site_info', args: { tabId, url, windowKey } })
      }
      if (['lab-print-page', 'lab-save-pdf', 'lab-view-source', 'lab-devtools'].includes(operation)) {
        const { tabId, url } = value ?? {}
        requireVisibleTab(tabId, windowKey)
        if (tabId === labTabId || typeof url !== 'string' || url.length > 2048) throw new Error('The selected page is unavailable for this command')
        const method = operation.replaceAll('-', '_')
        return await request({ type: 'command', method, args: { tabId, url, windowKey } })
      }
      if (operation === 'lab-bookmarks') return await bookmarks.list()
      if (operation === 'lab-bookmark-toggle') return await toggleBookmark(value?.tabId, windowKey, value?.url)
      if (operation === 'lab-bookmark-remove' || operation === 'lab-bookmark-open') {
        const { id, tabId } = value ?? {}
        if (typeof id !== 'string' || id.length === 0 || id.length > 100) throw new Error('Invalid Browser bookmark')
        if (operation === 'lab-bookmark-remove') {
          const entries = await bookmarks.remove(id)
          bookmarkRevision += 1
          publishBookmarks(entries)
          return
        }
        requireVisibleTab(tabId, windowKey)
        const entry = (await bookmarks.list()).find(bookmark => bookmark.id === id)
        if (entry === undefined) throw new Error('The Browser bookmark is unavailable')
        const ticket = entry.favicon === undefined ? { id: entry.id, url: entry.url, windowKey, tabId: undefined } : undefined
        bookmarkIconTicket = ticket
        try {
          const result = await request({ type: 'command', method: 'lab_bookmark_open', args: { url: entry.url, tabId, windowKey } })
          if (result?.success) {
            if (ticket !== undefined && bookmarkIconTicket === ticket && result.url === ticket.url) {
              ticket.tabId = result.tabId
              fillOpenedBookmarkIcon()
            }
            await profileWrite
          }
          return result
        } finally {
          if (bookmarkIconTicket === ticket && ticket?.tabId === undefined) bookmarkIconTicket = undefined
        }
      }
      if (operation === 'lab-page-find' || operation === 'lab-page-zoom') {
        const { tabId, action, text } = value ?? {}
        const find = operation === 'lab-page-find'
        const clear = find && action === 'clear'
        if (!Number.isSafeInteger(windowKey) || !Number.isSafeInteger(tabId) || tabId < 1
          || (find ? !['search', 'next', 'previous', 'clear'].includes(action) : !['in', 'out', 'reset'].includes(action))
          || (action === 'search' && (typeof text !== 'string' || text.length === 0 || text.length > 1024))) {
          throw new Error('Invalid Browser page command')
        }
        if (!clear && (windowKey !== presentation.windowKey || !presentation.visible || tabId !== labTabs.activeTabId || tabId === labTabId)) {
          throw new Error('This command requires the visible page under your control')
        }
        if (clear && worker === undefined) return null
        return await request({ type: 'command', method: find ? 'lab_page_find' : 'lab_page_zoom', args: { tabId, windowKey, action, text } })
      }
      if (operation === 'lab-annotation-context') {
        const sessionId = value?.sessionId
        if (!Number.isSafeInteger(windowKey) || (sessionId != null
          && (typeof sessionId !== 'string' || sessionId.length === 0 || sessionId.length > 256 || sessionId.includes('\0')))) {
          throw new Error('Invalid Browser annotation session')
        }
        setAnnotationSession(windowKey, sessionId ?? undefined)
        return
      }
      if (operation === 'lab-annotation') {
        const tabId = value?.tabId
        if (!Number.isSafeInteger(tabId) || tabId < 1 || tabId !== labTabs.activeTabId || tabId === labTabId
          || windowKey !== presentation.windowKey || !presentation.visible || !annotationSessions.has(windowKey)) {
          throw new Error('Annotations require an open chat and the visible page under your control')
        }
        if (annotation?.tabId === tabId) {
          clearAnnotation(annotation, true)
          return
        }
        return await request({ type: 'command', method: 'lab_annotation_start', args: { tabId } })
      }
      if (operation.startsWith('autofill-')) return await autofillSettings(operation, value)
      if (operation === 'lab-tabs') return labTabsForRenderer()
      if (operation === 'lab-new-tab') return await request({ type: 'command', method: 'lab_new_tab' })
      if (operation === 'lab-tab-action') {
        const { tabId, action } = value ?? {}
        if (action === 'restore') return await restoreCrashedTabs(tabId, windowKey)
        if (!Number.isSafeInteger(tabId) || tabId < 1 || !Number.isSafeInteger(windowKey)
          || windowKey !== presentation.windowKey || !presentation.visible
          || !['duplicate', 'mute', 'close-others', 'close-right'].includes(action)) throw new Error('Invalid Browser tab action')
        const result = await request({ type: 'command', method: 'lab_tab_action', args: { tabId, action, windowKey } })
        if (action === 'duplicate') await profileWrite
        return result
      }
      if (operation === 'lab-dialog-reply') {
        const { tabId, dialogId, accept, promptText, permissionDecision } = value ?? {}
        if (permissionDecision !== undefined) {
          requireVisibleTab(tabId, windowKey)
          const prompt = labTabs.tabs.find(tab => tab.id === tabId)?.sitePermission
          if (tabId === labTabId || !Number.isSafeInteger(dialogId) || prompt?.id !== dialogId
            || (!['always', 'block', 'dismiss'].includes(permissionDecision)
              && !(permissionDecision === 'once' && prompt.kind === 'media'))) {
            throw new Error('The site permission request is unavailable')
          }
          return await request({ type: 'command', method: 'lab_dialog_reply',
            args: { tabId, dialogId, permissionDecision, permissionKind: prompt.kind, windowKey } })
        }
        if (!Number.isSafeInteger(tabId) || tabId < 1 || !Number.isSafeInteger(dialogId) || dialogId < 1 || typeof accept !== 'boolean'
          || (promptText !== undefined && (typeof promptText !== 'string' || promptText.length > 2_048))) {
          throw new Error('Invalid Browser dialog response')
        }
        return await request({ type: 'command', method: 'lab_dialog_reply', args: { tabId, dialogId, accept, promptText } })
      }
      if (operation === 'lab-navigation') {
        const { tabId, action } = value ?? {}
        if (!Number.isSafeInteger(tabId) || tabId < 1) throw new Error('Expected a Browser tab id')
        if (!['back', 'forward', 'reload', 'stop'].includes(action)) throw new Error('Unsupported Browser navigation')
        return await request({ type: 'command', method: 'lab_navigation', args: { tabId, action } })
      }
      if (operation === 'lab-select-tab' || operation === 'lab-close-tab') {
        const tabId = value?.tabId
        if (!Number.isSafeInteger(tabId) || tabId < 1) throw new Error('Expected a Browser tab id')
        if (operation === 'lab-close-tab' && tabId === labTabId) await fromRenderer('lab-stop')
        const method = operation === 'lab-select-tab' ? 'lab_select_tab' : 'lab_close_tab'
        return await request({ type: 'command', method, args: { tabId } })
      }
      if (operation === 'history') return await readLabHistory()
      if (operation === 'downloads') return await readLabDownloads()
      if (operation === 'open-download') {
        const { id, reveal = false } = value ?? {}
        if (typeof id !== 'string' || typeof reveal !== 'boolean') throw new Error('Invalid download action')
        const entry = (await readLabDownloads()).find(item => item.id === id)
        if (entry?.state !== 'completed' || typeof entry.path !== 'string' || !isAbsolute(entry.path)
          || !(await stat(entry.path).catch(() => undefined))?.isFile()) throw new Error('Downloaded file is unavailable')
        await openDownload(entry.path, reveal)
        return { success: true }
      }
      if (operation === 'remove-download') {
        if (typeof value?.id !== 'string') throw new Error('download id must be a string')
        await writeLabProfile(data => ({ ...data, downloads: data.downloads.filter(item => item.id !== value.id) }))
        return { success: true }
      }
      if (operation === 'sites') return Object.entries((await readLabProfile()).sites).map(([origin, rule]) => ({ origin, ...rule }))
      if (operation === 'remove-history') return await writeLabProfile(data => ({ ...data, history: data.history.filter(item => item.id !== value?.id) }))
      if (operation === 'clear-data') {
        if (value !== undefined && (typeof value !== 'object' || value === null || Array.isArray(value))) throw new Error('clear data scope must be an object')
        const scope = value?.scope ?? 'all'
        if (!['all', 'history', 'site-data', 'cache', 'downloads'].includes(scope)) throw new Error('clear data scope must be all, history, site-data, cache, or downloads')
        await request({ type: 'command', method: 'clear_browser_data', args: { scope } })
        if (scope === 'all' || scope === 'history' || scope === 'downloads') {
          await writeLabProfile(data => ({ ...data,
            history: scope === 'downloads' ? data.history : [],
            downloads: scope === 'history' ? data.downloads : [],
          }))
        }
        return { success: true, scope }
      }
      if (operation === 'set-site' || operation === 'remove-site') {
        const origin = typeof value?.origin === 'string' ? URL.parse(value.origin) : null
        if (!origin || !['https:', 'http:'].includes(origin.protocol) || origin.username || origin.password) throw new Error('Expected a site origin')
        const { access, media, geolocation, notifications } = value
        const decisions = ['allow', 'block', 'default']
        if (operation === 'set-site' && (!decisions.includes(access) || !decisions.includes(media)
          || [geolocation, notifications].some(rule => rule !== undefined && !decisions.includes(rule)))) {
          throw new Error('Invalid site policy')
        }
        if (labRunning && access === 'block' && labTabs.tabs.some(tab => tab.id === labTabId && tab.origin === origin.origin)) {
          await fromRenderer('lab-stop')
        }
        await writeLabSites(data => {
          const sites = { ...data.sites }
          if (operation === 'remove-site') delete sites[origin.origin]
          else sites[origin.origin] = { access, media,
            ...geolocation === undefined ? {} : { geolocation },
            ...notifications === undefined ? {} : { notifications },
          }
          return { ...data, sites }
        })
        return
      }
    }
    if (operation === 'theme') {
      theme = value
      if (worker !== undefined) write(await worker.ready, { type: 'theme', value })
      return
    }
    const method = rendererCommands.get(operation)
    if (method === undefined) throw new Error('Unsupported browser operation')
    if (operation === 'configure') {
      if (labExecutable !== undefined) value = await cefDownloadSettings({ ...value, cefAgentSettings: false, experimentalScriptExecution: false }, resolveVolumeRoot)
      config = value
    }
    if (labExecutable === undefined || operation !== 'open-url') return await request({ type: 'command', method, args: value })
    const url = typeof value?.url === 'string' ? URL.parse(value.url) : null
    if (!url || !['https:', 'http:'].includes(url.protocol) || url.username || url.password) throw new Error('Expected an HTTP(S) page')
    const result = await request({ type: 'command', method, args: value })
    if (result?.success) await profileWrite
    return result
  }

  function present(value) {
    const wasPresent = presentation.present
    const changedWindow = value.visible && presentation.windowKey !== value.windowKey
    if (!value.visible || changedWindow) bookmarkIconTicket = undefined
    presentation = value
    if (changedWindow && bookmarks !== undefined) {
      const revision = bookmarkRevision
      void bookmarks.list().then(entries => {
        if (presentation.windowKey === value.windowKey && bookmarkRevision === revision) publishBookmarks(entries)
      }).catch(error => process.stderr.write(`CEF bookmarks: ${error.message}\n`))
    }
    if (annotation && (!value.visible || value.windowKey !== annotation.windowKey)) clearAnnotation(annotation, true)
    if (stopped || (!value.visible && worker === undefined)) return
    if (labExecutable !== undefined && wasPresent && value.present === false && owner !== undefined) {
      void fromRenderer('lab-stop').catch(error => process.stderr.write(`controlled browser: ${error.message}\n`))
    }
    void start().then(child => {
      if (!stopped && worker?.process === child) write(child, { type: 'present', value: presentation })
    }).catch(error => { if (!stopped) process.stderr.write(`controlled browser: ${error.message}\n`) })
  }

  async function stop() {
    stopped = true
    await profileWrite
    await bookmarks?.flush()
    if (worker === undefined) return
    const child = worker
    void stopRegexJobs(child)
    const cefDeadline = performance.now() + CEF_SHUTDOWN_TIMEOUT_MS
    if (labExecutable !== undefined && child.process.stdin.writable) write(child.process, { type: 'shutdown' })
    if (labExecutable === undefined) child.process.stdin.end()
    let exit = await Promise.race([child.exited, delay(WORKER_CLOSE_TIMEOUT_MS, undefined, { ref: false })])
    if (exit === undefined && child.cefShuttingDown) {
      exit = await Promise.race([child.exited, delay(Math.max(0, cefDeadline - performance.now()), undefined, { ref: false })])
    }
    if (exit === 0) { await profileWrite; return }
    if (exit !== undefined) throw new Error(`The controlled browser exited with code ${exit}`)
    if (labExecutable !== undefined && child.process.stdin.writable) {
      write(child.process, { type: 'cef-terminate' })
      child.process.stdin.end()
    } else child.process.kill()
    const forcedExit = await Promise.race([child.exited, delay(1_000, undefined, { ref: false })])
    if (forcedExit === undefined) child.process.kill()
    const phase = labExecutable === undefined ? '' : child.cefShuttingDown ? ' during CEF shutdown' : ' before CEF shutdown'
    throw new Error(`The controlled browser required forced termination${phase}`)
  }

  async function benchmark(method, payload) {
    if (fixtureOrigin === undefined) throw new Error('There is no owned BrowserGym fixture')
    if (method === 'surface') return presentation
    if (method === 'crash') {
      if (labExecutable === undefined || worker === undefined) throw new Error('No CEF lab worker is running')
      const crashed = worker
      write(crashed.process, { type: 'cef-terminate' })
      const exit = await Promise.race([crashed.exited, delay(4_000, undefined, { ref: false })])
      if (exit === undefined) throw new Error('The crashed CEF lab worker did not exit')
      return crashed.pid
    }
    if (method === 'worker-pid') return worker?.pid
    if (method === 'viewport') {
      if (labExecutable === undefined) throw new Error('Only the CEF fixture viewport can be adjusted')
      return await request({ type: 'command', method: 'lab_fixture_viewport', args: payload })
    }
    if (method === 'click') {
      const response = await request({ type: 'agent', message: { id: -1, method: 'click_element', args: { name: payload.name } } })
      if (!response?.ok || response.result?.success !== true) throw new Error(response?.error || response?.result?.message || 'Fixture click failed')
      return response.result
    }
    return await request({ type: 'command', method: 'lab_fixture_evaluate', args: payload })
  }

  return { fromAgent, fromRenderer, present, releaseWindow: windowKey => setAnnotationSession(windowKey, undefined),
    attached: message => attachment?.(message), stop, benchmark,
    workerPid: () => worker?.pid }
}

module.exports = { createNativeBrowser }
