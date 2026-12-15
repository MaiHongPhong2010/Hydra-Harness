'use strict'

const { createServer } = require('node:http')
const { execFile } = require('node:child_process')
const { once } = require('node:events')
const { mkdir, mkdtemp, readFile, readdir, realpath, unlink, rmdir, writeFile } = require('node:fs/promises')
const { tmpdir } = require('node:os')
const { basename, join } = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
const { promisify } = require('node:util')
const assert = require('node:assert/strict')
const { sitePermissionPolicyFixture, verifySitePermissionPolicy } = require('./native-browser-site-permission-policy.cjs')
const { serveAgentPointer, verifyAgentPointer } = require('./native-browser-agent-pointer.cjs')

const uploadFilename = 'upload-fixture.txt'
const uploadContents = 'HYDRA_CEF_APPROVED_UPLOAD_FIXTURE\n'
const downloadFilename = 'download-fixture.txt'
const downloadContents = 'HYDRA_CEF_APPROVED_DOWNLOAD_FIXTURE\n'
const blobContents = 'HYDRA_CEF_GENERATED_BLOB_FIXTURE\n'
const dataContents = 'HYDRA_CEF_GENERATED_DATA_FIXTURE\n'.repeat(160)
const contextImage = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAFElEQVR4nGOUzj/OgA0wYRUdtBIACxEBYdJR1C4AAAAASUVORK5CYII=', 'base64')
const greenIcon = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAFElEQVR4nGMUmujFgA0wYRUdtBIAvh4A/aHArOAAAAAASUVORK5CYII=', 'base64')
const redIcon = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAFElEQVR4nGO8pmXBgA0wYRUdtBIA+PYBSJV+cVAAAAAASUVORK5CYII=', 'base64')
const runFile = promisify(execFile)

async function waitFor(check, message, timeout = 6_000) {
  const deadline = Date.now() + timeout
  for (;;) {
    const result = await check()
    if (result) return result
    if (Date.now() >= deadline) throw new Error(message)
    await delay(80)
  }
}

async function waitForPdf(path) {
  await waitFor(async () => {
    const pdf = await readFile(path).catch(error => { if (!['ENOENT', 'EBUSY'].includes(error.code)) throw error })
    return pdf?.subarray(0, 5).toString('ascii') === '%PDF-' && pdf.subarray(-64).includes('%%EOF')
  }, `The Browser did not finish writing ${basename(path)}`, 10_000)
}

async function readUntil(browser, matches, timeout) {
  const deadline = Date.now() + timeout
  for (;;) {
    const state = await browser.call('get_browser_state', {})
    if (matches(state) || Date.now() >= deadline) return state
    await delay(80)
  }
}

async function verifyAgentTabs(launch, browserPanel, tabId, userTabId, fixture, remote, received, permissions) {
  await waitFor(async () => !(await browserPanel('lab-status')).running, 'The scoped browser task retained its tab')
  const child = await launch()
  const inventory = () => child.call('get_browser_state', { inventoryOnly: true })
  async function owned(id) {
    const state = await inventory()
    assert.equal(state.activeTabId, userTabId)
    assert.deepEqual(state.tabs.filter(tab => tab.controlled).map(tab => tab.id), id === undefined ? [] : [id])
    return state
  }
  try {
    assert.equal((await child.call('switch_to_tab', { tabId })).success, true)
    await browserPanel('lab-select-tab', { tabId: userTabId })
    const before = await owned(tabId)
    const deniedUrl = `${remote}/denied-agent-tab`
    const next = permissions.length
    const denied = child.call('open_new_tab', { url: deniedUrl })
    void denied.catch(() => {})
    const question = await waitFor(() => permissions[next], 'Opening a tab did not request permission for its destination')
    assert.deepEqual(question.request, { kind: 'navigation', origin: remote })
    question.decide.resolve(undefined)
    await assert.rejects(denied, /blocked by Browser permissions/u)
    assert.deepEqual((await owned(tabId)).tabs.map(tab => tab.id), before.tabs.map(tab => tab.id))
    assert.equal(received.some(request => request.path === '/denied-agent-tab'), false)

    const address = new URL('/agent-tab', fixture).href
    assert.equal((await child.call('open_new_tab', { url: address, navigationApproved: true })).success, true)
    const opened = await inventory()
    assert.equal(opened.url, address)
    assert.ok(opened.tabId !== tabId && opened.tabId !== userTabId)
    await owned(opened.tabId)
    assert.equal((await child.call('switch_to_tab', { tabId })).success, true)
    await owned(tabId)
    assert.equal((await child.call('close_tab', { tabId: opened.tabId })).success, true)
    assert.ok((await owned(tabId)).tabs.every(tab => tab.id !== opened.tabId))

    assert.equal((await child.call('open_new_tab', {})).success, true)
    const blank = await inventory()
    assert.equal(blank.url, 'about:blank')
    await owned(blank.tabId)
    for (const tab of blank.tabs.filter(tab => tab.id !== userTabId)) {
      assert.equal((await child.call('close_tab', { tabId: tab.id })).success, true)
    }
    assert.deepEqual((await owned()).tabs.map(tab => tab.id), [userTabId])
    assert.equal((await child.call('close_tab', { tabId: userTabId })).success, false)
    assert.equal((await browserPanel('lab-status')).running, false)

    const takeoverIndex = permissions.length
    const opening = child.call('open_new_tab', { url: `${remote}/takeover-agent-tab` })
    void opening.catch(() => {})
    const pending = await waitFor(() => permissions[takeoverIndex], 'Opening a tab did not ask before takeover')
    await browserPanel('lab-select-tab', { tabId: userTabId })
    await browserPanel('lab-stop')
    await waitFor(() => pending.signal.aborted, 'Takeover retained approval to open the new tab')
    pending.decide.resolve('once')
    await assert.rejects(opening, /exited|no longer owns|blocked by Browser permissions/u)
    assert.equal((await browserPanel('lab-tabs')).activeTabId, userTabId)
    assert.equal(received.some(request => request.path === '/takeover-agent-tab'), false)
  } finally {
    await child.close()
  }
}

async function verifyPageScripts(launch, browserPanel, tabId, userTabId) {
  await waitFor(async () => !(await browserPanel('lab-status')).running, 'The diagnostic task retained its tab')
  const disabled = await launch()
  try {
    await browserPanel('configure', { cefAgentSettings: true, experimentalScriptExecution: true })
    await assert.rejects(disabled.call('execute_javascript', { tabId, script: 'return 1' }), /disabled by the host/)
    assert.equal((await browserPanel('lab-status')).running, false)
  } finally {
    await disabled.close()
  }

  const browser = await launch(true)
  const execute = (method, script, signal) => browser.call(method, { tabId, script }, signal)
  const waitTitle = title => waitFor(async () => (await browserPanel('lab-tabs')).tabs.some(tab => tab.id === tabId && tab.title === title),
    `The Browser script did not report ${title}`)
  const waitForAbort = marker => `document.title = '${marker} started';
    await new Promise(resolve => signal.addEventListener('abort', () => {
      document.title = '${marker} aborted'; resolve();
    }, { once: true }));
    signal.throwIfAborted();
    document.title = 'Script continued after abort';`
  try {
    const page = await execute('execute_javascript_page', `globalThis.hydraFixture = 'page';
      document.body.dataset.hydraFixture = 'shared'; return globalThis.hydraFixture;`)
    assert.equal(page.success, true)
    assert.equal(JSON.parse(page.message), 'page')
    const isolated = await execute('execute_javascript', `const pageGlobal = typeof globalThis.hydraFixture;
      globalThis.hydraFixture = 'isolated'; return [pageGlobal, document.body.dataset.hydraFixture];`)
    assert.equal(isolated.success, true)
    assert.deepEqual(JSON.parse(isolated.message), ['undefined', 'shared'])
    assert.equal(JSON.parse((await execute('execute_javascript_page', 'return globalThis.hydraFixture')).message), 'page')
    assert.equal(JSON.parse((await execute('execute_javascript', 'return globalThis.hydraFixture')).message), 'isolated')
    await assert.rejects(browser.call('execute_javascript', { tabId: userTabId, script: 'document.title = "Wrong tab"' }), /tab is unavailable/)
    assert.equal((await browserPanel('lab-tabs')).activeTabId, userTabId)

    const exception = await execute('execute_javascript', 'throw new Error("Fixture script exception")')
    assert.equal(exception.success, false)
    assert.match(exception.message, /Fixture script exception/)
    const syntax = await execute('execute_javascript', 'return const')
    assert.equal(syntax.success, false)
    assert.match(syntax.message, /SyntaxError/u)
    assert.match((await execute('execute_javascript', 'return "z".repeat(100000)')).message, /Output truncated/u)
    await assert.rejects(execute('execute_javascript', ' '.repeat(17000) + 'return 1'), /at most 16384 bytes/)

    const cancellation = new AbortController()
    const stopped = execute('execute_javascript', waitForAbort('Cancelled script'), cancellation.signal)
    void stopped.catch(() => {})
    await waitTitle('Cancelled script started')
    cancellation.abort(new Error('Fixture cancelled the browser call'))
    await assert.rejects(stopped, /Fixture cancelled the browser call/u)
    await waitTitle('Cancelled script aborted')
    assert.equal((await browserPanel('lab-status')).tabId, tabId)

    const revoked = execute('execute_javascript', waitForAbort('Blocked script'))
    void revoked.catch(() => {})
    await waitTitle('Blocked script started')
    await browserPanel('configure', { navigationPolicy: 'block' })
    await assert.rejects(revoked, /permissions blocked JavaScript execution/u)
    await waitTitle('Blocked script aborted')
    await browserPanel('configure', { navigationPolicy: 'ask' })

    const takeover = execute('execute_javascript_page', waitForAbort('Released script'))
    void takeover.catch(() => {})
    await waitTitle('Released script started')
    await browserPanel('lab-stop')
    await assert.rejects(takeover, /exited|disabled|no longer owns/u)
    await waitTitle('Released script aborted')
    assert.equal((await browserPanel('lab-tabs')).activeTabId, userTabId)
  } finally {
    await browser.close()
  }
  const pinned = await launch(true)
  try {
    assert.equal(await pinned.call('lab_claim_tab', { tabId }), tabId)
    await assert.rejects(pinned.call('execute_javascript', { tabId, script: 'return 1' }), /disabled by the host/)
  } finally {
    await pinned.close()
  }
}

async function captureWhenShown(browser, options) {
  const deadline = Date.now() + 5_000
  for (;;) {
    try { return await browser.call('browser_screenshot', options) }
    catch (error) {
      if (!/Show the agent's tab|The visible Browser tab or document changed during capture/.test(error.message)
        || Date.now() >= deadline) throw error
    }
    await delay(80)
  }
}

async function receiveUpload(request, response) {
  const chunks = []
  let size = 0
  for await (const chunk of request) {
    size += chunk.length
    if (size > 8_192) {
      response.writeHead(413).end()
      return
    }
    chunks.push(chunk)
  }
  const body = Buffer.concat(chunks).toString('utf8')
  const received = request.method === 'POST' && request.headers['content-type']?.startsWith('multipart/form-data;')
    && body.includes(`filename="${uploadFilename}"`) && body.includes(uploadContents)
  response.writeHead(received ? 200 : 400, { 'Content-Type': 'text/html; charset=utf-8' })
    .end(received ? '<title>CEF upload receipt</title><h1>Fixture upload verified</h1>' : '<h1>Fixture upload rejected</h1>')
}

async function verifyUpload(child, initial, userTabId) {
  const directory = await mkdtemp(join(tmpdir(), 'hydra-cef-upload-'))
  const fixturePath = join(directory, uploadFilename)
  const tabId = initial.tabId
  const origin = new URL(initial.url).origin
  let wroteFile = false
  try {
    await writeFile(fixturePath, uploadContents, { flag: 'wx' })
    wroteFile = true
    const filePath = await realpath(fixturePath)
    async function bind(state) {
      const index = Number(state.content.match(/^\[(\d+)\]<input type="file">Release attachment<\/input>$/m)?.[1])
      assert.ok(Number.isSafeInteger(index) && index > 0, 'The CEF state did not expose its hidden file input')
      const target = await child.call('get_upload_target', { tabId, index })
      assert.deepEqual({ tabId: target.tabId, origin: target.origin }, { tabId, origin })
      assert.match(target.uploadTicket, /^[1-9]\d*$/)
      return { tabId, index, expectedOrigin: origin, filePath, uploadTicket: target.uploadTicket }
    }

    const first = await bind(initial)
    await assert.rejects(child.call('upload_file', { ...first, uploadTicket: undefined }), /Host-bound/)
    await assert.rejects(child.call('upload_file', { ...first, filePath: join(directory, 'missing.txt') }), /readable regular file/)
    assert.equal((await child.call('click_element', { name: 'Change fixture route' })).success, true)
    const route = `${origin}/fixture-route#section`
    const routed = await readUntil(child, state => state.url === route, 4_000)
    assert.equal(routed.url, route)
    await assert.rejects(child.call('upload_file', first), /tab, document, or file input changed/)

    const beforeReload = await bind(routed)
    assert.equal((await child.call('reload', { tabId })).success, true)
    const reloaded = await readUntil(child, state => state.url === route && state.content?.includes('Fixture route reloaded'), 6_000)
    assert.ok(reloaded.content.includes('Fixture route reloaded') && reloaded.document > routed.document)
    await assert.rejects(child.call('upload_file', beforeReload), /approval expired/)

    const replaced = await bind(reloaded)
    assert.equal((await child.call('click_element', { name: 'Replace the fixture input' })).success, true)
    await assert.rejects(child.call('upload_file', replaced), /file input (?:was replaced|or document changed)/)

    const disabled = await bind(await child.call('get_browser_state', {}))
    assert.equal((await child.call('click_element', { name: 'Toggle fixture input' })).success, true)
    await assert.rejects(child.call('upload_file', disabled), /file input or document changed/)
    assert.equal((await child.call('click_element', { name: 'Toggle fixture input' })).success, true)

    const approved = await bind(await child.call('get_browser_state', {}))
    await assert.rejects(child.call('upload_file', { ...approved, tabId: userTabId }), /tab is unavailable/)
    assert.equal((await child.call('upload_file', approved)).success, true)
    await assert.rejects(child.call('upload_file', approved), /approval expired/)
    const selected = await readUntil(child, state => state.content?.includes(`Selected ${uploadFilename}`), 4_000)
    assert.ok(selected.content.includes(`Selected ${uploadFilename}`))
    assert.equal(selected.tabId, tabId)
    assert.equal(selected.activeTabId, userTabId)

    assert.equal((await child.call('click_element', { name: 'Send the fixture file' })).success, true)
    const receipt = await readUntil(child, state => state.content?.includes('Fixture upload verified'), 6_000)
    assert.equal(receipt.url, `${origin}/upload-received`)
    assert.ok(receipt.content.includes('Fixture upload verified'))
    assert.equal(receipt.activeTabId, userTabId)
  } finally {
    if (wroteFile) await unlink(fixturePath)
    await rmdir(directory)
  }
}

async function verifyDrop(child, initial, userTabId) {
  const tabId = initial.tabId
  const origin = new URL(initial.url).origin
  const directory = await mkdtemp(join(tmpdir(), 'hydra-cef-drop-'))
  const files = []
  try {
    for (const [name, contents] of [['drop-one.txt', 'fixture one'], ['drop-two.txt', 'fixture two']]) {
      const path = join(directory, name)
      await writeFile(path, contents, { flag: 'wx' })
      files.push(await realpath(path))
    }
    function index(state, label = 'CEF drop target') {
      const line = state.content.split('\n').find(line => line.endsWith(` ${label}`) && /^\[\d+\]/.test(line))
      const value = Number(line?.match(/^\[(\d+)\]/)?.[1])
      assert.ok(Number.isSafeInteger(value) && value > 0, `CEF did not include the observed target ${label}`)
      return value
    }
    async function preflight(state) {
      const targetIndex = index(state)
      const approval = await child.call('get_upload_target', { tabId, index: targetIndex, drop: true })
      assert.deepEqual({ tabId: approval.tabId, origin: approval.origin }, { tabId, origin })
      assert.match(approval.uploadTicket, /^[1-9]\d*$/)
      return { tabId, index: targetIndex, expectedOrigin: origin, uploadTicket: approval.uploadTicket, filePaths: files,
        data: { 'text/plain': 'Approved files' } }
    }

    const drag = await child.call('drag_element', { tabId, startIndex: index(initial, 'CEF drag source'), endIndex: index(initial) })
    assert.equal(drag.success, true, drag.message)
    const dragged = await readUntil(child, state => state.content?.includes('Trusted element drag'), 4_000)
    assert.ok(dragged.content.includes('Trusted element drag'), dragged.content)
    assert.equal(dragged.activeTabId, userTabId)

    const text = { tabId, index: index(dragged), filePaths: [], data: { 'text/plain': 'Local MIME fixture' } }
    assert.equal((await child.call('drop', text)).success, true)
    const result = await readUntil(child, state => state.content?.includes('Trusted drop: Local MIME fixture'), 4_000)
    assert.ok(result.content.includes('Trusted drop: Local MIME fixture'))
    assert.equal(result.activeTabId, userTabId)

    const oldRoute = await preflight(result)
    await assert.rejects(child.call('drop', { ...oldRoute, uploadTicket: undefined }), /Host-bound/)
    assert.equal((await child.call('click_element', { name: 'Change fixture route' })).success, true)
    const route = `${origin}/fixture-route#section`
    const moved = await readUntil(child, state => state.url === route, 4_000)
    assert.equal(moved.url, route)
    await assert.rejects(child.call('drop', oldRoute), /tab, document, or file input changed/)

    const replaced = await preflight(moved)
    assert.equal((await child.call('click_element', { name: 'Replace drop fixture target' })).success, true)
    await assert.rejects(child.call('drop', replaced), /gesture target .*replaced|gesture target is stale/)

    const approved = await preflight(await child.call('get_browser_state', {}))
    await assert.rejects(child.call('drop', { ...approved, tabId: userTabId }), /tab is unavailable/)
    await assert.rejects(child.call('upload_file', { ...approved, filePath: files[0] }), /approval expired/)
    assert.equal((await child.call('drop', approved)).success, true)
    await assert.rejects(child.call('drop', approved), /approval expired/)
    const expected = 'Trusted drop: Approved files | drop-one.txt:fixture one | drop-two.txt:fixture two'
    const delivered = await readUntil(child, state => state.content?.includes(expected), 4_000)
    assert.ok(delivered.content.includes(expected), delivered.content)
    assert.equal(delivered.tabId, tabId)
    assert.equal(delivered.activeTabId, userTabId)

    assert.equal((await child.call('click_element', { name: 'Arm drop target replacement' })).success, true)
    const during = await preflight(await child.call('get_browser_state', {}))
    await assert.rejects(child.call('drop', { ...during, data: { 'text/plain': 'Uncommitted drop' } }),
      /gesture target .*replaced|gesture target is stale/)
    const unchanged = await child.call('get_browser_state', {})
    assert.ok(unchanged.content.includes(expected))
    assert.ok(!unchanged.content.includes('Uncommitted drop'))
  } finally {
    for (const path of files) await unlink(path)
    await rmdir(directory)
  }
}

async function verifyFilePicker(child, browserPanel, tabId, userTabId, fixture, received, workerPid) {
  const directory = await mkdtemp(join(tmpdir(), 'hydra-cef-picker-'))
  const folder = join(directory, `${basename(directory)} folder`)
  const driver = join(__dirname, '..', '..', '..', '..', 'packages', 'experimental', 'browser-lab', 'file-picker-smoke.ps1')
  const files = [
    { name: 'picker one.txt', contents: 'first fixture bytes', relativePath: '' },
    { name: 'picker-hai-đúng.txt', contents: 'second fixture bytes', relativePath: '' },
  ]
  const paths = []
  const folderFiles = []
  let folderCreated = false
  const pid = workerPid()
  assert.ok(Number.isSafeInteger(pid) && pid > 0)
  try {
    for (const file of files) {
      const path = join(directory, file.name)
      await writeFile(path, file.contents, { flag: 'wx' })
      paths.push(path)
    }
    await mkdir(folder)
    folderCreated = true
    for (const file of files) {
      const path = join(folder, file.name)
      await writeFile(path, file.contents, { flag: 'wx' })
      folderFiles.push(path)
    }

    await browserPanel('lab-select-tab', { tabId })
    assert.equal((await child.call('click_element', { name: 'Request agent file picker' })).success, true)
    const denied = await readUntil(child, state => state.content?.includes('Agent file picker cancelled'), 3_000)
    assert.ok(denied.content?.includes('Agent file picker cancelled'), 'An owned tab could open a native file picker')
    await browserPanel('lab-select-tab', { tabId: userTabId })

    const drive = (action, args = []) => runFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-File', driver,
      '-BrowserProcessId', String(pid), '-DesktopProcessId', String(process.ppid), '-Action', action, ...args],
    { timeout: 15_000, windowsHide: true })
    for (const [kind, selected] of [['single', paths.slice(0, 1)], ['multiple', paths], ['cancel', []], ['folder', [folder]],
      ['switch', paths.slice(0, 1)], ['stale', paths.slice(0, 1)]]) {
      const page = new URL(`/manual-picker?case=${kind}`, fixture).href
      const opened = await browserPanel('open-url', { url: page })
      assert.deepEqual({ tabId: opened.tabId, success: opened.success }, { tabId: userTabId, success: true })
      const selection = selected.length === 1 ? selected[0] : selected.map(path => `"${path}"`).join(' ')
      try {
        await waitFor(async () => {
          try { await browserPanel('lab-smoke-file-picker', { tabId: userTabId, url: page }); return true }
          catch (error) {
            if (error.message === 'The file picker fixture page is not ready') return false
            throw error
          }
        }, `The ${kind} picker page did not become ready`)
        await waitFor(() => received.has(`press:${kind}`), `The ${kind} picker page did not receive its trusted click`)
        if (kind === 'single') {
          await drive('Inspect')
          const whileOpen = await child.call('get_browser_state', { metadataOnly: true }, AbortSignal.timeout(4_000))
          assert.equal(whileOpen.tabId, tabId)
          assert.equal(whileOpen.activeTabId, userTabId)
        }
        if (kind === 'switch') {
          await drive('Inspect')
          await browserPanel('lab-select-tab', { tabId })
          await browserPanel('lab-select-tab', { tabId: userTabId })
        }
        if (kind === 'stale') {
          await drive('Inspect')
          const next = await browserPanel('open-url', { url: new URL('/other', fixture).href })
          assert.deepEqual({ tabId: next.tabId, success: next.success }, { tabId: userTabId, success: true })
        }
        if (selected.length === 0) await drive('Cancel')
        else await drive(kind === 'folder' ? 'Folder' : 'Open', ['-SelectionBase64', Buffer.from(selection, 'utf8').toString('base64')])
        if (kind === 'folder') {
          await delay(500)
          if (!received.has(kind)) await drive('ConfirmFolder', ['-SelectionBase64', Buffer.from(folder, 'utf8').toString('base64')])
        }
      } catch (error) {
        throw new Error(`${kind}: ${error.stderr?.trim() || error.message}\nPage received the pointer: ${received.has(`press:${kind}`)}`)
      }
      if (kind === 'stale') {
        await delay(250)
        assert.deepEqual(received.get(kind)?.files ?? [], [], 'An expired file picker returned a file to the page')
      } else {
        const result = await waitFor(() => received.get(kind), `The ${kind} picker did not return data to the page`)
        assert.equal(result.event, kind === 'cancel' || kind === 'switch' ? 'cancel' : 'change')
        const expected = kind === 'folder' ? files.map(file => ({ ...file, relativePath: `${basename(folder)}/${file.name}` }))
          : kind === 'switch' ? [] : files.slice(0, selected.length)
        assert.deepEqual(result.files.sort((a, b) => a.name.localeCompare(b.name)),
          expected.sort((a, b) => a.name.localeCompare(b.name)))
      }
      const state = await child.call('get_browser_state', { inventoryOnly: true })
      assert.equal(state.tabId, tabId)
      assert.equal(state.activeTabId, userTabId)
      assert.equal(state.url, fixture)
    }
  } finally {
    for (const path of paths) await unlink(path)
    for (const path of folderFiles) await unlink(path)
    if (folderCreated) await rmdir(folder)
    await rmdir(directory)
  }
}

