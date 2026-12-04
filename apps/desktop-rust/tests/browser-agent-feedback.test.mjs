import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { JSDOM } from 'jsdom'

const source = await readFile(new URL('../src/browser_agent_feedback.js', import.meta.url), 'utf8')
const actions = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')

function fixture() {
  const dom = new JSDOM('<body style="cursor:crosshair"><button>Original page</button></body>', { runScripts: 'outside-only' })
  const { window } = dom
  const run = window.eval(source)
  const page = window.eval(actions)
  window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 10, top: 20, right: 110, bottom: 60, width: 100, height: 40 })
  window.HTMLElement.prototype.scrollIntoView = () => {}
  return { dom, window, run, page }
}

test('feedback decorates only the owning document and leaves page content and pointer behavior intact', () => {
  const first = fixture()
  const second = fixture()
  try {
    const { window, run } = first
    const button = window.document.querySelector('button')
    let clicked = 0
    button.addEventListener('click', () => { clicked++ })
    assert.equal(run({ kind: 'hover', x: 60, y: 40 }), true)
    const state = window.__hydraAgentFeedback
    assert.equal(state.host.parentElement, window.document.documentElement)
    assert.equal(state.host.getAttribute('aria-hidden'), 'true')
    assert.equal(state.host.style.getPropertyValue('pointer-events'), 'none')
    assert.equal(state.host.style.getPropertyPriority('pointer-events'), 'important')
    assert.equal(state.host.style.width, '0px')
    assert.equal(state.host.style.height, '0px')
    assert.equal(state.host.shadowRoot, null)
    assert.equal(state.marker.style.transform, 'translate(60px, 40px)')
    assert.match(state.badge.textContent, /Agent · Hover/)
    assert.equal(window.document.body.style.cursor, 'crosshair')
    assert.equal(window.document.body.textContent, 'Original page')
    assert.equal(second.window.document.querySelector('[data-hydra-agent-feedback]'), null)
    button.click()
    assert.equal(clicked, 1)
    run({ kind: 'clear' })
    assert.equal(window.document.querySelector('[data-hydra-agent-feedback]'), null)
    assert.equal(window.__hydraAgentFeedback, undefined)
  } finally { first.dom.window.close(); second.dom.window.close() }
})

test('feedback follows successful actions, rejects invalid points, and expires without changing the page', () => {
  const { dom, window, run, page } = fixture()
  try {
    let expire
    window.setTimeout = callback => { expire = callback; return 1 }
    window.clearTimeout = () => {}
    assert.equal(run({ kind: 'hover', x: -1, y: 2 }), false)
    assert.equal(run({ kind: 'arbitrary', x: 1, y: 2 }), false)
    assert.equal(window.__hydraAgentFeedback, undefined)
    assert.equal(page({ method: 'click_element', target: '#missing', feedback: run }).success, false)
    assert.equal(window.__hydraAgentFeedback, undefined)
    assert.equal(page({ method: 'select_text', target: 'button', feedback: run }).success, true)
    assert.equal(window.__hydraAgentFeedback.marker.style.transform, 'translate(60px, 40px)')
    assert.match(window.__hydraAgentFeedback.badge.textContent, /Select/)
    const before = page({ method: 'snapshot', document: 1 }).content
    assert.equal(before.includes('Agent'), false)
    expire()
    assert.equal(window.__hydraAgentFeedback, undefined)
    assert.equal(window.document.body.textContent, 'Original page')
  } finally { dom.window.close() }
})

test('replacing a document removes feedback and a failed decoration cannot turn a completed selection into failure', () => {
  const { dom, window, run, page } = fixture()
  try {
    run({ kind: 'click', x: 60, y: 40 })
    const old = window.__hydraAgentFeedback.host
    window.document.documentElement.replaceWith(window.document.createElement('html'))
    assert.equal(old.isConnected, false)
    run({ kind: 'clear' })
    window.document.documentElement.innerHTML = '<body><button>Replacement</button></body>'
    assert.equal(page({ method: 'select_text', target: 'button', feedback: () => { throw new Error('detached document') } }).success, true)
  } finally { dom.window.close() }
})
