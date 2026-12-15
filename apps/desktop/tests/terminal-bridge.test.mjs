import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/terminal_bridge.js', import.meta.url), 'utf8')

test('the terminal bridge preserves workspace arguments, split UTF-8, and exit status', async () => {
  const calls = []
  const timers = []
  const output = new TextEncoder().encode('Việt')
  const responses = [
    { bytes: Array.from(output.subarray(0, 3)), exited: false, code: null },
    { bytes: Array.from(output.subarray(3)), exited: true, code: 7 },
  ]
  let starts = 0
  const window = { __TAURI_INTERNALS__: { async invoke(command, args) {
    calls.push([command, args])
    if (command === 'terminal_start') return { running: true, created: ++starts === 1 }
    if (command === 'terminal_read') return responses.shift()
  } } }
  runInNewContext(source, { window, TextDecoder, Uint8Array, setTimeout: fn => timers.push(fn) })
  const events = []
  window.hydraTerminal.onEvent('term-1', event => events.push(event))
  assert.equal((await window.hydraTerminal.start('term-1', { cols: 80, rows: 24 }, 'workspace-1', '/example/work')).running, true)
  assert.equal(calls[0][1].workspaceId, 'workspace-1')
  assert.equal(calls[0][1].cwd, '/example/work')
  timers.shift()()
  await new Promise(resolve => setImmediate(resolve))
  await window.hydraTerminal.start('term-1', { cols: 100, rows: 32 }, 'workspace-1', '/example/work')
  while (timers.length) {
    timers.shift()()
    await new Promise(resolve => setImmediate(resolve))
  }
  assert.equal(events.filter(e => e.type === 'data').map(e => e.data).join(''), 'Việt')
  assert.equal(events.at(-1).type, 'exit')
  assert.equal(events.at(-1).code, 7)
  assert.equal(window.hydraDesktop, undefined)
})

test('a pending terminal read finishes the old run before a new start', async () => {
  const firstRead = Promise.withResolvers()
  const timers = []
  const exits = []
  let starts = 0
  const window = { __TAURI_INTERNALS__: { async invoke(command) {
    if (command === 'terminal_start') {
      starts++
      return { running: true, created: true }
    }
    if (command === 'terminal_read') {
      return starts === 1 ? firstRead.promise : { bytes: [], exited: true, code: 0 }
    }
  } } }
  runInNewContext(source, { window, TextDecoder, Uint8Array, setTimeout: fn => timers.push(fn) })
  const terminal = window.hydraTerminal
  terminal.onEvent('term-1', event => { if (event.type === 'exit') exits.push(event.code) })
  const size = { cols: 80, rows: 24 }
  await terminal.start('term-1', size)
  timers.shift()()
  const restart = terminal.start('term-1', size)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(starts, 1)
  firstRead.resolve({ bytes: [], exited: true, code: 7 })
  await restart
  timers.shift()()
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(exits, [7, 0])
})
