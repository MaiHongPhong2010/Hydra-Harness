// Local protocol/golden checks; the companion smoke separately requires packaged Host + real WebView2.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import test from 'node:test'
import vm from 'node:vm'
import { assertConsoleDiagnostic, consoleGolden, nativeConsoleFixture } from './fixtures/browser-native-console-server.mjs'

const metadata = (message, tab, url) => message + `\nTab [${tab}] ${url}\nMetadata captured at: 2026-12-05T00:00:00.000Z`

test('console diagnostic goldens pin messages and metadata without page snapshots or child canaries', () => {
  for (const expected of consoleGolden) {
    const url = 'http://127.0.0.1:11111/console/' + expected.label
    const valid = metadata(expected.message, 71, url)
    assertConsoleDiagnostic(valid, expected, 71, url)
    for (const text of [metadata(expected.message + '\n[error] HYDRA_CONSOLE_FRAME_alpha',71,url),
      valid + '\nSnapshot tab: [71]', metadata(expected.message,73,url), metadata(expected.message,71,url+'/other')]) {
      assert.throws(() => assertConsoleDiagnostic(text, expected, 71, url))
    }
  }
})

async function start(t) {
  const fixture = nativeConsoleFixture()
  fixture.server.listen(0, '127.0.0.1')
  await once(fixture.server, 'listening')
  t.after(() => fixture.close())
  const base = 'http://127.0.0.1:' + fixture.server.address().port
  const post = (path, value) => fetch(base + path, { method:'POST',body:JSON.stringify(value) })
  return { fixture, base, post }
}

test('scripted model observes dynamic tab ids and exact severity/reset sequence across the generic hidden lifecycle', async t => {
  const { fixture, base, post } = await start(t)
  const tools = ['browser_navigate','browser_open_tab','browser_switch_tab','browser_wait_for','browser_click','browser_console_messages','browser_history_search']
  const pages = new Map()
  let diagnostic = 0
  let active
  for (const [phase,goal] of [
    ['initial','Test the integrated Browser.'], ['paused','Test the Browser while I have control.'],
    ['resumed','Test the Browser after I return control.'], ['history-approved','Find the personal history fixture in my Browser history.'],
    ['history-blocked','Try that Browser history search again.'],
  ]) {
    let previous
    for (let count=0;count<40;count++) {
      const response = await post('/chat/completions',{model:'loopback',tools:tools.map(name=>({function:{name}})),
        messages:[{role:'user',content:goal},...(previous===undefined?[]:[{role:'tool',content:previous}])]})
      const text = await response.text()
      assert.equal(response.status,200,text)
      const chunk = text.split('\n').find(line=>line.startsWith('data: {'))
      const call = JSON.parse(chunk.slice(6)).choices[0].delta.tool_calls?.[0].function
      if (!call) break
      const args = JSON.parse(call.arguments)
      const target = args.tab_id ?? active
      if (call.name==='browser_navigate'||call.name==='browser_open_tab') {
        const id=call.name==='browser_open_tab'?73:target??71
        pages.set(id,args.url)
        if (active===undefined||call.name==='browser_open_tab') active=id
        previous='Navigated\nSnapshot tab: ['+id+']'
      } else if (call.name==='browser_console_messages') {
        if (phase==='paused') {
          assert.equal(target,71)
          previous='The user took over this Browser'
        } else {
          const expected=consoleGolden[diagnostic++]
          assert.equal(target,expected.tab==='alpha'?71:73)
          assert.equal(args.level,expected.level)
          assert.equal(pages.get(target),base+'/console/'+expected.label)
          previous=metadata(expected.message,target,pages.get(target))
        }
      } else if (call.name==='browser_click') {
        assert.equal(args.target,'#emit')
        const label=new URL(pages.get(target)).pathname.slice('/console/'.length)
        assert.equal((await post('/console/receipt',{source:label,event:'top'})).status,200)
        previous='Clicked element'
      } else if (call.name==='browser_wait_for') {
        if(args.text.endsWith(' emitted')) {
          const label=new URL(pages.get(target)).pathname.slice('/console/'.length)
          assert.equal((await post('/console/receipt',{source:label,event:'frame'})).status,200)
        }
        previous='Wait completed'
      } else if(call.name==='browser_switch_tab') {
        assert.equal(active,73)
        assert.equal(args.tab_id,71)
        active=args.tab_id
        previous='Switched tab'
      } else previous=phase==='history-approved'?'Personal history fixture':'browser history access is blocked'
    }
  }
  assert.equal(diagnostic,consoleGolden.length)
  fixture.check()
})

test('generated page scripts emit deterministic top logs and a separate frame canary on each click', async t => {
  const {base}=await start(t)
  const page=await(await fetch(base+'/console/alpha')).text()
  const frame=await(await fetch(base+'/console-frame?source=alpha')).text()
  const script = html => /<script>([\s\S]*?)<\/script>/u.exec(html)[1]
  const topLogs=[],frameLogs=[],receipts=[]
  let topMessage,frameMessage
  const output={textContent:''},button={}
  const topConsole=Object.fromEntries(['debug','info','log','warn','error'].map(level=>[level,text=>topLogs.push([level,text])]))
  const record=async (_,init)=>{receipts.push(JSON.parse(init.body));return{ok:true}}
  vm.runInNewContext(script(page),{console:topConsole,fetch:record,location:{origin:base},
    addEventListener:(_,callback)=>{topMessage=callback},document:{getElementById:id=>id==='emit'?button:id==='frame'?output:{
      contentWindow:{postMessage:(data,origin)=>{assert.equal(output.textContent,'Frame alpha pending');frameMessage({data,origin})}},
    }}})
  vm.runInNewContext(script(frame),{console:{error:text=>frameLogs.push(text)},fetch:record,location:{origin:base},
    addEventListener:(_,callback)=>{frameMessage=callback},parent:{postMessage:(data,origin)=>topMessage({data,origin})}})
  assert.equal(output.textContent,'Frame alpha ready')
  assert.equal(topLogs.length,0)
  assert.equal(frameLogs.length,0)
  button.onclick();button.onclick()
  assert.equal(output.textContent,'Frame alpha emitted')
  assert.deepEqual(topLogs.slice(0,5).map(([level,text])=>'['+(level==='log'?'info':level==='warn'?'warning':level)+'] '+text),
    consoleGolden.find(row=>row.key==='alpha-debug').message.split('\n'))
  assert.equal(topLogs.length,10)
  assert.deepEqual(frameLogs,['HYDRA_CONSOLE_FRAME_alpha','HYDRA_CONSOLE_FRAME_alpha'])
  assert.deepEqual(receipts.map(row=>row.event),['top','frame','top','frame'])
})