async function verifyOsDrop(child, browserPanel, tabId, userTabId, fixture, results, workerPid) {
  const directory = await mkdtemp(join(tmpdir(), 'hydra-cef-os-drop-'))
  const driver = join(__dirname, '..', '..', '..', '..', 'packages', 'experimental', 'browser-lab', 'file-drop-smoke.ps1')
  const files = [
    { name: 'drop one.txt', contents: 'first native file' },
    { name: 'drop-hai-đúng.txt', contents: 'second native file' },
  ]
  const paths = []
  const pid = workerPid()
  assert.ok(Number.isSafeInteger(pid) && pid > 0)
  try {
    for (const file of files) {
      const path = join(directory, file.name)
      await writeFile(path, file.contents, { flag: 'wx' })
      paths.push(path)
    }
    const drag = async () => {
      try {
        const result = await runFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-STA', '-File', driver,
          '-BrowserProcessId', String(pid), '-DesktopProcessId', String(process.ppid),
          '-PathsBase64', Buffer.from(paths.join('\n'), 'utf8').toString('base64')], { timeout: 12_000, windowsHide: true })
        return result.stdout.trim()
      } catch (error) {
        throw new Error(error.stderr?.trim() || error.message)
      }
    }
    const accept = async kind => {
      assert.equal(await drag(), 'Copy', `Windows did not drop files on the ${kind} fixture`)
      const result = await waitFor(() => results.get(kind), `The ${kind} fixture did not deliver files to the page`)
      assert.equal(result.type, kind === 'input' ? 'change' : 'drop')
      assert.equal(result.trusted, true)
      const byName = (a, b) => a.name.localeCompare(b.name)
      assert.deepEqual(result.files.toSorted(byName), files.toSorted(byName))
    }

    await browserPanel('lab-select-tab', { tabId })
    await waitFor(async () => (await child.call('get_browser_state', { inventoryOnly: true })).activeTabId === tabId,
      'The assigned tab was not visible before its file-drop check')
    assert.equal(await drag(), 'None', 'The assigned tab accepted an OLE file drop')
    await delay(220)
    assert.equal(results.has('owned'), false, 'The assigned tab received dropped files')

    await browserPanel('lab-select-tab', { tabId: userTabId })
    for (const kind of ['target', 'input']) {
      const page = new URL(`/manual-drop?case=${kind}`, fixture).href
      const opened = await browserPanel('open-url', { url: page })
      assert.deepEqual({ tabId: opened.tabId, success: opened.success }, { tabId: userTabId, success: true })
      await waitFor(async () => {
        const state = await child.call('get_browser_state', { inventoryOnly: true })
        assert.equal(state.activeTabId, userTabId)
        return state.tabs.some(tab => tab.id === userTabId && tab.url === page && tab.status === 'complete')
      }, `The ${kind} fixture did not finish loading`)
      await accept(kind)
      const state = await child.call('get_browser_state', { inventoryOnly: true })
      assert.equal(state.tabId, tabId)
      assert.equal(state.activeTabId, userTabId)
      assert.equal(state.url, fixture)
    }
    assert.equal((await browserPanel('open-url', { url: new URL('/other', fixture).href })).tabId, userTabId)
    await browserPanel('lab-stop')
    await browserPanel('lab-select-tab', { tabId })
    await accept('owned')
    await browserPanel('lab-select-tab', { tabId: userTabId })
  } finally {
    for (const path of paths) await unlink(path)
    await rmdir(directory)
  }
}

function osDropTarget(kind) {
  const attributes = 'id="native-drop" style="position:fixed;left:25%;width:50%;top:66%;height:25%;background:#dbeafe"'
  const target = kind === 'input' ? `<input type="file" multiple ${attributes}>` : `<div ${attributes}>Drop files here</div>`
  return `${target}<script>
    const target = document.querySelector('#native-drop');
    const receive = async (event, source) => {
      const files = await Promise.all([...source].map(async file => ({name:file.name,contents:await file.text()})));
      await fetch('/manual-drop-receipt?case=${kind}', {method:'POST',body:JSON.stringify({type:event.type,trusted:event.isTrusted,files})});
    };
    if (target.type === 'file') target.addEventListener('change', event => receive(event, target.files));
    else {
      target.addEventListener('dragover', event => { event.preventDefault(); event.dataTransfer.dropEffect = 'copy'; });
      target.addEventListener('drop', event => { event.preventDefault(); receive(event, event.dataTransfer.files); });
    }
  </script>`
}

async function verifyForms(child, initial, userTabId) {
  const tabId = initial.tabId
  const call = (method, args) => child.call(method, { tabId, ...args })
  const assertResult = async (method, args, success = true) => {
    const result = await call(method, args)
    assert.equal(result.success, success, JSON.stringify(result))
    return result
  }
  const ref = (state, label) => Number(state.content.split('\n').find(line => line.endsWith(`] ${label}`))?.match(/^\[(\d+)\]/u)?.[1])
  const text = ref(initial, 'Form contact')
  const replaced = ref(initial, 'Replaced field')
  assert.ok(text > 0 && replaced > 0)
  await assertResult('input_text', { index: text, text: 'Mai Hồng Phong' })
  await assertResult('select_option', { name: 'Shipping', text: 'Express' })
  const contact = await child.call('find_element', { text: 'Form contact' })
  const contactRef = /textbox "Form contact"[^\n]*\[ref=(e\d+)\]/u.exec(contact.message)?.[1]
  assert.ok(contactRef, JSON.stringify(contact))
  await assertResult('fill_fields', { fields: [
    { target: '#region', text: 'North' },
    { name: 'Form agreement', text: 'true' },
    { name: 'Ship by air', text: 'true' },
    { name: 'Replaced field', text: 'new control' },
    { target: contactRef, text: '' },
  ] })
  await assertResult('input_text', { name: 'Form contact', text: 'Second value' })
  const receipt = await readUntil(child, state => state.content?.includes('Second value / Express / North / true / true / new control'), 3_000)
  assert.match(receipt.content, /Second value \/ Express \/ North \/ true \/ true \/ new control/)
  assert.match(receipt.content, /Trusted text input confirmed/)
  assert.equal(receipt.activeTabId, userTabId)
  await assert.rejects(call('input_text', { index: replaced, text: 'stale' }), /Observe the field on the current page first/)
  assert.match((await assertResult('input_text', { target: 'input', text: 'ambiguous' }, false)).message, /ambiguous/)
  assert.match((await assertResult('select_option', { target: '#ship', text: 'Unavailable' }, false)).message, /enabled select/)
  assert.match((await assertResult('input_text', { target: '#protected', text: 'ignored' }, false)).message, /disabled or read-only/)
  assert.match((await assertResult('input_text', { target: '#redirect-focus', text: 'Must not run' }, false)).message, /lost focus/)
  assert.match((await child.call('get_browser_state', {})).content, /Second value \/ Express/)
  assert.match((await assertResult('fill_fields', { fields: [
    { index: text, text: 'Partial value' }, { name: 'Ship by air', text: 'false' }, { index: text, text: 'Must not run' },
  ] }, false)).message, /Filled 1 browser field before stopping: Select another radio/)
  const partial = await child.call('get_browser_state', {})
  assert.match(partial.content, /Partial value \/ Express \/ North \/ true \/ true \/ new control/)
  assert.equal(partial.url, initial.url)
  assert.equal(partial.activeTabId, userTabId)

  await assertResult('fill_fields', { fields: [
    { target: '#delivery-date', text: '2026-12-18' },
    { target: '#delivery-notes', text: 'Keep dry\r\nHandle gently' },
  ] })
  assert.match((await child.call('get_browser_state', {})).content, /2026-12-18 \/ Keep dry Handle gently/)
  const interrupted = await assertResult('fill_fields', { fields: [
    { target: '#delivery-alert', text: 'Show alert' }, { name: 'Form contact', text: 'Must not run' },
  ] })
  assert.equal(interrupted.dialogOpen, true)
  const observed = await child.call('lab_observe', { tabId })
  assert.equal(observed.dialog.kind, 'alert')
  await assertResult('handle_dialog', { dialogId: observed.dialog.id, accept: true })
  const resumed = await child.call('get_browser_state', {})
  assert.match(resumed.content, /Partial value \/ Express/)
  assert.doesNotMatch(resumed.content, /Must not run/)
  const currentReplacement = ref(resumed, 'Replaced field')
  assert.ok(currentReplacement > 0 && currentReplacement !== replaced)
  assert.match((await assertResult('fill_fields', { fields: [
    { target: '#region', text: 'South' }, { index: currentReplacement, text: 'Must not run' },
    { index: text, text: 'Must not run' },
  ] }, false)).message, /Filled 1 browser field before stopping: .* (expired|replaced)/)
  assert.match((await child.call('get_browser_state', {})).content, /Partial value \/ Express \/ South \/ true \/ true \/ new control/)
}

function serveFrameForm(kind, request, response, receipts) {
  if (request.method === 'POST' && request.url?.startsWith('/frame/pointer/')) {
    const key = `${kind}:${request.url.substring('/frame/pointer/'.length)}`
    receipts.set(key, (receipts.get(key) ?? 0) + 1)
    response.writeHead(204).end()
    return
  }
  if (request.url === '/frame/receipt' && request.method === 'POST') {
    request.setEncoding('utf8')
    let body = ''
    request.on('data', chunk => { body += chunk; if (body.length > 4096) request.destroy() })
    request.on('end', () => {
      try { receipts.set(kind, JSON.parse(body)); response.writeHead(204).end() }
      catch { response.writeHead(400).end() }
    })
    return
  }
  if (request.url !== '/frame/form') { response.writeHead(404).end(); return }
  response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`<!doctype html><title>Embedded order</title>
    <div id="open-component"></div><div id="closed-component"></div>
    <button id="pointer" class="dual-match">${kind === 'remote' ? 'Remote iframe pointer' : 'Local iframe pointer'}</button>
    <form id="order"><label>${kind === 'remote' ? 'Remote recipient' : 'Local recipient'} <input id="entry" value="Original recipient"></label>
      <label>Parcel <select id="parcel"><option>Small</option><option>Large</option></select></label>
    </form><script>
      const pointer = document.querySelector('#pointer');
      const receipt = (event, type) => {
        if (event.isTrusted) fetch('/frame/pointer/' + type, {method:'POST'});
      };
      pointer.onpointermove = event => receipt(event, 'hover');
      pointer.onclick = event => receipt(event, 'click');
      const form = document.querySelector('#order');
      if (${kind === 'local'}) {
        const host = document.createElement('div');
        document.querySelector('#open-component').attachShadow({ mode: 'open' }).append(host);
        host.attachShadow({ mode: 'open' }).append(pointer, form);
        const duplicate = document.createElement('span');
        duplicate.className = 'dual-match';
        document.body.append(duplicate);
        const closed = document.createElement('button');
        closed.id = 'closed-pointer';
        closed.textContent = 'Closed iframe pointer';
        document.querySelector('#closed-component').attachShadow({ mode: 'closed' }).append(closed);
      }
      form.oninput = event => {
        const value = { recipient: form.querySelector('#entry').value, parcel: form.querySelector('#parcel').value,
          textTrusted: event.target.id === 'entry' ? event.isTrusted : undefined };
        fetch('/frame/receipt', {method:'POST',body:JSON.stringify(value)});
      };
    </script>`)
}

async function verifyFrameForms(child, browserPanel, initial, userTabId, remoteOrigin, receipts, permissions) {
  const tabId = initial.tabId
  const call = (method, args) => child.call(method, { tabId, ...args })
  const gridIndex = Number(/^\[(\d+)\] Scrollable grid$/mu.exec(initial.content)?.[1])
  assert.ok(Number.isSafeInteger(gridIndex), 'The observation did not publish the scroll region')
  assert.equal((await call('scroll', { down: true, pixels: 50, index: gridIndex })).success, true)
  assert.equal((await call('scroll_horizontally', { right: true, pixels: 70, index: gridIndex })).success, true)
  await readUntil(child, state => state.content?.includes('Grid scroll 70,50'), 4_000)
  assert.equal((await call('scroll', { down: true, pixels: 60 })).success, true)
  await readUntil(child, state => state.content?.includes('Viewport scroll 60'), 4_000)
  assert.equal((await call('scroll', { down: false, pixels: 60 })).success, true)
  const pressIndex = Number(/^\[(\d+)\] Standard key target$/mu.exec(initial.content)?.[1])
  assert.ok(Number.isSafeInteger(pressIndex), 'The observation did not publish the key target')
  assert.equal((await call('hover_element', { name: 'Standard key placeholder' })).success, true)
  await readUntil(child, state => state.content?.includes('Hovered by placeholder'), 4_000)
  await assert.rejects(call('hover_element', { name: 'Duplicate placeholder' }), /ambiguous/)
  await assert.rejects(call('click_element', { name: 'duplicate-control-id' }), /ambiguous/)
  assert.equal((await call('click_element', { index: pressIndex })).success, true)
  const inputPage = await call('lab_observe', {})
  const keyNode = inputPage.nodes.find(node => node.role?.value === 'textbox' && node.name?.value === 'Standard key target')?.backendDOMNodeId
  assert.ok(Number.isSafeInteger(keyNode), 'The scoped observation did not publish the key target')
  const keyTarget = { document: inputPage.document, node: keyNode }
  await assert.rejects(call('lab_act', { ...keyTarget, document: inputPage.document + 1, action: 'press', value: 'Enter' }),
    /reference expired/i)
  assert.deepEqual(await call('lab_act', { ...keyTarget, action: 'type', value: 'Scoped keyboard fixture' }),
    { success: true, message: 'Typed into the Browser control.' })
  await readUntil(child, state => state.content?.includes('Scoped keyboard fixture'), 4_000)
  assert.deepEqual(await call('lab_act', { ...keyTarget, action: 'press', value: 'Enter' }),
    { success: true, message: 'Pressed the Browser key.' })
  assert.ok((await readUntil(child, state => state.content?.includes('Standard key received'), 4_000)).content?.includes('Standard key received'))
  assert.equal((await call('press', { key: 'ControlOrMeta+a' })).success, true)
  assert.equal((await call('press', { key: 'Shift+z' })).success, true)
  assert.ok((await readUntil(child, state => state.content?.includes('Standard key replaced text'), 4_000)).content?.includes('Standard key replaced text'))
  for (const [input, key, code, location, controlDown = false] of [
    ['num0', '0', 'Numpad0', 3], ['NUM7', '7', 'Numpad7', 3], ['numdec', '.', 'NumpadDecimal', 3],
    ['numadd', '+', 'NumpadAdd', 3], ['numsub', '-', 'NumpadSubtract', 3], ['nummult', '*', 'NumpadMultiply', 3],
    ['numdiv', '/', 'NumpadDivide', 3], ['Plus', '+', 'Equal', 0], ['capslock', 'CapsLock', 'CapsLock', 0],
    ['NumLock', 'NumLock', 'NumLock', 0], ['ScrollLock', 'ScrollLock', 'ScrollLock', 0],
    ['PrintScreen', 'PrintScreen', 'PrintScreen', 0], ['VolumeMute', 'AudioVolumeMute', 'AudioVolumeMute', 0],
    ['VolumeDown', 'AudioVolumeDown', 'AudioVolumeDown', 0], ['VolumeUp', 'AudioVolumeUp', 'AudioVolumeUp', 0],
    ['MediaNextTrack', 'MediaTrackNext', 'MediaTrackNext', 0], ['MediaPreviousTrack', 'MediaTrackPrevious', 'MediaTrackPrevious', 0],
    ['MediaStop', 'MediaStop', 'MediaStop', 0], ['MediaPlayPause', 'MediaPlayPause', 'MediaPlayPause', 0],
    ['AltGr', 'AltGraph', 'AltRight', 2], ['CmdOrCtrl', 'Control', 'ControlLeft', 1, true], ['f24', 'F24', 'F24', 0],
  ]) {
    assert.equal((await call('press', { key: input })).success, true, input)
    const expected = `Trusted keys ${key} ${code} ${location} control ${controlDown} to false`
    const result = await readUntil(child, state => state.content?.includes(expected), 4_000)
    assert.ok(result.content?.includes(expected), `Missing ${expected} on ${input}: ${result.content?.match(/Trusted keys[^\n]*/u)?.[0]}`)
    assert.equal(result.tabId, tabId)
    assert.equal(result.activeTabId, userTabId)
  }
  const inserted = await readUntil(child, state => state.content?.includes('Trusted keypad text received'), 4_000)
  assert.ok(inserted.content?.includes('Trusted keypad text received'))
  await assert.rejects(call('press', { key: 'Ctrl+Ctrl+z' }), /duplicate browser keyboard modifier/i)
  await assert.rejects(call('press', { key: 'num11' }), /requested key is unavailable/i)
  await assert.rejects(call('click_element', { index: 2_147_483_647 }), /observe the gesture targets/i)
  assert.equal((await call('click_element', { name: 'Start standard wait' })).success, true)
  assert.equal((await call('wait_for', { seconds: 2, text: 'Late Browser fixture', textGone: 'Pending wait marker' })).success, true)
  assert.deepEqual(await call('wait_for', { seconds: 0.2, text: 'Never appears' }), {
    success: false, message: 'Timed out waiting for the requested text condition.',
  })
  const started = performance.now()
  assert.equal((await call('wait_for', { seconds: 1 })).success, true)
  assert.ok(performance.now() - started >= 900, 'The timed Browser wait replied before its deadline')

  const localFrame = '#local-component > iframe#local-frame'
  const localPointer = `${localFrame} >> #open-component #pointer:text-matches("^local iframe pointer$", "i")`
  assert.equal((await call('hover_element', { target: localPointer })).success, true)
  await waitFor(() => receipts.get('local:hover'), 'The same-origin iframe did not receive a trusted hover')
  assert.equal((await call('click_element', { target: localPointer })).success, true)
  await waitFor(() => receipts.get('local:click'), 'The same-origin iframe did not receive a trusted click')
  await assert.rejects(call('hover_element', { target: 'iframe >> #pointer' }), /one visible iframe/)
  await assert.rejects(call('click_element', { target: '#local-frame >> button, input' }), /one live control/)
  await assert.rejects(call('click_element', { target: '#local-frame >> .dual-match' }), /one live control/)
  await assert.rejects(call('click_element', { target: '#local-frame >> #closed-pointer' }), /one live control/)
  const ambiguousShadow = await call('input_text', { target: '#local-frame >> .dual-match', text: 'unexpected edit' })
  assert.equal(ambiguousShadow.success, false)
  assert.match(ambiguousShadow.message, /selector is ambiguous/)
  const localSnapshot = await call('get_browser_state', { snapshot: { target: localPointer } })
  assert.match(localSnapshot.content, /Local iframe pointer/u)
  assert.doesNotMatch(localSnapshot.content, /Closed iframe pointer/u)
  const inputTarget = `${localFrame} >> #open-component #order > label:text-matches("^Local recipient[ ]*$") > #entry`
  const local = await call('input_text', { target: inputTarget, text: 'Đơn nội bộ' })
  assert.equal(local.success, true, JSON.stringify(local))
  assert.deepEqual(await waitFor(() => receipts.get('local'), 'The local iframe did not receive text'),
    { recipient: 'Đơn nội bộ', parcel: 'Small', textTrusted: true })
  const selection = await call('select_text', { target: inputTarget })
  assert.equal(selection.selectedText, 'Đơn nội bộ')
  assert.equal((await call('select_option', { target: `${localFrame} >> #open-component #order #parcel`, text: 'Large' })).success, true)
  await waitFor(() => receipts.get('local')?.parcel === 'Large', 'The select in the open Shadow DOM did not change')
  assert.equal((await call('input_text', { target: inputTarget, text: 'Đơn nội bộ đã chọn' })).success, true)
  await waitFor(() => receipts.get('local')?.recipient === 'Đơn nội bộ đã chọn', 'The second Shadow DOM edit did not arrive')
  assert.equal(permissions.length, 0, 'The same-origin iframe prompted for permission')

  const ambiguous = await call('input_text', { target: 'iframe >> #entry', text: 'wrong frame' })
  assert.deepEqual(ambiguous, { success: false, message: 'Expected one visible iframe for each frame selector' })
  const fields = [{ target: '#outer-frame >> #remote-frame >> #entry', text: 'Cross-site order' },
    { target: '#outer-frame >> #remote-frame >> #parcel', text: 'Large' }]
  const requested = (action, index) => Promise.race([
    waitFor(() => permissions[index], 'The cross-site iframe did not request approval'),
    action.then(result => { throw new Error(`The iframe action ended before approval: ${JSON.stringify(result)}`) }),
  ])
  let action = call('fill_fields', { fields })
  const denied = await requested(action, 0)
  assert.equal(denied.request.origin, remoteOrigin)
  denied.decide.resolve(undefined)
  const refusal = await action
  assert.equal(refusal.success, false, JSON.stringify(refusal))
  assert.match(refusal.message, /blocked by Browser permissions/)
  assert.equal(receipts.has('remote'), false)

  action = call('fill_fields', { fields })
  const accepted = await requested(action, 1)
  assert.equal(accepted.request.origin, remoteOrigin)
  accepted.decide.resolve('once')
  const submitted = await action
  assert.equal(submitted.success, true, JSON.stringify(submitted))
  assert.equal(permissions.length, 2, 'A second field in the approved iframe prompted again')
  const delivered = await waitFor(() => {
    const receipt = receipts.get('remote')
    return receipt?.parcel === 'Large' ? receipt : undefined
  }, 'The cross-site iframe did not receive both fields')
  assert.deepEqual(delivered, { recipient: 'Cross-site order', parcel: 'Large' })
  assert.deepEqual(receipts.get('local'), { recipient: 'Đơn nội bộ đã chọn', parcel: 'Large', textTrusted: true })
  const inventory = await child.call('get_browser_state', { inventoryOnly: true })
  assert.equal(inventory.tabId, tabId)
  assert.equal(inventory.activeTabId, userTabId)
  assert.equal(inventory.url, initial.url)

  const remotePointer = '#outer-frame >> #remote-frame >> #pointer'
  const click = call('click_element', { target: remotePointer })
  const failedClick = assert.rejects(click, /blocked by Browser permissions/)
  const deniedClick = await requested(click, 2)
  assert.equal(deniedClick.request.origin, remoteOrigin)
  deniedClick.decide.resolve(undefined)
  await failedClick
  assert.equal(receipts.has('remote:click'), false)
  action = call('click_element', { target: remotePointer })
  const approvedClick = await requested(action, 3)
  assert.equal(approvedClick.request.origin, remoteOrigin)
  approvedClick.decide.resolve('once')
  assert.equal((await action).success, true)
  await waitFor(() => receipts.get('remote:click'), 'The nested cross-site iframe did not receive a trusted click')
  assert.equal((await child.call('get_browser_state', { inventoryOnly: true })).activeTabId, userTabId)

  const forbiddenEdit = [{ target: '#outer-frame >> #remote-frame >> #entry', text: 'Unapproved edit' }]
  action = call('fill_fields', { fields: forbiddenEdit })
  const blocked = await requested(action, 4)
  await browserPanel('set-site', { origin: remoteOrigin, access: 'block', media: 'block' })
  await waitFor(() => blocked.signal.aborted, 'The site block did not cancel the iframe approval')
  blocked.decide.resolve('once')
  assert.equal((await action).success, false)
  assert.equal((await call('fill_fields', { fields: forbiddenEdit })).success, false)
  assert.equal(permissions.length, 5)
  await browserPanel('remove-site', { origin: remoteOrigin })

  action = call('fill_fields', { fields: [{ target: '#replaceable-frame >> #remote-frame >> #entry', text: 'Edit after removal' }] })
  const stale = await requested(action, 5)
  assert.equal((await call('click_element', { name: 'Remove test iframe' })).success, true)
  stale.decide.resolve('once')
  assert.equal((await action).success, false, 'The old iframe accepted an edit after removal')

  const inspectionOffset = permissions.length
  const inspected = await verifyInspections(call, child, browserPanel, remoteOrigin, receipts,
    (action, index) => requested(action, inspectionOffset + index))
  assert.equal(permissions.length, inspectionOffset + 3, 'An automatic snapshot requested iframe approval')

  action = call('fill_fields', { fields: forbiddenEdit })
  const stopped = await requested(action, inspectionOffset + 3)
  const cancelledWait = assert.rejects(call('wait_for', { seconds: 9 }), /closed|cancel|disconnect|embedded browser exited|no longer owns/i)
  const cancelledScopedWait = assert.rejects(call('lab_wait_for', { seconds: 9, text: 'Unreachable wait fixture text' }),
    /closed|cancel|disconnect|embedded browser exited|no longer owns/i)
  assert.equal((await call('get_browser_state', { metadataOnly: true })).tabId, tabId)
  await browserPanel('lab-stop')
  await waitFor(() => stopped.signal.aborted, 'Takeover did not cancel the iframe approval')
  stopped.decide.resolve('once')
  await assert.rejects(action, /closed|cancel|disconnect|embedded browser exited/i)
  await Promise.all([cancelledWait, cancelledScopedWait])
  assert.equal((await browserPanel('lab-status')).running, false)
  assert.deepEqual(receipts.get('remote'), inspected)
}

