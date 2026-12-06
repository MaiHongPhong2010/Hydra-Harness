'use strict'

const assert = require('node:assert/strict')
const { readFileSync } = require('node:fs')
const { createRequire } = require('node:module')
const { join } = require('node:path')
const { runInNewContext } = require('node:vm')
const { test } = require('node:test')

const volume = '\\\\?\\Volume{12345678-1234-1234-1234-123456789abc}\\'

function converter() {
  const path = join(__dirname, '..', 'native-browser.cjs')
  const actualRequire = createRequire(path)
  const module = { exports: {} }
  let realpaths = 0
  runInNewContext(`${readFileSync(path, 'utf8')}\nmodule.exports.convert = cefDownloadSettings`, {
    module, __dirname: join(__dirname, '..'),
    require(name) {
      const actual = actualRequire(name)
      if (name !== 'node:fs') return actual
      const realpath = Object.assign((...args) => actual.realpath(...args), {
        native(_path, callback) { realpaths++; callback(Object.assign(new Error('EISDIR'), { code: 'EISDIR' })) },
      })
      return { ...actual, realpath }
    },
  })
  return { convert: module.exports.convert, realpaths: () => realpaths }
}

test('resolves only the volume root and preserves an uncreated destination suffix', async () => {
  const { convert, realpaths } = converter()
  const requested = []
  const suffix = 'not-created\\tệp tải xuống'
  const result = await convert({ downloadDirectory: volume + suffix, downloadPolicy: 'ask' }, async root => {
    requested.push(root)
    return 'C:\\'
  })
  assert.deepEqual(requested, [volume])
  assert.equal(result.downloadDirectory, 'C:\\' + suffix)
  assert.equal(result.downloadPolicy, 'ask')
  assert.equal(realpaths(), 0)
})

test('ordinary drive, UNC and absent settings stay unchanged', async () => {
  const { convert } = converter()
  for (const settings of [undefined, {}, { downloadDirectory: 'C:\\existing' }, { downloadDirectory: '\\\\server\\share\\folder' }]) {
    assert.equal(await convert(settings, () => { throw new Error('Unexpected volume lookup') }), settings)
  }
})

test('preserves a mounted volume root and rejects suffixes whose DOS meaning changes', async () => {
  const { convert } = converter()
  const result = await convert({ downloadDirectory: volume + 'future\\folder\\' }, async () => 'C:\\mount\\')
  assert.equal(result.downloadDirectory, 'C:\\mount\\future\\folder\\')
  for (const directory of [volume.replace('12345678', 'bad'), volume + '..\\other', volume + '.\\other',
    volume + '\\reset', volume + 'nested//other', volume + 'nested\\\\other', volume + 'x:stream',
    volume + 'trailing.\\other', volume + 'trailing \\other', volume + 'NUL\\other', volume + 'x\0y']) {
    let called = false
    await assert.rejects(convert({ downloadDirectory: directory }, () => { called = true }), /cannot be represented/u)
    assert.equal(called, false)
  }
})

test('does not fall back when the native root lookup fails or returns an invalid root', async () => {
  const { convert } = converter()
  const settings = { downloadDirectory: volume + 'future' }
  await assert.rejects(convert(settings), /unavailable/u)
  const failure = new Error('unresolvable volume')
  await assert.rejects(convert(settings, async () => { throw failure }), error => error === failure)
  for (const root of [undefined, 'C:', 'C:\\folder', '\\\\server\\share\\', volume, 'C:\\..\\', 'C:\\bad.\\', 'K:\\']) {
    await assert.rejects(convert(settings, async () => root), /invalid DOS root/u)
  }
})

test('rejects reserved Win32 device stems without rejecting ordinary lookalikes', async () => {
  const { convert } = converter()
  for (const name of ['CONIN$', 'conout$.txt', 'CON .txt', 'CON   .txt', 'COM1 .data',
    'CONIN$ .txt', 'LPT³ .txt', 'NUL.more.txt']) {
    let called = false
    await assert.rejects(convert({ downloadDirectory: volume + 'future\\' + name }, () => { called = true }), /cannot be represented/u)
    assert.equal(called, false)
    await assert.rejects(convert({ downloadDirectory: volume + 'future' }, async () => 'C:\\' + name + '\\'), /invalid DOS root/u)
  }
  for (const name of ['COM0.txt', 'COM10.txt', 'LPT0', 'LPT10', 'Console.txt', 'CONINx.txt',
    'CONOUTx', 'CON name.txt', 'COM1x.txt', ' CON.txt', 'CON\u00a0.txt']) {
    const result = await convert({ downloadDirectory: volume + name }, async () => 'C:\\')
    assert.equal(result.downloadDirectory, 'C:\\' + name)
  }
})
