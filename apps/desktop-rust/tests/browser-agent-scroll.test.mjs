import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'

const source = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')
const enabled = Boolean(process.env.HYDRA_TEST_PLAYWRIGHT_MODULE)
const markup = '<style>html,body{margin:0;height:100%;overflow:hidden}section{display:flex;gap:10px}'
  + '.pane{width:600px;height:450px;overflow:auto;scroll-behavior:smooth}.content{width:1600px;height:1600px}</style>'
  + '<section><div class="pane" id="first"><div class="content"><input id="one" aria-label="First"></div></div>'
  + '<div class="pane" id="second"><div class="content"><input id="two" aria-label="Second"></div></div></section>'

async function fixture(t, html = markup) {
  const { chromium } = await import(process.env.HYDRA_TEST_PLAYWRIGHT_MODULE)
  const browser = await chromium.launch({ headless: true })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
  await page.setContent(html)
  const run = args => page.evaluate(({ source, args }) => eval(source)({ document: 1, ...args }), { source, args })
  const index = async name => {
    const snapshot = await run({ method: 'snapshot' })
    return Number(new RegExp('\\[(\\d+)\\]<input> ' + name).exec(snapshot.content)[1])
  }
  const state = () => page.evaluate(() => ({
    first: { x: document.getElementById('first').scrollLeft, y: document.getElementById('first').scrollTop },
    second: { x: document.getElementById('second').scrollLeft, y: document.getElementById('second').scrollTop },
    page: { x: scrollX, y: scrollY }, focus: document.activeElement.id,
  }))
  return { page, run, index, state }
}

test('indexed controls scroll their nearest container on both axes and retain focus', { skip: !enabled }, async t => {
  const { page, run, index, state } = await fixture(t)
  await page.locator('#two').evaluate(element => element.focus({ preventScroll: true }))
  const one = await index('First')
  assert.equal((await run({ method: 'scroll', index: one, down: true, pixels: 90 })).message, 'Scrolled container by 90 CSS pixels vertically.')
  assert.equal((await run({ method: 'scroll_horizontally', index: one, right: true, pixels: 70 })).message, 'Scrolled container by 70 CSS pixels horizontally.')
  assert.deepEqual(await state(), { first: { x: 70, y: 90 }, second: { x: 0, y: 0 }, page: { x: 0, y: 0 }, focus: 'two' })
})

test('unscoped scrolling selects a focused pane or the first visible large pane', { skip: !enabled }, async t => {
  const { page, run, state } = await fixture(t)
  assert.equal((await run({ method: 'scroll', down: true, pixels: 90 })).success, true)
  await page.locator('#two').evaluate(element => element.focus({ preventScroll: true }))
  assert.equal((await run({ method: 'scroll', down: true, pixels: 80 })).success, true)
  assert.equal((await run({ method: 'scroll_horizontally', right: true, pixels: 60 })).success, true)
  assert.deepEqual(await state(), { first: { x: 0, y: 90 }, second: { x: 60, y: 80 }, page: { x: 0, y: 0 }, focus: 'two' })
})

test('viewport scrolling has priority on each axis and retains its own edge', { skip: !enabled }, async t => {
  const { page, run, state } = await fixture(t, markup + '<style>html,body{height:auto;overflow:visible}body{min-height:2000px;min-width:2000px}</style>')
  await page.locator('#one').evaluate(element => element.focus({ preventScroll: true }))
  assert.match((await run({ method: 'scroll', down: true, pixels: 90 })).message, /Scrolled page by 90/)
  assert.match((await run({ method: 'scroll_horizontally', right: true, pixels: 70 })).message, /Scrolled page by 70/)
  assert.deepEqual(await state(), { first: { x: 0, y: 0 }, second: { x: 0, y: 0 }, page: { x: 70, y: 90 }, focus: 'one' })
  await run({ method: 'scroll', down: true, pixels: 8000 })
  assert.equal((await run({ method: 'scroll', down: true, pixels: 20 })).success, false)
  assert.equal((await state()).first.y, 0)
})

