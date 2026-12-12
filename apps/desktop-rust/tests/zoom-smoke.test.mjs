import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/zoom_smoke.js', import.meta.url), 'utf8')
const snapshot = readFileSync(new URL('./snapshots/zoom-shortcuts.expected.md', import.meta.url), 'utf8')

async function smoke({ webkitGtk, actualWebkitGtk = webkitGtk, widthError = 0, heightError = 0, dprError = 0 }) {
  const geometries = []
  let outcome
  let expanded = false
  let step = 0
  const baseDpr = 2
  const context = {
    innerWidth: 1200, innerHeight: 800, devicePixelRatio: baseDpr,
    URLSearchParams,
    setTimeout: callback => callback(),
    requestAnimationFrame: callback => callback(),
    location: { replace: value => { outcome = new URL(value, 'http://localhost').searchParams } },
    console: { info() {} },
  }
  const buttonBounds = { width: 24, left: 0, right: 24, top: 0, bottom: 24 }
  const review = { click() {}, getBoundingClientRect: () => ({ width: 24, left: 10, right: 34, top: 50 }) }
  const panel = {
    hidden: false,
    querySelector: () => review,
    getBoundingClientRect: () => ({ left: 0, right: context.innerWidth }),
  }
  const bar = {
    getBoundingClientRect: () => ({ top: 0, bottom: 40 }),
    querySelectorAll: () => [{ getBoundingClientRect: () => buttonBounds }],
  }
  const controls = {
    'Toggle right panel': { click() {} },
    'Expand right panel': {
      click() { expanded = !expanded },
      getAttribute: () => String(expanded),
    },
  }
  context.document = {
    querySelectorAll: () => [],
    querySelector(selector) {
      if (selector === '[data-desktop-shell]') return {}
      if (selector === '[aria-label="Right panel"]') return panel
      if (selector === '[data-desktop-panel-controls]') return bar
      return controls[selector.match(/^button\[aria-label="(.+)"\]$/u)?.[1]]
    },
    set title(value) {
      if (value.startsWith('hydra zoom geometry ')) {
        const [width, height, zoom] = value.slice('hydra zoom geometry '.length).split(',').map(Number)
        geometries.push([width, height, zoom])
        context.innerWidth = (width + widthError) / zoom
        context.innerHeight = (height - 25 + heightError) / zoom
        context.devicePixelRatio = baseDpr * (actualWebkitGtk ? 1 : zoom) + dprError
        return
      }
      const chord = value.slice('hydra zoom smoke: '.length)
      if (chord === 'Ctrl+=' || chord === 'Ctrl+Shift+=') step++
      if (chord === 'Ctrl+-') step--
      if (chord === 'Ctrl+0') step = 0
      const zoom = 1.2 ** step
      context.innerWidth = 1200 / zoom
      context.devicePixelRatio = baseDpr * (actualWebkitGtk ? 1 : zoom)
    },
  }
  await runInNewContext(source, context)(snapshot, '', webkitGtk)
  return { outcome, geometries }
}

for (const webkitGtk of [true, false]) {
  test(`zoom smoke checks every geometry with ${webkitGtk ? 'WebKitGTK screen' : 'WebView2 zoom-scaled'} DPR`, async () => {
    const { outcome, geometries } = await smoke({ webkitGtk })
    assert.equal(outcome.get('zoom-smoke'), 'ok', outcome.get('detail'))
    assert.equal(geometries.length, 24)
    assert.deepEqual([...new Set(geometries.map(([width, height]) => `${width}×${height}`))],
      ['1000×700', '1366×768', '1440×900', '1920×1080'])
    assert.deepEqual([...new Set(geometries.map(([, , zoom]) => zoom))], [0.67, 0.8, 1, 1.25, 1.5, 2])
  })

  test(`zoom smoke rejects the wrong DPR model on ${webkitGtk ? 'WebKitGTK' : 'WebView2'}`, async () => {
    const { outcome } = await smoke({ webkitGtk, actualWebkitGtk: !webkitGtk })
    assert.equal(outcome.get('zoom-smoke'), 'error')
    assert.match(outcome.get('detail'), /^native geometry 1000×700 at 0\.67 /u)
  })
}

for (const error of [{ widthError: 5 }, { heightError: -41 }, { heightError: 29 }, { dprError: 0.05 }]) {
  test(`WebKitGTK zoom smoke retains the geometry and DPR thresholds for ${JSON.stringify(error)}`, async () => {
    const { outcome } = await smoke({ webkitGtk: true, ...error })
    assert.equal(outcome.get('zoom-smoke'), 'error')
    assert.match(outcome.get('detail'), /^native geometry 1000×700 at 0\.67 /u)
  })
}
