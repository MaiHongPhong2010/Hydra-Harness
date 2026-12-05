import assert from 'node:assert/strict'
import { createServer } from 'node:http'

export const BODY_PHASES = ['setup', 'collect', 'response', 'request', 'binary', 'oversize', 'reject', 'policy', 'refresh', 'takeover', 'refreshagain', 'delivery', 'refreshdelivery', 'changed', 'stale']
const COLLECT = new Set(['collect', 'refresh', 'refreshagain', 'refreshdelivery'])
const DENIED = new Set(['binary', 'oversize', 'reject', 'policy', 'takeover', 'changed', 'stale', 'delivery'])
export const BODY_TEXT = '{"approved":"synthetic response"}'
export const POST_TEXT = 'synthetic request body'
const HIDDEN = ['body-private-personal', 'body-private-binary', 'body-private-oversize']

export function networkBodyFixture({responseOnly=false}={}) {
  const phases=BODY_PHASES.filter(phase=>!responseOnly||phase!=='request')
  const turns = new Map(), toolResults = new Map(), issued = new Map(), indexes = new Map(), approvals = []
  let binding, failure, verified = false, advance, requests = 0, held, heldTimer, deliveryArmed = false, deliveryWitness = false, deliveryTakeover = false
  const origin = () => 'http://127.0.0.1:' + server.address().port
  const json = (response, value) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value))
  const server = createServer(async (request, response) => {
    try {
      const path = new URL(request.url, origin()).pathname
      response.setHeader('access-control-allow-origin', '*')
      if (request.method === 'OPTIONS') {
        response.setHeader('access-control-allow-headers', 'content-type'); response.setHeader('access-control-allow-methods', 'GET, POST')
        response.writeHead(204).end(); return
      }
      if (path === '/body/read-barrier') {
        if (!deliveryArmed) { response.writeHead(200).end(); return }
        assert.equal(held,undefined); held=response; deliveryWitness=true
        heldTimer=setTimeout(()=>{failure ??= new Error('Body delivery barrier expired');held?.writeHead(504).end();held=undefined},10000)
        return
      }
      if (path === '/body/page') {
        response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end('<!doctype html><title>Body fixture</title><h1>Body ready</h1><button id="fetch">Collect bodies</button><output>Waiting</output><script>'
          + 'let run=0;document.querySelector("button").onclick=async()=>{await Promise.all([fetch("/body/text",{method:"POST",headers:{"Content-Type":"text/plain"},body:' + JSON.stringify(POST_TEXT) + '}).then(r=>r.text()),fetch("/body/binary").then(r=>r.text()),fetch("/body/oversize").then(r=>r.text())]);document.querySelector("output").textContent="Bodies collected "+(++run)};'
          + 'fetch("/body/control").then(r=>r.json()).then(()=>location.href="/body/replaced");</script>'); return
      }
      if (path === '/body/control') { advance = () => json(response, {}); return }
      if (path === '/body/replaced') { response.writeHead(200, { 'content-type': 'text/html' }).end('<h1>Body replacement</h1>'); return }
      if (path === '/body/personal') { response.writeHead(200, { 'content-type': 'text/html' }).end('<p>body-private-personal</p>'); return }
      if (path === '/body/binary') { response.writeHead(200, { 'content-type': 'text/plain' }).end('body-private-binary'+String.fromCharCode(0)); return }
      if (path === '/body/oversize') { response.writeHead(200, { 'content-type': 'text/plain' }).end('body-private-oversize'+'x'.repeat(20000)); return }
      let raw = ''; for await (const chunk of request) { raw += chunk; assert.ok(raw.length <= 1024*1024) }
      if (path === '/body/text') {
        assert.equal(raw, POST_TEXT); assert.equal(request.headers.authorization, undefined); assert.equal(request.headers.cookie, undefined)
        requests++; response.writeHead(200, { 'content-type': 'application/json' }).end(BODY_TEXT); return
      }
      const data = raw ? JSON.parse(raw) : {}
      if (path === '/body/config') {json(response,{responseOnly});return}
      if (path === '/body/arm') { deliveryArmed=true; json(response,{}); return }
      if (path === '/body/status') { json(response,{readPending:!!held}); return }
      if (path === '/body/takeover') { assert.ok(held);assert.equal(data.tab,binding.tab);deliveryTakeover=true;json(response,{});return }
      if (path === '/body/release') { assert.ok(held);assert.ok(toolResults.get('body-delivery-0')?.isError,'A body receipt must not be released before model-visible refusal');clearTimeout(heldTimer);held.writeHead(200).end();held=undefined;deliveryArmed=false;json(response,{});return }
      if (path === '/body/bind') { assert.equal(binding, undefined); assert.notEqual(data.tab, data.personal); binding = data; json(response, {}); return }
      if (path === '/body/advance') { assert.ok(advance); advance(); advance=undefined; json(response, {}); return }
      if (path === '/body/approval') { assert.equal(data.tab, binding.tab); assert.ok(!approvals.some(a=>a.phase===data.phase)); approvals.push(data); json(response, {}); return }
      if (path === '/body/verified') {
        assert.deepEqual(data,binding); assert.deepEqual([...turns.keys()],phases)
        assert.deepEqual(approvals.map(a=>a.phase), ['response','request','binary','oversize','reject','policy','takeover','delivery','changed'].filter(phase=>!responseOnly||phase!=='request'))
        assert.equal(requests,4); assert.equal(deliveryWitness,true); assert.equal(deliveryTakeover,true); verified=true; json(response, {}); return
      }
      if (request.method !== 'POST' || !path.endsWith('/chat/completions')) { response.writeHead(404).end(); return }
      const toolTurn = data.tools?.some(tool=>tool.function?.name==='browser_navigate') === true
      const goal = data.messages.filter(message=>message.role==='user').map(message=>JSON.stringify(message.content)).findLast(text=>/BODY [a-z]+/u.test(text))
      const phase = /BODY ([a-z]+)/u.exec(goal ?? '')?.[1], seq=turns.get(phase) ?? 0, target={tab_id:binding?.tab}
      if (toolTurn) assert.ok(phases.includes(phase), 'Unknown body phase '+phase)
      let actions
      if (phase==='setup') actions=[['browser_navigate',{url:origin()+'/body/page'}],['browser_wait_for',{text:'Body ready',time:8}]]
      else if (COLLECT.has(phase)) actions=[['browser_snapshot',target],['browser_click',{index:indexes.get('button'),...target}],
        ['browser_wait_for',{text:'Bodies collected '+({collect:1,refresh:2,refreshagain:3,refreshdelivery:4}[phase]),time:8,...target}],['browser_network_requests',{static:true,...target}]]
      else actions=[['browser_network_request',{index:indexes.get(phase==='binary'?'binary':phase==='oversize'?'oversize':'text'),part:phase==='request'?'request-body':'response-body',...target}]]
      const restartsCapture = phase === 'refreshagain' || phase === 'refreshdelivery'
      if (restartsCapture) actions.unshift(['browser_network_requests', { static: true, ...target }])
      if (toolTurn && seq>0) {
        const previous=data.messages.findLast(message=>message.role==='tool'), call=issued.get(previous?.tool_call_id)
        assert.ok(call); assert.equal(previous.tool_call_id,'body-'+phase+'-'+(seq-1)); assert.equal(call.phase,phase)
        const text=previous.content; assert.equal(typeof text,'string')
        for(const privateText of HIDDEN) assert.equal(text.includes(privateText),false,'Refused body reached model: '+privateText)
        assert.equal(/bodyPermit|expectedControlRevision|"requestId"/u.test(text),false,'Native approval identity reached model')
        if(DENIED.has(phase)) { assert.equal(text.includes(BODY_TEXT),false,'Revoked body reached model');assert.equal(text.includes(POST_TEXT),false,'Revoked POST reached model') }
        toolResults.set(previous.tool_call_id,{text,isError:DENIED.has(phase)})
        if(call.name==='browser_snapshot') { const found=/\[(\d+)\]<button[^>]*>\s*Collect bodies/u.exec(text); assert.ok(found,text); indexes.set('button',Number(found[1])); actions.find(action=>action[0]==='browser_click')[1].index=Number(found[1]) }
        else if(call.name==='browser_network_requests' && restartsCapture && seq===1)assert.match(text,/No retained network requests/u)
        else if(call.name==='browser_network_requests') {
          for(const name of ['text','binary','oversize']) { const found=new RegExp('\\[(\\d+)\\] (?:GET|POST) http://127\\.0\\.0\\.1:\\d+/body/'+name+' 200','u').exec(text); assert.ok(found,text); indexes.set(name,Number(found[1])) }
        } else if(call.name==='browser_navigate') assert.match(text,/Navigated/u)
        else if(call.name==='browser_wait_for') assert.match(text,/Wait completed/u)
        else if(call.name==='browser_click') assert.match(text,/Clicked element/u)
        else if(phase==='response') assert.ok(text.startsWith('Response body ['+indexes.get('text')+']\n'+BODY_TEXT),text)
        else if(phase==='request') assert.ok(text.startsWith('Request body ['+indexes.get('text')+']\n'+POST_TEXT),text)
        else if(phase==='binary') assert.match(text,/Binary response bodies are unavailable/u)
        else if(phase==='oversize') assert.match(text,/exceeds the bounded read limit/u)
        else if(phase==='reject') assert.match(text,/not approved/u)
        else if(phase==='policy') assert.match(text,/permission changed/u)
        else assert.match(text,/changed|expired|took over|unavailable/u)
      }
      const action=toolTurn ? actions[seq] : undefined
      if(toolTurn) { assert.ok(seq<=actions.length); if(action) assert.ok(data.tools.some(tool=>tool.function?.name===action[0])); turns.set(phase,seq+1) }
      response.writeHead(200,{'content-type':'text/event-stream'})
      const send=(delta,finish_reason)=>response.write('data: '+JSON.stringify({id:'body-fixture',model:data.model,object:'chat.completion.chunk',created:0,choices:[{index:0,delta,finish_reason}]})+'\n\n')
      if(action) { const id='body-'+phase+'-'+seq; issued.set(id,{phase,name:action[0]});send({role:'assistant',tool_calls:[{index:0,id,type:'function',function:{name:action[0],arguments:JSON.stringify(action[1])}}]},null);send({},'tool_calls') }
      else {send({role:'assistant',content:toolTurn?'Body '+phase+' complete':'Body fixture'},null);send({},'stop')}
      response.end('data: [DONE]\n\n')
    } catch(error) {failure ??=error;response.writeHead(500).end(String(error))}
  })
  return {server,toolResults,phases,get failure(){return failure},diagnostic(){return {turns:Object.fromEntries(turns),approvals,requests}},check(){
    if(failure) throw failure
    assert.equal(verified,true);assert.equal(toolResults.size,issued.size)
    return {assignedTab:binding.tab,approvedBodies:responseOnly?1:2,refusedBodies:8,oneUseApprovals:approvals.length,modelResults:toolResults.size,personalSelectionPreserved:true,finalReceiptTakeoverWitness:deliveryWitness,postBodyIncluded:!responseOnly}
  },async close(){clearTimeout(heldTimer);server.closeAllConnections();if(server.listening)await new Promise(resolve=>server.close(resolve))}}
}
