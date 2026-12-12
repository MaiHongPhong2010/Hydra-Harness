'use strict'

const assert = require('node:assert/strict')
const { test } = require('node:test')
const { EventEmitter } = require('node:events')
const { readFileSync } = require('node:fs')
const { createRequire } = require('node:module')
const { join } = require('node:path')
const { PassThrough } = require('node:stream')
const { runInNewContext } = require('node:vm')
const { createCefIdentity } = require('../native-browser-supervisor.cjs')

test('requires both independently reported worker identity and containment before ready', () => {
  const identity = createCefIdentity(101)
  assert.equal(identity.pid, undefined)
  identity.accept({ type: 'cef-supervisor', pid: 202 })
  assert.equal(identity.pid, undefined)
  assert.throws(() => identity.accept({ type: 'ready', handle: '123' }), /without supervisor containment/u)
  identity.accept({ type: 'cef-supervised', pid: 202 })
  identity.accept({ type: 'ready', handle: '123' })
  assert.equal(identity.pid, 202)
})

function controller(cef = true) {
  const child = Object.assign(new EventEmitter(), { pid: 101, stdin: new PassThrough(), stdout: new PassThrough() })
  const writes = []
  child.stdin.on('data', data => writes.push(JSON.parse(String(data))))
  let killed = false
  child.kill = () => { killed = true }
  const delays = []
  const launches = []
  const posts = []
  const source = join(__dirname, '..', 'native-browser.cjs')
  const actualRequire = createRequire(source)
  const module = { exports: {} }
  const temporary = join(__dirname, 'fixture-temp')
  runInNewContext(readFileSync(source, 'utf8'), {
    require(name) {
      if (name === 'node:child_process') return { spawn: (...args) => { launches.push(args); return child } }
      if (name === 'node:timers/promises') return {
        setTimeout(ms) { const result = Promise.withResolvers(); delays.push({ ms, ...result }); return result.promise },
      }
      if (name === 'electron') return join(__dirname, 'electron.exe')
      return actualRequire(name)
    },
    module, __dirname: join(__dirname, '..'), Buffer, URL, AbortSignal, performance, setTimeout, clearTimeout,
    process: { ...process, env: { HYDRA_DESKTOP_CEF_SUPERVISOR: join(__dirname, 'desktop.exe') }, stderr: { write() {} } },
  }, { filename: source })
  const browser = module.exports.createNativeBrowser(value => posts.push(value),
    () => ({ TEMP: temporary, TMP: temporary, HYDRA_CEF_SUPERVISOR_JOB: 'untrusted inherited job' }),
    join(__dirname, 'fixture-profile'), cef ? join(__dirname, 'worker.exe') : undefined)
  browser.present({ visible: true, present: true })
  return {
    browser, writes, delays, launches, posts,
    get killed() { return killed },
    receive: frame => child.stdout.write(`${JSON.stringify(frame)}\n`),
    close: code => { child.stdout.end(); child.emit('close', code) },
    child,
  }
}

test('the actual controller attaches the contained worker PID and waits for supervisor exit', async () => {
  const fixture = controller()
  assert.equal(fixture.launches[0][1][0], '--cef-worker-supervisor')
  assert.equal(fixture.launches[0][2].env.HYDRA_CEF_SUPERVISOR_JOB, undefined)
  assert.equal(fixture.launches[0][2].env.TEMP, join(__dirname, 'fixture-temp'))
  fixture.browser.attached({ ok: true })
  await new Promise(setImmediate)
  assert.equal(fixture.writes.length, 0)
  fixture.receive({ type: 'cef-supervisor', pid: 202 })
  fixture.receive({ type: 'cef-supervised', pid: 202 })
  fixture.receive({ type: 'ready', handle: '123' })
  assert.equal(fixture.browser.workerPid(), 202)
  assert.equal(fixture.posts.find(post => post.type === 'desktop-native-browser-window').pid, 202)
  const stopped = fixture.browser.stop()
  await new Promise(setImmediate)
  assert.equal(fixture.writes.at(-1).type, 'shutdown')
  assert.equal(fixture.child.stdin.writableEnded, false)
  fixture.close(0)
  await stopped
  assert.equal(fixture.killed, false)
})

