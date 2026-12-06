// Exercise the shipped Browser tools through a built CLI and a loopback model.
import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { setTimeout as delay } from 'node:timers/promises'
import { observeDropSession as observeSessionResults } from './browser-native-drop-smoke.mjs'
import { keyActions, keyControls, keyScript, verifyKeyReceipts } from './fixtures/browser-native-keys.mjs'
import { popupFixture } from './fixtures/browser-native-popups.mjs'
import { observePopupApprovalLog, popupSessionActivity } from './fixtures/browser-native-popup-approval.mjs'

const surface = process.argv[2] ?? 'desktop'
const pageActions = process.argv.includes('--page-actions')
const pageKeys = process.argv.includes('--page-keys')
const pagePopups = process.argv.includes('--page-popups')
const popupPolicy = process.argv.includes('--popup-policy')
const popups = pagePopups ? popupFixture({ policy: popupPolicy }) : undefined
const formFill = process.argv.includes('--form-fill')
const dialogs = process.argv.includes('--dialogs')
const hidden = process.argv.includes('--hidden')
const checkNavigationReadiness = surface === 'desktop' && hidden && !pageActions && !dialogs && !formFill
assert.ok(['desktop', 'web', 'headless'].includes(surface))
if (pageActions) assert.equal(surface, 'desktop')
if (pageKeys) { assert.equal(pageActions, true); assert.equal(hidden, true) }
if (pagePopups) { assert.equal(pageActions, true); assert.equal(hidden, true); assert.equal(pageKeys, false) }
if (popupPolicy) assert.equal(pagePopups, true)
if (formFill) { assert.equal(surface, 'desktop'); assert.equal(pageActions, false); assert.equal(dialogs, false) }
if (dialogs) { assert.equal(surface, 'desktop'); assert.equal(pageActions, false) }
if (hidden) { assert.equal(surface, 'desktop'); assert.equal(dialogs, false) }
if (surface === 'desktop') assert.equal(process.platform, 'win32')
const home = mkdtempSync(join(tmpdir(), 'Hydra Browser Agent '))
const cwd = fileURLToPath(new URL('../../..', import.meta.url))
const cli = resolve(process.env.HYDRA_TEST_CLI_ENTRY ?? join(cwd, 'apps', 'cli', 'lib', 'bin.js'))
const pageText = 'Hydra controlled Browser'
const screenshotActions = surface === 'desktop' && !pageActions && !dialogs && !formFill ? [
  ['browser_screenshot', { full_page: true, filename: 'native-agent-full.png' }],
  ['browser_screenshot', { clip: { x: 8, y: 12, width: 80, height: 40 }, filename: 'native-agent-clip.png' }],
  ['browser_screenshot', { clip: { x: 100_000, y: 12, width: 80, height: 40 }, filename: 'native-agent-invalid.png' }],
] : []
// The core phase has eight actions. Popup setup contains navigation and observation.
const afterCaptures = step => step + screenshotActions.length + (formFill ? 2 : popups ? 2 - 8 : pageActions ? 3 : 0)
  + (pageKeys ? keyActions.length : 0) + (popups ? popups.actions().length : 0)
