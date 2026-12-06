// Loopback iframe pages and model responses for the hidden Windows Browser test.
import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { setTimeout as delay } from 'node:timers/promises'

export const interruptedFieldError = /^Error: Batch stopped after confirming 0 of 2 fields\. Earlier fields may already be applied\. The iframe document or control changed\. Observe the page again\.$/u

export function verifyInterruptedPage(trigger, notes, events, state) {
  const first = events.filter(event => event.id === 'text' && event.name === 'input' && event.value === trigger)
  assert.equal(first.length, 1, 'The first field must actually trigger the document invalidation')
  assert.equal(first[0].trusted, false)
  assert.ok(['initial', 'replacement', 'navigated'].includes(first[0].generation))
  assert.equal(state.root, 'root', 'The same-named main-document input changed')
  assert.equal(state.notes, notes, 'The second field changed after its document was invalidated')
  assert.equal(events.some(event => event.value === 'must-never'
    || !['initial', 'replacement', 'navigated'].includes(event.generation)), false)
  return { trigger, firstEvent: first[0], afterState: state }
}

/** Compare provider content/call identity separately from declared durable tool return flags. */
export function verifyProviderReplay(providerResults, expectedResults, durableEvents) {
  assert.equal(providerResults.size, expectedResults.size)
  const matched = new Map()
  for (const event of durableEvents) {
    const id = event.data?.message?.source?.callId
    if (event.type !== 'tool/result' || !providerResults.has(id)) continue
    assert.equal(matched.has(id), false, 'A durable result repeated its call identity')
    const content = event.data.message.content
    assert.equal(content.length, 1)
    const result = content[0]
    const provider = providerResults.get(id)
    assert.equal(provider.role, 'tool')
    assert.equal(provider.tool_call_id, id)
    assert.equal(result.type, 'tool-result')
    assert.equal(result.toolCallId, id)
    assert.deepEqual(result.content, [{ type: 'text', text: provider.content }], 'Provider-facing content changed in the durable log')
    assert.equal(expectedResults.get(id).text, provider.content)
    assert.equal(result.isError, expectedResults.get(id).isError, 'Durable flag differs from the declared returned-value/error behavior')
    matched.set(id, true)
  }
  assert.equal(matched.size, providerResults.size, 'A provider result is missing from the durable log')
  return { providerResultsReplayed: matched.size, durableFlagsVerified: matched.size }
}

