// Exercise the injected smoke's placement comparison without a native GUI.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/browser_platform_smoke.js', import.meta.url), 'utf8')
const setup = source.slice(source.indexOf('    const blockingDialog ='), source.indexOf("    await until('Browser pane',"))
const start = source.indexOf('    const viewport = () => {')
const end = source.indexOf('    const overlay = document.createElement', start)
assert.ok(start !== -1 && end > start)

async function fixture() {
  const expected = { x: 400, y: 100, width: 500, height: 600 }
  const node = (rect, visible = true) => ({
    isConnected: true,
    getClientRects: () => visible ? [rect] : [],
    getBoundingClientRect: () => rect,
  })
  const state = { nodes: [node(expected)], placement: { ...expected }, snapshot: () => {}, frame: () => {} }
  let check
  let describe
  await runInNewContext('(async () => {\n' + setup + source.slice(start, end) + '\n})()', {
    document: {
      querySelectorAll: selector => selector === '[role="dialog"][aria-modal="true"]'
        ? state.dialog ? [state.dialog] : [] : state.nodes,
    },
    requestAnimationFrame: (callback) => { state.frame(); callback() },
    snapshot: async () => { state.snapshot(); return { placement: state.placement } },
    until: async (_label, probe, detail) => { check = probe; describe = detail },
    devicePixelRatio: 1.5, innerWidth: 1280, innerHeight: 800,
  })
  return { state, expected, node, check: () => check(), describe: () => describe() }
}

test('compares all four native dimensions against the visible viewport without relaxing tolerance', async () => {
  const f = await fixture()
  f.state.nodes.unshift(f.node({ x: 0, y: 0, width: 0, height: 0 }, false))
  assert.equal(await f.check(), true)
  for (const key of ['x', 'y', 'width', 'height']) {
    f.state.placement = { ...f.expected, [key]: f.expected[key] + 2 }
    assert.equal(await f.check(), true, key)
    f.state.placement[key] += 1
    assert.equal(await f.check(), false, key)
  }
  f.state.placement = { ...f.expected, width: 0 }
  assert.equal(await f.check(), false)
  f.state.placement = null
  assert.equal(await f.check(), null)
})

test('rejects a changed layout or replaced viewport during native acknowledgement and then measures its live replacement', async () => {
  const f = await fixture()
  const old = f.state.nodes[0]
  const moved = { ...f.expected, y: 120 }
  f.state.snapshot = () => { old.isConnected = false; f.state.nodes = [old, f.node(moved)]; f.state.placement = moved }
  assert.equal(await f.check(), false)
  f.state.snapshot = () => {}
  assert.equal(await f.check(), true)
  f.state.snapshot = () => { moved.height -= 10 }
  assert.equal(await f.check(), false)
  assert.match(f.describe(), /"before".*"after".*"devicePixelRatio":1.5/u)
})

test('measures after the renderer frame and fails when no viewport is visible', async () => {
  const f = await fixture()
  f.state.nodes = []
  assert.equal(await f.check(), undefined)
  f.state.frame = () => { f.state.nodes = [f.node(f.expected)] }
  assert.equal(await f.check(), true)
})

test('waits for late provider setup to close and still requires a native rectangle', async () => {
  const f = await fixture()
  let clicks = 0
  f.state.placement = null
  f.state.dialog = {
    getAttribute: () => 'Settings',
    querySelectorAll: () => [{ textContent: 'Close', click: () => { clicks++; f.state.dialog = null } }],
  }
  assert.equal(await f.check(), false)
  assert.equal(clicks, 1)
  assert.equal(await f.check(), null)
  f.state.placement = f.expected
  assert.equal(await f.check(), true)
})

test('leaves unrelated modal dialogs open even when a matching rectangle is still reported', async () => {
  const f = await fixture()
  f.state.dialog = {
    getAttribute: () => 'Permission request',
    querySelectorAll: () => assert.fail('unexpected modal interaction'),
  }
  assert.equal(await f.check(), false)
  assert.match(f.describe(), /Permission request/u)
})
