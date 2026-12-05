import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'

const source = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')

test('headless Chromium fills rich and plaintext editors with trusted text while preserving the observed node', {
  skip: !process.env.HYDRA_TEST_PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = await import(process.env.HYDRA_TEST_PLAYWRIGHT_MODULE)
  const browser = await chromium.launch({ headless: true })
  try {
    const page = await browser.newPage()
    await page.setContent('<div id="editor" contenteditable="true" aria-label="Message">old draft</div>'
      + '<div id="plain" contenteditable="plaintext-only" aria-label="Plain">old plain</div>'
      + '<div id="empty" contenteditable aria-label="Empty">old empty</div>'
      + '<div id="locked" contenteditable="true" aria-readonly="true">locked</div>'
      + '<div id="false" contenteditable="false">locked</div>'
      + '<input id="password" type="password" contenteditable="true"><input id="file" type="file" contenteditable="true">'
      + '<div id="focus" contenteditable="true">focus draft</div>'
      + '<div id="input" contenteditable="true">input draft</div>'
      + '<script>window.receipts=[];document.addEventListener("input",e=>receipts.push([e.target.id,e.isTrusted,e.target.innerText]));'
      + 'for(const event of ["focus","input"])document.getElementById(event).addEventListener(event,e=>{'
      + 'const replacement=e.target.cloneNode();replacement.textContent="replacement";e.target.replaceWith(replacement)}, {once:true});</script>')
    const other = await browser.newPage()
    await other.setContent('<p>Unrelated tab</p>')
    const cdp = await page.context().newCDPSession(page)
    const frame = await cdp.send('Page.getFrameTree')
    const { executionContextId: contextId } = await cdp.send('Page.createIsolatedWorld', { frameId: frame.frameTree.frame.id, worldName: 'Hydra Agent' })
    const run = async command => (await cdp.send('Runtime.evaluate', {
      expression: `${source}(${JSON.stringify({ document: 1, ...command })})`, contextId, returnByValue: true,
    })).result.value
    const fill = async (target, text, method = 'fill_field') => {
      const prepared = await run({ method, target, text })
      if (prepared.success !== true || prepared.editableText === undefined) return prepared
      assert.equal((await run({ method: 'validate_editable' })).success, true)
      await cdp.send('Input.insertText', { text: prepared.editableText })
      return run({ method: 'verify_editable' })
    }
    const snapshot = await run({ method: 'snapshot' })
    assert.match(snapshot.content, /<div> Plain/u)
    assert.match(snapshot.content, /<div> Empty/u)
    for (const [target, text, method] of [
      ['#editor', 'new draft', 'input_text'], ['#plain', '<b>literal</b>\nsecond line', 'fill_field'],
      ['#empty', '', 'input_text'], ['#editor', 'first\nsecond\n', 'fill_field'],
    ]) {
      assert.equal((await fill(target, text, method)).success, true, target + ' ' + JSON.stringify(text))
      assert.equal(await page.locator(target).innerText(), text === 'first\nsecond\n' ? text + '\n' : text)
    }
    assert.equal(await page.locator('#plain b').count(), 0)
    for (const target of ['#locked', '#false', '#password', '#file', '#missing', '#focus', '#input']) {
      assert.equal((await fill(target, 'wrong')).success, false, target)
    }
    assert.equal(await page.locator('#focus').innerText(), 'replacement')
    assert.equal(await page.locator('#input').innerText(), 'replacement')
    assert.equal(await page.locator('#password').inputValue(), '')
    assert.equal(await page.locator('#file').inputValue(), '')
    assert.equal((await run({ method: 'input_text', target: '#editor', text: 'wrong selection' })).success, true)
    await page.evaluate(() => getSelection().collapseToStart())
    assert.equal((await run({ method: 'validate_editable' })).success, false)
    await page.locator('#plain').evaluate(element => element.addEventListener('beforeinput', event => event.preventDefault(), { once: true }))
    assert.equal((await fill('#plain', 'rejected text')).success, false)
    assert.equal(await page.locator('#plain').innerText(), '<b>literal</b>\nsecond line')
    const old = await run({ method: 'snapshot' })
    const index = Number(/\[(\d+)\]<div> Message/u.exec(old.content)[1])
    await page.locator('#editor').evaluate(element => element.replaceWith(element.cloneNode(true)))
    assert.equal((await run({ method: 'input_text', index, text: 'wrong' })).success, false)
    assert.equal(await page.locator('#editor').innerText(), 'first\nsecond\n\n')
    const receipts = await page.evaluate(() => window.receipts)
    assert.deepEqual([...new Set(receipts.map(row => row[0]))].sort(), ['editor', 'empty', 'input', 'plain'])
    assert.ok(receipts.every(row => row[1]))
    assert.equal(await other.locator('body').textContent(), 'Unrelated tab')
  } finally { await browser.close() }
})