async function verifyInspections(run, child, browserPanel, remoteOrigin, receipts, requested) {
  const call = async (method, args) => {
    try { return await run(method, args) }
    catch (error) { throw new Error(`${method} ${JSON.stringify(args)}: ${error.message}`) }
  }
  await verifyCoordinateInput(call, child)
  const scoped = await call('get_browser_state', { snapshot: { target: '#fixture-scroll', depth: 0, boxes: true } })
  assert.match(scoped.content, /^- region "Scrollable grid".*\[ref=e\d+\].*\[box=-?\d+,-?\d+,[1-9]\d*,[1-9]\d*\]$/u)
  await assert.rejects(call('get_browser_state', { snapshot: { depth: -1 } }), /depth/)
  const tree = await call('get_browser_state', { snapshot: {} })
  assert.match(tree.content, /searchbox .*\[redacted\]/u)
  assert.doesNotMatch(tree.content, /masked-cef-fixture-value|\[ref=e999\]/u)
  assert.ok(tree.content.includes(`(${remoteOrigin})`), 'The iframe boundary lost its source origin')
  assert.ok(tree.content.includes('Local iframe pointer'))
  assert.ok(tree.content.includes('Inline frame control'))
  assert.ok(!tree.content.includes('Remote iframe pointer'), 'An automatic snapshot read an unapproved iframe')
  assert.ok(!tree.content.includes('Opaque frame control'), 'An opaque-origin document appeared in the snapshot')
  await assert.rejects(call('get_browser_state', { snapshot: { target: '#opaque-view >> button' } }), /non-opaque|isolated world/)

  const precise = await call('find_element', { regex: '/button "Snapshot save"/i' })
  const button = /button "Snapshot save"[^\n]*\[ref=(e\d+)\]/u.exec(precise.message)?.[1]
  assert.ok(button, JSON.stringify(precise))
  assert.doesNotMatch(precise.message, /Snapshot group|Unrelated snapshot sibling/u)
  assert.equal((await call('click_element', { target: button })).success, true)
  await readUntil(child, state => state.content?.includes('Snapshot action received'), 4_000)
  const expression = await call('find_element', { regex: '/(?<=button ")Snapshot (copy) \\1(?=")/iu' })
  assert.match(expression.message, /button "Snapshot copy copy".*\[ref=e\d+\]/u)
  assert.doesNotMatch(expression.message, /Snapshot copy once/u)
  assert.equal((await call('find_element', { text: 'masked-cef-fixture-value' })).success, false)
  await assert.rejects(call('find_element', { regex: '[' }), /regular expression/)

  const inline = await call('find_element', { text: 'Inline frame control' })
  const inlineRef = /button "Inline frame control"[^\n]*\[ref=(f\d+e\d+)\]/u.exec(inline.message)?.[1]
  assert.ok(inlineRef, JSON.stringify(inline))
  assert.match(inline.message, /iframe "Fixture srcdoc"/u)
  assert.equal((await call('click_element', { target: inlineRef })).success, true)
  await waitFor(() => receipts.get('local:inline'), 'The issued srcdoc ref did not receive a trusted click')
  assert.equal((await call('click_element', { name: 'Replace inline iframe' })).success, true)
  await readUntil(child, state => state.settled && state.content?.includes('Replace inline iframe'), 4_000)
  await assert.rejects(call('click_element', { target: inlineRef }), /expired/)

  const remoteQuery = await call('find_element', { text: 'Remote iframe pointer' })
  assert.equal(remoteQuery.success, false)
  assert.match(remoteQuery.message, /iframe contents were unavailable/u)
  const target = '#outer-frame >> #remote-frame >> #pointer'
  const denied = call('get_browser_state', { snapshot: { target, depth: 0, boxes: true } })
  const refuses = assert.rejects(denied, /blocked by Browser permissions/)
  const permission = await requested(denied, 0)
  assert.equal(permission.request.origin, remoteOrigin)
  permission.decide.resolve(undefined)
  await refuses

  await browserPanel('set-site', { origin: remoteOrigin, access: 'allow', media: 'block' })
  const found = await call('find_element', { text: 'Remote recipient' })
  const fieldRef = /textbox "Remote recipient"[^\n]*\[ref=(f\d+e\d+)\]/u.exec(found.message)?.[1]
  assert.ok(fieldRef, JSON.stringify(found))
  assert.ok(found.message.includes(`(${remoteOrigin})`))
  assert.equal((await call('input_text', { target: fieldRef, text: 'From issued frame ref' })).success, true)
  const updated = await waitFor(() => {
    const receipt = receipts.get('remote')
    return receipt?.recipient === 'From issued frame ref' ? receipt : undefined
  }, 'The issued iframe field ref did not receive text')
  assert.deepEqual(updated, { recipient: 'From issued frame ref', parcel: 'Large', textTrusted: true })
  assert.equal((await call('select_text', { target: fieldRef })).selectedText, 'From issued frame ref')
  assert.equal((await call('hover_element', { target })).success, true)
  const cross = await call('get_browser_state', { snapshot: { target, depth: 0, boxes: true } })
  assert.match(cross.content, /^- button "Remote iframe pointer".*\[ref=f\d+e\d+\].*\[box=-?\d+,-?\d+,[1-9]\d*,[1-9]\d*\]$/u)
  const outer = await call('get_browser_state', { snapshot: { target: '#outer-frame', depth: 0, boxes: true } })
  await browserPanel('remove-site', { origin: remoteOrigin })
  const crossBox = readBox(cross.content, target)
  const coordinate = { x: crossBox.x + crossBox.width / 2, y: crossBox.y + crossBox.height / 2 }
  const outerBox = readBox(outer.content, '#outer-frame')
  await assert.rejects(call('select_text', { startX: outerBox.x + 5, startY: coordinate.y,
    endX: coordinate.x, endY: coordinate.y }), /another iframe|same Browser document/)
  const initialClicks = receipts.get('remote:click')
  const blockedClick = call('click_at', coordinate)
  const rejected = assert.rejects(blockedClick, /blocked by Browser permissions/)
  const blocked = await requested(blockedClick, 1)
  assert.equal(blocked.request.origin, remoteOrigin)
  blocked.decide.resolve(undefined)
  await rejected
  assert.equal(receipts.get('remote:click'), initialClicks)
  const allowedClick = call('click_at', coordinate)
  const approved = await requested(allowedClick, 2)
  assert.equal(approved.request.origin, remoteOrigin)
  approved.decide.resolve('once')
  assert.equal((await allowedClick).success, true)
  await waitFor(() => receipts.get('remote:click') > initialClicks, 'The approved iframe coordinate did not receive a trusted click')
  return updated
}

function readBox(content, target) {
  const match = /\[box=(-?\d+),(-?\d+),([1-9]\d*),([1-9]\d*)\]/u.exec(content)
  assert.ok(match, `No viewport box for ${target}: ${content}`)
  const [, x, y, width, height] = match.map(Number)
  return { x, y, width, height }
}

async function verifyCoordinateInput(call, child) {
  const box = async target => {
    assert.equal((await call('hover_element', { target })).success, true)
    const state = await call('get_browser_state', { snapshot: { target, depth: 0, boxes: true } })
    return readBox(state.content, target)
  }
  const target = await box('#coordinate-fixture')
  const center = { x: target.x + target.width / 2, y: target.y + target.height / 2 }
  for (const [args, text] of [ [{ button: 'right' }, 'Trusted right click'], [{ button: 'middle' }, 'Trusted middle click'],
    [{ clickCount: 2 }, 'Trusted double click'] ]) {
    assert.equal((await call('click_at', { ...center, ...args })).success, true)
    await readUntil(child, state => state.content?.includes(text), 4_000)
  }
  await assert.rejects(call('click_at', { ...center, x: -1 }), /non-negative/)
  await assert.rejects(call('click_at', { ...center, clickCount: 4 }), /count/)
  await assert.rejects(call('click_at', { x: 100_000, y: 100_000 }), /outside the viewport/)

  const text = 'ALPHA BETA GAMMA'
  const selected = await call('select_text', { target: '#selection-line' })
  assert.equal(selected.success, true, JSON.stringify(selected))
  assert.equal(selected.selectedText, text)
  const line = await box('#selection-line')
  const y = line.y + line.height / 2
  const betaStart = line.x + line.width * 6.15 / text.length
  const betaEnd = line.x + line.width * 10.15 / text.length
  const range = await call('select_text', { startX: betaStart, startY: y, endX: betaEnd, endY: y })
  assert.equal(range.selectedText, 'BETA', JSON.stringify(range))
  const reverse = await call('select_text', { start_x: betaEnd, start_y: y, end_x: betaStart, end_y: y })
  assert.equal(reverse.selectedText, 'BETA', JSON.stringify(reverse))
  const input = await box('#selection-input')
  const inputY = input.y + input.height / 2
  const inputRange = await call('select_text', { startX: input.x + 2, startY: inputY, endX: input.x + input.width - 2, endY: inputY })
  assert.equal(inputRange.selectedText, text, JSON.stringify(inputRange))
  assert.equal((await call('select_text', { name: 'Selection field' })).selectedText, text)
  const secret = await call('select_text', { target: '#selection-secret' })
  assert.equal(secret.success, false)
  assert.equal(secret.selectedText, '')
  assert.doesNotMatch(JSON.stringify(secret), /masked-cef-fixture-value/u)
  await assert.rejects(call('select_text', { startX: betaStart, startY: y }), /four finite/)
}

async function verifyDiagnostics(child, browserPanel, tabId, userTabId, launch) {
  const list = args => child.call('network_requests', { tabId, ...args })
  const logs = level => child.call('console_messages', { tabId, level })
  const requestIndex = (message, path, status) => {
    const line = message.split('\n').find(line => line.includes(path) && line.endsWith(` ${status}`))
    return line === undefined ? undefined : Number(/^\[(\d+)\]/u.exec(line)?.[1])
  }

  assert.equal((await logs('debug')).message, 'No retained console messages.')
  assert.equal((await child.call('click_element', { name: 'Emit Browser diagnostics' })).success, true)
  const completed = await readUntil(child, state => state.content?.includes('Diagnostics delivered'), 5_000)
  assert.ok(completed.content?.includes('Diagnostics delivered'))
  assert.equal(completed.tabId, tabId)
  assert.equal(completed.activeTabId, userTabId)
  const initialViewport = /Browser viewport \d+ by \d+/u.exec(completed.content)?.[0]
  assert.ok(initialViewport, 'The fixture did not report its original viewport')
  const errors = (await logs('error')).message
  assert.match(errors, /\[error\] CEF fixture error/)
  assert.doesNotMatch(errors, /fixture (warning|debug)|unowned console|user tab console/)
  const allLogs = (await logs('debug')).message
  assert.match(allLogs, /CEF fixture warning/)
  assert.match(allLogs, /CEF fixture debug/)
  assert.doesNotMatch(allLogs, /unowned console|user tab console/)

  const normal = await waitFor(async () => {
    const { message } = await list({})
    return requestIndex(message, '/api/echo', 201) && requestIndex(message, '/broken.svg', 404)
      && requestIndex(message, '/regex-work/', 204) && message
  }, 'CEF diagnostics did not capture the fetch and failed static request')
  const echo = requestIndex(normal, '/api/echo', 201)
  const redirect = requestIndex(normal, '/diagnostic-redirect', 307)
  const final = requestIndex(normal, '/api/final', 200)
  assert.ok(Number.isSafeInteger(echo) && Number.isSafeInteger(redirect) && Number.isSafeInteger(final))
  assert.notEqual(redirect, final)
  assert.doesNotMatch(normal, /\/asset\.svg|user-tab-data|unowned-data/)
  const all = (await list({ includeStatic: true })).message
  assert.ok(requestIndex(all, '/asset.svg', 200))
  const filtered = (await list({ filter: '/API\\/ECHO/i' })).message
  assert.equal(requestIndex(filtered, '/api/echo', 201), echo)
  assert.equal(filtered.split('\n').length, 1)
  const lookaround = (await list({ filter: '/(?<=\\/api\\/)echo(?=$)/' })).message
  assert.equal(lookaround, filtered)
  await assert.rejects(list({ filter: '[' }), /regular expression/)
  await assert.rejects(child.call('network_requests', { tabId: userTabId }), /tab is unavailable/)
  assert.ok(requestIndex(normal, '/regex-work/', 204), 'The slow-match fixture is missing from diagnostics')
  const slowRegex = '/(a+)+$/'
  const overrun = list({ filter: slowRegex })
  const deadline = assert.rejects(overrun, /regular expression evaluation timed out/)
  const responded = await Promise.race([
    browserPanel('lab-status').then(status => status.running),
    deadline.then(() => false),
  ])
  assert.equal(responded, true, 'The browser panel stalled during regular expression evaluation')
  await deadline
  assert.equal((await list({ filter: '/(?<=\\/api\\/)echo$/' })).message, filtered)

  const part = async (index, part) => {
    const result = await child.call('network_request', { tabId, index, part })
    assert.equal(result.success, true, result.message)
    return JSON.parse(result.message)
  }
  const requestHeaders = await part(echo, 'request-headers')
  const responseHeaders = await part(echo, 'response-headers')
  const header = (headers, name) => Object.entries(headers).find(([key]) => key.toLowerCase() === name)?.[1]
  assert.equal(header(requestHeaders, 'x-fixture-request'), 'CEF fixture header')
  assert.equal(header(requestHeaders, 'authorization'), '[redacted]')
  assert.equal(header(responseHeaders, 'x-fixture-response'), 'CEF fixture response')
  assert.doesNotMatch(JSON.stringify(responseHeaders), /internal-cookie-value/)
  assert.equal(await part(echo, 'request-body'), 'CEF fixture POST body')
  assert.equal(Object.hasOwn((await part(echo)).request, 'postData'), false)
  assert.deepEqual(await part(echo, 'response-body'), { body: 'CEF fixture response body', base64Encoded: false })
  assert.deepEqual(await part(final, 'response-body'), { body: 'CEF fixture redirect body', base64Encoded: false })
  assert.equal((await child.call('network_request', { index: redirect, part: 'response-body' })).success, false)

  assert.equal((await child.call('resize', { tabId, width: 450, height: 410 })).success, true)
  const resized = await readUntil(child, state => state.content?.includes('Browser viewport 450 by 410'), 5_000)
  assert.ok(resized.content?.includes('Browser viewport 450 by 410'))
  assert.equal(resized.tabId, tabId)
  assert.equal(resized.activeTabId, userTabId)
  await assert.rejects(child.call('resize', { tabId, width: 0, height: 410 }), /dimensions must be integers/)

  const pendingRegex = assert.rejects(list({ filter: slowRegex }), /closed|cancel|disconnect|embedded browser exited|no longer owns/i)
  await Promise.all([pendingRegex, browserPanel('lab-stop')])
  await child.close()
  const successor = await launch()
  try {
    assert.equal(await successor.call('lab_claim_tab', { tabId }), tabId)
    const restored = await readUntil(successor, state => state.content?.includes(initialViewport), 5_000)
    assert.ok(restored.content?.includes(initialViewport))
    assert.equal(restored.tabId, tabId)
    assert.equal(restored.activeTabId, userTabId)
    assert.equal((await successor.call('network_request', { index: echo })).success, false)
    assert.equal((await successor.call('console_messages', { level: 'debug' })).message, 'No retained console messages.')
  } finally {
    await successor.close()
  }
}

async function verifyCdp(child, tabId, userTabId) {
  const configure = fullCdpAccess => child.call('configure_browser', { fullCdpAccessAllowed: true, fullCdpAccess })
  assert.equal((await configure(true)).fullCdpAccessAllowed, true)
  try {
    const target = await child.call('get_cdp_target', { tabId })
    assert.equal(target.tabId, tabId)
    await assert.rejects(child.call('get_cdp_target', { tabId: userTabId }), /tab is unavailable/u)
    const scope = { tabId, expectedOrigin: target.origin, cdpScope: target.cdpScope }
    const command = (method, params = {}) => child.call('cdp_command', { ...scope, method, params })
    await assert.rejects(command('Browser.getVersion'), /outside the assigned page/u)
    await assert.rejects(command('Network.getAllCookies'), /outside the assigned page/u)
    await command('Runtime.enable')
    assert.equal((await command('Runtime.evaluate', { expression: 'location.origin', returnByValue: true })).result.value, target.origin)
    const events = await child.call('cdp_read_events', { ...scope, afterSequence: 0, limit: 10, method: 'Runtime.executionContextCreated' })
    assert.ok(events.events.some(event => event.params.context.origin === target.origin))
    await configure(false)
    await assert.rejects(command('Runtime.evaluate', { expression: 'location.origin' }), /disabled by settings/u)
    await configure(true)
    assert.notEqual((await child.call('get_cdp_target', { tabId })).cdpScope, target.cdpScope)
    await assert.rejects(command('Runtime.evaluate', { expression: 'location.origin' }), /approved CDP tab or document changed/u)
  } finally {
    await configure(false)
  }
}

async function verifyNavigation(child, browserPanel, tabId, userTabId, fixture, remote, final, received, permissions) {
  const inventory = () => child.call('get_browser_state', { inventoryOnly: true })
  async function expectPermission(action, origin = remote) {
    const index = permissions.length
    const result = action()
    void result.catch(() => {})
    const permission = await waitFor(() => permissions[index], `Missing navigation permission for ${origin}`)
    assert.deepEqual(permission.request, { kind: 'navigation', origin })
    return { ...permission, result }
  }
  async function expectTab(url, id = tabId) {
    return await waitFor(async () => {
      const state = await inventory()
      assert.equal(state.tabId, tabId)
      assert.equal(state.activeTabId, userTabId)
      return state.tabs.find(tab => (id === 0 || tab.id === id) && tab.url === url && tab.status === 'complete')
    }, `Browser tab did not load ${url}`)
  }
  const click = name => child.call('click_element', { name })
  const navigate = (url, navigationApproved = false) => child.call('navigate', { url, navigationApproved })

  const declined = await expectPermission(() => click('Decline cross-origin page'))
  assert.equal((await declined.result).success, true)
  assert.equal(received.length, 0)
  declined.decide.resolve(undefined)
  await expectTab(fixture)

  const popup = await expectPermission(() => click('Open cross-origin popup'))
  assert.equal((await popup.result).success, true)
  assert.equal((await inventory()).tabs.length, 2)
  popup.decide.resolve('once')
  const opened = await expectTab(`${remote}/popup`, 0)
  assert.ok(opened.id !== tabId && opened.id !== userTabId)
  assert.equal(opened.active, false)
  await expectTab(fixture)

  const post = await expectPermission(() => click('Submit cross-origin form'))
  assert.equal((await post.result).success, true)
  assert.equal(received.some(request => request.path === '/form'), false)
  post.decide.resolve('once')
  await expectTab(`${remote}/form`)
  assert.deepEqual(received.find(request => request.path === '/form'), { method: 'POST', path: '/form', body: 'fixture=preserved' })

  const permissionCount = permissions.length
  assert.equal((await navigate(fixture, true)).success, true)
  assert.equal(permissions.length, permissionCount)

  const redirect = await expectPermission(() => navigate(new URL('/redirect-cross-origin', fixture).href))
  const finalPermission = await expectPermission(async () => redirect.decide.resolve('once'), final)
  assert.equal(received.some(request => request.path === '/final'), false)
  finalPermission.decide.resolve('once')
  assert.equal((await redirect.result).url, `${final}/final`)
  await expectTab(`${final}/final`)
  await waitFor(async () => (await child.call('network_requests', { filter: '/final$/' })).message.includes(`${final}/final 200`),
    'CEF diagnostics lost the final response after cross-origin navigation')
  assert.equal((await navigate(fixture, true)).success, true)

  const refusedBack = await expectPermission(() => child.call('back', {}), final)
  refusedBack.decide.resolve(undefined)
  await assert.rejects(refusedBack.result, /History navigation was blocked/)
  await expectTab(fixture)
  const allowedBack = await expectPermission(() => child.call('back', {}), final)
  allowedBack.decide.resolve('once')
  assert.equal((await allowedBack.result).url, `${final}/final`)
  await expectTab(`${final}/final`)
  const allowedForward = await expectPermission(() => child.call('forward', {}), new URL(fixture).origin)
  allowedForward.decide.resolve('once')
  assert.equal((await allowedForward.result).url, fixture)
  await expectTab(fixture)

  const blocked = await expectPermission(() => navigate(`${remote}/blocked`))
  await browserPanel('set-site', { origin: remote, access: 'block', media: 'block' })
  await waitFor(() => blocked.signal.aborted, 'The site block did not cancel the pending navigation approval')
  blocked.decide.resolve('once')
  await assert.rejects(blocked.result, /blocked by Browser permissions/)
  await assert.rejects(navigate(`${remote}/blocked`, true), /blocked by Browser permissions/)
  await browserPanel('remove-site', { origin: remote })
  await expectTab(fixture)

  const changed = await expectPermission(() => click('Open popup before page changes'))
  assert.equal((await changed.result).success, true)
  assert.equal((await click('Change fixture route')).success, true)
  await waitFor(() => changed.signal.aborted, 'The page change did not cancel popup approval')
  changed.decide.resolve('once')

  const stopped = await expectPermission(() => click('Open popup before takeover'))
  assert.equal((await stopped.result).success, true)
  await browserPanel('lab-stop')
  await waitFor(() => stopped.signal.aborted, 'Takeover did not cancel popup approval')
  stopped.decide.resolve('once')
  assert.equal((await browserPanel('lab-status')).running, false)
  await delay(250)
  assert.deepEqual([...new Set(received.map(request => request.path))], ['/popup', '/form', '/redirect', '/final'])
}