test('the actual controller rejects a ready HWND before containment and requests termination', async () => {
  const fixture = controller()
  fixture.receive({ type: 'cef-supervisor', pid: 202 })
  fixture.receive({ type: 'ready', handle: '123' })
  assert.equal(fixture.posts.some(post => post.type === 'desktop-native-browser-window'), false)
  assert.equal(fixture.writes.at(-1).type, 'cef-terminate')
  const stopped = fixture.browser.stop()
  const rejected = assert.rejects(stopped, /exited with code 1/u)
  await new Promise(setImmediate)
  fixture.close(1)
  await rejected
})

test('the existing CEF deadline requests Job termination before hard kill and still fails shutdown', async () => {
  const fixture = controller()
  fixture.receive({ type: 'cef-supervisor', pid: 202 })
  fixture.receive({ type: 'cef-supervised', pid: 202 })
  fixture.receive({ type: 'cef-shutdown' })
  const stopped = fixture.browser.stop()
  const rejected = assert.rejects(stopped, /required forced termination during CEF shutdown/u)
  await new Promise(setImmediate)
  assert.equal(fixture.delays[0].ms, 4_000)
  fixture.delays[0].resolve()
  await new Promise(setImmediate)
  assert.ok(fixture.delays[1].ms > 9_000 && fixture.delays[1].ms <= 10_000)
  fixture.delays[1].resolve()
  await new Promise(setImmediate)
  assert.equal(fixture.writes.at(-1).type, 'cef-terminate')
  assert.equal(fixture.delays[2].ms, 1_000)
  assert.equal(fixture.killed, false)
  fixture.close(1)
  await rejected
  assert.equal(fixture.killed, false)
})

test('a missing CEF worker rejects agent startup without launching or attaching another backend', async () => {
  const fixture = controller(false)
  fixture.browser.fromAgent({ type: 'hydra-browser-connect', connectionId: 'missing-worker', settings: {} })
  await new Promise(setImmediate)
  const forwarded = fixture.posts.filter(post => post.type === 'desktop-native-browser-forward').map(post => post.frame)
  assert.deepEqual(forwarded.map(frame => frame.type), ['hydra-browser-error', 'hydra-browser-close'])
  assert.equal(forwarded[0].connectionId, 'missing-worker')
  assert.equal(forwarded[0].error, 'The CEF Browser requires an absolute worker executable')
  assert.equal(forwarded[1].connectionId, 'missing-worker')
  assert.equal(fixture.launches.length, 0)
  assert.equal(fixture.browser.workerPid(), undefined)
  fixture.receive({ type: 'ready', handle: '123' })
  assert.equal(fixture.posts.some(post => post.type === 'desktop-native-browser-window'), false)
  await fixture.browser.stop()
  assert.equal(fixture.writes.length, 0)
  assert.equal(fixture.killed, false)
})

test('rejects missing, mismatched, duplicate and supervisor-owned worker identities', () => {
  for (const pid of [undefined, null, 0, -1, 1.5, '202', 101]) {
    assert.throws(() => createCefIdentity(101).accept({ type: 'cef-supervisor', pid }))
  }
  assert.throws(() => createCefIdentity(101).accept({ type: 'cef-supervised', pid: 202 }))
  const identity = createCefIdentity(101)
  identity.accept({ type: 'cef-supervisor', pid: 202 })
  assert.throws(() => identity.accept({ type: 'cef-supervisor', pid: 203 }))
  assert.throws(() => identity.accept({ type: 'cef-supervised', pid: 203 }))
  identity.accept({ type: 'cef-supervised', pid: 202 })
  assert.throws(() => identity.accept({ type: 'cef-supervised', pid: 202 }))
})
