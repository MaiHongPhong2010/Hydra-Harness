import assert from 'node:assert/strict'
import { setTimeout } from 'node:timers/promises'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'

const [baseline, profile, directory, url, fixture] = process.argv.slice(2)
const { launchBrowser } = await import(pathToFileURL(join(baseline, 'packages/browser/browser-electron/lib/index.js')))
const options = {
  electronPath: join(baseline, 'apps/desktop/node_modules/electron/dist/electron'),
  userDataDir: profile,
  downloadDirectory: directory,
  askWhereToSave: false,
  navigationPolicy: 'allow',
  downloadPolicy: 'allow',
  width: 1024,
  height: 768,
  show: false,
  startupTimeoutMs: 30_000,
  actionTimeoutMs: 10_000,
  readinessTimeoutMs: 10_000,
  experimentalScriptExecution: false,
}
const browser = await launchBrowser(options)
try {
  if (url !== undefined && url !== '--check-clear') {
    await browser.call('open_new_tab', { url: new URL('/legacy-visit', url).href })
    await browser.call('open_new_tab', { url }).catch(() => undefined)
    const deadline = Date.now() + 10_000
    while (Date.now() < deadline) {
      const [entry] = await browser.call('browser_downloads', {})
      if (entry?.state === 'completed') break
      await setTimeout(100)
    }
  }
  const [entry] = await browser.call('browser_downloads', {})
  assert.equal(entry?.state, 'completed')
  assert.equal(entry.path, join(directory, 'legacy report.txt'))
  const visits = await browser.call('browser_history', {})
  assert.ok(visits.some(visit => visit.title === 'Electron legacy visit' && new URL(visit.url).pathname === '/legacy-visit'))
} finally {
  await browser.close()
}

if (url === '--check-clear') {
  const clean = await launchBrowser({ ...options, userDataDir: join(directory, 'electron-clear-profile') })
  try {
    const probe = async (phase, expected) => {
      const url = new URL(`/data-probe?engine=electron&phase=${phase}`, fixture).href
      await clean.call('open_new_tab', { url })
      const deadline = Date.now() + 5000
      let identity
      do {
        identity = await clean.call('get_page_identity', {})
        if (identity.title === `Data ${expected}`) return
        await setTimeout(50)
      } while (Date.now() < deadline)
      assert.equal(identity.title, `Data ${expected}`, phase)
    }
    await probe('seed', 'cookie/saved/1')
    await probe('cached', 'cookie/saved/1')
    await clean.call('clear_browser_data', { scope: 'cache' })
    await probe('after-cache', 'cookie/saved/2')
    await clean.call('clear_browser_data', { scope: 'site-data' })
    await probe('after-site-data', 'signed-out/empty/2')
    await probe('seed-all', 'cookie/saved/2')
    await clean.call('clear_browser_data', { scope: 'all' })
    assert.deepEqual(await clean.call('browser_history', {}), [])
    await probe('after-all', 'signed-out/empty/3')
  } finally {
    await clean.close()
  }
}