async function verifyDownload(child, browserPanel, url, directory, permissions, userTabId) {
  const original = join(directory, downloadFilename)
  await writeFile(original, 'existing user file', { flag: 'wx' })
  const origin = new URL(url).origin
  async function click(label, filename = downloadFilename) {
    const index = permissions.length
    const result = await child.call('click_element', { name: label })
    assert.equal(result.success, true, `${label}: ${result.message}`)
    const permission = await waitFor(() => permissions[index], `No Host download approval for ${label}`)
    assert.deepEqual(permission.request, { kind: 'download', origin, filename })
    return permission
  }
  function record(name, state) {
    return waitFor(async () => (await browserPanel('downloads')).find(entry => entry.url.endsWith(`?case=${name}`) && entry.state === state),
      `The ${name} download did not become ${state}`)
  }
  function generatedRecord(filename, state) {
    return waitFor(async () => (await browserPanel('downloads')).find(entry => entry.filename === filename && entry.state === state),
      `The ${filename} download did not become ${state}`)
  }

  const refused = await click('Request declined download')
  assert.deepEqual(await readdir(directory), [downloadFilename])
  refused.decide.resolve(undefined)
  const cancelled = await record('declined', 'cancelled')
  assert.deepEqual(await readdir(directory), [downloadFilename])

  const approved = await click('Request approved download')
  assert.deepEqual(await readdir(directory), [downloadFilename])
  approved.decide.resolve('once')
  const saved = await record('approved', 'completed')
  assert.equal(await realpath(saved.path), await realpath(join(directory, 'download-fixture (1).txt')))
  assert.equal(await readFile(saved.path, 'utf8'), downloadContents)
  assert.equal(await readFile(original, 'utf8'), 'existing user file')
  assert.equal((await child.call('get_browser_state', { inventoryOnly: true })).activeTabId, userTabId)

  const verifyReveal = process.env.HYDRA_CEF_LAB_SMOKE_REVEAL_DOWNLOAD === '1'
  if (verifyReveal) {
    const reveal = id => browserPanel('open-download', { id, reveal: true })
    await assert.rejects(reveal(cancelled.id), /Downloaded file is unavailable/)
    await assert.rejects(browserPanel('open-download', { id: 'missing-download', reveal: true, path: saved.path }), /Downloaded file is unavailable/)
    assert.deepEqual(await reveal(saved.id), { success: true })
    const driver = join(__dirname, '..', '..', '..', '..', 'packages', 'experimental', 'browser-lab', 'save-as-smoke.ps1')
    await runFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-File', driver,
      '-BrowserProcessId', '0', '-ExpectedName', saved.filename, '-Action', 'VerifyReveal', '-Destination', saved.path],
    { timeout: 20_000, windowsHide: true })
  }

  for (const [label, filename, contents] of [
    ['Download the generated blob', 'generated-blob.txt', blobContents],
    ['Download the generated data', 'generated-data.txt', dataContents],
  ]) {
    const files = await readdir(directory)
    const permission = await click(label, filename)
    assert.deepEqual(await readdir(directory), files)
    const pending = await generatedRecord(filename, 'progressing')
    assert.equal(pending.url, origin)
    assert.equal(pending.path, '')
    permission.decide.resolve('once')
    const downloaded = await generatedRecord(filename, 'completed')
    assert.equal(downloaded.url, origin)
    assert.equal(await realpath(downloaded.path), await realpath(join(directory, filename)))
    assert.equal(await readFile(downloaded.path, 'utf8'), contents)
  }
  const savedFiles = await readdir(directory)
  const generatedDenial = await click('Decline the generated data', 'declined-data.txt')
  generatedDenial.decide.resolve(undefined)
  assert.equal((await generatedRecord('declined-data.txt', 'cancelled')).url, origin)
  assert.deepEqual(await readdir(directory), savedFiles)
  await assert.rejects(child.call('navigate', { url: 'data:text/plain,fixture' }), /Expected an HTTP\(S\) page/)

  const expired = await click('Request expired download')
  assert.equal((await child.call('click_element', { name: 'Change fixture route' })).success, true)
  await waitFor(() => expired.signal.aborted, 'Navigation did not cancel the download approval')
  expired.decide.resolve('once')
  await record('expired', 'cancelled')
  assert.deepEqual(await readdir(directory), savedFiles)

  const blocked = await click('Request blocked download')
  const settings = { downloadDirectory: directory, askWhereToSave: false, navigationPolicy: 'ask', downloadPolicy: 'block' }
  assert.equal((await browserPanel('configure', settings)).fullCdpAccessAllowed, true)
  await waitFor(() => blocked.signal.aborted, 'Changing Browser policy did not cancel the download approval')
  blocked.decide.resolve('once')
  await record('blocked', 'cancelled')
  assert.deepEqual(await readdir(directory), savedFiles)

  const previousPermissions = permissions.length
  const denied = await child.call('click_element', { name: 'Request blocked without prompting' })
  assert.equal(denied.success, true, denied.message)
  await record('blocked-directly', 'cancelled')
  assert.equal(permissions.length, previousPermissions)

  await browserPanel('configure', { ...settings, downloadPolicy: 'ask' })
  const stopped = await click('Request blob before takeover', 'takeover-blob.txt')
  await browserPanel('lab-stop')
  await waitFor(() => stopped.signal.aborted, 'Takeover did not cancel the download approval')
  stopped.decide.resolve('once')
  assert.equal((await generatedRecord('takeover-blob.txt', 'cancelled')).url, origin)
  assert.equal((await browserPanel('lab-status')).running, false)
  assert.deepEqual(await readdir(directory), savedFiles)

  assert.equal((await browserPanel('remove-download', { id: saved.id })).success, true)
  assert.equal((await browserPanel('downloads')).some(entry => entry.id === saved.id), false)
  assert.equal(await readFile(saved.path, 'utf8'), downloadContents)
  assert.equal((await browserPanel('clear-data', { scope: 'downloads' })).success, true)
  assert.deepEqual(await browserPanel('downloads'), [])
  return verifyReveal
}

async function verifySaveAs(child, browserPanel, url, directory, permissions, userTabId, workerPid, interruption) {
  const driver = join(__dirname, '..', '..', '..', '..', 'packages', 'experimental', 'browser-lab', 'save-as-smoke.ps1')
  const filename = 'download-fixture.txt'
  const expectedOrigin = new URL(url).origin
  const chosenName = `${basename(directory)} saved-as fixture.txt`
  const chosenPath = join(directory, chosenName)
  const assignedTabId = (await browserPanel('lab-status')).tabId
  assert.ok(Number.isSafeInteger(assignedTabId) && assignedTabId !== userTabId)
  await browserPanel('configure', { downloadDirectory: directory, askWhereToSave: true, navigationPolicy: 'ask', downloadPolicy: 'ask' })
  const pid = workerPid()
  assert.ok(Number.isSafeInteger(pid) && pid > 0)
  const drive = (action, expectedName) => runFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-File', driver,
    '-BrowserProcessId', String(pid), '-ExpectedName', expectedName, '-Action', action, '-Destination', chosenPath],
  { timeout: 20_000, windowsHide: true })

  async function choose(name, action, state) {
    const existing = new Set((await browserPanel('downloads')).map(entry => entry.id))
    const matches = entry => !existing.has(entry.id) && entry.url.endsWith(`?case=${name}`)
    const index = permissions.length
    const result = await child.call('click_element', { name: `Open Save As ${name}` })
    assert.equal(result.success, true, result.message)
    const permission = await waitFor(() => permissions[index], `The ${name} download did not request approval`)
    assert.deepEqual(permission.request, { kind: 'download', origin: expectedOrigin, filename })
    assert.deepEqual(await readdir(directory), [])
    permission.decide.resolve('once')
    try {
      await drive(action, filename)
    } catch (error) {
      const entry = (await browserPanel('downloads')).find(matches)
      const reason = entry?.state === 'cancelled' ? (await child.call('get_browser_state', { metadataOnly: true })).footer : ''
      throw new Error(`${error.stderr?.trim() || error.message}\nDownload state: ${entry?.state ?? 'unavailable'} ${reason ?? ''}`)
    }
    const download = await waitFor(async () => (await browserPanel('downloads')).find(entry =>
      matches(entry) && entry.state === state), `The Save As ${name} download did not become ${state}`)
    assert.equal((await browserPanel('lab-status')).tabId, assignedTabId)
    if (action !== 'Inspect') assert.equal((await child.call('get_browser_state', { inventoryOnly: true })).activeTabId, userTabId)
    return download
  }

  if (interruption !== undefined) {
    const pending = await choose('cancel', 'Inspect', 'progressing')
    assert.equal(pending.path, '')
    assert.deepEqual(await readdir(directory), [])
    if (interruption === 'shutdown') return { saveAsOpenAtShutdown: true }

    const stop = browserPanel('lab-stop')
    if (!await Promise.race([stop.then(() => true), delay(3_000, false, { ref: false })])) {
      await drive('Cancel', filename)
      await stop
      throw new Error('Takeover did not release the tab while its Save As dialog was open')
    }
    await waitFor(async () => (await browserPanel('downloads')).some(entry =>
      entry.id === pending.id && entry.state === 'cancelled' && entry.path === ''), 'Takeover did not cancel the pending download')
    assert.deepEqual(await readdir(directory), [])
    assert.equal((await browserPanel('lab-status')).running, false)
    const tabs = await browserPanel('lab-tabs')
    assert.equal(tabs.activeTabId, userTabId)
    assert.equal(tabs.tabs.find(tab => tab.id === assignedTabId)?.controlled, false)
    await browserPanel('lab-select-tab', { tabId: assignedTabId })
    await browserPanel('lab-navigation', { tabId: assignedTabId, action: 'reload' })
    await waitFor(async () => {
      const state = await browserPanel('lab-tabs')
      return state.activeTabId === assignedTabId && state.tabs.some(tab => tab.id === assignedTabId && tab.url === url && !tab.loading)
    }, 'The user could not reload the tab after takeover')
    await browserPanel('lab-select-tab', { tabId: userTabId })
    return { saveAsTakeover: true }
  }

  const cancelled = await choose('cancel', 'Cancel', 'cancelled')
  assert.equal(cancelled.path, '')
  assert.deepEqual(await readdir(directory), [])
  const completed = await choose('accept', 'Save', 'completed')
  assert.equal(await realpath(completed.path), await realpath(chosenPath))
  assert.equal(await readFile(chosenPath, 'utf8'), downloadContents)
  assert.deepEqual(await readdir(directory), [chosenName])
  if (process.env.HYDRA_CEF_LAB_SMOKE_OPEN_DOWNLOAD !== '1') return { saveAs: true }
  await assert.rejects(browserPanel('open-download', { id: cancelled.id }), /Downloaded file is unavailable/)
  assert.deepEqual(await browserPanel('open-download', { id: completed.id }), { success: true })
  const editor = await drive('VerifyOpen', chosenName)
  return { saveAs: true, downloadEditor: editor.stdout.trim() }
}

async function verifyMedia(child, browserPanel, tabId, userTabId, url, remote, frameMedia, permissions, launch) {
  const mainOrigin = new URL(url).origin
  const click = (browser, name) => browser.call('click_element', { tabId, name })
  async function expectText(browser, expected) {
    const observed = await readUntil(browser, state => state.content?.includes(expected), 6_000)
    assert.ok(observed.content?.includes(expected), `Missing ${expected}: ${observed.content}`)
    assert.equal(observed.tabId, tabId)
    assert.equal(observed.activeTabId, userTabId)
  }
  async function expectRequest(browser, label, origin) {
    const index = permissions.length
    const clicked = click(browser, label)
    void clicked.catch(() => {})
    const request = await waitFor(() => permissions[index], `Missing media permission for ${label} at ${origin}`)
    assert.deepEqual(request.request, { kind: 'media', origin })
    assert.equal((await clicked).success, true)
    return request
  }
  const selectRule = (origin, media) => browserPanel('set-site', { origin, access: 'allow', media })
  await browserPanel('configure', { navigationPolicy: 'allow' })
  const onceRequest = await expectRequest(child, 'Request camera and microphone', mainOrigin)
  onceRequest.decide.resolve('once')
  await expectText(child, 'Main capture 1 audio video')
  assert.equal((await browserPanel('sites')).some(site => site.origin === mainOrigin), false)

  const frameRemoved = await expectRequest(child, 'Open camera iframe', remote)
  assert.equal((await click(child, 'Remove camera iframe')).success, true)
  await waitFor(() => frameRemoved.signal.aborted, 'Removing the requesting iframe did not withdraw its permission')
  frameRemoved.decide.resolve('always')
  assert.equal((await browserPanel('sites')).some(site => site.origin === remote), false)

  const alwaysRequest = await expectRequest(child, 'Open camera iframe', remote)
  alwaysRequest.decide.resolve('always')
  await expectText(child, 'Frame capture audio video')
  assert.deepEqual((await browserPanel('sites')).find(site => site.origin === remote), { origin: remote, access: 'block', media: 'allow' })

  const nextRequest = frameMedia.requests + 1
  frameMedia.hold = Promise.withResolvers()
  let acknowledged = false
  const blocked = selectRule(remote, 'block').then(() => { acknowledged = true })
  void blocked.catch(() => {})
  try {
    await waitFor(() => frameMedia.requests === nextRequest, 'Blocking capture did not reload the capturing iframe')
    assert.equal(acknowledged, false)
  } finally {
    frameMedia.hold.resolve()
    frameMedia.hold = undefined
  }
  await blocked
  await expectText(child, 'Frame capture NotAllowedError')
  await expectText(child, 'Main capture 1 audio video')

  const pending = await expectRequest(child, 'Request camera and microphone', mainOrigin)
  await browserPanel('lab-stop')
  await waitFor(() => pending.signal.aborted, 'Taking over did not cancel the pending media permission')
  pending.decide.resolve('always')
  await child.close()
  assert.equal((await browserPanel('sites')).some(site => site.origin === mainOrigin), false)

  await selectRule(mainOrigin, 'allow')
  const successor = await launch()
  try {
    assert.equal(await successor.call('lab_claim_tab', { tabId }), tabId)
    const before = permissions.length
    assert.equal((await click(successor, 'Request camera and microphone')).success, true)
    await expectText(successor, 'Main capture 3 audio video')
    assert.equal((await click(successor, 'Request display capture')).success, true)
    await expectText(successor, 'Display capture NotAllowedError')
    assert.equal(permissions.length, before)

    assert.equal((await click(successor, 'Remove camera iframe')).success, true)
    await browserPanel('remove-site', { origin: remote })
    const denyRequest = await expectRequest(successor, 'Open camera iframe', remote)
    denyRequest.decide.resolve('block')
    await expectText(successor, 'Frame capture NotAllowedError')
    assert.deepEqual((await browserPanel('sites')).find(site => site.origin === remote), { origin: remote, access: 'block', media: 'block' })
  } finally { await successor.close() }
}

async function verifyUserMedia(browserPanel, userTabId, url, receipts) {
  const origin = new URL(url).origin
  await browserPanel('remove-site', { origin })
  await browserPanel('lab-new-tab')
  const { success, tabId } = await browserPanel('open-url', { url: new URL('/user-media', url).href })
  assert.equal(success, true)
  const prompt = async () => (await browserPanel('lab-tabs')).tabs.find(tab => tab.id === tabId)?.sitePermission
  const request = async () => {
    const pending = await waitFor(prompt, 'The user tab did not request camera and microphone access')
    assert.deepEqual(pending, { id: pending.id, origin, kind: 'media', saving: false, camera: true, microphone: true })
    return pending
  }
  const reload = () => browserPanel('lab-navigation', { action: 'reload', tabId })
  const reply = (pending, permissionDecision, windowKey = 1) =>
    browserPanel('lab-dialog-reply', { tabId, dialogId: pending.id, permissionDecision }, windowKey)
  const expectReceipt = async (index, expected) => {
    await waitFor(() => receipts[index], `Missing user media result ${index + 1}`)
    assert.equal(receipts[index], expected)
  }
  try {
    const first = await request()
    await assert.rejects(reply(first, 'always', 2), /selected Browser tab is unavailable/)
    await browserPanel('lab-select-tab', { tabId: userTabId })
    await expectReceipt(0, 'NotAllowedError')
    assert.equal(await prompt(), undefined)
    await browserPanel('lab-select-tab', { tabId })
    await reload()
    await reply(await request(), 'once')
    await expectReceipt(1, 'audio video')
    assert.equal((await browserPanel('sites')).some(site => site.origin === origin), false)
    await reload()
    await reply(await request(), 'block')
    await expectReceipt(2, 'NotAllowedError')
    assert.deepEqual((await browserPanel('sites')).find(site => site.origin === origin), { origin, access: 'default', media: 'block' })
    await browserPanel('remove-site', { origin })
    await reload()
    await reply(await request(), 'always')
    await expectReceipt(3, 'audio video')
    assert.deepEqual((await browserPanel('sites')).find(site => site.origin === origin), { origin, access: 'default', media: 'allow' })
    await reload()
    await expectReceipt(4, 'audio video')
    assert.equal(await prompt(), undefined)
  } finally {
    await browserPanel('lab-close-tab', { tabId })
    await browserPanel('remove-site', { origin })
  }
}

const profileFixture = `
<button id="seed-profile">Seed profile data</button><button id="read-profile">Read profile data</button>
<button id="fetch-profile-cache">Fetch cached profile response</button>
<output id="profile-result"></output><output id="profile-cache-result"></output>
<script>
const profileMarker = 'hydra-fixture-profile-data';
async function seedProfile() {
  document.cookie = 'fixture_session=present; Path=/';
  document.cookie = 'fixture_durable=present; Path=/; Max-Age=86400';
  localStorage.setItem(profileMarker, 'present');
  await new Promise((resolve, reject) => {
    const open = indexedDB.open(profileMarker);
    open.onupgradeneeded = () => open.result.createObjectStore('fixture');
    open.onsuccess = () => { open.result.close(); resolve(); };
    open.onerror = () => reject(open.error);
  });
  await (await navigator.storage.getDirectory()).getFileHandle(profileMarker, {create: true});
  await caches.open(profileMarker);
  await navigator.serviceWorker.register('/profile-worker/sw.js');
}
async function readProfile() {
  const file = await (await navigator.storage.getDirectory()).getFileHandle(profileMarker).then(
    () => true, error => { if (error.name === 'NotFoundError') return false; throw error; });
  return [document.cookie.includes('fixture_session=present'), document.cookie.includes('fixture_durable=present'),
    localStorage.getItem(profileMarker) === 'present', (await indexedDB.databases()).some(db => db.name === profileMarker),
    file, Boolean(await navigator.serviceWorker.getRegistration('/profile-worker/')), await caches.has(profileMarker)]
    .map(present => present ? 'yes' : 'no').join(' ');
}
let profileReads = 0, cachedReads = 0;
async function reportProfile(seed) {
  const report = document.getElementById('profile-result');
  try {
    if (seed) await seedProfile();
    const contents = await readProfile();
    report.textContent = 'Profile data ' + (++profileReads) + ' ' + contents;
    if (location.pathname.startsWith('/profile-remote-')) {
      await fetch('/profile-receipt', {method:'POST', body:contents});
    }
  } catch (error) {
    report.textContent = 'Profile fixture error ' + error;
    if (location.pathname.startsWith('/profile-remote-')) {
      await fetch('/profile-receipt', {method:'POST', body:report.textContent});
    }
  }
}
document.getElementById('seed-profile').onclick = () => reportProfile(true);
document.getElementById('read-profile').onclick = () => reportProfile(false);
document.getElementById('fetch-profile-cache').onclick = async () => {
  const text = await fetch('/profile-http-cache').then(response => response.text());
  document.getElementById('profile-cache-result').textContent = 'Profile HTTP read ' + (++cachedReads) + ' ' + text;
};
if (location.pathname.startsWith('/profile-remote-')) reportProfile(location.pathname.endsWith('-seed'));
</script>`

const backgroundFetchFixture = `<!doctype html><title>Background Fetch fixture</title>
<script>
const params = new URLSearchParams(location.search);
const job = params.get('job');
async function report() {
  let receipt;
  try {
    if (params.get('mode') === 'seed') {
      await navigator.serviceWorker.register('/profile-worker/sw.js');
      const worker = await navigator.serviceWorker.ready;
      const fetcher = worker.backgroundFetch;
      if (!fetcher) throw new Error('Background Fetch is unavailable');
      await fetcher.fetch(job, ['/profile-background/stream?job=' + job], {
        title: 'Hydra local Background Fetch fixture',
      });
      receipt = (await fetcher.getIds()).includes(job) ? 'registered' : 'missing registration';
    } else {
      const worker = await navigator.serviceWorker.getRegistration('/profile-worker/');
      receipt = (await worker?.backgroundFetch?.getIds())?.includes(job) ? 'registered'
        : worker ? 'removed' : 'service worker removed';
    }
  } catch (error) { receipt = error.name + ': ' + error.message; }
  await fetch('/profile-background/receipt?job=' + job, {method:'POST', body:receipt});
}
void report();
</script>`

async function serveProfileData(state, request, response) {
  const address = new URL(request.url, 'http://localhost')
  const job = state.background.get(address.searchParams.get('job'))
  if (job !== undefined) {
    if (address.pathname === '/profile-worker/background') {
      response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(backgroundFetchFixture)
      return true
    }
    if (address.pathname === '/profile-background/stream' && request.method === 'GET') {
      response.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8', 'Cache-Control': 'no-store',
        'Access-Control-Allow-Origin': `http://${request.headers.host}`, 'Access-Control-Allow-Credentials': 'true' })
      job.responses.push(response)
      const chunk = 'Background Fetch fixture chunk\n'
      const interval = setInterval(() => {
        response.write(chunk)
        job.chunks += 1
      }, 100)
      interval.unref()
      response.once('close', () => clearInterval(interval))
      return true
    }
    if (address.pathname === '/profile-background/receipt' || address.pathname === '/profile-background/status') {
      const chunks = []
      for await (const chunk of request) chunks.push(chunk)
      const target = address.pathname.endsWith('/receipt') ? job.receipts : job.events
      target.push(Buffer.concat(chunks).toString('utf8'))
      response.writeHead(204).end()
      return true
    }
  }
  if (request.url === '/profile-worker/sw.js') {
    response.writeHead(200, { 'Content-Type': 'text/javascript' }).end(`
      self.addEventListener('install', () => self.skipWaiting());
      for (const type of ['backgroundfetchabort', 'backgroundfetchfail', 'backgroundfetchsuccess']) {
        self.addEventListener(type, event => event.waitUntil(fetch('/profile-background/status?job=' + event.registration.id, {
          method: 'POST', body: event.type + ' ' + event.registration.failureReason,
        })));
      }
    `)
    return true
  }
  if (request.url === '/profile-http-cache') {
    response.writeHead(200, { 'Cache-Control': 'public, max-age=86400' }).end(`hit-${++state.httpRequests}`)
    return true
  }
  if (request.url === '/profile-receipt') {
    const chunks = []
    for await (const chunk of request) chunks.push(chunk)
    state.remote.push(Buffer.concat(chunks).toString('utf8'))
    response.writeHead(204).end()
    return true
  }
  if (request.url?.startsWith('/profile-remote-')) {
    response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`<!doctype html><title>Closed origin fixture</title>${profileFixture}`)
    return true
  }
  return false
}

async function verifyProfileData(child, browserPanel, tabId, userTabId, url, remote, state) {
  const click = async name => assert.equal((await child.call('click_element', { tabId, name })).success, true)
  const clear = async scope => assert.deepEqual(await browserPanel('clear-data', { scope }), { success: true, scope })
  async function expectText(text) {
    const observed = await readUntil(child, page => page.content?.includes(text), 5_000)
    assert.ok(observed.content?.includes(text), `Missing ${text}: ${observed.content}`)
    assert.equal(observed.tabId, tabId)
    assert.equal(observed.activeTabId, userTabId)
  }
  const openRemote = async pathname => {
    await browserPanel('lab-new-tab')
    const opened = await browserPanel('open-url', { url: remote + pathname })
    assert.equal(opened.success, true)
    return async () => {
      await browserPanel('lab-close-tab', { tabId: opened.tabId })
      await browserPanel('lab-select-tab', { tabId: userTabId })
      await waitFor(async () => !(await browserPanel('lab-tabs')).tabs.some(tab => tab.id === opened.tabId),
        'The second-origin fixture tab did not close')
    }
  }
  const seedBackgroundFetch = async scope => {
    const job = { receipts: [], responses: [], events: [], chunks: 0 }
    state.background.set(scope, job)
    const close = await openRemote(`/profile-worker/background?job=${scope}&mode=seed`)
    try {
      await waitFor(() => job.receipts.length, `Background Fetch did not report registration for ${scope}`)
      assert.deepEqual(job.receipts, ['registered'], `Background Fetch did not register for ${scope}`)
      // Registration precedes Chromium's first scheduled stream request.
      await waitFor(() => job.chunks >= 2, `The fixture did not stream data for the ${scope} Background Fetch`, 20_000)
      assert.ok(job.responses.some(response => !response.destroyed), `No active transfer before closing for ${scope}: ${job.events}`)
    } finally { await close() }
    assert.ok(job.responses.some(response => !response.destroyed), `Closing the origin tab stopped Background Fetch before ${scope}: ${job.events}`)
    return job
  }
  const checkBackgroundFetchCleared = async (scope, job) => {
    await waitFor(() => job.responses.every(response => response.destroyed), `The in-flight Background Fetch survived ${scope}: ${job.events}`)
    assert.ok(job.responses.every(response => !response.writableFinished), `Background Fetch completed instead of cancelling for ${scope}`)
    const close = await openRemote(`/profile-worker/background?job=${scope}&mode=report`)
    try {
      await waitFor(() => job.receipts.length === 2, `The reopened site did not report Background Fetch after ${scope}`)
      assert.equal(job.receipts[1], 'service worker removed')
    } finally { await close() }
  }
  await assert.rejects(browserPanel('clear-data', { scope: 'unknown' }), /clear data scope/)
  await assert.rejects(child.call('clear_browser_data', { scope: 'all' }), /unavailable in the CEF lab/i)
  const previous = new URL('/profile-previous', url).href
  assert.equal((await child.call('navigate', { url: previous })).success, true)
  assert.equal((await child.call('navigate', { url })).success, true)
  const closeSeed = await openRemote('/profile-remote-seed')
  const full = 'yes yes yes yes yes yes yes'
  await waitFor(() => state.remote.length > 0, 'The closed-origin fixture did not report its seeded values')
  assert.equal(state.remote[0], full, 'The closed-origin fixture did not seed all seven values')
  await closeSeed()
  await click('Seed profile data')
  await expectText(`Profile data 1 ${full}`)
  const readCache = async (index, hit) => { await click('Fetch cached profile response'); await expectText(`Profile HTTP read ${index} hit-${hit}`) }
  await readCache(1, 1)
  await readCache(2, 1)
  await clear('cache')
  await readCache(3, 2)
  await click('Read profile data')
  await expectText('Profile data 2 yes yes yes yes yes yes no')

  await click('Seed profile data')
  await expectText(`Profile data 3 ${full}`)
  const siteFetch = await seedBackgroundFetch('site-data')
  await clear('site-data')
  await checkBackgroundFetchCleared('site-data', siteFetch)
  await readCache(4, 2)
  await click('Read profile data')
  await expectText('Profile data 4 no no no no no no yes')
  const closeReport = await openRemote('/profile-remote-report')
  await waitFor(() => state.remote.length === 2, 'The closed-origin fixture did not report its stored values')
  assert.equal(state.remote[1], 'no no no no no no no')
  await closeReport()

  assert.ok((await browserPanel('history')).some(entry => entry.url === previous))
  await clear('history')
  assert.deepEqual(await browserPanel('history'), [])
  await assert.rejects(child.call('back', { tabId }), /no page in that history direction/i)
  assert.equal((await browserPanel('lab-tabs')).tabs.find(tab => tab.id === tabId)?.canGoBack, false)
  await readCache(5, 2)
  await click('Read profile data')
  await expectText('Profile data 5 no no no no no no yes')

  await browserPanel('set-site', { origin: remote, access: 'allow', media: 'block' })
  await click('Seed profile data')
  await expectText(`Profile data 6 ${full}`)
  const allFetch = await seedBackgroundFetch('all')
  await clear('all')
  assert.deepEqual(await browserPanel('history'), [])
  await checkBackgroundFetchCleared('all', allFetch)
  await readCache(6, 3)
  await click('Read profile data')
  await expectText('Profile data 7 no no no no no no no')
  assert.deepEqual(await browserPanel('sites'), [{ origin: remote, access: 'allow', media: 'block' }])
  assert.equal((await browserPanel('lab-tabs')).tabs.some(tab => tab.title === 'Hydra Browser Data'), false)
  assert.equal((await child.call('navigate', { url: previous })).success, true)
  assert.equal((await browserPanel('lab-tabs')).tabs.find(tab => tab.id === tabId)?.canGoBack, true)
}