test('pane edges do not retarget another pane or its scrollable parent', { skip: !enabled }, async t => {
  const nested = markup.replace('<section>', '<section id="outer" style="height:500px;width:700px;overflow:auto">')
    .replace('</section>', '<div style="height:1600px;width:5px;flex-shrink:0"></div></section>')
  const { page, run, index, state } = await fixture(t, nested)
  const one = await index('First')
  await page.evaluate(() => { const pane = document.getElementById('first'); pane.scrollTop = pane.scrollHeight })
  const before = await state()
  assert.equal((await run({ method: 'scroll', index: one, down: true, pixels: 30 })).success, false)
  assert.deepEqual(await state(), before)
  await page.locator('#one').evaluate(element => element.focus({ preventScroll: true }))
  const focused = await state()
  assert.equal((await run({ method: 'scroll', down: true, pixels: 30 })).success, false)
  assert.deepEqual(await state(), focused)
  assert.equal(await page.locator('#outer').evaluate(element => element.scrollTop), 0)
})

test('axis selection ignores a hidden pane and uses the viewport only on its scrollable axis', { skip: !enabled }, async t => {
  const { page, run, state } = await fixture(t)
  await page.locator('#first').evaluate(element => { element.style.opacity = '0' })
  assert.equal((await run({ method: 'scroll', down: true, pixels: 60 })).success, true)
  assert.equal((await state()).second.y, 60)
  await page.locator('#first').evaluate(element => { element.style.opacity = '1' })
  await page.addStyleTag({ content: 'html,body{height:auto;overflow-y:auto;overflow-x:hidden}body{min-height:2000px}' })
  await page.locator('#one').evaluate(element => element.focus({ preventScroll: true }))
  assert.match((await run({ method: 'scroll_horizontally', right: true, pixels: 70 })).message, /Scrolled container by 70/)
  assert.match((await run({ method: 'scroll', down: true, pixels: 90 })).message, /Scrolled page by 90/)
  const actual = await state()
  assert.equal(actual.page.y, 90)
  assert.equal(actual.page.x, 0)
  assert.equal(actual.first.x, 70)
  assert.equal(actual.first.y, 0)
})

test('composed shadow targets can reach the scrolling viewport and a styled body can scroll independently', { skip: !enabled }, async t => {
  const { page, run } = await fixture(t, '<!doctype html><style>html,body{margin:0}body{min-height:2000px}</style><div id="host"></div>')
  await page.locator('#host').evaluate(host => {
    const input = document.createElement('input')
    host.attachShadow({ mode: 'open' }).append(input)
    globalThis.__hydraBrowserElements = [input]
  })
  assert.match((await run({ method: 'scroll', index: 160, down: true, pixels: 90 })).message, /Scrolled page by 90/)
  assert.equal(await page.evaluate(() => scrollY), 90)
  await page.setContent('<!doctype html><style>html{height:100%;overflow:hidden}body{margin:0;height:300px;overflow:auto}</style><div style="height:1600px">Body content</div>')
  assert.equal(await page.evaluate(() => document.scrollingElement === document.documentElement), true)
  assert.match((await run({ method: 'scroll', down: true, pixels: 90 })).message, /Scrolled container by 90/)
  assert.deepEqual(await page.evaluate(() => ({ body: document.body.scrollTop, page: scrollY })), { body: 90, page: 0 })
})

test('RTL horizontal scrolling reports the actual signed CSS movement', { skip: !enabled }, async t => {
  const { page, run, index } = await fixture(t)
  await page.locator('#first').evaluate(pane => { pane.dir = 'rtl' })
  const one = await index('First')
  assert.equal((await run({ method: 'scroll_horizontally', index: one, right: false, pixels: 90 })).message, 'Scrolled container by -90 CSS pixels horizontally.')
  assert.equal(await page.locator('#first').evaluate(pane => pane.scrollLeft), -90)
  assert.equal((await run({ method: 'scroll_horizontally', index: one, right: true, pixels: 45 })).message, 'Scrolled container by 45 CSS pixels horizontally.')
  await run({ method: 'scroll_horizontally', index: one, right: true, pixels: 8000 })
  assert.equal((await run({ method: 'scroll_horizontally', index: one, right: true, pixels: 1 })).success, false)
})

test('stale or removed indexed targets and invalid distances leave offsets unchanged', { skip: !enabled }, async t => {
  const { page, run, index, state } = await fixture(t)
  const one = await index('First')
  assert.equal((await run({ method: 'scroll', document: 2, index: one, down: true, pixels: 90 })).success, false)
  assert.equal((await run({ method: 'scroll', index: one, down: true, pixels: -1 })).success, false)
  await page.locator('#one').evaluate(element => element.remove())
  assert.equal((await run({ method: 'scroll', index: one, down: true, pixels: 90 })).success, false)
  assert.deepEqual(await state(), { first: { x: 0, y: 0 }, second: { x: 0, y: 0 }, page: { x: 0, y: 0 }, focus: '' })
})
