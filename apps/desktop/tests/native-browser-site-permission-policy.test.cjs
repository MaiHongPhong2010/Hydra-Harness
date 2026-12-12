'use strict'

const assert = require('node:assert/strict')
const { test } = require('node:test')
const { Script } = require('node:vm')
const { mkdtemp, writeFile, rm } = require('node:fs/promises')
const { tmpdir } = require('node:os')
const { join } = require('node:path')
const { allowedLocationState, sitePermissionPolicyFixture, verifySitePermissionPolicy } = require('../native-browser-site-permission-policy.cjs')

const origin = 'http://127.0.0.1:4567'
const evidence = (status, value) => ({ origin, chromium: '158.0.8127.89', geolocation: 1,
  geolocationWithOptions: { precise: 1, approximate: 1 }, systemLocation: { status, value } })

test('site ALLOW follows each successful Windows capability result', () => {
  for (const [status, value, expected] of [['allowed', 4, 'granted'], ['not-determined', 3, 'prompt'],
    ['denied-by-system', 0, 'denied'], ['not-declared-by-app', 1, 'denied'], ['denied-by-user', 2, 'denied']]) {
    assert.equal(allowedLocationState(evidence(status, value), origin), expected)
  }
})

test('OS not-determined cannot conceal missing or incorrect CEF ALLOW values', () => {
  for (const change of [value => { value.geolocation = 3 }, value => { value.geolocation = 2 },
    value => { value.geolocationWithOptions = null }, value => { value.geolocationWithOptions.precise = 3 },
    value => { value.geolocationWithOptions.approximate = 2 }, value => { value.origin += '/wrong' },
    value => { value.chromium = 'unreviewed' }]) {
    const value = evidence('not-determined', 3)
    change(value)
    assert.throws(() => allowedLocationState(value, origin))
  }
})

test('unknown, failed and inconsistent Windows measurements fail closed', () => {
  for (const systemLocation of [{}, null, { status: 'unknown', value: 9 }, { status: 'allowed', value: 0 },
    { status: 'not-determined', value: 3, error: 'CheckAccess' }, { error: 'RoInitialize', hresult: -1 }]) {
    assert.throws(() => allowedLocationState({ ...evidence('allowed', 4), systemLocation }, origin))
  }
})

test('permission fixture script parses without acquiring an allowed position', () => {
  new Script(sitePermissionPolicyFixture.match(/<script>([\s\S]*)<\/script>/u)[1])
  assert.match(sitePermissionPolicyFixture, /permission\.state!=='prompt'/u)
  assert.match(sitePermissionPolicyFixture, /Forbidden position received/u)
})

for (const [systemStatus, systemValue, observed] of [['denied-by-system', 0, 'granted'], ['not-determined', 3, 'granted'],
  ['allowed', 4, 'denied']]) {
  test(`assembled policy rejects page ${observed} when Windows reports ${systemStatus}`, async t => {
    const profile = await mkdtemp(join(tmpdir(), 'cef-permission-regression-'))
    t.after(() => rm(profile, { recursive: true, force: true }))
    await writeFile(join(profile, 'cef-hydra-profile.json'), JSON.stringify({ sites: { [origin]: { geolocation: 'block' } } }))
    const permissions = []
    const child = {
      async call(method) {
        if (method === 'lab_claim_tab') return 1
        assert.equal(method, 'click_element')
        permissions.push({ request: { kind: 'geolocation', origin, scope: 'site' }, decide: { resolve() {} } })
        return { success: true }
      },
      async close() {},
    }
    const pages = ['Site settings prompt prompt', 'Location refused 1', 'Site settings denied prompt',
      `Site settings ${observed} prompt`]
    await assert.rejects(verifySitePermissionPolicy({ profile, permissions, fixture: `${origin}/fixture`,
      launch: async () => child, waitFor: async predicate => predicate(),
      readUntil: async () => ({ content: pages.shift(), tabId: 1, url: origin }),
      browserPanel: async operation => {
        if (operation === 'set-site') return
        assert.equal(operation, 'lab-smoke-site-permission-diagnostics')
        return evidence(systemStatus, systemValue)
      },
    }), /Missing Site settings/u)
  })
}