/** Keyless page and Browser client for the native window smoke. */
const sitePermissionFixture = `<!doctype html><title>CEF site permissions</title>
  <button id="location">Request fixture location</button>
  <button id="notifications">Request fixture notifications</button>
  <p id="settings">Waiting for permission state</p>
  <p id="locationResult"></p><p id="notificationResult"></p><p id="notificationDelivery"></p>
  <script>
    Promise.all(['geolocation', 'notifications'].map(name => navigator.permissions.query({name}))).then(status => {
      const publish = () => settings.textContent = 'Site settings ' + status.map(permission => permission.state).join(' ');
      for (const permission of status) permission.onchange = publish;
      publish();
    });
    document.getElementById('location').onclick = () => navigator.geolocation.getCurrentPosition(result => {
      const {latitude, longitude} = result.coords;
      locationResult.textContent = latitude === 12.5 && longitude === 42.25 ? 'Fixture location received' : 'Unexpected fixture location';
    }, error => locationResult.textContent = 'Location refused ' + error.code, {timeout: 5000, maximumAge: 0});
    notifications.onclick = async () => {
      const decision = await Notification.requestPermission();
      notificationResult.textContent = 'Notification permission ' + decision;
      if (decision === 'granted') {
        const fixture = new Notification('Hydra CEF notification fixture', {silent:true});
        fixture.onshow = () => { notificationDelivery.textContent = 'Fixture notification displayed'; fixture.close(); };
        fixture.onerror = () => notificationDelivery.textContent = 'Fixture notification failed';
      }
    };
  </script>`

async function verifySitePermissions(launch, permissions, browserPanel, fixture) {
  const origin = new URL(fixture).origin
  const child = await launch()
  try {
    const tabId = await child.call('lab_claim_tab', {})
    const show = async text => {
      const state = await readUntil(child, value => value.content?.includes(text), 8_000)
      assert.ok(state.content?.includes(text), `Missing ${text}: ${state.content}`)
    }
    const request = async (kind, name, choice) => {
      const call = child.call('click_element', { name })
      void call.catch(() => {})
      const pending = await waitFor(() => permissions.shift(), `Missing ${kind} question`)
      assert.deepEqual(pending.request, { kind, origin, scope: 'site' })
      pending.decide.resolve(choice)
      assert.equal((await call).success, true)
    }
    await show('Site settings prompt prompt')
    await request('geolocation', 'Request fixture location', 'always')
    await show('Fixture location received')
    await request('notifications', 'Request fixture notifications', 'always')
    await show('Notification permission granted')
    await show('Fixture notification displayed')
    await show('Site settings granted granted')
    const entries = await browserPanel('sites')
    assert.deepEqual(entries, [{ origin, access: 'default', media: 'default', geolocation: 'allow', notifications: 'allow' }])
    await browserPanel('set-site', { ...entries[0], geolocation: 'block', notifications: 'block' })
    await show('Site settings denied denied')
    await browserPanel('remove-site', { origin })
    await show('Site settings prompt prompt')
    await request('geolocation', 'Request fixture location', 'block')
    await show('Location refused 1')
    const pending = child.call('click_element', { name: 'Request fixture notifications' })
    void pending.catch(() => {})
    const question = await waitFor(() => permissions.shift(), 'Missing question before takeover')
    assert.equal(question.request.kind, 'notifications')
    await browserPanel('lab-stop')
    await waitFor(() => question.signal.aborted, 'Takeover did not withdraw the pending site permission')
    question.decide.resolve('always')
    assert.deepEqual(await browserPanel('sites'), [{ origin, access: 'default', media: 'default', geolocation: 'block' }])
    assert.equal((await browserPanel('lab-status')).running, false)
    return { tabId, title: 'CEF site permissions', sitePermissions: true }
  } finally {
    await child.close()
  }
}

async function verifyWaitTiming(child, replacement, browserPanel, launch) {
  const measure = async (method, args, success = true, browser = child) => {
    const started = performance.now()
    const result = await browser.call(method, args)
    assert.equal(result.success, success, JSON.stringify(result))
    return Math.round(performance.now() - started)
  }
  await child.call('get_browser_state', { waitForReady: true })
  const freshMs = await measure('wait', { seconds: 1 })
  await child.call('get_browser_state', { waitForReady: true })
  await delay(1_200)
  await child.call('get_browser_state', { metadataOnly: true })
  const elapsedMs = await measure('wait', { seconds: 1 })
  const timedMs = await measure('wait_for', { seconds: 0.3 })
  const conditionalMs = await measure('wait_for', { seconds: 0.3, text: 'Never present in the wait fixture' }, false)
  const timings = { freshMs, elapsedMs, timedMs, conditionalMs }
  assert.ok(freshMs >= 650, `A recent observation skipped its wait: ${JSON.stringify(timings)}`)
  assert.ok(elapsedMs < 800, `The Browser repeated an already elapsed wait: ${JSON.stringify(timings)}`)
  assert.ok(timedMs >= 250 && conditionalMs >= 250, `A wait_for deadline was shortened: ${JSON.stringify(timings)}`)
  if (replacement !== undefined) {
    await delay(1_200)
    assert.equal((await child.call('navigate', { url: replacement })).success, true)
    const state = await child.call('get_browser_state', { metadataOnly: true })
    assert.equal(state.url, replacement)
    const replacementMs = await measure('wait', { seconds: 1 })
    assert.ok(replacementMs >= 650, `The replacement document inherited an elapsed wait (${replacementMs} ms)`)
    await child.call('get_browser_state', { waitForReady: true })
    await delay(1_200)
    await browserPanel('lab-stop')
    const successor = await launch()
    try {
      assert.equal(await successor.call('lab_claim_tab', { tabId: state.tabId }), state.tabId)
      const reassigned = await successor.call('get_browser_state', { metadataOnly: true })
      assert.equal(reassigned.url, replacement)
      const reassignedMs = await measure('wait', { seconds: 1 }, true, successor)
      assert.ok(reassignedMs >= 650, `The new Browser task inherited the previous task's wait (${reassignedMs} ms)`)
      return { ...timings, replacementMs, reassignedMs }
    } finally {
      await successor.close()
    }
  }
  return timings
}

const scrollRoutingPage = `<!doctype html><title>Nested Browser scrolling</title>
  <style>
    body { min-height: 160vh }
    #outer { width: 75vw; height: 64vh; overflow: auto }
    #inner { width: 200px; height: 100px; overflow: auto }
    #inner-content { width: 380px; height: 380px }
    #outer-content { width: 2200px; height: 1800px }
  </style>
  <p id="position"></p>
  <div id="outer"><div id="inner" role="region" aria-label="Inner scroll target" tabindex="0" dir="rtl">
    <div id="inner-content">Inner content</div>
  </div><div id="outer-content">Outer content</div></div>
  <script>
    const inner = document.querySelector('#inner');
    const outer = document.querySelector('#outer');
    const position = document.querySelector('#position');
    function report() {
      position.textContent = 'Scroll fixture offsets ' + [outer.scrollLeft, outer.scrollTop, inner.scrollLeft, inner.scrollTop, window.scrollY].join(',');
    }
    inner.scrollTop = inner.scrollHeight;
    inner.addEventListener('scroll', report);
    outer.addEventListener('scroll', report);
    addEventListener('scroll', report);
    report();
  </script>`

async function verifyScrollRouting(child, url, tabId, userTabId) {
  assert.equal((await child.call('navigate', { url })).success, true)
  const readOffsets = async predicate => {
    let offsets
    const state = await readUntil(child, current => {
      offsets = /Scroll fixture offsets (-?\d+),(-?\d+),(-?\d+),(-?\d+),(-?\d+)/u
        .exec(current.content)?.slice(1).map(Number)
      return offsets !== undefined && predicate(offsets)
    }, 4_000)
    assert.ok(offsets !== undefined && predicate(offsets), `Unexpected scroll offsets ${offsets}`)
    assert.equal(state.tabId, tabId)
    if (userTabId !== undefined) assert.equal(state.activeTabId, userTabId)
    const index = Number(/^\s*\[(\d+)\][^\n]*Inner scroll target/mu.exec(state.content)?.[1])
    assert.ok(Number.isSafeInteger(index), `Missing the indexed scroll target in ${state.content}`)
    return { offsets, index }
  }
  const initial = await readOffsets(([x, y, innerX, innerY, pageY]) => x === 0 && y === 0 && innerX === 0 && innerY > 0 && pageY === 0)
  const bottom = initial.offsets[3]
  const down = await child.call('scroll', { index: initial.index, down: true, pixels: 90 })
  assert.equal(down.success, true)
  const vertical = await readOffsets(([x, y, innerX, innerY, pageY]) => x === 0 && y > 0 && innerX === 0 && innerY === bottom && pageY === 0)
  const right = await child.call('scroll_horizontally', { index: vertical.index, right: true, pixels: 90 })
  assert.equal(right.success, true)
  const horizontal = await readOffsets(([x, y, innerX, innerY, pageY]) => x > 0 && y === vertical.offsets[1] && innerX === 0 && innerY === bottom && pageY === 0)
  if (userTabId !== undefined) {
    assert.equal(vertical.offsets[1], 90)
    assert.equal(horizontal.offsets[0], 90)
    assert.equal(down.message, 'Scrolled down by 90 CSS pixels.')
    assert.equal(right.message, 'Scrolled right by 90 CSS pixels.')
    const left = await child.call('scroll_horizontally', { index: horizontal.index, right: false, pixels: 45 })
    assert.equal(left.message, 'Scrolled left by 45 CSS pixels.')
    const rtl = await readOffsets(([x, y, innerX, innerY, pageY]) => x === 90 && y === 90 && innerX === -45 && innerY === bottom && pageY === 0)
    const bottomEdge = await child.call('scroll', { index: rtl.index, down: true, pixels: 10_000 })
    assert.equal(bottomEdge.success, true)
    const edge = await readOffsets(([x, y, innerX, innerY, pageY]) => x === 90 && y > 90 && innerX === -45 && innerY === bottom && pageY === 0)
    const noMovement = await child.call('scroll', { index: edge.index, down: true, pixels: 90 })
    assert.deepEqual(noMovement, { success: true, message: 'The Browser did not scroll further in that direction.' })
    const after = await readOffsets(offsets => offsets.every((offset, axis) => offset === edge.offsets[axis]))
    return { down: vertical.offsets[1], right: horizontal.offsets[0], rtlLeft: rtl.offsets[2], edge: after.offsets, messages: [down.message, right.message, noMovement.message] }
  }
  return { down: vertical.offsets[1], right: horizontal.offsets[0], messages: [down.message, right.message] }
}

function scrollPanePage(viewport) {
  return `<!doctype html><title>Browser scroll panes</title>
    <style>
      html,body { margin:0; ${viewport ? 'min-height:170vh' : 'height:100%; overflow:hidden'} }
      #main,#side { position:absolute; top:48px; height:64vh; overflow:auto }
      #main { left:10px; width:72vw }
      #side { right:10px; width:20vw }
      .extent { height:1600px }
      #main .extent { width:1800px }
    </style>
    <p id="position"></p>
    <main id="main"><div class="extent">Main pane</div></main>
    <aside id="side"><button>Focus side pane</button><p class="extent">Side pane</p></aside>
    <script>
      const panes = ['main', 'side'].map(id => document.getElementById(id));
      function report() {
        const offsets = [scrollX, scrollY, ...panes.flatMap(pane => [pane.scrollLeft, pane.scrollTop])];
        document.getElementById('position').textContent = 'Pane offsets ' + offsets.join(',');
      }
      window.addEventListener('scroll', report);
      for (const pane of panes) pane.addEventListener('scroll', report);
      report();
    </script>`
}

async function verifyScrollPanes(child, url, tabId, userTabId) {
  const readOffsets = async (predicate, label) => {
    let offsets
    const state = await readUntil(child, current => {
      offsets = /Pane offsets (\d+,\d+,\d+,\d+,\d+,\d+)/u.exec(current.content)?.[1].split(',').map(Number)
      return offsets !== undefined && predicate(offsets)
    }, 4_000)
    assert.ok(offsets !== undefined && predicate(offsets), `${label} left pane offsets at ${offsets}`)
    assert.equal(state.tabId, tabId)
    if (userTabId !== undefined) assert.equal(state.activeTabId, userTabId)
    return offsets
  }
  const navigate = async address => {
    assert.equal((await child.call('navigate', { url: address })).success, true)
    await readOffsets(offsets => offsets.every(offset => offset === 0), 'Navigation')
  }
  const scroll = async (method, args) => {
    const result = await child.call(method, args)
    assert.equal(result.success, true, JSON.stringify(result))
    return result.message
  }

  await navigate(url)
  await scroll('scroll', { down: true, pixels: 90 })
  const down = await readOffsets(([x, y, mainX, mainY, sideX, sideY]) => x === 0 && y === 0 && mainX === 0 && mainY >= 90 && sideX === 0 && sideY === 0, 'Untargeted vertical scroll')
  await scroll('scroll_horizontally', { right: true, pixels: 90 })
  const right = await readOffsets(([x, y, mainX, mainY, sideX, sideY]) => x === 0 && y === 0 && mainX >= 90 && mainY === down[3] && sideX === 0 && sideY === 0, 'Untargeted horizontal scroll')
  assert.equal((await child.call('click_element', { name: 'Focus side pane' })).success, true)
  await scroll('scroll', { down: true, pixels: 80 })
  const focus = await readOffsets(([x, y, mainX, mainY, sideX, sideY]) => x === 0 && y === 0 && mainX === right[2] && mainY === right[3] && sideX === 0 && sideY >= 80, 'Focused pane scroll')
  if (userTabId === undefined) return { down: down[3], right: right[2], focused: focus[5] }

  assert.deepEqual(focus, [0, 0, 90, 90, 0, 80])
  const observation = await child.call('lab_observe', { tabId })
  assert.equal(await scroll('lab_act', { tabId, document: observation.document, action: 'scroll', value: 'up', pixels: 45 }),
    'Scrolled up by 45 CSS pixels.')
  await readOffsets(([, , mainX, mainY, , sideY]) => mainX === 90 && mainY === 90 && sideY === 35, 'Scoped pane scroll')
  await scroll('scroll', { down: true, pixels: 10_000 })
  const paneEnd = await readOffsets(([, , mainX, mainY, , sideY]) => mainX === 90 && mainY === 90 && sideY > 80, 'Focused pane end')
  assert.equal(await scroll('scroll', { down: true, pixels: 60 }), 'The Browser did not scroll further in that direction.')
  await readOffsets(offsets => offsets.every((offset, axis) => offset === paneEnd[axis]), 'Focused pane boundary')

  await navigate(new URL('?viewport=1', url).href)
  assert.equal(await scroll('scroll', { down: true, pixels: 60 }), 'Scrolled down by 60 CSS pixels.')
  await readOffsets(([x, y, ...panes]) => x === 0 && y === 60 && panes.every(offset => offset === 0), 'Viewport scroll')
  await scroll('scroll', { down: true, pixels: 10_000 })
  const end = await readOffsets(([x, y, ...panes]) => x === 0 && y > 60 && panes.every(offset => offset === 0), 'Viewport end')
  const edgeMessage = await scroll('scroll', { down: true, pixels: 60 })
  assert.equal(edgeMessage, 'The Browser did not scroll further in that direction.')
  await readOffsets(offsets => offsets.every((offset, axis) => offset === end[axis]), 'Viewport boundary')
  return { down: down[3], right: right[2], focused: focus[5], scopedUp: 45, viewport: end[1], edgeMessage }
}

const cssSelectorPage = `<!doctype html><title>Browser CSS selector fixture</title>
  <div id="component"></div>
  <p id="receipt">Waiting for selector action</p>
  <script>
    const outer = document.querySelector('#component').attachShadow({ mode: 'open' });
    outer.innerHTML = '<section class="card"><div id="details"></div></section>';
    const inner = outer.querySelector('#details').attachShadow({ mode: 'open' });
    inner.innerHTML = '<i class="marker"></i><button data-key="quoted > +">Confirm selector</button><button class="alternative">Alternate selector</button>';
    const button = inner.querySelector('button');
    for (const [type, label] of [['pointermove', 'Trusted selector hover'], ['click', 'Trusted selector click']]) {
      button.addEventListener(type, event => {
        if (event.isTrusted) document.querySelector('#receipt').textContent = label;
      });
    }
    if (location.pathname === '/css-pseudos') {
      const hidden = button.cloneNode(true);
      hidden.hidden = true;
      inner.prepend(hidden);
      const alternative = inner.querySelector('.alternative');
      alternative.textContent = 'Confirm selector again';
      alternative.style.display = 'block';
      alternative.addEventListener('click', event => {
        if (event.isTrusted) document.querySelector('#receipt').textContent = 'Trusted alternate click';
      });
    }
    const closed = document.createElement('div');
    closed.attachShadow({ mode: 'closed' }).innerHTML = '<button data-key="quoted > +">Closed selector</button>';
    outer.querySelector('.card').append(closed);
  </script>`

async function verifyCssSelectors(child, address, tabId, userTabId) {
  assert.equal((await child.call('navigate', { url: address })).success, true)
  const observed = await readUntil(child, state => state.content?.includes('Waiting for selector action'), 4_000)
  assert.match(observed.content, /Waiting for selector action/u)
  const base = '#component > .card #details'
  const target = `${base} > .marker + button[data-key="quoted > +"]`
  const alternative = `${base} :is(button[data-key], .alternative)`
  const click = async (method, target) => {
    const action = await child.call(method, { target })
    assert.equal(action.success, true, JSON.stringify(action))
  }
  const receipt = async text => {
    const state = await readUntil(child, state => state.content?.includes(text), 4_000)
    assert.match(state.content, new RegExp(text, 'u'))
    assert.equal(state.tabId, tabId)
    if (userTabId !== undefined) assert.equal(state.activeTabId, userTabId)
  }
  if (new URL(address).pathname === '/css-pseudos') {
    const visibleButtons = `${base} button:visible`
    await click('hover_element', `${visibleButtons}[data-key]`)
    await receipt('Trusted selector hover')
    await click('click_element', `${visibleButtons}:text-is("Confirm selector")`)
    await receipt('Trusted selector click')
    await click('click_element', `:nth-match(${visibleButtons}:has-text("confirm selector"), 2)`)
    await receipt('Trusted alternate click')
    await click('click_element', `${visibleButtons}:text("confirm selector"):above(.alternative)`)
    await receipt('Trusted selector click')
    await click('click_element', `${visibleButtons}:text-matches("again$")`)
    await receipt('Trusted alternate click')
    await click('click_element', `${visibleButtons}:not(:text-matches("again$")):text-matches("^confirm selector$|unused >> text", "i")`)
    await receipt('Trusted selector click')
    if (userTabId !== undefined) {
      await assert.rejects(child.call('click_element', { target: visibleButtons }), /one live control/)
      await assert.rejects(child.call('click_element', { target: `:light(${visibleButtons})` }), /one live control/)
      await assert.rejects(child.call('click_element', { target: `${visibleButtons}:text-matches("^Confirm")` }), /one live control/)
      await assert.rejects(child.call('click_element', { target: `${visibleButtons}:text-matches("[")` }), /Invalid Browser regular expression/)
    }
    return { visible: true, exactText: true, ordinal: true, layout: true, regularExpression: true }
  }
  await click('hover_element', target)
  await receipt('Trusted selector hover')
  await click('click_element', `${target}, ${base} button[data-key]`)
  await receipt('Trusted selector click')
  if (userTabId !== undefined) {
    await assert.rejects(child.call('click_element', { target: alternative }), /one live control/)
    const snapshot = await child.call('get_browser_state', { snapshot: { target: `#component:has(.card) #details button[data-key]`, depth: 0 } })
    assert.match(snapshot.content, /button "Confirm selector"/u)
    assert.doesNotMatch(snapshot.content, /Alternate selector|Closed selector/u)
  }
  return { compound: true, trustedHover: true, trustedClick: true }
}

