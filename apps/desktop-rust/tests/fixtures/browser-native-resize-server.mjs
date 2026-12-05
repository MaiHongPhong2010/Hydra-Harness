import assert from 'node:assert/strict';
import { createServer } from 'node:http';
export function resizeFixture() {
    const turns = new Map(), toolResults = new Map(), verified = [], metrics = new Map(), clicks = [];
    let binding, baseline, personalBaseline, phase, failure, finished = false, alertNext = false;
    const dialogs = [], interrupted = new Map();
    const json = (response, value) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value));
    const size = (value, width, height) => value?.width === width && value?.height === height;
    const same = (value, expected) => size(value, expected?.width, expected?.height);
    const ready = () => {
        const current = metrics.get('agent');
        if (!same(metrics.get('personal'), personalBaseline))
            return undefined;
        if (phase === 'cancel' && same(current, baseline) && dialogs.filter(value=>value==='resumed').length===2)
            return 'takeover';
        if (['large', 'image', 'click'].includes(phase) && size(current, 1600, 900))
            return phase === 'click' && clicks.length !== 1 ? undefined : phase;
        if (phase === 'small' && size(current, 360, 640))
            return 'small';
        if (phase === 'alert' && size(current,1000,700) && dialogs.join(',')==='opened') return 'alert';
        if (phase === 'dismiss' && size(current,interrupted.get('alert')?360:1000,interrupted.get('alert')?640:700) && dialogs.join(',')==='opened,resumed') return 'dismiss';
        if (phase === 'cancel' && size(current,1100,750) && dialogs.join(',')==='opened,resumed,opened') return 'cancel';
        if (phase === 'paused' && same(current, baseline))
            return 'paused';
        if (phase === 'returned' && size(current, 800, 600))
            return 'returned';
        if (phase === 'reopen' && same(metrics.get('new'), baseline))
            return 'reopen';
    };
    const server = createServer(async (request, response) => {
        response.setHeader('Access-Control-Allow-Origin', '*');
        try {
            const base = 'http://127.0.0.1:' + server.address().port, url = new URL(request.url, base);
            let raw = '';
            for await (const chunk of request)
                raw += chunk.toString();
            const data = raw ? JSON.parse(raw) : undefined;
            if (request.method === 'GET' && ['/resize/agent', '/resize/personal', '/resize/new'].includes(url.pathname)) {
                const name = url.pathname.slice('/resize/'.length);
                response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end('<!doctype html><title>Resize ' + name + '</title><style>body{margin:0;overflow:hidden}canvas{position:absolute;left:1200px;top:600px;width:60px;height:60px;background:blue}</style><h1>Resize ready</h1><canvas></canvas><script>'
                    + 'const name=' + JSON.stringify(name) + ';const report=()=>fetch("/resize/receipt",{method:"POST",body:JSON.stringify({name,width:innerWidth,height:innerHeight})});addEventListener("resize",()=>{void report();if(name!=="agent")return;const mode=new XMLHttpRequest();mode.open("GET","/resize/alert-next",false);mode.send();if(JSON.parse(mode.responseText).alert){const mark=value=>{const request=new XMLHttpRequest();request.open("POST","/resize/dialog",false);request.send(JSON.stringify({value}))};mark("opened");alert("Resize viewport fixture");mark("resumed");void report();}});void report();document.querySelector("canvas").onclick=e=>void fetch("/resize/click",{method:"POST",body:JSON.stringify({name,x:e.clientX,y:e.clientY,trusted:e.isTrusted})});</script>');
                return;
            }
            if(url.pathname==='/resize/mode'){assert.equal(data.alert,true);alertNext=true;json(response,{});return;}
            if(url.pathname==='/resize/alert-next'){const alert=alertNext;alertNext=false;json(response,{alert});return;}
            if(url.pathname==='/resize/dialog'){assert.ok(['opened','resumed'].includes(data.value));dialogs.push(data.value);json(response,{});return;}
            if (url.pathname === '/resize/receipt') {
                assert.ok(['agent', 'personal', 'new'].includes(data.name));
                assert.ok(Number.isFinite(data.width) && Number.isFinite(data.height));
                metrics.set(data.name, { width: data.width, height: data.height });
                json(response, {});
                return;
            }
            if (url.pathname === '/resize/click') {
                assert.equal(data.name, 'agent');
                assert.equal(data.trusted, true);
                assert.equal(data.x, 1230);
                assert.equal(data.y, 630);
                clicks.push(data);
                json(response, {});
                return;
            }
            if (url.pathname === '/resize/status') {
                json(response, { agent: metrics.get('agent'), personal: metrics.get('personal'), ready: ready() });
                return;
            }
            if (url.pathname === '/resize/bind') {
                assert.equal(binding, undefined);
                assert.ok(Number.isSafeInteger(data.tabId) && data.tabId !== data.personal);
                binding = data;
                baseline = metrics.get('agent');
                personalBaseline = metrics.get('personal');
                assert.ok(baseline?.width > 0 && baseline?.height > 0);
                assert.ok(personalBaseline?.width > 0);
                json(response, {});
                return;
            }
            if (url.pathname === '/resize/verify') {
                assert.equal(data.tabId, binding.tabId);
                assert.equal(data.personal, binding.personal);
                assert.equal(data.phase, ready());
                verified.push(data.phase);
                json(response, {});
                return;
            }
            if (url.pathname === '/resize/finished') {
                assert.equal(data.closed, binding.tabId);
                assert.notEqual(data.tabId, binding.tabId);
                assert.equal(data.personal, binding.personal);
                assert.ok(Number.isSafeInteger(data.tabId));
                assert.ok(same(metrics.get('new'), baseline));
                assert.ok(same(metrics.get('personal'), personalBaseline));
                finished = true;
                json(response, {});
                return;
            }
            if (request.method !== 'POST' || !url.pathname.endsWith('/chat/completions')) {
                response.writeHead(404).end();
                return;
            }
            const toolTurn = data.tools?.some(tool => tool.function?.name === 'browser_navigate') === true;
            const goal = data.messages.filter(message => message.role === 'user').map(message => JSON.stringify(message.content)).findLast(text => /RESIZE [a-z]+/u.test(text));
            const current = /RESIZE ([a-z]+)/u.exec(goal ?? '')?.[1], seq = turns.get(current) ?? 0;
            const actions = ['setup', 'reopen'].includes(current) ? [['browser_navigate', { url: base + (current === 'setup' ? '/resize/agent' : '/resize/new') }], ['browser_wait_for', { text: 'Resize ready', time: 8 }]]
                : current === 'image' ? [['browser_screenshot', { filename: 'resize-reference.png' }]]
                    : current === 'dismiss' ? [['browser_handle_dialog',{accept:false,tab_id:binding?.tabId}]]
                    : current === 'click' ? [['browser_click_at', { x: 1230, y: 630, tab_id: binding?.tabId }]]
                        : [['browser_resize', { width: current === 'small' ? 360 : current === 'large' ? 1600 : current==='alert'?1000:current==='cancel'?1100:800, height: current === 'small' ? 640 : current === 'large' ? 900 : current==='alert'?700:current==='cancel'?750:600, tab_id: binding?.tabId }]];
            if (toolTurn) {
                assert.ok(['setup', 'large', 'image', 'click', 'small', 'alert','dismiss','cancel','paused', 'returned', 'reopen'].includes(current));
                phase = current;
            }
            if (toolTurn && seq > 0) {
                const result = data.messages.findLast(message => message.role === 'tool'), text = typeof result?.content === 'string' ? result.content : JSON.stringify(result?.content);
                assert.ok(text);
                if (['setup', 'reopen'].includes(current))
                    assert.match(text, seq === 1 ? /Navigated/u : /Wait completed/u);
                else {
                    const resizeInterrupted=['alert','cancel'].includes(current)&&/Viewport resize opened a JavaScript dialog/u.test(text);
                    if(['alert','cancel'].includes(current))interrupted.set(current,resizeInterrupted);
                    toolResults.set(result.tool_call_id, { text, isError: current==='paused'||resizeInterrupted });
                    if (current === 'paused')
                        assert.match(text, /The user took over/u);
                    else if(['alert','cancel'].includes(current))assert.match(text,/Viewport resize opened a JavaScript dialog|Resized viewport to/u);
                    else if(current==='dismiss')assert.match(text,/Dismissed dialog/u);
                    else if (current === 'image')
                        assert.match(text, /CSS viewport: 1600x900[\s\S]*PNG pixel \(u,v\) maps to viewport CSS \(0 \+ u × 1600\/1000, 0 \+ v × 900\/\d+\)/u);
                    else
                        assert.match(text, current === 'click' ? /Clicked element|Clicked browser viewport/u : /Resized viewport to/u);
                }
            }
            const action = toolTurn ? actions[seq] : undefined;
            if (action)
                assert.ok(data.tools.some(tool => tool.function?.name === action[0]), action[0]);
            if (toolTurn)
                turns.set(current, seq + 1);
            response.writeHead(200, { 'content-type': 'text/event-stream' });
            const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({ id: 'resize-fixture', model: data.model, object: 'chat.completion.chunk', created: 0, choices: [{ index: 0, delta, finish_reason }] }) + '\n\n');
            if (action) {
                send({ role: 'assistant', tool_calls: [{ index: 0, id: 'resize-' + current + '-' + seq, type: 'function', function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null);
                send({}, 'tool_calls');
            }
            else {
                send({ role: 'assistant', content: toolTurn ? 'Resize ' + current + ' complete' : 'Resize fixture' }, null);
                send({}, 'stop');
            }
            response.end('data: [DONE]\n\n');
        }
        catch (error) {
            failure ??= error;
            response.writeHead(500).end(String(error));
        }
    });
    const diagnostic = () => ({
        phase, baseline, personalBaseline, metrics: Object.fromEntries(metrics), verified, dialogs,
        toolResults: [...toolResults.values()],
    });
    return { server, toolResults, diagnostic, get failure() { return failure; }, check() { if (failure)
            throw failure; assert.equal(finished, true); assert.deepEqual(verified, ['large', 'image', 'click', 'small','alert','dismiss','cancel','takeover', 'paused', 'returned']); assert.deepEqual(Object.fromEntries(turns), { setup: 3, large: 2, image: 2, click: 2, small: 2,alert:2,dismiss:2,cancel:2,paused: 2, returned: 2, reopen: 3 }); assert.equal(clicks.length, 1);assert.deepEqual(dialogs,['opened','resumed','opened','resumed']); return { assignedTab: binding.tabId, personalViewportPreserved: true, takeoverViewportRestored: true,resizeDialogInterruptedConfirmation:interrupted.get('alert'),resizeDialogDismissalRestored:true,resizeDialogTakeoverRestored:true,newControllerViewportRestored: true, trustedScaledImageClick: true }; }, close() { server.closeAllConnections(); return new Promise(resolve => server.close(resolve)); } };
}