const calls = []
const pageReceipts = new Set()
const keyReceipts = []
const personalKeyReceipts = []
const keyResults = new Map()
let keyProof
const popupResults = new Map()
let popupProof
let failure
let primaryFailure
let oldIndex
let formIndex
let hydraHost
const server = createServer(async (request, response) => {
  try {
    if (popups && await popups.handle(request, response)) return
    if (pageKeys && request.method === 'POST' && ['/key-receipt', '/personal-key-receipt'].includes(request.url)) {
      const receipt = JSON.parse((await Array.fromAsync(request)).map(chunk => chunk.toString()).join(''))
      ;(request.url === '/key-receipt' ? keyReceipts : personalKeyReceipts).push(receipt)
      response.writeHead(204).end()
      return
    }
    if ((pageActions || formFill) && request.method === 'POST' && request.url === '/page-receipt') {
      pageReceipts.add((await Array.fromAsync(request)).map(chunk => chunk.toString()).join(''))
      response.writeHead(204).end()
      return
    }
    if (request.method === 'GET' && (request.url === '/history-personal' || pagePopups && request.url.startsWith('/history-personal?'))) {
      response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', ...popups?.headers(request, true) }).end(
        '<!doctype html><title>Personal history fixture</title><p>Personal visit</p>'
          + (pageKeys ? '<script>document.onkeydown=e=>void fetch("/personal-key-receipt",{method:"POST",body:JSON.stringify({key:e.key})})</script>' : ''),
      )
      return
    }
    if (request.method === 'GET' && ['/agent', '/agent?new-document'].includes(request.url)) {
      if (checkNavigationReadiness && request.url === '/agent') await delay(500)
      const controls = formFill ? '<form id="form"><input id="value" aria-label="Value">'
        + '<input id="check" aria-label="Agree" type="checkbox"><input id="radio" aria-label="Plan" type="radio">'
        + '<select id="choice" aria-label="Choice"><option>First</option><option>Second</option></select>'
        + '<input id="replace-first" aria-label="First"><input id="second" aria-label="Second">'
        + '<div id="editor" contenteditable="true" aria-label="Message">Old rich draft</div>'
        + '<div id="plain" contenteditable="plaintext-only" aria-label="Plain">Old plain draft</div>'
        + '<div id="focus-replace" contenteditable="true" tabindex="0" aria-label="Focus">Old focus draft</div>'
        + '<input id="disabled-check" type="checkbox" disabled></form>'
        + '<output id="resolved">Replacement pending</output><output id="focus-result">Focus pending</output>'
        : pageActions ? '<form id="form"><input id="value" aria-label="Value"></form>'
        + '<input id="readonly-text" value="Readonly selection fixture" readonly aria-label="Readonly text">'
        + '<input id="selection-replace" value="Old selection fixture" aria-label="Replaced selection">'
        + '<select id="choice" aria-label="Choice"><option>First</option><option>Second</option></select>'
        + '<output id="keyboard">Keyboard pending</output><output id="hover">Hover pending</output><output id="selected">Selection pending</output>'
        : '<input id="value" aria-label="Value">'
      response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', ...popups?.headers(request, false) }).end(
        '<!doctype html><title>Agent fixture</title><style>body{min-height:2600px' + (pageActions ? ';min-width:1600px' : '') + '}</style>' + controls
        + '<button id="apply">Apply</button><output id="result">Pending</output>'
        + (pageKeys ? keyControls : '')
        + (popups ? popups.controls('http://127.0.0.1:' + server.address().port) : '')
        + (dialogs ? '<button id="confirm">Confirm</button><button id="prompt">Prompt</button><button id="alert">Alert</button>' : '')
        + '<script>document.getElementById("apply").onclick = () => {'
        + ' document.getElementById("result").textContent = document.getElementById("value").value };'
        + (pageActions ? 'const record=(id,text)=>{document.getElementById(id).textContent=text;void fetch("/page-receipt",{method:"POST",body:text})};'
          + 'document.getElementById("form").onsubmit=e=>{e.preventDefault();record("keyboard","Keyboard "+document.getElementById("value").value)};'
          + 'document.getElementById("apply").onmouseover=()=>record("hover","Native hover received");'
          + 'document.getElementById("choice").onchange=()=>record("selected","Selected "+document.getElementById("choice").value);'
          + 'const selectionReceipt=text=>void fetch("/page-receipt",{method:"POST",body:text});'
          + 'document.addEventListener("selectionchange",()=>{const text=getSelection().toString();if(text===' + JSON.stringify('Keyboard ' + pageText) + ')selectionReceipt("Selected document "+text)});'
          + 'for(const id of ["value","readonly-text"])document.getElementById(id).onselect=e=>selectionReceipt("Selected "+id+" "+e.target.value.slice(e.target.selectionStart,e.target.selectionEnd));'
          + 'document.getElementById("selection-replace").onfocus=e=>{const replacement=e.target.cloneNode();replacement.value="Replacement selection fixture";e.target.replaceWith(replacement);replacement.focus();selectionReceipt("Selection target replaced")};' : '')
        + (formFill ? 'const record=text=>void fetch("/page-receipt",{method:"POST",body:text});'
          + 'document.getElementById("value").oninput=e=>record("value:"+e.target.value);'
          + 'for(const id of ["check","radio"])document.getElementById(id).onchange=e=>record(id+":"+e.target.checked+":"+e.isTrusted);'
          + 'document.getElementById("choice").onchange=e=>record("choice:"+e.target.value);'
          + 'for(const id of ["editor","plain"])document.getElementById(id).oninput=e=>record(id+":"+e.target.innerText+":"+e.isTrusted);'
          + 'document.getElementById("replace-first").oninput=()=>{const old=document.getElementById("second"),next=old.cloneNode();next.value="";old.replaceWith(next);record("replaced")};'
          + 'document.addEventListener("input",e=>{if(e.target.id==="second"){document.getElementById("resolved").textContent="Resolved "+e.target.value;record("second:"+e.target.value)}});'
          + 'document.getElementById("focus-replace").onfocus=e=>{const next=e.target.cloneNode();next.textContent="Replacement";e.target.replaceWith(next);document.getElementById("focus-result").textContent="Focus replaced";record("focus-replaced")};' : '')
        + (dialogs ? 'const r=document.getElementById("result");'
          + 'document.getElementById("confirm").onclick=()=>r.textContent=confirm("Send fixture?")?"Confirm accepted":"Confirm dismissed";'
          + 'document.getElementById("prompt").onclick=()=>r.textContent="Prompt "+prompt("Fixture name?");'
          + 'document.getElementById("alert").onclick=()=>{alert("Fixture notice");r.textContent="Alert answered"};' : '')
        + (pageKeys ? keyScript : '') + (popups?.script ?? '') + '</script>',
      )
      return
    }
    if (request.method !== 'POST' || !request.url.endsWith('/chat/completions')) {
      response.writeHead(404).end()
      return
    }
    const body = JSON.parse((await Array.fromAsync(request)).map(chunk => chunk.toString()).join(''))
    const toolTurn = body.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
    const seq = calls.length
    const url = 'http://127.0.0.1:' + server.address().port + '/agent'
    const result = body.messages?.findLast(message => message.role === 'tool')
    if (toolTurn && popups) {
      if (seq >= 3 && seq <= 2 + popups.actions().length) {
        assert.equal(result.tool_call_id, 'agent-fixture-' + (seq - 1))
        await popups.observe(seq - 3, result)
        popupResults.set(result.tool_call_id, { text: result.content, isError: popups.failed(seq - 3) })
      }
      await popups.before(seq - 2)
    }
    if (!pageActions && !dialogs && !formFill && toolTurn && seq === 4) {
      const snapshot = JSON.stringify(result)
      assert.ok(snapshot.includes(pageText), snapshot)
      const element = /\[(\d+)\]<button> Apply/u.exec(snapshot)
      assert.ok(element, snapshot)
      oldIndex = Number(element[1])
    }
    const actions = dialogs ? [
      ['browser_navigate', { url }],
      ['browser_click', { target:'#confirm' }],
      ['browser_handle_dialog', { accept:true }],
      ['browser_click', { target:'#prompt' }],
      ['browser_handle_dialog', { accept:true,promptText:'Fixture response' }],
      ['browser_click', { target:'#alert' }],
      ['browser_handle_dialog', { accept:false }],
      ['browser_click', { target:'#confirm' }],
    ] : formFill ? [
      ['browser_navigate', { url }],
      ['browser_snapshot', {}],
      ['browser_fill_form', { fields: [
        { target: '#value', text: pageText }, { target: '#check', text: 'true' },
        { target: '#radio', text: 'true' }, { target: '#choice', text: 'Second' },
        { target: '#editor', text: 'Rich <b>literal</b>' }, { target: '#plain', text: 'Plain text' },
      ] }],
      ['browser_fill_form', { fields: [{ target: '#check', text: 'false' }, { target: '#radio', text: 'false' }] }],
      ['browser_fill', { fields: [{ target: '#replace-first', text: 'trigger' }, { index: formIndex, text: 'wrong' }] }],
      ['browser_fill_form', { fields: [{ name: 'Second', text: 'beta' }] }],
      ['browser_fill_form', { fields: [{ target: '#focus-replace', text: 'wrong' }] }],
      ['browser_fill_form', { fields: [{ target: '#disabled-check', text: 'true' }] }],
      ['browser_wait_for', { text: 'Resolved beta', time: 2 }],
      ['browser_type', { target: '#editor', text: 'Typed editor text' }],
    ] : popups ? [
      ['browser_navigate', { url }],
      ['browser_wait_for', { text: 'Click popup', time: 3 }],
      ...popups.actions(),
    ] : pageActions ? [
      ['browser_navigate', { url }],
      ['browser_type', { target: '#value', text: pageText }],
      ['browser_press', { key: 'Enter' }],
      ['browser_hover', { target: '#apply' }],
      ['browser_select_option', { target: '#choice', text: 'Second' }],
      ['browser_scroll_horizontally', { right: true, pixels: 100 }],
      ['browser_select_text', { target: '#keyboard' }],
      ['browser_select_text', { target: '#value' }],
      ['browser_select_text', { target: '#readonly-text' }],
      ['browser_select_text', { target: '#selection-replace' }],
      ['browser_wait_for', { text: 'Selected Second', text_gone: 'Selection pending', time: 2 }],
      ...(pageKeys ? keyActions : []),
    ] : [
      ['browser_navigate', { url }],
      ['browser_type', { target: '#value', text: pageText }],
      ['browser_click', { target: '#apply' }],
      ['browser_snapshot', {}],
      ['browser_screenshot', { filename: 'native-agent-viewport.png' }],
      ...screenshotActions,
      ['browser_navigate', { url: url + '?new-document' }],
      ['browser_snapshot', {}],
      ['browser_click', { index: oldIndex }],
    ]
    if (surface === 'desktop') {
      actions[afterCaptures(9)] = pageKeys ? ['browser_press', { key: '/' }] : ['browser_open_tab', { url }]
      actions[afterCaptures(11)] = ['browser_snapshot', {}]
      actions[afterCaptures(13)] = ['browser_history_search', { query: 'Personal history fixture' }]
      actions[afterCaptures(15)] = ['browser_history_search', { query: 'Personal history fixture' }]
    }
    if (surface === 'web') actions[8] = ['browser_navigate', { url: hydraHost }]
    const action = toolTurn ? actions[seq] : undefined
    if (toolTurn) {
      if (seq > 0) assert.ok(result, 'The next model turn must include the Browser result')
      if (checkNavigationReadiness && seq === 1) {
        assert.match(result.content, /^Navigated/u)
        assert.match(result.content, /\[\d+\]<button> Apply/u, result.content)
        assert.doesNotMatch(result.content, /Page observation failed|readiness timed out/u)
      }
      if (pageKeys && ['browser_press', 'browser_press_key'].includes(actions[seq - 1]?.[0])) {
        assert.equal(result.tool_call_id, 'agent-fixture-' + (seq - 1))
        const invalid = ['Control++', 'Control+Ctrl+/'].includes(actions[seq - 1][1].key)
        const paused = seq === afterCaptures(10)
        assert.equal(typeof result.content, 'string')
        assert.match(result.content, paused ? /The user took over this Browser/u
          : invalid ? actions[seq - 1][1].key === 'Control++' ? /Choose a supported page key/u : /Do not repeat keyboard modifiers/u
          : /Pressed key/u)
        keyResults.set(result.tool_call_id, { text: result.content, isError: invalid || paused })
      }
      if (dialogs) {
        if ([2,4,6,8].includes(seq)) assert.match(JSON.stringify(result), /JavaScript dialog:/)
        if (seq === 3) assert.match(JSON.stringify(result), /Accepted dialog[\s\S]*Confirm accepted/)
        if (seq === 5) assert.match(JSON.stringify(result), /Accepted dialog[\s\S]*Prompt Fixture response/)
        if (seq === 7) assert.match(JSON.stringify(result), /Dismissed dialog[\s\S]*Alert answered/)
        if (seq === 12) assert.match(JSON.stringify(result), /Confirm dismissed/)
      }
      if (pageActions && !popups && seq >= 2 && seq <= 11) {
        const expected = ['Entered text', 'Pressed key', 'Hovered element', 'Selected option', 'Scrolled', 'Selected text', 'Selected text', 'Selected text', 'text selection target changed', 'Wait completed'][seq - 2]
        assert.match(JSON.stringify(result), new RegExp(expected))
        if (seq >= 7 && seq <= 9) {
          const selectedText = ['Keyboard ' + pageText, pageText, 'Readonly selection fixture'][seq - 7]
          assert.ok(JSON.stringify(result).includes(JSON.stringify('Selected text: "' + selectedText + '".').slice(1, -1)), JSON.stringify(result))
        }
        if (seq === 10) assert.match(JSON.stringify(result), /Action failed/u)
      }
      if (formFill) {
        const text = JSON.stringify(result)
        if (seq === 2) {
          const observed = /\[(\d+)\]<input> Second/u.exec(text)
          assert.ok(observed, text)
          formIndex = Number(observed[1])
        }
        if (seq === 3) assert.match(text, /Filled 6 browser fields/)
        if (seq === 4) assert.match(text, /confirming 1 of 2 fields[\s\S]*Select another radio option/)
        if (seq === 5) assert.match(text, /Action failed:[\s\S]*confirming 1 of 2 fields[\s\S]*Choose a visible form field/)
        if (seq === 6) assert.match(text, /Filled 1 browser fields/)
        if (seq === 7) assert.match(text, /confirming 0 of 1 fields[\s\S]*editor changed/)
        if (seq === 8) assert.match(text, /confirming 0 of 1 fields[\s\S]*visible form field/)
        if (seq === 9) assert.match(text, /Wait completed/)
        if (seq === 10) assert.match(text, /Entered text/)
      }
      if (!pageActions && !dialogs && !formFill && (seq === 2 || seq === 3)) assert.match(JSON.stringify(result), /Entered text|Clicked element|Browser action completed/)
      if (!pageActions && !dialogs && !formFill && seq === 5) assert.match(JSON.stringify(result), /Browser screenshot .*Mode: viewport/s)
      if (screenshotActions.length > 0) {
        if (seq === 6) assert.match(JSON.stringify(result), /Browser screenshot .*Mode: full-page/s)
        if (seq === 7) assert.match(JSON.stringify(result), /Browser screenshot .*Mode: clip/s)
        if (seq === 8) assert.match(JSON.stringify(result), /clip must fit inside the visible viewport/u)
      }
      if (!pageActions && !dialogs && !formFill && seq === afterCaptures(7)) {
        const element = /\[(\d+)\]<button> Apply/u.exec(JSON.stringify(result))
        assert.ok(element, JSON.stringify(result))
        assert.notEqual(Number(element[1]), oldIndex)
      }
      if (!pageActions && !dialogs && !formFill && seq === afterCaptures(8)) assert.match(JSON.stringify(result), /Observe the page (again and select a visible element|and choose a current element)/)
      if (surface === 'web' && seq === 9) assert.match(JSON.stringify(result), /The Hydra Host address cannot be opened/)
      if (seq === afterCaptures(10)) assert.match(JSON.stringify(result), /The user took over this Browser/)
      if (seq === afterCaptures(12)) assert.match(JSON.stringify(result), /<button> Apply/)
      if (seq === afterCaptures(14)) {
        assert.match(JSON.stringify(result), /Personal history fixture/)
        assert.match(JSON.stringify(result), /\/history-personal/)
        assert.doesNotMatch(JSON.stringify(result), /Agent fixture/)
      }
      if (seq === afterCaptures(16)) {
        assert.match(JSON.stringify(result), /browser history access is blocked/)
        assert.doesNotMatch(JSON.stringify(result), /\/history-personal/)
      }
      if (seq > 0) assert.doesNotMatch(JSON.stringify(result), /embedded browser exited|failed to start/i)
      if (action !== undefined) assert.ok(body.tools.some(tool => tool.function?.name === action[0]), action[0])
      calls.push(action?.[0] ?? 'done')
    }
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
    const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({
      id: 'hydra-test', model: body.model, object: 'chat.completion.chunk', created: 0,
      choices: [{ index: 0, delta, finish_reason }],
    }) + '\n\n')
    if (action !== undefined) {
      send({ role: 'assistant', tool_calls: [{ index: 0, id: 'agent-fixture-' + seq, type: 'function',
        function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
      send({}, 'tool_calls')
    } else {
      const milestone = seq === afterCaptures(10) ? 'Hydra agent paused' : seq === afterCaptures(12) ? 'Hydra agent resumed'
        : seq === afterCaptures(14) ? 'Hydra history approved' : seq === afterCaptures(16) ? 'Hydra history blocked' : 'Hydra agent fixture finished'
      send({ role: 'assistant', content: toolTurn ? milestone : 'Browser fixture' }, null)
      send({}, 'stop')
    }
    response.end('data: [DONE]\n\n')
  } catch (error) {
    const firstFailure = failure === undefined
    failure ??= error
    if (firstFailure) process.stderr.write('Browser fixture model failed: ' + String(error.stack ?? error) + '\n')
    if (firstFailure && popups) process.stderr.write(JSON.stringify({ event: 'native-popup-fixture-failure', ...popups.diagnostics() }) + '\n')
    response.writeHead(500).end(String(error))
  }
})

async function runWeb(env) {
  const child = spawn(process.execPath, [cli, 'web', '--no-open', '--port', '0'], {
    cwd: home, env, stdio: ['pipe', 'pipe', 'pipe'],
  })
  const exited = once(child, 'close')
  let output = ''
  child.stdout.setEncoding('utf8').on('data', chunk => { output += chunk })
  child.stderr.setEncoding('utf8').on('data', chunk => { output += chunk })
  const until = async (read, label) => {
    for (let count = 0; count < 200; count++) {
      if (failure !== undefined) throw failure
      const value = read()
      if (value !== undefined) return value
      if (child.exitCode !== null) break
      await delay(100)
    }
    throw new Error(label + '\n' + output)
  }
  try {
    const base = await until(() => /hydra web: (http:\/\/127\.0\.0\.1:\d+)/u.exec(output)?.[1], 'Web Host readiness')
    hydraHost = base
    const rpc = async (method, payload) => {
      const response = await fetch(base + '/api/' + method, {
        method: 'POST', headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ type: 'client-request', rpcId: method, method, payload }),
        signal: AbortSignal.timeout(10_000),
      })
      const { result } = await response.json()
      assert.equal(result.ok, true, JSON.stringify(result))
      return result.value
    }
    const { sessionId } = await rpc('session.create', { projectless: true })
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
    await rpc('session.prompt', {
      sessionId, mode: 'queue', content: [{ type: 'text', text: 'Test the integrated Browser.' }],
    })
    await until(() => calls.at(-1) === 'done' ? true : undefined, 'Web Browser tool results')
  } finally {
    child.kill()
    await exited
  }
}