function createBrowserSmoke(browserPanel, scenario, workerPid, profile) {
  if (scenario !== 'browser' && browserPanel === undefined) throw new Error(`The ${scenario} smoke requires CEF`)
  const dialogs = scenario === 'dialogs'
  const uploads = scenario === 'uploads'
  const drops = scenario === 'drop'
  const navigation = scenario === 'navigation'
  const diagnostics = scenario === 'diagnostics'
  const filePicker = scenario === 'file-picker'
  const osDrop = scenario === 'os-drop'
  const forms = scenario === 'forms'
  const frameForms = scenario === 'frame-forms'
  const media = scenario === 'media'
  const profileData = scenario === 'profile-data'
  const autofill = scenario === 'autofill'
  const annotation = scenario === 'annotation'
  const pageControls = scenario === 'page-controls'
  const bookmarks = scenario === 'bookmarks'
  const favicon = scenario === 'favicon'
  const documentTools = scenario === 'document-tools'
  const savePdf = documentTools && process.env.HYDRA_CEF_LAB_SMOKE_SAVE_PDF === '1'
  const printPdf = documentTools && process.env.HYDRA_CEF_LAB_SMOKE_PRINT_PDF === '1'
  const shutdownWithPrintOutput = printPdf && process.env.HYDRA_CEF_LAB_SMOKE_SHUTDOWN_WITH_PRINT === '1'
  const printShutdownMode = process.env.HYDRA_CEF_LAB_SMOKE_SHUTDOWN_WITH_PRINT
  const shutdownWithPagePrint = documentTools && printShutdownMode === 'page-selector'
  const shutdownWithPrintSelector = documentTools && (printShutdownMode === 'selector' || shutdownWithPagePrint)
  let pagePrintRequest
  let pendingPrintSelector
  let pdfDirectory
  const devtools = scenario === 'devtools'
  const tabMenu = scenario === 'tab-menu' || scenario === 'tab-shortcuts'
  const pageShortcuts = scenario === 'page-shortcuts'
  const tlsProbeValue = tabMenu ? process.env.HYDRA_CEF_LAB_SMOKE_TLS_URL : undefined
  const tlsProbe = tlsProbeValue === undefined ? undefined : URL.parse(tlsProbeValue)
  if (tlsProbeValue !== undefined && (tlsProbe?.protocol !== 'https:' || tlsProbe.username || tlsProbe.password || tlsProbe.href.length > 1024)) {
    throw new Error('The Site information smoke requires a valid HTTPS fixture address')
  }
  const contextMenu = scenario === 'context-menu'
  const contextSearch = contextMenu && process.env.HYDRA_CEF_LAB_SMOKE_CONTEXT_SEARCH === '1'
  const contextCopyReceipt = contextMenu && process.env.HYDRA_CEF_LAB_SMOKE_CONTEXT_COPY_RECEIPT === '1'
  const agentPointer = scenario === 'agent-pointer' || scenario === 'agent-input'
  const sitePermissionPolicy = scenario === 'site-permission-policy'
  const sitePermissions = scenario === 'site-permissions' || sitePermissionPolicy
  const saveAs = scenario === 'save-as'
  const shutdownWithSaveAs = saveAs && process.env.HYDRA_CEF_LAB_SMOKE_SHUTDOWN_WITH_SAVE_AS === '1'
  const saveAsInterruption = shutdownWithSaveAs ? 'shutdown'
    : saveAs && process.env.HYDRA_CEF_LAB_SMOKE_TAKEOVER_WITH_SAVE_AS === '1' ? 'takeover' : undefined
  const downloads = scenario === 'downloads' || saveAs
  let pendingSaveAsDirectory
  let fixture
  let url
  let remoteOrigin
  let finalOrigin
  const pageZoomProbes = new Map()
  let fixtureExecutions = 0
  let tabFixtureLoads = 0
  let contextFrameLoads = 0
  let delayedIcon
  let dynamicIcon
  let tabShortcutAgent
  const shortcutVisits = []
  let shortcutAssets = 0
  const external = []
  const received = []
  const agentPointerPages = new Map()
  const agentPointerGate = {}
  const pickerResults = new Map()
  const osDropResults = new Map()
  const frameReceipts = new Map()
  const frameMedia = { requests: 0, hold: undefined }
  const userMediaReceipts = []
  const profileState = { httpRequests: 0, remote: [], background: new Map() }
  const autofillChanges = []
  const otherAutofillChanges = []
  const autofillPassword = 'CEF-LOCAL-FIXTURE-PASSWORD'
  const autofillUser = 'cef-smoke@example.test'
  const autofillName = 'CEF Fixture Contact'
  const autofillPage = `<!doctype html><title>Browser Autofill fixture</title><style>
    body { margin: 0 } form { position: fixed; inset: 0; display: grid; align-content: center; padding: 18px; gap: 6px }
  </style><form>
    <input type="email" autocomplete="username" aria-label="Username">
    <input type="password" autocomplete="current-password" aria-label="Password">
    <input type="password" autocomplete="new-password" aria-label="New password">
    <input autocomplete="name" aria-label="Contact name">
    <select autocomplete="country" aria-label="Country"><option value="">Choose</option><option value="VN">Vietnam</option></select>
  </form><script>
    addEventListener('change', () => {
      const values = [...document.querySelectorAll('input, select')].map(input => input.value);
      const receipt = {
        login: values[0] === ${JSON.stringify(autofillUser)} && values[1] === ${JSON.stringify(autofillPassword)},
        untouched: values[2] === '',
        contact: values[3] === ${JSON.stringify(autofillName)} && values[4] === 'VN',
      };
      void fetch('/autofill-receipt', { method: 'POST', body: JSON.stringify(receipt) });
    });
  </script>`
  async function serveAutofill(request, response, changes) {
    if (request.url === '/autofill-receipt' && request.method === 'POST') {
      let body = ''
      for await (const chunk of request) body += chunk
      changes.push(JSON.parse(body))
      response.writeHead(204).end()
      return
    }
    response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(autofillPage)
  }
  async function openFixture() {
    if (fixture !== undefined) throw new Error('Browser smoke fixture already started')
    if (navigation) {
      async function externalFixture() {
        const server = createServer(async (request, response) => {
          if (request.url === '/favicon.ico') { response.writeHead(404).end(); return }
          const chunks = []
          for await (const chunk of request) chunks.push(chunk)
          received.push({ method: request.method, path: request.url, body: Buffer.concat(chunks).toString('utf8') })
          if (request.url === '/redirect') { response.writeHead(307, { Location: `${finalOrigin}/final` }).end(); return }
          response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end('<!doctype html><title>Remote fixture</title>')
        })
        external.push(server)
        server.listen(0, '127.0.0.1')
        await once(server, 'listening')
        return `http://127.0.0.1:${server.address().port}`
      }
      remoteOrigin = await externalFixture()
      finalOrigin = await externalFixture()
    }
    if (frameForms) {
      const remote = createServer((request, response) => serveFrameForm('remote', request, response, frameReceipts))
      external.push(remote)
      remote.listen(0, '127.0.0.2')
      await once(remote, 'listening')
      remoteOrigin = `http://127.0.0.2:${remote.address().port}`
    }
    if (media) {
      const remote = createServer(async (request, response) => {
        if (request.url !== '/camera') { response.writeHead(404).end(); return }
        frameMedia.requests += 1
        await frameMedia.hold?.promise
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`<!doctype html><title>Camera fixture iframe</title>
          <script>navigator.mediaDevices.getUserMedia({audio:true, video:true}).then(stream => {
            window.liveMedia = stream;
            parent.postMessage('Frame capture ' + stream.getTracks().map(track => track.kind).sort().join(' '), '*');
          }, error => parent.postMessage('Frame capture ' + error.name, '*'));</script>`)
      })
      external.push(remote)
      remote.listen(0, '127.0.0.2')
      await once(remote, 'listening')
      remoteOrigin = `http://127.0.0.2:${remote.address().port}`
    }
    if (profileData) {
      const remote = createServer((request, response) => {
        void serveProfileData(profileState, request, response).then(handled => { if (!handled) response.writeHead(404).end() },
          () => response.writeHead(500).end())
      })
      external.push(remote)
      remote.listen(0, '127.0.0.2')
      await once(remote, 'listening')
      remoteOrigin = `http://127.0.0.2:${remote.address().port}`
    }
    if (autofill) {
      const other = createServer((request, response) => serveAutofill(request, response, otherAutofillChanges))
      external.push(other)
      other.listen(0, '127.0.0.1')
      await once(other, 'listening')
      remoteOrigin = `http://127.0.0.1:${other.address().port}`
    }
    fixture = createServer(async (request, response) => {
      if (media && request.url === '/user-media') {
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' })
          .end(`<!doctype html><title>User media permission fixture</title><script>
          async function run() {
            let outcome;
            try {
              const stream = await navigator.mediaDevices.getUserMedia({audio:true, video:true});
              const tracks = stream.getTracks();
              outcome = tracks.map(track => track.kind).sort().join(' ');
              tracks.forEach(track => track.stop());
            } catch (error) { outcome = error.name; }
            await fetch('/user-media/' + encodeURIComponent(outcome), {method:'POST'});
          }
          void run();
        </script>`)
        return
      }
      if (media && request.method === 'POST' && request.url?.startsWith('/user-media/')) {
        userMediaReceipts.push(decodeURIComponent(request.url.slice('/user-media/'.length)))
        response.writeHead(204).end()
        return
      }
      if (request.url === '/css-selectors' || request.url === '/css-pseudos') {
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(cssSelectorPage)
        return
      }
      if (request.url === '/scroll-panes' || request.url === '/scroll-panes?viewport=1') {
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(scrollPanePage(request.url.includes('?')))
        return
      }
      if (request.url === '/scroll-routing') {
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(scrollRoutingPage)
        return
      }
      if (autofill) return await serveAutofill(request, response, autofillChanges)
      if (favicon) {
        const path = new URL(request.url, 'http://127.0.0.1').pathname
        if (path === '/change-favicon') {
          dynamicIcon = response
          return
        }
        if (path === '/blue-icon.png' || path === '/late-icon.png' || path === '/missing-icon.png' || path === '/favicon.ico') {
          if (path === '/blue-icon.png' && !request.headers.cookie?.split(/;\s*/u).includes('favicon-smoke=isolated')) {
            response.writeHead(401).end()
            return
          }
          if (path === '/late-icon.png') {
            delayedIcon = response
            return
          }
          if (path === '/missing-icon.png') response.writeHead(404).end()
          else response.writeHead(200, { 'Content-Type': 'image/png' }).end(path === '/favicon.ico' ? greenIcon : contextImage)
          return
        }
        const green = `data:image/png;base64,${greenIcon.toString('base64')}`
        const pages = {
          '/fixture': ['Blue favicon', '<link rel="icon" href="/blue-icon.png">'],
          '/green': ['Green favicon', `<link rel="icon" href="${green}"><link rel="icon" href="/missing-icon.png">`],
          '/late': ['Slow favicon', '<link rel="icon" href="/late-icon.png">'],
          '/default': ['Default favicon', ''],
          '/dynamic': ['Dynamic favicon', `<link id="icon" rel="icon" href="/blue-icon.png">
            <script>fetch('/change-favicon').then(() => { document.getElementById('icon').href = ${JSON.stringify(green)} })</script>`],
        }
        const [title, icons] = pages[path] ?? ['Unknown favicon fixture', '']
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Set-Cookie': 'favicon-smoke=isolated; Path=/' })
          .end(`<!doctype html><title>${title}</title>${icons}<p>${title}</p>`)
        return
      }
      if (agentPointer) {
        await serveAgentPointer(request, response, agentPointerPages, agentPointerGate)
        return
      }
      if (contextMenu) {
        const path = new URL(request.url, 'http://127.0.0.1').pathname
        if (path === '/context-image.png') {
          response.writeHead(200, { 'Content-Type': 'image/png' }).end(contextImage)
          return
        }
        const centre = 'style="position:fixed;left:50%;top:50%;transform:translate(-50%,-50%)"'
        const markup = path === '/image-menu' ? `<img ${centre} src="/context-image.png" width="160" height="100" alt="Context image">`
          : path === '/selection-menu' ? `<p id="selected" ${centre}>Hydra menu &amp; text + thử 🔍</p>
            <script>
              document.addEventListener('copy', event => {
                event.preventDefault();
                document.title = JSON.stringify([event.isTrusted, event.defaultPrevented, window.getSelection().toString()]);
              });
              window.hydraSelectionCopyArmed = true;
            </script>`
            : path === '/frame-menu' ? '<iframe src="/link-menu" style="position:fixed;inset:0;width:100%;height:100%;border:0"></iframe>'
              : path === '/link-destination' ? '<p>Context link destination</p>'
                : `<a ${centre} href="/link-destination?q=menu#section">Fixture link</a>`
        const title = path === '/frame-menu' ? `Context frame ${++contextFrameLoads}` : `Context menu fixture${path}`
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' })
          .end(`<!doctype html><title>${title}</title>${markup}`)
        return
      }
      if (pageShortcuts) {
        const path = new URL(request.url, 'http://127.0.0.1').pathname
        if (path === '/favicon.ico') { response.writeHead(204).end(); return }
        if (path === '/shortcut-cache.js') {
          response.writeHead(200, { 'Content-Type': 'application/javascript', 'Cache-Control': 'public, max-age=3600, immutable' })
            .end(`globalThis.fixtureAssetVersion = ${++shortcutAssets}`)
          return
        }
        const title = `Shortcut page ${shortcutVisits.length + 1}`
        shortcutVisits.push({ path, title, cacheControl: request.headers['cache-control'] ?? '' })
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' })
          .end(`<!doctype html><title>${title}</title><script src="/shortcut-cache.js"></script><input aria-label="CEF tab keyboard fixture">`)
        return
      }
      if (tabMenu) {
        const title = request.url === '/other' ? 'Other tab fixture' : `Tab fixture ${++tabFixtureLoads}`
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' })
          .end(`<!doctype html><title>${title}</title><p>${title}</p><input aria-label="CEF tab keyboard fixture">`)
        return
      }
      if (devtools) {
        const title = request.url === '/other' ? 'Other DevTools fixture' : 'DevTools fixture'
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
          .end(`<!doctype html><title>${title}</title>
            <button id="hydra-inspection-target" style="position:fixed;left:50%;top:50%;transform:translate(-50%,-50%);width:160px;height:100px">
              Inspect this fixture element
            </button>`)
        return
      }
      if (documentTools) {
        if (request.url === '/document-fixture-executed') {
          fixtureExecutions += 1
          response.writeHead(204).end()
        } else if (shutdownWithPagePrint && request.url === '/document-fixture-print') {
          pagePrintRequest = response
        } else {
          response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' })
            .end(`<!doctype html><title>Document tools fixture</title>
              <p data-source-test="hydra-doc-source-literal">A rendered paragraph</p>
              <script>fetch('/document-fixture-executed', { method:'POST' })</script>
              ${shutdownWithPagePrint ? `<script>fetch('/document-fixture-print').then(response => {
                if (response.ok) window.print()
              })</script>` : ''}`)
        }
        return
      }
      if (bookmarks) {
        const title = request.url === '/other' ? 'Agent fixture page' : 'Bookmark fixture page'
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`<!doctype html><title>${title}</title><p>${title}</p>`)
        return
      }
      if (pageControls) {
        const target = new URL(request.url, 'http://127.0.0.1')
        const zoomProbe = `<script>
          const probe = () => fetch('/zoom-probe?page=' + location.pathname + '&scale=' + devicePixelRatio, { method: 'POST' });
          window.addEventListener('resize', probe);
          probe();
        </script>`
        if (target.pathname === '/zoom-probe') {
          const page = target.searchParams.get('page') ?? '/fixture'
          if (request.method === 'POST') {
            pageZoomProbes.set(page, Number(target.searchParams.get('scale')))
            response.writeHead(204).end()
          } else response.writeHead(200, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store', 'Access-Control-Allow-Origin': '*' }).end(JSON.stringify(pageZoomProbes.get(page) ?? null))
        } else if (target.pathname === '/find-frame') {
          response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end('<!doctype html><p>Hydra quartz in the embedded frame</p>')
        } else if (target.pathname === '/other') {
          response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`<!doctype html><title>Other CEF tab</title><p>Other user tab</p>${zoomProbe}`)
        } else response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`<!doctype html><title>CEF page controls fixture</title>
          <p>Hydra quartz first</p><p>HYDRA QUARTZ second</p><iframe src="/find-frame"></iframe>
          ${zoomProbe}`)
        return
      }
      if (annotation) {
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`<!doctype html><title>Annotation fixture</title>
          <button style="position:fixed;left:50%;top:50%;transform:translate(-50%,-50%);width:180px;height:120px;background:#afc8ff"
            onclick="location.hash='unexpected-click'">Select this fixture element</button>`)
        return
      }
      if (sitePermissions) {
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(sitePermissionPolicy ? sitePermissionPolicyFixture : sitePermissionFixture)
        return
      }
      if (profileData && await serveProfileData(profileState, request, response)) return
      if (frameForms && request.url?.startsWith('/frame/')) {
        if (request.url === '/frame/outer') {
          response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
            .end(`<!doctype html><title>Parent frame</title><iframe id="remote-frame" style="margin:4px 10px;transform:rotate(2deg) scale(.91);transform-origin:top left" src="${remoteOrigin}/frame/form"></iframe>`)
        } else serveFrameForm('local', request, response, frameReceipts)
        return
      }
      if (osDrop && request.url?.startsWith('/manual-drop')) {
        const target = new URL(request.url, 'http://127.0.0.1')
        const kind = target.searchParams.get('case')
        if (['target', 'input', 'owned'].includes(kind)) {
          if (target.pathname === '/manual-drop-receipt' && request.method === 'POST') {
            request.setEncoding('utf8')
            let body = ''
            request.on('data', chunk => { body += chunk; if (body.length > 16_384) request.destroy() })
            request.on('end', () => {
              try { osDropResults.set(kind, JSON.parse(body)); response.writeHead(204).end() }
              catch { response.writeHead(400).end() }
            })
            return
          }
          if (target.pathname === '/manual-drop' && kind !== 'owned') {
            response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
              .end(`<!doctype html><title>Windows file drop fixture</title>${osDropTarget(kind)}`)
            return
          }
        }
        response.writeHead(404).end()
        return
      }
      if (filePicker && request.url?.startsWith('/manual-picker')) {
        const target = new URL(request.url, 'http://127.0.0.1')
        const kind = target.searchParams.get('case')
        if (!['single', 'multiple', 'cancel', 'folder', 'switch', 'stale'].includes(kind)) { response.writeHead(404).end(); return }
        if (target.pathname === '/manual-picker-press' && request.method === 'POST') {
          pickerResults.set(`press:${kind}`, true)
          response.writeHead(204).end()
          return
        }
        if (target.pathname === '/manual-picker-receipt' && request.method === 'POST') {
          request.setEncoding('utf8')
          let body = ''
          request.on('data', chunk => { body += chunk; if (body.length > 16_384) request.destroy() })
          request.on('end', () => {
            try { pickerResults.set(kind, JSON.parse(body)); response.writeHead(204).end() }
            catch { response.writeHead(400).end() }
          })
          return
        }
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`<!doctype html><title>Native Picker fixture</title>
          <button id="pick" style="position:fixed;left:30%;width:40%;top:45%;height:30%;background:#dbeafe">Choose fixture files</button>
          <input type="file" id="upload" hidden ${kind === 'folder' ? 'webkitdirectory' :
              kind === 'multiple' ? 'accept="text/plain" multiple' : 'accept=".txt"'}>
          <script>
            const input = document.querySelector('#upload');
            const pick = document.querySelector('#pick');
            pick.onclick = event => {
              if (!event.isTrusted) return;
              fetch('/manual-picker-press?case=${kind}', {method:'POST'});
              input.click();
            };
            for (const event of ['change', 'cancel']) input.addEventListener(event, async () => {
              const files = await Promise.all([...input.files].map(async file => ({name:file.name,contents:await file.text(),relativePath:file.webkitRelativePath})));
              await fetch('/manual-picker-receipt?case=${kind}', {method:'POST',body:JSON.stringify({event,files})});
            });
          </script>`)
        return
      }
      if (diagnostics) {
        if (request.url === '/api/echo') {
          response.writeHead(201, { 'Content-Type': 'text/plain', 'X-Fixture-Response': 'CEF fixture response',
            'Set-Cookie': 'cef-diagnostics=internal-cookie-value; HttpOnly' }).end('CEF fixture response body')
          request.resume()
          return
        }
        if (request.url.startsWith('/regex-work/')) { response.writeHead(204).end(); return }
        if (request.url === '/api/final') { response.writeHead(200, { 'Content-Type': 'text/plain' }).end('CEF fixture redirect body'); return }
        if (request.url === '/diagnostic-redirect') { response.writeHead(307, { Location: '/api/final' }).end(); return }
        if (['/user-tab-data', '/unowned-data'].includes(request.url)) { response.writeHead(204).end(); return }
        if (['/asset.svg', '/broken.svg'].includes(request.url)) {
          response.writeHead(request.url === '/asset.svg' ? 200 : 404, { 'Content-Type': 'image/svg+xml' })
            .end('<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"/>')
          return
        }
      }
      if (navigation && request.url === '/redirect-cross-origin') {
        response.writeHead(307, { Location: `${remoteOrigin}/redirect` }).end()
        return
      }
      if (downloads && request.url?.startsWith('/file-download?case=')) {
        response.writeHead(200, { 'Content-Type': 'application/octet-stream',
          'Content-Disposition': `attachment; filename="${downloadFilename}"`, 'Content-Length': Buffer.byteLength(downloadContents) })
          .end(downloadContents)
        return
      }
      if (uploads && request.url === '/upload-received') {
        void receiveUpload(request, response).catch(error => response.destroy(error))
        return
      }
      response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
      if (request.url === '/other') {
        response.end(`<!doctype html><title>Other user tab</title><h1>Other user tab</h1>${diagnostics ?
          "<script>console.error('CEF user tab console'); fetch('/user-tab-data')</script>" : ''}`)
        return
      }
      if (request.url === '/popup') {
        response.end('<!doctype html><title>Fixture popup history</title><h1>Fixture popup history</h1>')
        return
      }
      if (request.url === '/user-prompt') {
        response.end(`<!doctype html><title>User prompt fixture</title>
          <script>addEventListener('load', () => setTimeout(() => {
            location.hash = prompt('Enter the native fixture response', 'fixture default') === 'manual response'
              ? 'prompt-accepted' : 'prompt-rejected';
          }, 200))</script>`)
        return
      }
      response.end(`<!doctype html><title>Native Browser fixture</title>
        <style>body { min-height: 2700px; background: #d1e8fe; }</style>
        <button onclick="this.textContent='Native click confirmed'">Confirm native panel</button>
        <a href="/popup" target="_blank">Open fixture popup</a>
        ${profileData ? profileFixture : ''}
        ${media ? `<button id="ask-media">Request camera and microphone</button><button id="ask-display">Request display capture</button>
          <button id="open-camera">Open camera iframe</button><button id="remove-camera">Remove camera iframe</button>
          <output id="media-receipts"></output><output id="display-receipt"></output><output id="frame-receipt"></output>
          <script>
          const cameraUrl = ${JSON.stringify(remoteOrigin + '/camera')};
          const streams = [];
          let calls = 0;
          document.getElementById('ask-media').onclick = async () => {
            const attempt = ++calls;
            let result;
            try {
              const stream = await navigator.mediaDevices.getUserMedia({audio:true, video:true});
              streams.push(stream);
              result = stream.getTracks().map(track => track.kind).sort().join(' ');
            } catch (error) { result = error.name; }
            document.getElementById('media-receipts').append('Main capture ' + attempt + ' ' + result + '. ');
          };
          document.getElementById('ask-display').onclick = async () => {
            const receipt = document.getElementById('display-receipt');
            try {
              const stream = await navigator.mediaDevices.getDisplayMedia({video:true});
              stream.getTracks().forEach(track => track.stop());
              receipt.textContent = 'Display capture unexpectedly succeeded';
            } catch (error) { receipt.textContent = 'Display capture ' + error.name; }
          };
          document.getElementById('open-camera').onclick = () => {
            document.getElementById('frame-receipt').textContent = '';
            const frame = document.createElement('iframe');
            frame.id = 'camera-embed'; frame.title = 'Camera iframe'; frame.allow = 'camera; microphone';
            frame.src = cameraUrl;
            document.body.append(frame);
          };
          document.getElementById('remove-camera').onclick = () => document.getElementById('camera-embed')?.remove();
          addEventListener('message', event => {
            if (event.origin === new URL(cameraUrl).origin && event.source === document.getElementById('camera-embed')?.contentWindow) {
              document.getElementById('frame-receipt').textContent = event.data;
            }
          });
          </script>` : ''}
        ${filePicker ? `<button onclick="document.querySelector('#agent-file').click()">Request agent file picker</button>
          <input type="file" id="agent-file" hidden oncancel="document.querySelector('#agent-picker-result').textContent='Agent file picker cancelled'">
          <p id="agent-picker-result"></p>` : ''}
        ${diagnostics ? `<button id="diagnostics">Emit Browser diagnostics</button><p id="diagnostics-result"></p>
          <p id="diagnostic-viewport"></p>
          <script>
          const publishViewport = () => document.querySelector('#diagnostic-viewport').textContent =
            'Browser viewport ' + innerWidth + ' by ' + innerHeight;
          publishViewport();
          addEventListener('resize', publishViewport);
          console.error('CEF unowned console'); fetch('/unowned-data');
          document.querySelector('#diagnostics').onclick = async () => {
            console.error('CEF fixture error'); console.warn('CEF fixture warning'); console.debug('CEF fixture debug');
            for (const src of ['/asset.svg', '/broken.svg']) {
              const image = new Image(2, 2); image.src = src; document.body.append(image);
            }
            const [first, final] = await Promise.all([fetch('/api/echo', { method: 'POST', body: 'CEF fixture POST body',
              headers: { 'X-Fixture-Request': 'CEF fixture header', Authorization: 'Bearer local-fixture-value' } }), fetch('/diagnostic-redirect'),
              fetch('/regex-work/' + 'a'.repeat(160) + '!')]);
            await Promise.all([first.text(), final.text()]);
            document.querySelector('#diagnostics-result').textContent = 'Diagnostics delivered';
          };
          </script>` : ''}
        ${navigation ? `<nav>
          <a href="${remoteOrigin}/declined">Decline cross-origin page</a>
          <a href="${remoteOrigin}/popup" target="_blank">Open cross-origin popup</a>
          <a href="${remoteOrigin}/old-page-popup" target="_blank">Open popup before page changes</a>
          <a href="${remoteOrigin}/late-popup" target="_blank">Open popup before takeover</a>
          <form action="${remoteOrigin}/form" method="post">
            <input type="hidden" name="fixture" value="preserved"><button>Submit cross-origin form</button>
          </form>
        </nav>` : ''}
        <button onclick="history.pushState({}, '', '/fixture-route#section')">Change fixture route</button>
        <button onclick="alert('Agent alert fixture'); this.textContent='Agent alert accepted'">Trigger fixture alert</button>
        <button onclick="this.textContent=confirm('Agent confirm fixture')?'Agent confirmed':'Agent cancelled'">Trigger fixture confirm</button>
        <button onclick="this.textContent=prompt('Agent prompt fixture','agent default')==='agent text'?'Agent prompt verified':'Agent prompt rejected'">Trigger fixture prompt</button>
        ${dialogs ? `<button onclick="document.getElementById('leave-draft').value = 'Unsaved fixture draft'; window.onbeforeunload = event => { event.preventDefault(); event.returnValue = true }">Protect fixture changes</button>
          <input id="leave-draft" aria-label="Fixture draft">
          <button onclick="this.textContent = 'Retained document accepted the click'">Verify retained document</button>` : ''}
        <input aria-label="Native keyboard fixture" style="${frameForms ? 'display:none;' : ''}position:fixed;top:40%;height:20%;left:25%;width:50%"
          oninput="document.querySelector('output').textContent = this.value === 'ab' && event.inputType === 'deleteContentBackward' ? 'Native typing confirmed' : ''">
        <output></output>
        ${osDrop ? osDropTarget('owned') : ''}
        ${frameForms ? `<button onclick="document.querySelector('#replaceable-frame').remove()">Remove test iframe</button>
          <button onclick="const old=document.querySelector('#inline-view');old.replaceWith(old.cloneNode())">Replace inline iframe</button>
          <div role="group" aria-label="Snapshot group">
            <button onclick="document.querySelector('#snapshot-receipt').textContent='Snapshot action received'">Snapshot save</button>
            <button>Snapshot copy copy</button><button>Snapshot copy once</button>
            <output id="snapshot-receipt">Unrelated snapshot sibling</output>
            <input id="selection-secret" type="password" role="searchbox" aria-label="Private fixture [ref=e999]" value="masked-cef-fixture-value">
          </div>
          <button id="coordinate-fixture" oncontextmenu="event.preventDefault(); if(event.button===2 && event.isTrusted) document.querySelector('#coordinate-receipt').textContent='Trusted right click'"
            onauxclick="if(event.button===1 && event.isTrusted) document.querySelector('#coordinate-receipt').textContent='Trusted middle click'"
            ondblclick="if(event.isTrusted) document.querySelector('#coordinate-receipt').textContent='Trusted double click'">Coordinate fixture</button>
          <output id="coordinate-receipt"></output>
          <p id="selection-line" style="width:max-content;margin:0;font:18px/28px Consolas,monospace">ALPHA BETA GAMMA</p>
          <input id="selection-input" aria-label="Selection field" value="ALPHA BETA GAMMA" style="font:18px Consolas,monospace;width:240px">
          <input id="standard-keys" aria-label="Standard key target" placeholder="Standard key placeholder" value="Replace this"
            onpointermove="if(event.isTrusted) document.querySelector('#key-receipt').textContent='Hovered by placeholder'"
            onkeydown="if(event.key==='Enter' && event.isTrusted) document.querySelector('#key-receipt').textContent='Standard key received'"
            oninput="if(event.isTrusted && this.value==='Z') document.querySelector('#key-receipt').textContent='Standard key replaced text'">
          <input placeholder="Duplicate placeholder"><input placeholder="Duplicate placeholder">
          <input id="duplicate-control-id" hidden><input id="duplicate-control-id" hidden>
          <button onclick="setTimeout(() => document.querySelector('#wait-receipt').textContent='Late Browser fixture', 250)">Start standard wait</button>
          <output id="wait-receipt">Pending wait marker</output>
          <output id="key-receipt"></output><output id="key-pair"></output><output id="key-text"></output>
          <output id="grid-receipt"></output><output id="viewport-receipt"></output>
          <div id="fixture-scroll" role="region" aria-label="Scrollable grid" style="overflow:auto;width:120px;height:65px">
            <div style="width:720px;height:280px"></div>
          </div><script>
            const standardKeys = document.getElementById('standard-keys');
            let keyDown;
            standardKeys.addEventListener('keydown', event => { keyDown = event.isTrusted ? event : undefined; });
            standardKeys.addEventListener('keyup', event => {
              if (event.isTrusted && keyDown?.key === event.key && keyDown.code === event.code && keyDown.location === event.location) {
                document.getElementById('key-pair').textContent = 'Trusted keys ' + event.key + ' ' + event.code + ' ' +
                  event.location + ' control ' + keyDown.ctrlKey + ' to ' + event.ctrlKey;
              }
            });
            standardKeys.addEventListener('input', event => {
              if (event.isTrusted && standardKeys.value === 'Z07.+-*/+') {
                document.getElementById('key-text').textContent = 'Trusted keypad text received';
              }
            });
            const grid = document.getElementById('fixture-scroll');
            grid.onscroll = () => document.getElementById('grid-receipt').textContent = 'Grid scroll '+grid.scrollLeft+','+grid.scrollTop;
            window.addEventListener('scroll', () => document.getElementById('viewport-receipt').textContent = 'Viewport scroll '+scrollY);
          </script>
          <div id="local-component"></div><iframe id="local-frame" src="/frame/form"></iframe>
          <script>document.querySelector('#local-component').attachShadow({mode:'open'}).append(document.querySelector('#local-frame'));</script>
          <iframe id="outer-frame" src="/frame/outer"></iframe>
          <iframe id="inline-view" title="Fixture srcdoc" srcdoc="<button onclick=&quot;if(event.isTrusted)fetch('/frame/pointer/inline',{method:'POST'})&quot;>Inline frame control</button>"></iframe>
          <iframe id="opaque-view" title="Fixture opaque" sandbox srcdoc="<button>Opaque frame control</button>"></iframe>
          <iframe id="replaceable-frame" src="/frame/outer"></iframe>` : ''}
        ${forms ? `<form id="forms-test" style="display:grid;justify-items:start">
          <label>Form contact<input id="contact" value="old text"></label>
          <label>Shipping<select id="ship"><option>Standard</option><option>Express</option><option disabled>Unavailable</option></select></label>
          <label>Region<select id="region"><option>South</option><option>North</option></select></label>
          <label>Form agreement<input id="agreement" type="checkbox"></label>
          <label>Ship by air<input id="air" type="radio" name="travel"></label>
          <label>Replaced field<input id="replaced" value="old field"></label>
          <input id="protected" aria-label="Protected field" readonly value="protected">
          <input id="redirect-focus" aria-label="Redirects focus" onfocus="document.querySelector('#contact').focus()">
          <output id="form-receipt"></output><output id="text-event"></output>
          <input id="delivery-date" type="date" aria-label="Delivery day">
          <div id="delivery-notes" contenteditable="true" role="textbox" aria-label="Delivery notes">Old notes</div>
          <select id="delivery-alert" aria-label="Delivery alert" onchange="alert('Form fixture dialog')"><option>Silent</option><option>Show alert</option></select>
          <output id="delivery-receipt"></output>
        </form><script>
          const field = id => document.getElementById(id);
          const redraw = () => {
            field('form-receipt').textContent = [field('contact').value, field('ship').value, field('region').value,
              field('agreement').checked, field('air').checked, field('replaced').value].join(' / ');
            field('delivery-receipt').textContent = field('delivery-date').value + ' / ' + field('delivery-notes').innerText.replace(/\\s+/g, ' ');
          };
          field('region').onchange = () => field('replaced').replaceWith(field('replaced').cloneNode());
          field('forms-test').oninput = event => {
            if (event.target === field('contact')) field('text-event').textContent = event.isTrusted ? 'Trusted text input confirmed' : 'Untrusted text input';
            redraw();
          };
          field('forms-test').onchange = redraw;
        </script>` : ''}
        ${uploads ? `<form action="/upload-received" method="post" enctype="multipart/form-data">
          <input type="file" name="fixture" id="selected-file" hidden aria-label="Release attachment"
            onchange="document.querySelector('#upload-result').textContent = 'Selected ' + this.files[0].name">
          <button>Send the fixture file</button>
        </form>
        <button onclick="const input = document.querySelector('#selected-file'); input.replaceWith(input.cloneNode())">Replace the fixture input</button>
        <button onclick="document.querySelector('#selected-file').toggleAttribute('disabled')">Toggle fixture input</button>
        <p id="upload-result"></p>
        ${request.url === '/fixture-route' ? '<p>Fixture route reloaded</p>' : ''}` : ''}
        ${drops ? `<button id="drag-source">CEF drag source</button>
        <section id="drop-target" role="region" aria-label="CEF drop target" style="width:240px;padding:14px;border:1px solid currentColor">
          Drop files or text here</section>
        <button id="replace-drop-target">Replace drop fixture target</button>
        <button id="arm-drop-replacement">Arm drop target replacement</button>
        <p id="drop-result" role="status"></p>
        <script>
          const selector = '#drop-target';
          let started = false;
          let moved = false;
          document.querySelector('#drag-source').addEventListener('pointerdown', event => {
            started = event.isTrusted;
            moved = false;
          });
          document.addEventListener('pointermove', event => {
            if (started && event.isTrusted && event.buttons === 1) moved = true;
          });
          function installDrop(target) {
            target.addEventListener('pointerup', event => {
              if (started && moved && event.isTrusted) document.querySelector('#drop-result').textContent = 'Trusted element drag';
              started = false;
            });
            target.addEventListener('dragover', event => { event.preventDefault(); });
            target.addEventListener('drop', async event => {
              event.preventDefault();
              const transfer = event.dataTransfer;
              const text = transfer.getData('text/plain');
              const files = await Promise.all([...transfer.files].map(async file => file.name + ':' + await file.text()));
              const result = [text, ...files].join(' | ');
              document.querySelector('#drop-result').textContent = (event.isTrusted ? 'Trusted drop: ' : 'Synthetic drop: ') + result;
            });
          }
          installDrop(document.querySelector(selector));
          function replaceTarget() {
            const target = document.querySelector(selector);
            const replacement = target.cloneNode(true);
            target.replaceWith(replacement);
            installDrop(replacement);
          }
          document.querySelector('#replace-drop-target').addEventListener('click', replaceTarget);
          document.querySelector('#arm-drop-replacement').addEventListener('click', () => {
            document.querySelector(selector).addEventListener('dragenter', replaceTarget, { once:true });
          });
        </script>` : ''}
        ${saveAs ? `<nav style="display:grid;justify-items:start">
          <a download href="/file-download?case=cancel">Open Save As cancel</a>
          <a download href="/file-download?case=accept">Open Save As accept</a>
        </nav>` : downloads ? `<nav style="display:grid;justify-items:start">
          <a download href="/file-download?case=declined">Request declined download</a>
          <a download href="/file-download?case=approved">Request approved download</a>
          <a id="generated-blob" download="generated-blob.txt">Download the generated blob</a>
          <a download="generated-data.txt" href="data:text/plain;base64,${Buffer.from(dataContents).toString('base64')}#fixture">Download the generated data</a>
          <a download="declined-data.txt" href="data:text/plain,declined">Decline the generated data</a>
          <a download href="/file-download?case=expired">Request expired download</a>
          <a download href="/file-download?case=blocked">Request blocked download</a>
          <a download href="/file-download?case=blocked-directly">Request blocked without prompting</a>
          <a id="takeover-blob" download="takeover-blob.txt">Request blob before takeover</a>
        </nav>
        <script>
          const blobUrl = URL.createObjectURL(new Blob([${JSON.stringify(blobContents)}], { type: 'text/plain' }));
          document.getElementById('generated-blob').href = blobUrl;
          document.getElementById('takeover-blob').href = blobUrl;
        </script>` : ''}`)
    })
    const requestedPort = sitePermissionPolicy ? process.env.HYDRA_CEF_LAB_SMOKE_POLICY_PORT : undefined
    const fixturePort = requestedPort === undefined ? 0 : Number(requestedPort)
    if (!Number.isInteger(fixturePort) || fixturePort < 0 || fixturePort > 65535 || requestedPort === '') {
      throw new Error('The Site Permissions policy smoke requires a valid loopback port')
    }
    fixture.listen(fixturePort, '127.0.0.1')
    await once(fixture, 'listening')
    const smoke = filePicker ? '?smoke=file-picker' : annotation ? '?smoke=annotation#fixture'
      : pageControls ? '?smoke=page-controls' : bookmarks ? '?smoke=bookmarks#saved'
        : favicon ? '?smoke=favicon' : documentTools ? `?smoke=document-tools${savePdf ? '&savePdf=1' : ''}${printPdf ? '&printPdf=1' : ''}${shutdownWithPrintSelector ? '&shutdownPrintSelector=1' : ''}${shutdownWithPagePrint ? '&pagePrint=1' : ''}` : devtools ? '?smoke=devtools' : pageShortcuts
          ? '?smoke=page-shortcuts' : tabMenu
          ? `?smoke=${scenario}${tlsProbe ? `&tls=${encodeURIComponent(tlsProbe.href)}` : ''}#keep`
          : contextMenu ? `?smoke=context-menu${contextSearch ? '&search=1' : ''}${contextCopyReceipt ? '&copyReceipt=1' : ''}`
            : agentPointer ? `?smoke=${scenario}` : ''
    url = `http://127.0.0.1:${fixture.address().port}/fixture${smoke}`
    return url
  }

  async function performAgentAction(expectKeyboard, fixtureAction) {
    if (url === undefined) throw new Error('Browser smoke fixture has not started')
    if (annotation) {
      const { menu, decision } = fixtureAction ?? {}
      if (!['Quick annotate', 'Pick element', 'Pick region'].includes(menu)
        || (decision !== undefined && !['OK', 'Cancel'].includes(decision))) throw new Error('Invalid annotation fixture action')
      const driver = join(__dirname, '..', '..', '..', '..', 'packages', 'experimental', 'browser-lab', 'autofill-smoke.ps1')
      await runFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-File', driver,
        '-BrowserProcessId', String(workerPid()), '-DesktopProcessId', String(process.ppid),
        '-Menu', menu, ...decision ? ['-Decision', decision, '-Origin', new URL(url).origin] : []], { timeout: 15_000, windowsHide: true })
      return true
    }
    const menu = fixtureAction?.menu
    if (favicon && menu === 'Wait for the slow favicon') {
      await waitFor(() => delayedIcon !== undefined, 'The Browser did not request the slow favicon')
      return true
    }
    if (favicon && menu === 'Release the slow favicon') {
      assert.ok(delayedIcon)
      delayedIcon.writeHead(200, { 'Content-Type': 'image/png' }).end(redIcon)
      return true
    }
    if (favicon && menu === 'Change the current favicon') {
      const response = await waitFor(() => dynamicIcon, 'The Browser did not request the favicon change')
      response.writeHead(204).end()
      return true
    }
    if (favicon && menu === 'Read saved favicon') {
      const { createBookmarkStore } = require('./native-bookmarks.cjs')
      const entries = await createBookmarkStore(profile).list()
      const saved = entries.find(entry => entry.url === url)
      assert.ok(saved?.favicon?.startsWith('data:image/png;base64,'))
      assert.ok(!JSON.stringify(entries).includes('favicon-smoke=isolated'), 'The bookmark contains profile credentials')
      return saved.favicon
    }
    if (contextMenu) {
      const choose = (label, mode = 'choose') => waitFor(async () => {
        try {
          return { value: await browserPanel('lab-smoke-context-menu', { label, mode }) }
        } catch (error) {
          if (/no visible loopback target|fixture page changed/u.test(error.message)) return false
          throw new Error(`${label}: ${error.message}`)
        }
      }, `The context menu fixture did not become ready for ${label}`).then(({ value }) => value)
      if (['Back', 'Forward', 'Reload'].includes(menu)) {
        if (typeof fixtureAction.expectEnabled === 'boolean') {
          assert.deepEqual(await choose(menu, 'state'), [fixtureAction.expectEnabled], `Expected a single ${menu} item`)
        } else {
          await choose(menu)
        }
        return true
      }
      if (menu === 'Image download policy') {
        const directory = await mkdtemp(join(tmpdir(), 'hydra-cef-context-download-'))
        const settings = { downloadDirectory: directory, askWhereToSave: false, navigationPolicy: 'ask' }
        try {
          const target = new URL('/context-image.png', url).href
          await browserPanel('configure', { ...settings, downloadPolicy: 'block' })
          await choose('Save image as')
          const blocked = await waitFor(async () => (await browserPanel('downloads')).find(entry =>
            entry.url === target && entry.state === 'cancelled'), 'The Browser did not block the context image download')
          assert.deepEqual(await readdir(directory), [])
          await browserPanel('configure', { ...settings, downloadPolicy: 'allow' })
          await choose('Save image as')
          const saved = await waitFor(async () => (await browserPanel('downloads')).find(entry =>
            entry.url === target && entry.id !== blocked.id && entry.state === 'completed'), 'The Browser did not save the allowed context image')
          const files = await readdir(directory)
          assert.deepEqual(files, ['context-image.png'])
          assert.equal(saved.path, join(await realpath(directory), files[0]))
          assert.deepEqual(await readFile(saved.path), contextImage)
        } finally {
          for (const name of await readdir(directory)) await unlink(join(directory, name))
          await rmdir(directory)
        }
        return true
      }
      if (menu === 'Copy link address' || menu === 'Copy image address') {
        const receipt = await choose(menu, 'copy-payload')
        const target = new URL(menu === 'Copy link address' ? '/link-destination?q=menu#section' : '/context-image.png', url).href
        const text = `${target}\0`
        assert.deepEqual(receipt.utf16, Array.from({ length: text.length }, (_, index) => text.charCodeAt(index)))
        return contextCopyReceipt ? receipt.utf16 : true
      }
      if (menu === 'Copy' || menu === 'Search Google for') {
        const details = await choose(menu, 'inspect')
        assert.equal(details.selection, 'Hydra menu & text + thử 🔍')
        if (menu === 'Copy') {
          await choose(menu)
          const expected = JSON.stringify([true, true, details.selection])
          await waitFor(async () => {
            const { tabs, activeTabId } = await browserPanel('lab-tabs')
            return tabs.some(tab => tab.id === activeTabId && tab.title === expected)
          }, 'Chromium Copy did not deliver a trusted, cancelled copy event for the selection')
        }
        if (menu === 'Search Google for' && contextSearch) await choose(menu)
        return true
      }
      assert.ok(['Open link in new tab', 'Open image in new tab'].includes(menu))
      await choose(menu)
      return true
    }
    if (pageShortcuts && menu === 'Read page shortcut visits') return { visits: shortcutVisits, assets: shortcutAssets }
    if (savePdf && menu === 'Prepare PDF export') {
      pdfDirectory = await mkdtemp(join(profile, 'save-pdf-'))
      await browserPanel('configure', { downloadDirectory: pdfDirectory })
      return true
    }
    if (savePdf && ['Cancel PDF export', 'Save PDF export'].includes(menu)) {
      assert.ok(pdfDirectory)
      const action = menu.startsWith('Cancel') ? 'Cancel' : 'Save'
      const filename = 'browser-print-fixture.pdf'
      const output = join(pdfDirectory, filename)
      const driver = join(__dirname, '..', '..', '..', '..', 'packages', 'experimental', 'browser-lab', 'save-as-smoke.ps1')
      await runFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-File', driver, '-BrowserProcessId', String(workerPid()),
        '-ExpectedName', 'page.pdf', '-Action', action, '-Destination', output], { timeout: 20_000, windowsHide: true })
      if (action === 'Cancel') {
        assert.deepEqual(await readdir(pdfDirectory), [])
      } else {
        await waitForPdf(output)
        assert.deepEqual(await readdir(pdfDirectory), [filename])
      }
      return true
    }
    if ((pageControls && ['Find shortcut', 'Zoom in shortcut', 'Reset zoom shortcut'].includes(menu))
      || (pageShortcuts && ['F5 shortcut', 'Ctrl+R shortcut', 'Shift+F5 shortcut', 'Ctrl+Shift+R shortcut', 'Address shortcut'].includes(menu))
      || (bookmarks && menu === 'Bookmark shortcut')
      || (devtools && ['DevTools shortcut', 'Inspect menu', 'Verify DevTools window', 'Verify DevTools closed', 'Verify inspected element'].includes(menu))
      || (tabMenu && ['New tab shortcut', 'Close tab shortcut', 'Next tab shortcut', 'Previous tab shortcut',
        'First tab shortcut', 'Second tab shortcut', 'Third tab shortcut'].includes(menu))
      || (documentTools && ['Source shortcut', 'Source menu', 'Print shortcut', 'Print menu', 'List print windows', 'Cancel print'].includes(menu))
      || (printPdf && menu === 'Print to PDF') || (shutdownWithPrintSelector && menu === 'Inspect print')) {
      const driver = join(__dirname, '..', '..', '..', '..', 'packages', 'experimental', 'browser-lab', 'autofill-smoke.ps1')
      const timeout = menu === 'Print to PDF' ? 40_000 : ['Print shortcut', 'Print menu', 'Cancel print', 'Inspect print'].includes(menu) ? 28_000 : 15_000
      const expectedUrl = fixtureAction?.url
      if (menu.startsWith('Verify ') && ![url, new URL('/other', url).href].includes(expectedUrl)) throw new Error('Invalid fixture DevTools target')
      const previousPrintWindows = fixtureAction?.previousPrintWindows
      const pendingPrint = ['Cancel print', 'Print to PDF', 'Inspect print'].includes(menu)
      if (pendingPrint && (typeof previousPrintWindows !== 'string' || !/^(?:\d+(?:,\d+)*)?$/u.test(previousPrintWindows))) {
        throw new Error('The print fixture needs its initial window list')
      }
      const leavePrintOutputOpen = menu === 'Print to PDF' && shutdownWithPrintOutput
      const output = menu === 'Print to PDF' && !leavePrintOutputOpen
        ? join(await mkdtemp(join(profile, 'spool-pdf-')), 'browser-spooled-fixture.pdf') : undefined
      const pid = workerPid()
      const result = await runFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-File', driver,
        '-BrowserProcessId', String(pid), '-DesktopProcessId', String(process.ppid), '-Menu', menu,
        ...menu.startsWith('Verify ') ? ['-ExpectedUrl', expectedUrl] : [],
        ...(pendingPrint && previousPrintWindows ? ['-PreviousPrintWindows', previousPrintWindows] : []),
        ...(pageControls && menu === 'Reset zoom shortcut' && fixtureAction?.keepPageFocus === true ? ['-KeepPageFocus'] : []),
        ...(output ? ['-PrintDestination', output] : []),
        ...(leavePrintOutputOpen ? ['-LeavePrintOutputOpen'] : [])],
      { timeout, windowsHide: true })
      if (output) await waitForPdf(output)
      if (leavePrintOutputOpen) return 'pending-print-output'
      if (menu === 'Inspect print') {
        const printWindow = result.stdout.trim()
        assert.match(printWindow, /^[1-9]\d*$/u)
        pendingPrintSelector = { driver, pid, printWindow }
      }
      if (menu === 'List print windows' || menu === 'Cancel print') return result.stdout.trim()
      return true
    }
    const { launchManagedBrowser } = await import('@hydraharness/harness-browser-runtime')
    const downloadPrefix = !saveAs && process.env.HYDRA_CEF_LAB_SMOKE_REVEAL_DOWNLOAD === '1'
      ? 'hydra-cef-download, tệp-' : 'hydra-cef-download-'
    const directory = downloads ? await mkdtemp(join(shutdownWithSaveAs ? profile : tmpdir(), downloadPrefix)) : ''
    const permissions = []
    const launch = (experimentalScriptExecution = false) => launchManagedBrowser({
        width: 640, height: 480, show: false, startupTimeoutMs: 12_000, actionTimeoutMs: 12_000, readinessTimeoutMs: 8_000,
        experimentalScriptExecution,
        downloadDirectory: directory, askWhereToSave: false, navigationPolicy: media ? 'allow' : 'ask', downloadPolicy: 'ask',
        ...(downloads || navigation || frameForms || media || sitePermissions) ? { onPermission: (request, signal) => {
          const decide = Promise.withResolvers()
          permissions.push({ request, signal, decide })
          return decide.promise
        } } : {},
    })
    if (favicon && menu === 'Inspect agent inventory') {
      const child = await launch()
      try {
        const state = await child.call('get_browser_state', { inventoryOnly: true })
        assert.ok(state.tabs.length > 0)
        assert.ok(state.tabs.every(tab => !('favicon' in tab)), 'The agent inventory includes image data')
        return true
      } finally {
        await child.close()
      }
    }
    if (agentPointer) {
      const inspector = process.env.HYDRA_CEF_LAB_SMOKE_POINTER_INSPECTOR
      const inspectPointer = inspector === undefined ? undefined : async expected => {
        const result = await runFile(process.env.HYDRA_CEF_LAB_SMOKE_POINTER_PYTHON, ['-I', '-B', inspector,
          '--worker', String(workerPid()), '--desktop', process.env.HYDRA_CEF_LAB_SMOKE_PRIVATE_DESKTOP,
          '--expect', expected], { timeout: 7_000, windowsHide: true })
        return JSON.parse(result.stdout)
      }
      return verifyAgentPointer({ launch, browserPanel, url, pages: agentPointerPages, gate: agentPointerGate, waitFor, readBox, inspectPointer })
    }
    if (documentTools) {
      if (shutdownWithPagePrint && menu === 'Request page print') {
        await waitFor(() => pagePrintRequest !== undefined, 'The fixture did not request a print signal')
        pagePrintRequest.writeHead(204).end()
        return true
      }
      if (menu === 'Verify source activity') {
        await waitFor(() => fixtureExecutions > 0, 'The original document never executed its script')
        assert.equal(fixtureExecutions, 1, 'The source view executed the original document')
        return true
      }
      const tabId = fixtureAction?.tabId
      assert.ok(Number.isSafeInteger(tabId) && tabId > 0)
      const browser = await launch()
      try {
        const state = await browser.call('get_browser_state', { inventoryOnly: true })
        assert.ok(state.tabs.every(tab => tab.id !== tabId))
        await assert.rejects(browser.call('lab_claim_tab', { tabId }), /source tab is available to the user only/iu)
        return true
      } finally { await browser.close() }
    }
    if ((tabMenu && menu === 'Agent tab shortcuts') || (pageShortcuts && menu === 'Agent address shortcut')) {
      assert.ok(tabShortcutAgent)
      const initial = await browserPanel('lab-tabs')
      assert.equal(initial.activeTabId, (await browserPanel('lab-status')).tabId)
      assert.equal((await tabShortcutAgent.call('click_element', { target: 'input' })).success, true)
      for (const key of pageShortcuts ? ['Control+l'] : ['Control+Tab', 'Control+1']) {
        assert.equal((await tabShortcutAgent.call('press', { key })).success, true)
        assert.equal((await browserPanel('lab-tabs')).activeTabId, initial.activeTabId)
      }
      return true
    }
    if (devtools || tabMenu || pageShortcuts) {
      const tabId = fixtureAction?.tabId
      assert.ok(Number.isSafeInteger(tabId) && tabId > 0)
      const browser = await launch()
      try {
        assert.equal(await browser.call('lab_claim_tab', { tabId }), tabId)
        if (tabMenu || pageShortcuts) tabShortcutAgent = browser
        await waitFor(async () => !(await browserPanel('lab-status')).running, 'The fixture did not release the inspected agent tab', pageShortcuts ? 35_000 : 20_000)
        return { tabId }
      } finally {
        if (tabMenu || pageShortcuts) tabShortcutAgent = undefined
        await browser.close()
      }
    }
    if (pageControls || bookmarks) {
      const browser = await launch()
      try {
        if (bookmarks && menu === 'Agent navigation rule') {
          await assert.rejects(browser.call('navigate', { url }), /block/iu)
          return true
        }
        const tabId = await browser.call('lab_claim_tab', {})
        await waitFor(async () => !(await browserPanel('lab-status')).running, 'The fixture did not take over the agent tab', 20_000)
        return { tabId }
      } finally { await browser.close() }
    }
    if (sitePermissionPolicy) return await verifySitePermissionPolicy({ launch, permissions, browserPanel, fixture: url,
      profile, waitFor, readUntil, restore: process.env.HYDRA_CEF_LAB_SMOKE_POLICY_RESTORE === '1' })
    if (sitePermissions) return await verifySitePermissions(launch, permissions, browserPanel, url)
    if (autofill) {
      const origin = new URL(url).origin
      assert.deepEqual(await browserPanel('autofill-status'), { available: true })
      const login = await browserPanel('autofill-save-login', { origin, username: autofillUser, password: autofillPassword })
      const contact = await browserPanel('autofill-save-contact', { label: autofillName, fields: { name: autofillName, countryCode: 'VN' } })
      assert.equal('password' in login, false)
      assert.deepEqual(await browserPanel('autofill-list-logins'), [login])
      assert.deepEqual(await browserPanel('autofill-list-contacts'), [contact])
      assert.deepEqual((await browserPanel('autofill-get-contact', { id: contact.id })).fields, { name: autofillName, countryCode: 'VN' })
      const encrypted = await readFile(join(profile, 'browser-autofill.json'), 'utf8')
      assert.deepEqual(Object.keys(JSON.parse(encrypted)), ['version', 'ciphertext'])
      assert.ok(![autofillPassword, autofillUser, autofillName].some(value => encrypted.includes(value)))
      const driver = join(__dirname, '..', '..', '..', '..', 'packages', 'experimental', 'browser-lab', 'autofill-smoke.ps1')
      const choose = (menu, decision = '') => runFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-File', driver,
        '-BrowserProcessId', String(workerPid()), '-DesktopProcessId', String(process.ppid),
        '-Menu', menu, ...decision ? ['-Decision', decision, '-Origin', origin] : []], { timeout: 15_000, windowsHide: true })
      await choose('Autofill login')
      await waitFor(() => autofillChanges.some(change => change.login && change.untouched), 'CEF did not fill the sign-in form')
      await choose('Autofill contact', 'Cancel')
      assert.equal(autofillChanges.some(change => change.contact), false)
      await choose('Autofill contact', 'OK')
      await waitFor(() => autofillChanges.some(change => change.contact && change.login && change.untouched), 'CEF did not fill the confirmed contact')
      const other = await browserPanel('open-url', { url: remoteOrigin })
      assert.equal(other.success, true)
      await choose('Autofill login', 'Disabled')
      const scoped = await launch()
      try {
        await scoped.call('lab_claim_tab', {})
        await assert.rejects(scoped.call('lab_autofill_fill', { ticket: 1, data: {} }), /unavailable in the CEF lab/)
      } finally { await scoped.close() }
      assert.deepEqual(otherAutofillChanges, [], 'The other origin received an Autofill change')
      assert.equal(await browserPanel('autofill-remove-login', { id: login.id }), true)
      assert.equal(await browserPanel('autofill-remove-contact', { id: contact.id }), true)
      assert.deepEqual(await browserPanel('autofill-list-logins'), [])
      assert.deepEqual(await browserPanel('autofill-list-contacts'), [])
      return { tabId: other.tabId, title: 'Browser Autofill fixture', autofill: true }
    }
    let child
    try {
      child = await launch()
      let assignedTabId
      if (browserPanel !== undefined) {
        const inventory = await child.call('get_browser_state', { inventoryOnly: true })
        assert.ok(inventory.activeTabId > 0)
        assert.equal(inventory.tabs.some(tab => tab.controlled), false)
        if (diagnostics) {
          for (const method of ['get_cdp_target', 'cdp_command', 'cdp_read_events']) {
            await assert.rejects(child.call(method, { tabId: inventory.activeTabId }), /Full CDP access is disabled/u)
          }
          assert.equal((await browserPanel('lab-status')).running, false)
        }
        assignedTabId = await child.call('lab_claim_tab', {})
        assert.equal(assignedTabId, inventory.activeTabId)
        assert.equal((await browserPanel('lab-status')).tabId, assignedTabId)
      }
      if (expectKeyboard && !filePicker) {
        const snapshot = await readUntil(child, state => state.content?.includes('Native typing confirmed'), 3_000)
        if (!snapshot.content?.includes('Native typing confirmed')) {
          throw new Error(`The Browser input did not receive letters and Backspace: ${snapshot.content}`)
        }
      }
      const before = await child.call('get_browser_state', {})
      if (before.url !== url || !before.content?.includes('Confirm native panel')) throw new Error('Agent did not adopt the user-opened tab')
      let otherTabId
      let screenshots
      let shownClip
      if (browserPanel !== undefined && scenario === 'browser') {
        const clip = { x: 18, y: 100, width: 48, height: 36 }
        const captures = [
          await captureWhenShown(child, {}),
          await captureWhenShown(child, { fullPage: true }),
          await captureWhenShown(child, { clip }),
        ]
        for (const png of captures) {
          assert.equal(png.tabId, before.tabId)
          assert.equal(png.url, url)
          assert.equal(png.mediaType, 'image/png')
          assert.ok(Number.isFinite(Date.parse(png.capturedAt)))
          const bytes = Buffer.from(png.data, 'base64')
          assert.equal(png.bytes, bytes.length)
          assert.equal(bytes.toString('ascii', 12, 16), 'IHDR')
          assert.equal(png.width, bytes.readUInt32BE(16))
          assert.equal(png.height, bytes.readUInt32BE(20))
        }
        const [viewport, full, clipped] = captures
        shownClip = clipped
        assert.deepEqual(captures.map(png => png.mode), ['viewport', 'full-page', 'clip'])
        assert.deepEqual(clipped.clip, clip)
        assert.ok(full.height > viewport.height && full.height <= 2_000)
        assert.ok(clipped.width < viewport.width && clipped.height < viewport.height)
        await assert.rejects(child.call('browser_screenshot', { tabId: before.tabId }), /does not accept tabId/)
        await assert.rejects(child.call('browser_screenshot', { clip: { ...clip, x: 100_000 } }), /bounds/)
        screenshots = captures.map(({ mode, width, height }) => ({ mode, width, height }))
      }
      if (browserPanel !== undefined) {
        const other = await browserPanel('open-url', { url: new URL('/other', url).href })
        if (!other.success || other.tabId === before.tabId) throw new Error('The user did not get a separate Browser tab')
        otherTabId = other.tabId
        for (const tabId of [assignedTabId, otherTabId]) {
          await browserPanel('lab-select-tab', { tabId })
          const tabs = await child.call('get_browser_state', { inventoryOnly: true })
          assert.equal(tabs.activeTabId, tabId)
          assert.equal(tabs.tabId, assignedTabId)
          assert.deepEqual(tabs.tabs.filter(tab => tab.controlled).map(tab => tab.id), [assignedTabId])
        }
        await assert.rejects(child.call('lab_observe', { tabId: otherTabId }), /tab is unavailable/)
        await assert.rejects(child.call('lab_claim_tab', { tabId: otherTabId }), /tab is unavailable/)
        assert.equal(await child.call('lab_claim_tab', { tabId: assignedTabId }), assignedTabId)
        if (scenario === 'browser') {
          await assert.rejects(child.call('browser_screenshot', {}), /Show the agent's tab/)
          const assigned = await child.call('lab_observe', { tabId: assignedTabId })
          const target = { tabId: assignedTabId, document: assigned.document }
          await assert.rejects(child.call('lab_screenshot', { ...target, tabId: otherTabId }), /does not own the screenshot tab/)
          await assert.rejects(child.call('lab_screenshot', { ...target, document: target.document + 1 }), /observed document changed/)
          const viewport = await child.call('lab_screenshot', target)
          const full = await child.call('lab_screenshot', { ...target, fullPage: true })
          const clip = await child.call('lab_screenshot', { ...target, clip: shownClip.clip })
          const hidden = [viewport, full, clip]
          for (const png of hidden) {
            assert.equal(png.tabId, assignedTabId)
            assert.equal(png.url, url)
          }
          assert.deepEqual(hidden.map(png => png.mode), ['viewport', 'full-page', 'clip'])
          assert.ok(full.height > viewport.height && full.height <= 2_000)
          assert.equal(clip.data, shownClip.data, 'The background clip does not match the assigned tab pixels')
          assert.equal((await child.call('get_browser_state', { inventoryOnly: true })).activeTabId, otherTabId)
          screenshots.push(...hidden.map(({ mode, width, height }) => ({ mode: `assigned-${mode}`, width, height })))
        }
      }
      let clicked
      if (assignedTabId === undefined) {
        clicked = await child.call('click_element', { name: 'Confirm native panel' })
      } else {
        const page = await child.call('lab_observe', { tabId: assignedTabId })
        const node = page.nodes.find(node => node.role?.value === 'button' && node.name?.value === 'Confirm native panel')?.backendDOMNodeId
        assert.equal(page.tabId, assignedTabId)
        assert.equal(page.activeTabId, otherTabId)
        assert.ok(Number.isSafeInteger(node))
        clicked = await child.call('lab_act', { tabId: assignedTabId, document: page.document, node, action: 'click' })
      }
      if (!clicked.success) throw new Error(`Browser click failed: ${clicked.message}`)
      const after = await readUntil(child, state => {
        if (before.tabId !== state.tabId || state.url !== url) throw new Error('The agent action changed the assigned tab or fixture URL')
        if (otherTabId !== undefined && state.activeTabId !== otherTabId) throw new Error('Agent control switched the visible user tab')
        return state.content?.includes('Native click confirmed')
      }, 4_000)
      const tab = after.tabs?.find(tab => tab.url === url)
      if (tab === undefined) throw new Error('Browser snapshot did not identify the fixture tab')
      let popupTabId
      let agentDialogs
      if (otherTabId !== undefined && scenario === 'browser') {
        const inventory = await child.call('get_browser_state', { inventoryOnly: true })
        if (inventory.content !== '' || inventory.tabs?.find(item => item.controlled)?.id !== tab.id) {
          throw new Error('Browser inventory did not distinguish the agent tab without reading its page')
        }
        const other = inventory.tabs.find(item => item.id === otherTabId)
        if (other?.active !== true || other.status !== 'complete' || 'controlled' in other || 'origin' in other) {
          throw new Error('Browser inventory did not provide the expected user-tab metadata')
        }
        const popup = await child.call('click_element', { name: 'Open fixture popup' })
        if (!popup.success) throw new Error('Browser could not activate the fixture popup')
        const popupUrl = new URL('/popup', url).href
        const state = await readUntil(child, state => {
          if (state.tabId !== tab.id || state.activeTabId !== otherTabId) throw new Error('The popup changed the agent or user tab')
          return state.tabs?.some(item => item.url === popupUrl)
        }, 6_000)
        popupTabId = state.tabs?.find(item => item.url === popupUrl)?.id
        if (popupTabId === undefined || popupTabId === tab.id || popupTabId === otherTabId) throw new Error('CEF did not open a separate popup tab')
        const route = new URL('/fixture-route', url).href
        assert.equal((await child.call('click_element', { name: 'Change fixture route' })).success, true)
        const routed = await readUntil(child, current => current.url === `${route}#section`, 4_000)
        assert.equal(routed.url, `${route}#section`)
        assert.equal(routed.activeTabId, otherTabId)
        const popupHistory = await child.call('search_browser_history', { query: 'FIXTURE POPUP HISTORY', limit: 1 })
        assert.equal(popupHistory[0]?.url, popupUrl)
        assert.equal(popupHistory[0]?.title, 'Fixture popup history')
        assert.equal('id' in popupHistory[0], false)
        const routeHistory = await child.call('search_browser_history', { query: 'fixture-route', limit: 1 })
        assert.equal(routeHistory[0]?.url, route)
        await assert.rejects(child.call('search_browser_history', { query: '', limit: 1 }), /history query/)
      }

      if (otherTabId !== undefined && dialogs) {
        let lastDialog
        for (const [kind, accept, result, promptText] of [
          ['alert', true, 'Agent alert accepted'],
          ['confirm', false, 'Agent cancelled'],
          ['prompt', true, 'Agent prompt verified', 'agent text'],
        ]) {
          assert.equal((await child.call('click_element', { name: `Trigger fixture ${kind}` })).success, true)
          const dialogState = await child.call('lab_observe', {})
          assert.equal(dialogState.activeTabId, otherTabId)
          assert.equal(dialogState.tabId, tab.id)
          assert.equal(dialogState.dialog?.kind, kind)
          assert.equal(dialogState.dialog?.message, `Agent ${kind} fixture`)
          assert.equal(Object.hasOwn(dialogState.dialog, 'defaultPrompt'), false)
          const dialogId = dialogState.dialog.id
          if (lastDialog !== undefined) await assert.rejects(child.call('handle_dialog', { dialogId: lastDialog, accept }), /expired/)
          await assert.rejects(child.call('handle_dialog', { tabId: otherTabId, accept }), /unavailable/)
          assert.equal((await child.call('handle_dialog', { dialogId, accept, promptText })).success, true)
          const finished = await readUntil(child, state => state.content?.includes(result), 4_000)
          assert.ok(finished.content?.includes(result))
          lastDialog = dialogId
        }
        assert.equal((await child.call('click_element', { name: 'Protect fixture changes' })).success, true)
        const savedControl = await child.call('find_element', { text: 'Verify retained document' })
        const staleRef = /button "Verify retained document"[^\n]*\[ref=(e\d+)\]/u.exec(savedControl.message)?.[1]
        assert.ok(staleRef, JSON.stringify(savedControl))
        const destination = new URL('/after-protected-page', url).href
        assert.equal((await child.call('navigate', { url: destination })).dialogOpen, true)
        const beforeUnload = await child.call('lab_observe', {})
        assert.equal(beforeUnload.dialog?.kind, 'before-unload')
        assert.equal((await child.call('handle_dialog', { dialogId: beforeUnload.dialog.id, accept: false })).success, true)
        const retained = await readUntil(child, state => state.url === url && state.settled && state.content?.includes('Unsaved fixture draft'), 4_000)
        assert.equal(retained.url, url)
        assert.equal(retained.activeTabId, otherTabId)
        assert.match(retained.content, /Unsaved fixture draft/u)
        const retainedControl = await child.call('find_element', { text: 'Verify retained document' })
        const freshRef = /button "Verify retained document"[^\n]*\[ref=(e\d+)\]/u.exec(retainedControl.message)?.[1]
        assert.ok(freshRef, JSON.stringify(retainedControl))
        assert.notEqual(freshRef, staleRef)
        await assert.rejects(child.call('click_element', { target: staleRef }), /reference expired/)
        assert.equal((await child.call('click_element', { target: freshRef })).success, true)
        assert.match((await readUntil(child, state => state.content?.includes('Retained document accepted the click'), 4_000)).content,
          /Retained document accepted the click/u)
        await browserPanel('lab-select-tab', { tabId: tab.id })
        const screenshot = await captureWhenShown(child, {})
        assert.equal(screenshot.tabId, tab.id)
        assert.equal(screenshot.url, url)
        assert.equal(Buffer.from(screenshot.data, 'base64').toString('ascii', 12, 16), 'IHDR')
        await browserPanel('lab-select-tab', { tabId: otherTabId })
        assert.equal((await child.call('navigate', { url: destination })).dialogOpen, true)
        const retry = await child.call('lab_observe', {})
        assert.equal(retry.dialog?.kind, 'before-unload')
        assert.equal((await child.call('handle_dialog', { dialogId: retry.dialog.id, accept: true })).success, true)
        const reopened = await readUntil(child, state => state.url === destination && state.settled, 4_000)
        assert.equal(reopened.url, destination)
        assert.ok(reopened.content?.includes('Confirm native panel'))
        agentDialogs = true
      }
      if (uploads) await verifyUpload(child, after, otherTabId)
      if (drops) await verifyDrop(child, after, otherTabId)
      if (navigation) {
        for (const [method, args] of [
          ['open_new_tab', {}], ['switch_to_tab', { tabId: otherTabId }], ['close_tab', { tabId: otherTabId }],
        ]) await assert.rejects(child.call(method, args), /stays on its assigned tab/u)
        await verifyNavigation(child, browserPanel, assignedTabId, otherTabId, url, remoteOrigin, finalOrigin, received, permissions)
        await child.close()
        await verifyAgentTabs(launch, browserPanel, assignedTabId, otherTabId, url, remoteOrigin, received, permissions)
      }
      if (diagnostics) {
        await verifyCdp(child, assignedTabId, otherTabId)
        await verifyDiagnostics(child, browserPanel, assignedTabId, otherTabId, launch)
        await child.close()
        await verifyPageScripts(launch, browserPanel, assignedTabId, otherTabId)
      }
      if (filePicker) await verifyFilePicker(child, browserPanel, assignedTabId, otherTabId, url, pickerResults, workerPid)
      if (osDrop) await verifyOsDrop(child, browserPanel, assignedTabId, otherTabId, url, osDropResults, workerPid)
      if (forms) await verifyForms(child, after, otherTabId)
      if (frameForms) await verifyFrameForms(child, browserPanel, after, otherTabId, remoteOrigin, frameReceipts, permissions)
      if (media) {
        await verifyMedia(child, browserPanel, assignedTabId, otherTabId, url, remoteOrigin, frameMedia, permissions, launch)
        await verifyUserMedia(browserPanel, otherTabId, url, userMediaReceipts)
      }
      if (profileData) await verifyProfileData(child, browserPanel, assignedTabId, otherTabId, url, remoteOrigin, profileState)
      let saveAsResult
      let downloadRevealed
      if (saveAs) {
        saveAsResult = await verifySaveAs(child, browserPanel, url, directory, permissions, otherTabId, workerPid, saveAsInterruption)
        if (shutdownWithSaveAs) pendingSaveAsDirectory = directory
        if (saveAsResult.saveAsTakeover) {
          const successor = await launch()
          try {
            assert.equal(await successor.call('lab_claim_tab', { tabId: assignedTabId }), assignedTabId)
            const restored = await verifySaveAs(successor, browserPanel, url, directory, permissions, otherTabId, workerPid)
            assert.equal(restored.saveAs, true)
            saveAsResult.saveAsAfterReassignment = true
          } finally {
            await successor.close()
          }
        }
      } else if (downloads) downloadRevealed = await verifyDownload(child, browserPanel, url, directory, permissions, otherTabId)
      const waitTiming = process.env.HYDRA_CEF_LAB_SMOKE_WAIT_TIMING === '1'
        ? await verifyWaitTiming(child, browserPanel === undefined ? undefined : new URL('/wait-replacement', url).href, browserPanel, launch)
        : undefined
      const scrollRouting = process.env.HYDRA_CEF_LAB_SMOKE_SCROLL_ROUTING === '1'
        ? await verifyScrollRouting(child, new URL('/scroll-routing', url).href, tab.id, otherTabId)
        : undefined
      const scrollPanes = process.env.HYDRA_CEF_LAB_SMOKE_SCROLL_PANES === '1'
        ? await verifyScrollPanes(child, new URL('/scroll-panes', url).href, tab.id, otherTabId)
        : undefined
      const cssSelectors = process.env.HYDRA_CEF_LAB_SMOKE_CSS_SELECTORS === '1'
        ? await verifyCssSelectors(child, new URL('/css-selectors', url).href, tab.id, otherTabId)
        : undefined
      const cssPseudos = process.env.HYDRA_CEF_LAB_SMOKE_CSS_PSEUDOS === '1'
        ? await verifyCssSelectors(child, new URL('/css-pseudos', url).href, tab.id, otherTabId)
        : undefined
      return { tabId: tab.id, title: 'Native Browser fixture', ...(expectKeyboard && !filePicker) ? { keyboardInput: 'ab' } : {},
        ...(waitTiming === undefined ? {} : { waitTiming }),
        ...(scrollRouting === undefined ? {} : { scrollRouting }),
        ...(scrollPanes === undefined ? {} : { scrollPanes }),
        ...(cssSelectors === undefined ? {} : { cssSelectors }),
        ...(cssPseudos === undefined ? {} : { cssPseudos }),
        ...(otherTabId === undefined ? {} : { userTabId: otherTabId, tabAssignment: true, popupTabId, screenshots, agentDialogs }),
        ...(uploads ? { agentUploads: true } : {}), ...(downloads ? { agentDownloads: true } : {}), ...(drops ? { agentDrops: true } : {}),
        ...saveAsResult,
        ...(downloadRevealed ? { downloadRevealed } : {}),
        ...(navigation ? { crossOriginNavigation: true, agentTabManagement: true } : {}),
        ...(diagnostics ? { consoleAndNetwork: true, pageScripts: true } : {}), ...(filePicker ? { manualFilePicker: true } : {}),
        ...(osDrop ? { manualOsDrop: true } : {}), ...(forms ? { structuredForms: true } : {}),
        ...(frameForms ? { iframeForms: true } : {}), ...(media ? { mediaPermissions: true, userMediaPermissions: true } : {}),
        ...(profileData ? { profileData: true, backgroundFetchCleared: true } : {}) }
    } finally {
      await child?.close()
      if (downloads && directory !== pendingSaveAsDirectory) {
        for (const name of await readdir(directory)) await unlink(join(directory, name))
        await rmdir(directory)
      }
    }
  }

  function stop() {
    fixture?.close()
    fixture?.closeAllConnections()
    for (const server of external) { server.close(); server.closeAllConnections() }
  }

  async function verifyShutdown() {
    if (pendingPrintSelector !== undefined) {
      const { driver, pid, printWindow } = pendingPrintSelector
      await runFile('powershell.exe', ['-NoProfile', '-NonInteractive', '-File', driver,
        '-BrowserProcessId', String(pid), '-DesktopProcessId', String(process.ppid), '-Menu', 'Verify print closed',
        '-PrintWindow', printWindow], { timeout: 6_000, windowsHide: true })
    }
    if (pendingSaveAsDirectory === undefined) return
    const ledger = JSON.parse(await readFile(join(profile, 'cef-hydra-profile.json'), 'utf8'))
    const target = new URL('/file-download?case=cancel', url).href
    const records = ledger.downloads.filter(entry => entry.url === target)
    assert.equal(records.length, 1)
    assert.equal(records[0].state, 'cancelled')
    assert.equal(records[0].path, '')
    assert.deepEqual(await readdir(pendingSaveAsDirectory), [])
    await rmdir(pendingSaveAsDirectory)
  }

  return { openFixture, performAgentAction, stop, verifyShutdown }
}

module.exports = { createBrowserSmoke }
