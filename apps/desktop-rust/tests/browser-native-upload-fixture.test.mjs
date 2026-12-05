// Protocol checks only; Windows-to-WSL upload bytes require the hidden native runner.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import test from 'node:test'
import { uploadFixture } from './fixtures/browser-native-upload-server.mjs'

async function start(t) {
  const fixture = uploadFixture({ path: '/private/approved fixture.txt', stalePath: '/private/revoked fixture.txt', contents: Buffer.from('approved bytes') })
  fixture.server.listen(0, '127.0.0.1')
  await once(fixture.server, 'listening')
  t.after(() => fixture.close())
  return { fixture, base: 'http://127.0.0.1:' + fixture.server.address().port }
}

test('upload manifest identifies the exact approved Host paths and incomplete runs stay unverified', async t => {
  const { fixture, base } = await start(t)
  const origin = 'http://127.0.0.1:62341'
  const manifest = await fetch(base + '/upload-manifest', { headers: { Origin: origin } })
  assert.equal(manifest.headers.get('access-control-allow-origin'), origin)
  assert.deepEqual(await manifest.json(), {
    path: '/private/approved fixture.txt', stalePath: '/private/revoked fixture.txt',
  })
  const external = await fetch(base + '/upload-manifest', { headers: { Origin: 'https://example.test' } })
  assert.equal(external.headers.get('access-control-allow-origin'), null)
  assert.throws(() => fixture.check())
})

test('a different upload body cannot produce accepted byte evidence', async t => {
  const { fixture, base } = await start(t)
  assert.equal((await fetch(base + '/upload', { method: 'POST', body: 'different bytes' })).status, 500)
  assert.throws(() => fixture.check())
})

test('selecting the file from a revoked approval makes the run fail', async t => {
  const { fixture, base } = await start(t)
  assert.equal((await fetch(base + '/selection', { method: 'POST', body: 'revoked fixture.txt' })).status, 500)
  assert.throws(() => fixture.check(), /revoked approval selected/u)
})