export function frameFormsFixture() {
  const results = new Map()
  const providerResults = new Map()
  const turns = new Map()
  const verified = []
  const events = []
  const attemptedEvents = []
  const states = []
  const modelEvidence = []
  const phaseEvidence = []
  const interruptedEvidence = []
  const observed = new Map()
  const nestedRefs = new Map()
  const scopedRefs = new Map()
  const nestedEvents = []
  const scopedPointerEvents = []
  const editorEvents = []
  const crossEvents = []
  const frameApprovals = []
  const scopedSearches = []
  let rotateForeign = false
  let rotatedForeignReady = false
  let rotateRemote = false
  let rotatedRemoteReady = false
  let failure
  let finished = false
  let binding
  let foreignOrigin
  const json = (response, value) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value))
  const child = (base, generation) => '<!doctype html><title>Child form</title>'
    + '<input id="text" value="initial" aria-label="Agent frame marker ' + generation + '">'
    + '<textarea id="notes"></textarea><select id="choice"><option>First</option><option>Second</option></select>'
    + '<input id="check" type="checkbox"><div id="' + (generation === 'remote' ? 'remote-editor' : 'editor') + '" contenteditable="true">draft</div>'
    + '<iframe src="/frames/nested" style="width:320px;height:155px;border:7px solid;transform:rotate(4deg) scale(.92)"></iframe><script>'
    + 'const generation=' + JSON.stringify(generation) + ',base=' + JSON.stringify(base) + ';let sequence=0;'
    + 'const editor=document.querySelector("[contenteditable]");editor.oninput=event=>void fetch(base+"/frames/editor",{method:"POST",'
    + 'body:JSON.stringify({id:editor.id,event:event.type,trusted:event.isTrusted,value:editor.innerText})});'
    + 'for(const name of ["input","change"])document.addEventListener(name,event=>{'
    + 'if(event.target===editor)return;'
    + 'void fetch(base+"/frames/event",{method:"POST",keepalive:true,body:JSON.stringify({generation,sequence:++sequence,id:event.target.id,name,value:event.target.value,trusted:event.isTrusted})});'
    + 'if(name!=="input"||event.target.id!=="text")return;'
    + 'if(event.target.value==="replace-root")document.documentElement.replaceWith(document.documentElement.cloneNode(true));'
    + 'if(event.target.value==="replace-owner")parent.replaceForm();'
    + 'if(event.target.value==="navigate-child"){document.documentElement.replaceWith(document.documentElement.cloneNode(true));location.replace(base+"/frames/child?generation=navigated")}'
    + '});if(generation.endsWith("-new"))window.addEventListener("load",()=>fetch(base+"/frames/reload-ready",{method:"POST",body:JSON.stringify(generation)}));</script>'
  const request = async (request, response, foreign = false) => {
    response.setHeader('Access-Control-Allow-Origin', '*')
    try {
      const base = 'http://127.0.0.1:' + server.address().port
      const remoteOrigin = foreignOrigin?.replace('127.0.0.1', 'localhost')
      const url = new URL(request.url, base)
      let text = ''
      for await (const part of request) { text += part.toString(); assert.ok(text.length <= 2_000_000) }
      const data = text ? JSON.parse(text) : undefined
      if (request.method === 'GET' && ['/personal', '/history-personal'].includes(url.pathname)) {
        response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Personal form fixture</title><input id="text" value="personal"><script>for(const name of ["input","change"])document.addEventListener(name,event=>fetch("/frames/event",{method:"POST",body:JSON.stringify({generation:"personal",id:event.target.id,name,value:event.target.value,trusted:event.isTrusted})}));</script>')
        return
      }
      if (request.method === 'GET' && url.pathname === '/frames/child') {
        response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end(child(base, url.searchParams.get('generation') || (foreign ? 'foreign' : 'initial')))
        return
      }
      if (request.method === 'GET' && url.pathname === '/frames/nested') {
        const nestedOrigin = foreign && request.headers.host === new URL(remoteOrigin).host
          ? '<iframe id="nested-origin" src="' + foreignOrigin + '/frames/nested" style="width:180px;height:110px"></iframe>'
          : ''
        const marker = foreign && request.headers.host === new URL(foreignOrigin).host
          ? '<p>Scoped foreign marker</p>' : ''
        response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end(
          '<!doctype html><title>Nested controls</title><button id="nested-button" aria-label="Nested action marker"><span>Nested action marker</span></button>'
          + '<input id="nested-key" aria-label="Nested keyboard marker">'
          + '<button id="nested-moving">Nested moving marker</button>'
          + '<div style="position:relative;width:140px;margin-top:6px"><button id="nested-covered">Nested covered marker</button>'
          + '<div style="position:absolute;inset:0"></div></div>'
          + '<div id="nested-editor" contenteditable="plaintext-only" aria-label="Nested draft marker"><span>draft-secret</span></div>'
          + '<div id="nested-replace" contenteditable aria-label="Nested focus replacement">original</div>'
          + '<div id="nested-cancel" contenteditable aria-label="Nested input cancellation">protected</div>' + marker + nestedOrigin + '<script>'
          + 'const post=(event,value)=>void fetch("/frames/pointer",{method:"POST",'
          + 'body:JSON.stringify({event:event.type,id:event.currentTarget.id,trusted:event.isTrusted,value})});'
          + 'const button=document.getElementById("nested-button");'
          + 'button.onpointerover=event=>post(event);button.onclick=event=>{post(event);button.dataset.clicked="true"};'
          + 'const moving=document.getElementById("nested-moving");'
          + 'moving.onpointerover=event=>{post(event);const next=moving.cloneNode(true);next.onclick=click=>post(click);moving.replaceWith(next)};'
          + 'document.getElementById("nested-covered").onclick=event=>post(event);'
          + 'document.getElementById("nested-key").oninput=event=>post(event,event.target.value);'
          + 'const edit=(event,value)=>void fetch("/frames/editor",{method:"POST",'
          + 'body:JSON.stringify({event:event.type,id:event.currentTarget.id,trusted:event.isTrusted,value})});'
          + 'document.getElementById("nested-editor").oninput=event=>edit(event,event.target.innerText);'
          + 'const replacing=document.getElementById("nested-replace");'
          + 'replacing.onfocus=event=>{edit(event,replacing.innerText);const next=replacing.cloneNode(true);'
          + 'next.oninput=input=>edit(input,next.innerText);replacing.replaceWith(next)};'
          + 'const cancel=document.getElementById("nested-cancel");'
          + 'cancel.onbeforeinput=event=>{edit(event,cancel.innerText);event.preventDefault()};'
          + 'cancel.oninput=event=>edit(event,cancel.innerText);</script>')
        return
      }
      if (request.method === 'GET' && url.pathname === '/frames/top') {
        assert.ok(foreignOrigin)
        response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end(
          '<!doctype html><title>Agent fixture</title><input id="text" value="root" aria-label="Agent frame marker main"><output id="status">Frame loading</output>'
          + '<iframe id="form" src="/frames/child?generation=initial" style="width:650px;height:236px"></iframe>'
          + '<iframe id="foreign" src="' + foreignOrigin + '/frames/child?generation=foreign" style="width:200px;height:60px"></iframe>'
          + '<iframe id="remote" src="' + remoteOrigin + '/frames/child?generation=remote" style="width:200px;height:105px"></iframe>'
          + '<iframe id="opaque" sandbox="allow-scripts" src="/frames/child?generation=opaque" style="width:200px;height:60px"></iframe><script>'
          + 'const status=document.getElementById("status");'
          + 'const listen=frame=>frame.addEventListener("load",()=>{try{status.textContent="Frame "+new URL(frame.contentWindow.location.href).searchParams.get("generation")+" ready"}catch{}});'
          + 'listen(document.getElementById("form"));window.replaceForm=()=>{const old=document.getElementById("form"),next=old.cloneNode();next.src="/frames/child?generation=replacement";listen(next);old.replaceWith(next)};'
          + 'for(const name of ["input","change"])document.addEventListener(name,event=>fetch("/frames/event",{method:"POST",body:JSON.stringify({generation:"root",id:event.target.id,name,value:event.target.value,trusted:event.isTrusted})}));'
          + 'const rotated=new Set();setInterval(()=>{const frame=document.getElementById("form"),doc=frame.contentDocument;void fetch("/frames/state",{method:"POST",body:JSON.stringify({root:document.getElementById("text").value,status:status.textContent,text:doc?.getElementById("text")?.value,notes:doc?.getElementById("notes")?.value,choice:doc?.getElementById("choice")?.value})}).then(r=>r.json()).then(state=>{for(const id of ["foreign","remote"]){if(!state[id]||rotated.has(id))continue;rotated.add(id);const old=document.getElementById(id);old.src=old.src.replace("generation="+id,"generation="+id+"-new")}})},100);</script>')
        return
      }
      if (url.pathname === '/frames/event') {
        attemptedEvents.push(data)
        if (data.generation === 'foreign' && data.id === 'text' && data.value === 'approved fixture text') {
          assert.equal(data.trusted, false)
          crossEvents.push(data)
          json(response, {})
          return
        }
        assert.ok(['initial', 'replacement', 'navigated'].includes(data.generation), 'Input reached a personal, main, opaque or foreign document')
        assert.ok(['text', 'notes', 'choice'].includes(data.id), 'Input reached an unsupported control')
        assert.ok(['input', 'change'].includes(data.name))
        assert.ok(Number.isSafeInteger(data.sequence) && data.sequence > 0)
        assert.equal(data.trusted, false, 'This slice retains DOM dispatch and must not claim trusted keyboard input')
        assert.notEqual(data.value, 'must-never')
        events.push(data)
        json(response, {})
        return
      }
      if (url.pathname === '/frames/pointer') {
        assert.equal(data.trusted, true)
        assert.ok(data.id === 'nested-button' && ['pointerover', 'click'].includes(data.event)
          || data.id === 'nested-moving' && data.event === 'pointerover'
          || data.id === 'nested-key' && data.event === 'input' && data.value === '!')
        if (foreign && request.headers.host === new URL(foreignOrigin).host) scopedPointerEvents.push(data)
        else nestedEvents.push(data)
        json(response, {})
        return
      }
      if (url.pathname === '/frames/editor') {
        assert.equal(data.trusted, true)
        assert.ok(data.id === 'editor' && data.event === 'input' && data.value === 'Direct edited draft'
          || data.id === 'nested-editor' && data.event === 'input' && data.value === '<b>literal</b>'
          || !foreign && data.id === 'nested-editor' && data.event === 'input'
            && ['Nested same-origin form', 'Observed same-origin form'].includes(data.value)
          || foreign && request.headers.host === new URL(foreignOrigin).host && data.id === 'nested-editor'
            && data.event === 'input' && ['Approved nested form', 'Observed cross-origin form'].includes(data.value)
          || data.id === 'remote-editor' && data.event === 'input' && data.value === 'Approved cross-site editor'
          || data.id === 'nested-replace' && data.event === 'focus' && data.value === 'original'
          || data.id === 'nested-cancel' && data.event === 'beforeinput' && data.value === 'protected', 'Unexpected editor input')
        editorEvents.push(data)
        json(response, {})
        return
      }
      if (url.pathname === '/frames/state') {
        assert.equal(data.root, 'root', 'The same-named main-document input changed')
        states.push({ ...data, receivedAt: Date.now() })
        if (states.length > 100) states.shift()
        json(response, { foreign: rotateForeign, remote: rotateRemote })
        return
      }
      if (url.pathname === '/frames/reload-ready') {
        assert.ok(data === 'foreign-new' || data === 'remote-new')
        if (data === 'foreign-new') rotatedForeignReady = true
        else rotatedRemoteReady = true
        json(response, {})
        return
      }
      if (url.pathname === '/scroll/frame-approval') {
        assert.equal(data.phase, 'edges')
        const index = frameApprovals.length
        const origin = index === 2 ? remoteOrigin : foreignOrigin
        const search = [5, 6, 8, 12].includes(index)
        const pointer = index === 10 ? 'hover' : [9, 11].includes(index) ? 'click' : undefined
        const purpose = search ? 'Search visible text in the iframe' : pointer === 'hover' ? 'Hover over the observed target in the iframe'
          : pointer === 'click' ? 'Click the observed target in the iframe' : 'Use the iframe form'
        assert.ok(index < 13 && binding?.tabId && origin)
        assert.ok(data.text.includes(`${purpose} at ${origin} in Browser tab [${binding.tabId}].`))
        const action = index === 0 || index === 5 ? 'Reject' : 'Allow once'
        frameApprovals.push({ origin, action, search, pointer })
        if (index === 4) {
          rotateForeign = true
          for (let attempt = 0; !rotatedForeignReady && attempt < 120; attempt++) await delay(50)
          assert.equal(rotatedForeignReady, true, 'The cross-origin document changed before approval')
        }
        if (index === 12) {
          rotateRemote = true
          for (let attempt = 0; !rotatedRemoteReady && attempt < 120; attempt++) await delay(50)
          assert.equal(rotatedRemoteReady, true, 'The enclosing search document changed before approval')
        }
        json(response, { action })
        return
      }
      if (url.pathname === '/scroll/verify') {
        assert.ok(Number.isSafeInteger(data.tabId) && data.tabId > 0 && data.tabId !== data.personal && Number.isSafeInteger(data.document))
        if (!binding) binding = { tabId: data.tabId, personal: data.personal }
        assert.deepEqual({ tabId: data.tabId, personal: data.personal }, binding)
        const expected = { setup: 'initial', fallback: 'direct', scoped: 'batch', focused: 'batch', edges: 'batch', page: 'fresh-root', 'page-edge': 'fresh-owner', rtl: 'fresh-loader', stale: 'final', paused: 'final' }[data.phase]
        assert.ok(expected)
        const since = Date.now()
        let state
        for (let attempt = 0; attempt < 100; attempt++) {
          state = states.at(-1)
          if (state?.receivedAt > since && state.text === expected) break
          await delay(50)
        }
        assert.equal(state?.text, expected, data.phase + ' did not retain the exact child value')
        assert.equal(state.root, 'root')
        assert.equal(state.notes, ['scoped', 'focused', 'edges', 'page'].includes(data.phase) ? 'notes' : '')
        assert.equal(state.choice, 'First')
        verified.push(data.phase)
        phaseEvidence.push({ phase: data.phase, tabId: data.tabId, personal: data.personal, document: data.document, state })
        json(response, {})
        return
      }
      if (url.pathname === '/scroll/finished') { assert.deepEqual(data, binding); finished = true; json(response, {}); return }
      if (request.method !== 'POST' || !url.pathname.endsWith('/chat/completions')) { response.writeHead(404).end(); return }
      const toolTurn = data.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
      const goal = data.messages.filter(message => message.role === 'user').map(message => JSON.stringify(message.content)).findLast(text => /SCROLL [a-z-]+/u.test(text))
      const phase = /SCROLL ([a-z-]+)/u.exec(goal ?? '')?.[1]
      if (toolTurn) assert.ok(phase, 'The real model input lost its fixture goal')
      const action = (tool, args, expect = /^(Navigated|Wait completed|Entered text|Selected option|Filled \d+ browser fields)/u, durableError = false) => ({ tool, args, expect, durableError })
      const type = (target, text, expect, error) => action('browser_type', { target, text }, expect, error)
      const fill = (fields, expect, error) => action('browser_fill_form', { fields }, expect, error)
      const field = (target, text) => ({ target, text })
      const wait = text => action('browser_wait_for', { text, time: 5 })
      const find = generation => ({ ...action('browser_find', { text: 'Agent frame marker' }, /Document and same-origin iframes/u), generation })
      const useRef = (use, text, expect) => ({ ...type('', text, expect), use })
      const findNested = label => ({ ...action('browser_find', { text: label }, /Document and same-origin iframes/u), label })
      const scopedFind = (frame, expect, error = false) => ({
        ...action('browser_find', { frame, regex: '/marker/i' }, expect, error), scopedSearch: true,
      })
      const foreignSearch = '#remote >> iframe >> #nested-origin'
      const useScopedRef = (frame, text, expect, error) => ({ ...type('', text, expect, error), scopedRef: frame })
      const scopedPointer = (tool, scopedLabel, expect, error = false) => ({
        ...action(tool, {}, expect, error), scopedRef: foreignSearch, scopedLabel,
      })
      const pointer = (tool, nested, expect, durableError = false) => ({ ...action(tool, {}, expect, durableError), nested })
      const denied = /Action failed|Choose one visible|same-origin|same HTTP\(S\) origin|Iframe forms|iframe form batch/u
      const changed = interruptedFieldError
      const interrupted = (value, notes) => ({ ...fill([field('#form >> #text', value), field('#form >> #notes', 'must-never')], changed, true), trigger: value, notes })
      const plans = {
        setup: [action('browser_navigate', { url: base + '/frames/top' }), wait('Frame initial ready')],
        fallback: [find('initial'), useRef('initial', 'found-initial'), type('#form >> #text', 'direct')],
        scoped: [fill([field('#form >> #text', 'batch'), field('#form >> #notes', 'notes'), field('#form >> #choice', 'Second')]), action('browser_select_option', { target: '#form >> #choice', text: 'First' })],
        focused: [type('#form >> #check', 'true', denied, false), type('#form >> #editor', 'Direct edited draft'),
          fill([field('#form >> #text', 'must-never'), field('#text', 'must-never')], denied, true),
          findNested('Nested action marker'), pointer('browser_hover', 'Nested action marker', /Hovered element/u),
          pointer('browser_click', 'Nested action marker', /Clicked element/u),
          pointer('browser_click', 'Nested action marker', /iframe target changed/i, true),
          findNested('Nested covered marker'), pointer('browser_click', 'Nested covered marker', /target moved or is covered/i, true),
          findNested('Nested moving marker'), pointer('browser_click', 'Nested moving marker', /iframe target changed/i, true),
          findNested('Nested keyboard marker'), pointer('browser_click', 'Nested keyboard marker', /Clicked element/u),
          action('browser_press', { key: 'Shift+1' }, /Pressed key/u)],
        edges: [type('#foreign >> #text', 'must-never', /Cross-origin iframe form was not approved/u, true), type('#opaque >> #text', 'must-never', denied, true),
          findNested('Nested draft marker'), { ...fill([field('', '<b>literal</b>')]), editor: 'Nested draft marker' },
          findNested('Nested focus replacement'), { ...type('', 'must-never', /editor changed/i), nested: 'Nested focus replacement' },
          findNested('Nested input cancellation'), { ...type('', 'must-never', /editor did not retain/i), nested: 'Nested input cancellation' },
          type('#foreign >> #text', 'approved fixture text'), type('#remote >> #remote-editor', 'Approved cross-site editor'),
          type('#remote >> iframe >> #nested-origin >> #nested-editor', 'Approved nested form'),
          type('#foreign >> iframe >> #nested-editor', 'must-never', /approved iframe target changed/i, true),
          scopedFind('#form >> iframe', /Selected iframe at .*Nested draft marker/su),
          useScopedRef('#form >> iframe', 'Observed same-origin form'),
          scopedFind(foreignSearch, /Cross-origin iframe search was not approved/u, true),
          scopedFind(foreignSearch, /Selected iframe at .*Scoped foreign marker/su),
          useScopedRef(foreignSearch, 'Observed cross-origin form'),
          useScopedRef(foreignSearch, 'must-never', /iframe field changed/i, true),
          scopedFind(foreignSearch, /Selected iframe at .*Scoped foreign marker/su),
          scopedPointer('browser_click', 'Nested covered marker', /target moved or is covered/i, true),
          scopedPointer('browser_hover', 'Nested action marker', /Hovered element/u),
          scopedPointer('browser_click', 'Nested action marker', /Clicked element/u),
          scopedFind(foreignSearch, /approved iframe target changed/i, true)],
        page: [interrupted('replace-root', 'notes'), type('#form >> #text', 'fresh-root')],
        'page-edge': [interrupted('replace-owner', ''), wait('Frame replacement ready'), type('#form >> #text', 'fresh-owner')],
        rtl: [interrupted('navigate-child', ''), wait('Frame navigated ready'), type('#form >> #text', 'fresh-loader')],
        stale: [useRef('initial', 'must-never', /iframe field changed/i), find('navigated'), useRef('navigated', 'found-navigated'),
          type('#form >> e160', 'must-never', /CSS field selector/u, true),
          type('#form >> iframe >> #nested-editor', 'Nested same-origin form'),
          fill([field('#form >> #text', 'final'), field('#form >> #missing', 'must-never')], /confirming 1 of 2 fields/u, false)],
        paused: [type('#form >> #editor', 'must-never', /took over/u, true)],
      }
      const seq = turns.get(phase) ?? 0
      const plan = plans[phase]
      if (toolTurn && seq > 0) {
        const previous = plan[seq - 1]
        const result = data.messages.findLast(message => message.role === 'tool')
        assert.equal(result.tool_call_id, 'frame-' + phase + '-' + (seq - 1))
        assert.equal(typeof result.content, 'string')
        const provider = structuredClone(result)
        if (providerResults.has(result.tool_call_id)) assert.deepEqual(providerResults.get(result.tool_call_id), provider)
        providerResults.set(result.tool_call_id, provider)
        const entry = { text: result.content, isError: previous.durableError }
        if (results.has(result.tool_call_id)) assert.deepEqual(results.get(result.tool_call_id), entry)
        results.set(result.tool_call_id, entry)
        modelEvidence.push({ phase, seq, callId: result.tool_call_id, providerMessage: provider, expected: String(previous.expect), expectedDurableFlag: previous.durableError })
        assert.match(result.content, previous.expect)
        if (previous.scopedSearch) {
          assert.doesNotMatch(result.content, /draft-secret|Approved nested form|Agent frame marker main|Personal form fixture|Snapshot captured at:/u)
          if (previous.durableError) {
            assert.doesNotMatch(result.content, /\[ref=|Scoped foreign marker|Nested draft marker/u)
          } else {
            const refs = new Map(Array.from(result.content.matchAll(/^\[ref=(e\d+s\d+r\d+)\]<\w+> (.+)$/gmu), match => [match[2], match[1]]))
            assert.ok(refs.has('Nested draft marker'), 'The scoped result must include the observed editor ref')
            scopedRefs.set(previous.args.frame, refs)
          }
          scopedSearches.push({ frame: previous.args.frame, isError: previous.durableError })
        }
        if (previous.generation) {
          const refs = Array.from(result.content.matchAll(/^\[ref=(e\d+i\d+)\]<input> \(iframe\) Agent frame marker (\w+)$/gmu))
          assert.equal(refs.length, 1)
          assert.equal(refs[0][2], previous.generation)
          assert.match(result.content, /^\[ref=e\d+f\d+\]<input> Agent frame marker main$/mu)
          assert.doesNotMatch(result.content, /Agent frame marker (foreign|opaque)/u)
          observed.set(previous.generation, refs[0][1])
        }
        if (previous.label) {
          const refs = Array.from(result.content.matchAll(/^\[ref=(e\d+i\d+)\]<(?:button|input|div)> \(iframe\) (.+)$/gmu))
            .filter(match => match[2] === previous.label)
          assert.equal(refs.length, 1)
          assert.doesNotMatch(result.content, /draft-secret/u)
          nestedRefs.set(previous.label, refs[0][1])
        }
        if (previous.trigger) {
          const since = Date.now()
          let state
          for (let attempt = 0; attempt < 100; attempt++) {
            state = states.at(-1)
            if (state?.receivedAt > since && state.notes === previous.notes && events.some(event => event.value === previous.trigger && event.name === 'input')) break
            await delay(50)
          }
          interruptedEvidence.push({ phase, callId: result.tool_call_id,
            ...verifyInterruptedPage(previous.trigger, previous.notes, events, state ?? {}) })
        }
      }
      const next = toolTurn ? plan[seq] : undefined
      if (next) assert.ok(data.tools.some(tool => tool.function?.name === next.tool), next.tool)
      if (next?.use) {
        assert.ok(observed.has(next.use), 'Fixture may only act on a ref returned to the model')
        next.args.target = observed.get(next.use)
      }
      if (next?.nested) {
        assert.ok(nestedRefs.has(next.nested))
        next.args.target = nestedRefs.get(next.nested)
      }
      if (next?.editor) {
        assert.ok(nestedRefs.has(next.editor))
        next.args.fields[0].target = nestedRefs.get(next.editor)
      }
      if (next?.scopedRef) {
        const target = scopedRefs.get(next.scopedRef)?.get(next.scopedLabel ?? 'Nested draft marker')
        assert.ok(target, 'The scoped target must come from the model-visible Find result')
        next.args.target = target
      }
      if (toolTurn) turns.set(phase, seq + 1)
      response.writeHead(200, { 'content-type': 'text/event-stream' })
      const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({ id: 'frame-forms-fixture', model: data.model, object: 'chat.completion.chunk', created: 0, choices: [{ index: 0, delta, finish_reason }] }) + '\n\n')
      if (next) {
        send({ role: 'assistant', tool_calls: [{ index: 0, id: 'frame-' + phase + '-' + seq, type: 'function', function: { name: next.tool, arguments: JSON.stringify(next.args) } }] }, null)
        send({}, 'tool_calls')
      } else { send({ role: 'assistant', content: toolTurn ? 'Scroll ' + phase + ' complete' : 'Frame forms fixture' }, null); send({}, 'stop') }
      response.end('data: [DONE]\n\n')
    } catch (error) { failure ??= error; response.writeHead(500).end(String(error)) }
  }
  const server = createServer((req, res) => void request(req, res))
  const foreign = createServer((req, res) => void request(req, res, true))
  return {
    server, foreign, results, providerResults, expectedDurableResults: results,
    diagnostics() { return { verified, phaseEvidence, events, attemptedEvents, states, modelEvidence, interruptedEvidence, nestedEvents, scopedPointerEvents, editorEvents, crossEvents, frameApprovals, rotatedForeignReady,
      expectedDurableResults: Array.from(results), providerResults: Array.from(providerResults),
      failure: failure ? { message: failure.message, stack: failure.stack } : undefined } },
    setForeignOrigin(value) { assert.equal(new URL(value).hostname, '127.0.0.1'); foreignOrigin = value },
    check() {
      if (failure) throw failure
      assert.equal(finished, true)
      assert.deepEqual(verified, ['setup', 'fallback', 'scoped', 'focused', 'edges', 'page', 'page-edge', 'rtl', 'stale', 'paused'])
      for (const value of ['found-initial', 'found-navigated', 'direct', 'batch', 'notes', 'Second', 'First', 'fresh-root', 'fresh-owner', 'fresh-loader', 'final']) {
        assert.deepEqual(events.filter(event => event.value === value).sort((a, b) => a.sequence - b.sequence).map(event => event.name), ['input', 'change'], value)
      }
      for (const value of ['replace-root', 'replace-owner', 'navigate-child']) {
        const names = events.filter(event => event.value === value).sort((a, b) => a.sequence - b.sequence).map(event => event.name)
        assert.equal(names[0], 'input', value + ' must actually trigger the invalidation')
        assert.ok(names.length === 1 || names.length === 2 && names[1] === 'change')
      }
      assert.ok(events.length >= 25 && events.length <= 28, 'Unexpected child event beyond the three interrupted fields')
      assert.equal(results.size, 59, 'Missing durable tool-result candidates')
      assert.equal(providerResults.size, 59, 'Missing raw provider messages')
      assert.equal(observed.size, 2)
      assert.notEqual(observed.get('initial'), observed.get('navigated'))
      assert.equal(interruptedEvidence.length, 3)
      assert.ok(nestedEvents.some(event => event.event === 'pointerover' && event.id === 'nested-button'))
      assert.equal(nestedEvents.filter(event => event.event === 'pointerover' && event.id === 'nested-moving').length, 1)
      assert.equal(nestedEvents.filter(event => event.event === 'click').length, 1)
      assert.deepEqual(scopedPointerEvents, ['pointerover', 'click'].map(event => ({ event, id: 'nested-button', trusted: true })))
      assert.deepEqual(nestedEvents.filter(event => event.event === 'input'),
        [{ event: 'input', id: 'nested-key', trusted: true, value: '!' }])
      assert.deepEqual(editorEvents.map(event => event.id).sort(), ['editor', 'nested-cancel', ...Array(5).fill('nested-editor'), 'nested-replace', 'remote-editor'])
      assert.deepEqual(editorEvents.filter(event => event.value.startsWith('Observed ')).map(event => event.value),
        ['Observed same-origin form', 'Observed cross-origin form'])
      assert.deepEqual(crossEvents.map(event => event.name).sort(), ['change', 'input'])
      assert.deepEqual(frameApprovals.filter(approval => !approval.search && !approval.pointer).map(approval => approval.action), ['Reject', ...Array(5).fill('Allow once')])
      assert.deepEqual(frameApprovals.filter(approval => approval.search).map(approval => approval.action), ['Reject', 'Allow once', 'Allow once', 'Allow once'])
      assert.deepEqual(frameApprovals.filter(approval => approval.pointer).map(approval => approval.pointer), ['click', 'hover', 'click'])
      assert.deepEqual(scopedSearches.map(search => search.isError), [false, true, false, false, true])
      assert.equal(rotatedForeignReady, true)
      assert.equal(rotatedRemoteReady, true)
      return { assignedTab: binding, phases: verified, childDomEvents: events.length, events, toolResults: results.size,
        interruptedEvidence, iframeFindRefs: Object.fromEntries(observed), inheritedHiddenOrchestrator: 'browser_platform_agent_scroll_smoke.js',
        nestedRefs: Object.fromEntries(nestedRefs), nestedEvents, scopedPointerEvents, editorEvents, crossEvents, frameApprovals, rotatedForeignReady,
        scopedSearches, rotatedRemoteReady, trustedKeyboardVerified: true }
    },
    get failure() { return failure },
    async close() { for (const current of [server, foreign]) { current.closeAllConnections(); if (current.listening) await new Promise(resolve => current.close(resolve)) } },
  }
}
