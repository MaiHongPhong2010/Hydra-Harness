// Exercise only the paired hidden fixture through the production shell bridges.
(async (fixture) => {
    const marker = 'browser-platform-smoke';
    const until = async (label, read) => { for (let n = 0; n < 240; n++) {
        const value = await read();
        if (value)
            return value;
        await new Promise(resolve => setTimeout(resolve, 50));
    } throw new Error(label + ' did not become ready'); };
    const rpc = async (method, payload) => { const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ type: 'client-request', rpcId: 'resize-fixture', method, payload }) }); const { result } = await response.json(); if (!response.ok || !result.ok)
        throw new Error(method + ' ' + JSON.stringify(result)); return result.value; };
    const site = async (path, data) => { const response = await fetch(new URL('resize/' + path, fixture), data === undefined ? {} : { method: 'POST', body: JSON.stringify(data) }); if (!response.ok)
        throw new Error(path + ' ' + await response.text()); return response.json(); };
    try {
        const owner = new URL(location.href);
        if (!owner.searchParams.has(marker)) {
            owner.searchParams.set('session', (await rpc('session.create', { projectless: true })).sessionId);
            owner.searchParams.set(marker, 'fixture');
            location.replace(owner);
            return;
        }
        await until('Resize Browser panel', () => { const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1); if (dialog) {
            const title = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent;
            const action = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : '';
            if (action)
                [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === action)?.click();
            return false;
        } if (document.querySelector('input[aria-label="Browser address"]:not(:disabled)'))
            return true; window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' })); return false; });
        const sessionId = owner.searchParams.get('session'), api = window.hydraBrowser;
        await api.bindSession(sessionId);
        await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' });
        await rpc('settings.update', { ns: 'browser-electron', patch: { controlEnabled: true, browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' } } });
        const personal = (await api.request({ kind: 'new' })).active;
        await api.request({ kind: 'navigate', tab: personal, url: new URL('resize/personal', fixture).href });
        const run = async (phase) => { await rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: 'RESIZE ' + phase }] }); await until('Resize ' + phase, () => document.body.innerText.includes('Resize ' + phase + ' complete')); };
        const agent = async () => { const state = await api.request({ kind: 'state' }); return state.tabs.find(tab => tab.agent); };
        await run('setup');
        let assigned = await agent();
        if (!assigned)
            throw new Error('Resize Agent tab missing');
        await until('Resize initial page metrics', async () => { const status = await site('status'); return status.agent?.width > 0 && status.personal?.width > 0; });
        await site('bind', { tabId: assigned.id, personal });
        await api.request({ kind: 'select', tab: personal });
        const verify = async (phase, active = personal) => { const state = await api.request({ kind: 'state' }), current = state.tabs.find(tab => tab.agent); if (state.active !== active || current?.id !== assigned.id)
            throw new Error('Resize changed personal selection or assigned tab'); await until('Resize ' + phase + ' metrics', async () => { const status = await site('status'); return status.ready === phase; }); await site('verify', { phase, tabId: assigned.id, personal }); };
        for (const phase of ['large', 'image', 'click', 'small']) {
            await run(phase);
            await verify(phase);
        }
        await site('mode',{alert:true});
        await run('alert');await verify('alert');
        if((await agent()).dialog?.message!=='Resize viewport fixture')throw new Error('Resize alert was not exposed to the model');
        await run('dismiss');await verify('dismiss');
        await site('mode',{alert:true});
        await run('cancel');await verify('cancel');
        await api.request({ kind: 'agentPaused', tab: assigned.id, paused: true });
        const stopped = await api.request({ kind: 'state' });
        if (stopped.active !== personal || !stopped.tabs.find(tab => tab.id === assigned.id)?.agentPaused)
            throw new Error('Resize takeover changed selection or was not acknowledged');
        // A user activation resumes layout on the paused controller without Agent authority.
        await api.request({ kind: 'select', tab: assigned.id });
        await verify('takeover', assigned.id);
        await api.request({ kind: 'select', tab: personal });
        await run('paused');
        await verify('paused');
        await api.request({ kind: 'agentPaused', tab: assigned.id, paused: false });
        await run('returned');
        await verify('returned');
        const closed = assigned.id;
        await api.request({ kind: 'close', tab: closed });
        if ((await api.request({ kind: 'state' })).tabs.some(tab => tab.id === closed))
            throw new Error('Resized tab survived closure');
        await run('reopen');
        assigned = await agent();
        if (!assigned || assigned.id === closed)
            throw new Error('Resize reopened the old controller');
        await api.request({ kind: 'select', tab: personal });
        await until('Resize fresh controller metrics', async () => (await site('status')).ready === 'reopen');
        await site('finished', { closed, tabId: assigned.id, personal });
        location.replace('/?' + new URLSearchParams({ [marker]: 'ok' }));
    }
    catch (error) {
        location.replace('/?' + new URLSearchParams({ [marker]: 'error', detail: String(error.message ?? error) }));
    }
})
