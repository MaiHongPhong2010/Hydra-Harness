// Drive a native website WebView with a local fixture and disposable profiles.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, readFileSync, readdirSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

assert.ok(['darwin', 'win32'].includes(process.platform), 'Use browser-smoke.py on Linux')
const profile = mkdtempSync(join(tmpdir(), 'Hydra Browser # '))
const visited = new Set()
let cachedResource = 0
let unsolicitedRequests = 0
let connectionRestored = false
const permissionOutcomes = []
const annotationWidget = `<div id="widget" style="position:absolute;inset:0"></div>
  <script>document.getElementById('widget').attachShadow({ mode: 'open' }).innerHTML =
    '<button style="position:absolute;left:8px;top:10px;width:110px;height:35px">Invoice status</button>' +
    '<input style="position:absolute;top:60px" value="Fixture outside the crop">'</script>`
const server = createServer((req, res) => {
  const url = new URL(req.url, 'http://127.0.0.1')
  if (req.method === 'POST' && url.pathname === '/restore-connection') {
    connectionRestored = true
    res.writeHead(204).end()
    return
  }
  if (url.searchParams.has('unsolicited')) unsolicitedRequests++
  if (url.pathname === '/permission-outcome') {
    permissionOutcomes.push(url.searchParams.get('value'))
    res.writeHead(204).end()
    return
  }
  if (url.pathname === '/permission-frame') {
    res.writeHead(200, { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' }).end(`
      <!doctype html><button id="permission" style="position:absolute;left:0;top:0;width:120px;height:40px">Camera</button>
      <script>permission.onclick = async () => {
        try { const stream = await navigator.mediaDevices.getUserMedia({video:true}); stream.getTracks().forEach(track => track.stop()); parent.postMessage('granted', location.origin); }
        catch { parent.postMessage('denied', location.origin); }
      }</script>`)
    return
  }
  if (url.pathname === '/page-icon.png') {
    res.writeHead(200, { 'Content-Type': 'image/png' }).end(Buffer.from('iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAYAAAAf8/9hAAAAGUlEQVR4nGNQqTj2nxLMMGrAqAGjBgwXAwDk7WEfq/piswAAAABJRU5ErkJggg==', 'base64'))
    return
  }
  if (url.pathname === '/file') {
    res.writeHead(200, { 'Content-Type': 'text/plain', 'Content-Disposition': 'attachment; filename="report.txt"' })
      .end('Browser download fixture bytes\n')
    return
  }
  if (url.pathname === '/cached-resource') {
    res.writeHead(200, { 'Cache-Control': 'public, max-age=3600', 'Content-Type': 'text/plain' })
      .end(String(++cachedResource))
    return
  }
  if (url.pathname === '/fixture-sw.js') {
    res.writeHead(200, { 'Content-Type': 'text/javascript' }).end('')
    return
  }
  if (url.pathname === '/system-route') {
    visited.add(url.pathname)
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end('<!doctype html><title>Hydra system destination fixture</title><p>System Browser route verified</p>')
    return
  }
  if (url.pathname === '/annotation-target') {
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`<!doctype html>${annotationWidget}`)
    return
  }
  if (url.pathname !== '/first' && url.pathname !== '/second') {
    res.writeHead(404).end()
    return
  }
  visited.add(url.pathname)
  if (url.searchParams.has('retry') && !connectionRestored) {
    req.socket.destroy()
    return
  }
  const permission = url.searchParams.get('permission')
  if (['camera', 'microphone', 'frame'].includes(permission)) {
    res.writeHead(200, { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' }).end(`
      <!doctype html><title>Permission ready</title>
      <button id="permission" style="position:absolute;left:0;top:0;width:120px;height:50px">Request permission</button>
      ${permission === 'frame' ? '<iframe src="/permission-frame" allow="camera" style="position:absolute;left:0;top:75px;width:200px;height:100px;border:0"></iframe>' : ''}
      <script>
      const done = async value => {
        await fetch('/permission-outcome?value=' + encodeURIComponent(${JSON.stringify(permission)} + ':' + value));
        document.title = 'Permission ' + value;
      };
      addEventListener('message', event => { if (event.origin === location.origin) void done(event.data); });
      permission.onclick = async () => {
        try {
          window.fixtureStream = await navigator.mediaDevices.getUserMedia(${permission === 'microphone' ? '{audio:true}' : '{video:true}'});
          await done('granted');
        } catch { await done('denied'); }
      };
      </script>`)
    return
  }
  const hostPort = Number(url.searchParams.get('attemptHostPort'))
  const probe = Number.isInteger(hostPort) && hostPort > 0 && hostPort <= 65535
  const resource = probe && url.searchParams.has('resource')
  const cookie = url.searchParams.get('cookie')
  if (url.searchParams.has('page-menu')) {
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`<!doctype html><title>Page menu fixture</title>
      <a style="display:block;width:300px;height:40px" href="/second" target="_blank">Open another tab</a>
      <p id="original">Original response marker</p>
      <img style="position:absolute;top:100px;left:8px;width:40px;height:40px" src="/page-icon.png?menu=1" alt="Page menu image">
      <script>document.getElementById('original').textContent='Changed DOM marker';
      window.open('/second?unsolicited=1');</script>`)
    return
  }
  const data = url.searchParams.get('data')
  if (data === 'seed') res.setHeader('Set-Cookie', 'fixture-data=present; Path=/; HttpOnly')
  if (data !== null) {
    const cookiePresent = (req.headers.cookie ?? '').split('; ').includes('fixture-data=present')
    res.writeHead(200, { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' }).end(`
      <!doctype html><title>Data fixture loading</title><script>
      (async () => {
        const seed = ${data === 'seed'}
        if (seed) {
          localStorage.setItem('fixture-data', 'present');
          await new Promise((resolve, reject) => {
            const open = indexedDB.open('fixture-data');
            open.onupgradeneeded = () => open.result.createObjectStore('values');
            open.onsuccess = () => { open.result.close(); resolve(); };
            open.onerror = reject;
          });
          const cache = await caches.open('fixture-data');
          await cache.put('/fixture-cache-item', new Response('present'));
          await navigator.serviceWorker.register('/fixture-sw.js');
          await navigator.serviceWorker.ready;
        }
        const resource = await (await fetch('/cached-resource')).text();
        const stored = localStorage.getItem('fixture-data') === 'present';
        const databases = await indexedDB.databases();
        const indexed = databases.some(database => database.name === 'fixture-data');
        const cached = (await caches.keys()).includes('fixture-data');
        const workers = (await navigator.serviceWorker.getRegistrations()).length > 0;
        document.title = 'Data ' + [seed || ${cookiePresent}, stored, indexed, cached, workers, resource].join(' ');
      })().catch(error => document.title = 'Data fixture failed ' + error.name);
      </script>`)
    return
  }
  if (cookie === 'write') res.setHeader('Set-Cookie', 'hydra-browser=keep; Path=/; Max-Age=3600; SameSite=Lax')
  const cookiePersisted = (req.headers.cookie ?? '').split('; ').includes('hydra-browser=keep')
  const page = cookie === 'read' ? 'cookie ' + (cookiePersisted ? 'persisted' : 'missing')
    : resource ? 'resource' : probe ? 'probe' : url.pathname.slice(1)
  res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(`
    <!doctype html><title>Hydra Browser fixture</title><link rel="icon" href="/page-icon.png">
    <p>Hydra page needle. Hydra page needle. Hydra page needle.</p>
    <p>Native Browser fixture</p><a id="download" href="/file">Download fixture</a>
    <script>
      const hasBridge = ['__TAURI__', '__TAURI_INTERNALS__', 'ipc', 'hydraTerminal', 'hydraFiles', 'hydraBrowser']
        .some(name => name in window)
      document.title = hasBridge ? 'Hydra fixture detected a desktop bridge' : 'Hydra fixture ${page}'
      if (${resource}) fetch('http://localhost:${hostPort}/').catch(() => {})
      else if (${probe}) setTimeout(() => location.assign('http://127.0.0.1:${hostPort}/'), 0)
    </script>
    ${url.searchParams.has('annotation-menu') ? '<p style="position:absolute;top:8px;left:8px;width:180px;height:40px;margin:0;background:white">Native Browser fixture</p>' : ''}
    ${url.searchParams.has('annotation-shadow') ? annotationWidget : ''}
    ${url.searchParams.has('annotation-frame') ? `<iframe title="Annotation fixture" src="${url.searchParams.get('annotation-frame') === 'same' ? '/annotation-target' : `http://localhost:${server.address().port}/second`}"
      style="position:fixed;left:0;top:0;width:240px;height:160px;border:0"
      onload="if (document.title === 'Hydra fixture first') document.title = 'Hydra fixture iframe ready'"></iframe>` : ''}`)
})

try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const isolated = process.argv.includes('--permissions-only') ? 'permissions'
    : process.argv.includes('--annotation-only') ? 'annotation'
    : process.argv.includes('--annotation-ask-only') ? 'annotation-ask'
    : process.argv.includes('--page-controls-only') ? 'page-controls'
    : process.argv.includes('--quick-annotation-only') ? 'quick-annotation'
      : process.argv.includes('--data-only') ? 'data'
      : process.argv.includes('--data-all-only') ? 'data-all'
      : process.argv.includes('--sites-only') ? 'sites'
        : process.argv.includes('--autofill-only') ? 'autofill'
          : process.argv.includes('--downloads-only') ? 'downloads'
            : process.argv.includes('--page-menu-only') ? 'page-menu'
            : process.argv.includes('--bookmarks-only') ? 'bookmarks' : undefined
  const hidden = process.argv.includes('--hidden')
  if (hidden) {
    assert.equal(process.platform, 'win32')
    assert.ok(['page-controls', 'annotation-ask'].includes(isolated), 'Use --hidden with --page-controls-only or --annotation-ask-only')
  }
  const cwd = fileURLToPath(new URL('../../..', import.meta.url))
  const cli = resolve(process.env.HYDRA_TEST_CLI_ENTRY ?? join(cwd, 'apps/cli/lib/bin.js'))
  const phases = isolated === 'sites' ? ['sites-write', 'sites-read']
    : isolated === 'autofill' ? ['vault-write', 'vault-read']
      : isolated === 'bookmarks' ? ['bookmarks-write', 'bookmarks-read', 'bookmarks-removed'] : isolated ? [isolated]
      : process.platform === 'win32' ? ['write', 'read', 'annotation', 'quick-annotation', 'history', 'data', 'sites-write', 'sites-read', 'vault-write', 'vault-read', 'data-all'] : ['']
  for (const phase of phases) {
    if (phase === 'data' || phase === 'data-all') cachedResource = 0
    const { stdout, stderr } = await promisify(execFile)(
      process.execPath, [cli, 'desktop', hidden ? '--smoke-browser-hidden' : '--smoke-browser'], {
        cwd,
        windowsHide: hidden,
        env: {
          ...process.env,
          HYDRA_HOME: profile,
          ...(hidden ? { HYDRA_AGENTS_HOME: join(profile, '.agents'), TEMP: profile, TMP: profile, TMPDIR: profile } : {}),
          HYDRA_TELEMETRY_DISABLED: '1',
          HYDRA_DESKTOP_BROWSER_FIXTURE: `http://127.0.0.1:${server.address().port}/`,
          HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: phase,
          ...(phase === 'permissions' ? {
            WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--use-fake-device-for-media-stream',
          } : {}),
        },
        timeout: 90_000,
      },
    )
    process.stdout.write(stdout)
    process.stderr.write(stderr)
    assert.match(stdout, phase === 'annotation-ask'
      ? /^hydra desktop rust: hidden WebView2 annotation Ask injected decisions passed$/m
      : hidden ? /^hydra desktop rust: hidden WebView2 Browser page controls passed$/m
        : /^hydra desktop rust: native Browser pane navigated isolated tabs$/m)
    if (phase === 'vault-write') {
      const bytes = readFileSync(join(profile, 'browser-fixture', 'autofill-vault.dpapi'))
      for (const value of ['Synthetic-vault-password-731', 'fixture-edited', 'fixture@example.invalid', 'Synthetic contact']) {
        assert.ok(!bytes.includes(Buffer.from(value)), 'The vault stored fixture contents without encryption')
      }
    }
  }
  if (isolated === 'downloads' || phases.includes('data-all')) {
    const downloads = join(profile, 'saved-downloads')
    assert.deepEqual(readdirSync(downloads).sort(), ['report (1).txt', 'report.txt'])
    for (const file of readdirSync(downloads)) assert.equal(readFileSync(join(downloads, file), 'utf8'), 'Browser download fixture bytes\n')
  }
  if (isolated === 'permissions') {
    assert.deepEqual(permissionOutcomes, JSON.parse(readFileSync(new URL('snapshots/browser-permissions.expected.json', import.meta.url), 'utf8')))
  }
  const expected = new Set(['data', 'data-all', 'sites', 'downloads', 'permissions'].includes(isolated) ? ['/first'] : ['/first', '/second'])
  if (process.platform === 'win32' && isolated === undefined) expected.add('/system-route')
  if (isolated !== 'autofill') assert.deepEqual(visited, expected)
  if (isolated === 'page-menu') assert.equal(unsolicitedRequests, 0, 'An unsolicited popup reached the fixture server')
} catch (error) {
  if (error.stdout) process.stdout.write(error.stdout)
  if (error.stderr) process.stderr.write(error.stderr)
  throw error
} finally {
  server.close()
  server.closeAllConnections()
  // WebView2 can finish writing the disposable profile after the shell exits.
  await rm(profile, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
}