try {
  await popups?.start()
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const base = 'http://127.0.0.1:' + server.address().port
  const env = {
      ...process.env,
      HYDRA_HOME: home,
      HYDRA_AGENTS_HOME: join(home, '.agents'),
      TEMP: home,
      TMP: home,
      TMPDIR: home,
      HYDRA_TELEMETRY_DISABLED: '1',
      DEEPSEEK_API_KEY: 'hydra-local-fixture',
      DEEPSEEK_BASE_URL: base,
      HYDRA_DESKTOP_BROWSER_FIXTURE: base + '/',
      HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'agent',
      ...(pagePopups ? { HYDRA_DESKTOP_BROWSER_POPUP_FIXTURE: '1' } : {}),
      ...(popupPolicy ? { HYDRA_DESKTOP_BROWSER_HISTORY_FIXTURE: popups.foreignBase() } : {}),
  }
  if (surface !== 'desktop' || popupPolicy) {
    writeFileSync(join(home, 'settings.yaml'), 'browser-electron:\n' + (popupPolicy ? '  controlEnabled: true\n' : '')
      + '  browserPermissions:\n    browsing: ' + (popupPolicy ? 'ask' : 'allow') + '\n    downloads: block\n    uploads: block\n')
  }
  const args = surface === 'desktop' ? ['desktop', hidden ? '--smoke-browser-hidden' : '--smoke-browser']
    : ['--profile', 'headless', 'Test the integrated Browser.']
  if (surface === 'web') await runWeb(env)
  else {
    const result = await promisify(execFile)(process.execPath, [cli, ...args], {
      cwd: home, env, timeout: 90_000, windowsHide: hidden,
    })
    process.stdout.write(result.stdout)
    process.stderr.write(result.stderr)
    assert.match(result.stdout, hidden
      ? /hidden WebView2 Browser agent smoke passed/
      : surface === 'desktop'
      ? /native Browser pane navigated isolated tabs/
      : /Hydra agent fixture finished/)
  }
  if (failure !== undefined) throw failure
  const pageCalls = dialogs ? ['browser_navigate','browser_click','browser_handle_dialog','browser_click','browser_handle_dialog','browser_click','browser_handle_dialog','browser_click'] : formFill
    ? ['browser_navigate', 'browser_snapshot', 'browser_fill_form', 'browser_fill_form', 'browser_fill', 'browser_fill_form', 'browser_fill_form', 'browser_fill_form', 'browser_wait_for', 'browser_type'] : popups
    ? ['browser_navigate', 'browser_wait_for'] : pageActions
    ? ['browser_navigate', 'browser_type', 'browser_press', 'browser_hover', 'browser_select_option', 'browser_scroll_horizontally', 'browser_select_text', 'browser_select_text', 'browser_select_text', 'browser_select_text', 'browser_wait_for']
    : ['browser_navigate', 'browser_type', 'browser_click', 'browser_snapshot', 'browser_screenshot',
      ...screenshotActions.map(([name]) => name), 'browser_navigate', 'browser_snapshot', 'browser_click']
  if (pageKeys) pageCalls.push(...keyActions.map(([name]) => name))
  if (popups) pageCalls.push(...popups.actions().map(([name]) => name))
  assert.deepEqual(calls, [...pageCalls, ...(surface === 'web' ? ['browser_navigate'] : []), 'done',
    ...(surface === 'desktop' ? [pageKeys ? 'browser_press' : 'browser_open_tab', 'done', 'browser_snapshot', 'done',
      'browser_history_search', 'done', 'browser_history_search', 'done'] : [])])
  if (pageActions && !popups) {
    assert.deepEqual([...pageReceipts].sort(), [`Keyboard ${pageText}`, 'Native hover received', 'Selected Second',
      `Selected document Keyboard ${pageText}`, `Selected value ${pageText}`, 'Selected readonly-text Readonly selection fixture', 'Selection target replaced',
    ].sort())
  }
  if (pageKeys) {
    for (let attempt = 0; attempt < 40 && keyReceipts.length < 6; attempt++) await delay(50)
    const observed = verifyKeyReceipts(keyReceipts, personalKeyReceipts)
    const { dropResultsReplayed: keyResultsReplayed } = observeSessionResults(home, keyResults)
    assert.equal(keyResultsReplayed, 9)
    keyProof = { ...observed, keyResultsReplayed, malformedChordsRefused: 2, takeoverKeyRefused: true }
  }
  if (popups) {
    const { dropResultsReplayed: popupResultsReplayed } = observeSessionResults(home, popupResults)
    assert.equal(popupResultsReplayed, popupPolicy ? 20 : 12)
    popupProof = { ...popups.verify(), popupResultsReplayed }
    if (popupPolicy) Object.assign(popupProof, observePopupApprovalLog(home, popupProof.explicitNavigationApprovals, popupResults))
  }
  if (formFill) {
    assert.equal(pageReceipts.has('second:wrong'), false)
    assert.deepEqual([...pageReceipts].sort(), [
      'value:' + pageText, 'check:true:true', 'radio:true:true', 'choice:Second', 'check:false:true',
      'replaced', 'second:beta', 'focus-replaced',
      'editor:Rich <b>literal</b>:true', 'plain:Plain text:true', 'editor:Typed editor text:true',
    ].sort())
  }
  if (screenshotActions.length > 0) {
    const output = join(home, 'hydra-browser-output')
    const files = readdirSync(output).flatMap(directory =>
      readdirSync(join(output, directory)).map(filename => ({ directory, filename })))
    const dimensions = filename => {
      const matches = files.filter(file => file.filename === filename)
      assert.equal(matches.length, 1, filename)
      const png = readFileSync(join(output, matches[0].directory, filename))
      assert.equal(png.toString('ascii', 12, 16), 'IHDR')
      return { width: png.readUInt32BE(16), height: png.readUInt32BE(20) }
    }
    const viewport = dimensions('native-agent-viewport.png')
    const fullPage = dimensions('native-agent-full.png')
    const clip = dimensions('native-agent-clip.png')
    assert.ok(fullPage.height / fullPage.width > viewport.height / viewport.width * 2)
    assert.equal(clip.width / clip.height, 2)
    assert.ok(files.every(file => file.filename !== 'native-agent-invalid.png'))
    console.log('Windows Agent Browser captured bounded viewport, full-page and clipped PNGs')
  }
  console.log(surface + (formFill ? ' Browser form-fill verified typed controls, trusted checkbox/radio input, sequential resolution and stale-field rejection' : dialogs ? ' Browser handled alert, confirm and prompt, and dismissed a pending dialog during takeover' : pageActions ? ' Browser completed keyboard, hover, selection, scrolling and waiting' : ' Browser rejected an element index from the previous document') +
    (surface === 'desktop' ? ' and blocked tool calls during takeover' : ''))
} catch (error) {
  primaryFailure = failure ?? error
  if (popups) {
    try { process.stderr.write(JSON.stringify({ event: 'native-popup-session-failure', calls, activity: popupSessionActivity(home) }) + '\n') }
    catch (readError) { process.stderr.write('Popup failure log could not be read: ' + String(readError) + '\n') }
  }
  if (popups && failure === undefined) process.stderr.write(JSON.stringify({ event: 'native-popup-fixture-failure', ...popups.diagnostics() }) + '\n')
  if (error.stdout) process.stdout.write(error.stdout)
  if (error.stderr) process.stderr.write(error.stderr)
  throw primaryFailure
} finally {
  await popups?.close()
  server.close()
  server.closeAllConnections()
  try { rmSync(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 }) }
  catch (error) {
    if (primaryFailure === undefined) throw error
    process.stderr.write('Browser fixture cleanup also failed: ' + String(error) + '\n')
  }
}
if (pageKeys) {
  assert.equal(existsSync(home), false)
  console.log(JSON.stringify({ event: 'native-browser-page-keys-accepted', ...keyProof, privateProfileRemoved: true }))
  console.log('Windows Browser verified trusted punctuation keys, modifier chords, malformed-key refusal, takeover and exact session replay.')
}
if (pagePopups) {
  assert.equal(existsSync(home), false)
  console.log(JSON.stringify({ event: 'native-browser-popups-accepted', ...popupProof, privateProfileRemoved: true }))
}
