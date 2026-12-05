// Cross-platform oracle checks; only the paired native smoke establishes WebView2 delivery.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import vm from 'node:vm'
import { BODY_TEXT, POST_TEXT, networkBodyFixture } from './fixtures/browser-native-network-body-server.mjs'

async function start(t,options) {
  const fixture=networkBodyFixture(options);fixture.server.listen(0,'127.0.0.1');await once(fixture.server,'listening');t.after(()=>fixture.close())
  const base='http://127.0.0.1:'+fixture.server.address().port
  const post=(path,body)=>fetch(base+path,{method:'POST',body:JSON.stringify(body)})
  const tools=['browser_navigate','browser_wait_for','browser_snapshot','browser_click','browser_network_requests','browser_network_request'].map(name=>({function:{name}}))
  return {fixture,base,post,model:(phase,seq,text)=>post('/v1/chat/completions',{model:'fixture',tools,messages:[{role:'user',content:'BODY '+phase},
    ...text===undefined?[]:[{role:'tool',tool_call_id:'body-'+phase+'-'+(seq-1),content:text}]]})}
}

test('body pages and hidden shell parse with no browser or model',async t=>{
  const {base}=await start(t)
  const html=await(await fetch(base+'/body/page')).text()
  new vm.Script(html.slice(html.indexOf('<script>')+8,html.lastIndexOf('</script>')))
  new vm.Script(await readFile(new URL('../src/browser_platform_network_body_smoke.js',import.meta.url),'utf8'))
})

for(const responseOnly of [false,true])test('body oracle requires exact approval inventory, responseOnly='+responseOnly,async t=>{
  const {base,post,model,fixture}=await start(t,{responseOnly})
  let held
  for(const phase of fixture.phases){
    if(phase==='delivery') { await post('/body/arm',{}); held=fetch(base+'/body/read-barrier'); for(let i=0;i<100;i++){if((await(await post('/body/status',{})).json()).readPending)break; await new Promise(resolve=>setTimeout(resolve,1))} }
    const collect=['collect','refresh','refreshagain','refreshdelivery'].includes(phase)
    if(phase==='collect')assert.equal((await post('/body/bind',{tab:9,personal:10})).status,200)
    if(collect)assert.equal((await fetch(base+'/body/text',{method:'POST',headers:{'content-type':'text/plain'},body:POST_TEXT})).status,200)
    if(['response','request','binary','oversize','reject','policy','takeover','delivery','changed'].includes(phase))assert.equal((await post('/body/approval',{phase,tab:9,rejected:phase==='reject'})).status,200)
    const list='[42] POST '+base+'/body/text 200\n[43] GET '+base+'/body/binary 200\n[44] GET '+base+'/body/oversize 200'
    const texts=phase==='setup'?['Navigated','Wait completed']:collect?['[4]<button> Collect bodies','Clicked element','Wait completed',list]
      :phase==='response'?['Response body [42]\n'+BODY_TEXT]:phase==='request'?['Request body [42]\n'+POST_TEXT]
      :phase==='binary'?['Binary response bodies are unavailable']:phase==='oversize'?['The approved text body is unavailable or exceeds the bounded read limit']
      :phase==='reject'?['Network body read was not approved']:phase==='policy'?['Browser permission changed']:['The approved network request expired']
    if (phase === 'refreshagain' || phase === 'refreshdelivery') texts.unshift('No retained network requests.')
    assert.equal((await model(phase,0)).status,200)
    for(const [seq,text]of texts.entries())assert.equal((await model(phase,seq+1,text)).status,200)
    if(phase==='delivery'){await post('/body/takeover',{tab:9});await post('/body/release',{});assert.equal((await held).status,200)}
  }
  assert.equal((await post('/body/verified',{tab:9,personal:10})).status,200)
  assert.equal(fixture.check().modelResults, responseOnly ? 29 : 30)
})

for(const hidden of ['body-private-personal','body-private-binary','body-private-oversize'])test('body oracle rejects private field: '+hidden,async t=>{
  const {model,fixture}=await start(t)
  assert.equal((await model('setup',0)).status,200)
  assert.equal((await model('setup',1,'Navigated '+hidden)).status,500)
  assert.match(String(fixture.failure),/Refused body reached model/u)
})

test('body receipt barrier cannot release before the model receives refusal',async t=>{
  const {base,post,fixture}=await start(t)
  await post('/body/arm',{})
  const held=fetch(base+'/body/read-barrier')
  for(let i=0;i<100;i++){if((await(await post('/body/status',{})).json()).readPending)break;await new Promise(resolve=>setTimeout(resolve,1))}
  assert.equal((await post('/body/release',{})).status,500)
  assert.match(String(fixture.failure),/before model-visible refusal/u)
  fixture.server.closeAllConnections();await held.catch(()=>{})
})

test('a denied delivery cannot carry a successful body alongside an error',async t=>{
  const {model,fixture}=await start(t)
  assert.equal((await model('delivery',0)).status,200)
  assert.equal((await model('delivery',1,'The source expired\n'+BODY_TEXT)).status,500)
  assert.match(String(fixture.failure),/Revoked body reached model/u)
})
