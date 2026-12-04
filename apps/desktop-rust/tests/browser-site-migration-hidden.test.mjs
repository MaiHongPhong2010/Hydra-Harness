// Unit checks for the hidden renderer fixture; real WebView2 acceptance is a separate runner.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import test from 'node:test'
import vm from 'node:vm'

const source = readFileSync(new URL('../src/browser_platform_site_migration_smoke.js', import.meta.url), 'utf8')
const origin = 'http://127.0.0.1:44881'
const nativeRule = access => ({ origin, access, media: 'block', location: 'block', notifications: 'block' })

async function run(stage, options = {}) {
  const rows = options.rows ?? (stage === 'removed' ? [] : [nativeRule(stage === 'import' ? 'block' : 'allow')])
  let records = structuredClone(rows)
  let page
  let completed
  const requests = []
  const checks = []
  const fixture = vm.runInNewContext(source, {
    URL, URLSearchParams,
    setTimeout: callback => { callback() },
    location: { replace: value => { completed = new URL(value, 'http://127.0.0.1:44882').searchParams } },
    fetch: async (url, init) => {
      if (new URL(url).pathname === '/fixture/config') return { ok: true, json: async () => ({ stage, origin: options.origin ?? origin }) }
      assert.equal(new URL(url).origin, origin)
      checks.push(JSON.parse(init.body).name)
      return { ok: true }
    },
    window: { hydraBrowser: {
      basicNavigation: true,
      siteSettings: {
        list: async () => structuredClone(records),
        save: async row => { records = [structuredClone(row)] },
        remove: async value => { assert.equal(value, origin); records = [] },
      },
      request: async request => {
        if (request.kind === 'new') return { active: 7 }
        assert.equal(request.tab ?? 7, 7)
        if (request.kind === 'navigate') {
          assert.equal(new URL(request.url).origin, origin)
          if (records.some(row => row.origin === origin && row.access === 'block')) throw new Error('Blocked')
          const name = new URL(request.url).searchParams.get('case')
          requests.push(name)
          page = { id: 7, url: request.url, title: 'Site migration ' + name, loading: false }
        }
        return { tabs: page ? [page] : [] }
      },
    } },
  })
  await fixture(origin + '/')
  return { completed, requests, checks, records }
}

for (const [stage, requests, checks, access] of [
  ['import', ['edited-allowed'], ['import-blocked', 'edited-allowed', 'complete'], 'allow'],
  ['edit', ['edited-persisted', 'removed-allowed'], ['edited-persisted', 'reblocked', 'removed-allowed', 'complete'], undefined],
  ['removed', ['removal-persisted'], ['removal-persisted', 'complete'], undefined],
]) {
  test('hidden Site fixture orders native decisions and request receipts: ' + stage, async () => {
    const result = await run(stage)
    assert.equal(result.completed.get('browser-platform-smoke'), 'ok')
    assert.deepEqual(result.requests, requests)
    assert.deepEqual(result.checks, checks)
    assert.equal(result.records[0]?.access, access)
  })
}

test('a missing import or resurrected removal fails before requesting a website', async () => {
  for (const [stage, rows] of [['import', []], ['removed', [nativeRule('block')]]]) {
    const result = await run(stage, { rows })
    assert.equal(result.completed.get('browser-platform-smoke'), 'error')
    assert.equal(result.requests.length, 0)
  }
})

test('the fixture rejects configuration outside its exact loopback origin', async () => {
  const result = await run('import', { origin: 'https://unrelated.example.test' })
  assert.equal(result.completed.get('browser-platform-smoke'), 'error')
  assert.equal(result.requests.length, 0)
  assert.equal(result.checks.length, 0)
})
