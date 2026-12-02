// Run with the pinned Electron executable and a disposable HYDRA_HOME.
'use strict'

const assert = require('node:assert/strict')
const { readFileSync } = require('node:fs')
const { join } = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
const { app, BrowserWindow } = require('electron')

const [baseline] = process.argv.slice(2)
assert.ok(baseline && process.env.HYDRA_HOME, 'a reference checkout and isolated HYDRA_HOME are required')
const snapshot = readFileSync(join(__dirname, 'edit-menu.expected.txt'), 'utf8').trimEnd()
const deleteSelection = readFileSync(join(__dirname, '../src/delete_selection.js'), 'utf8')

async function until(probe) {
  for (let attempt = 0; attempt < 200; attempt++) {
    const value = await probe()
    if (value) return value
    await delay(50)
  }
  throw new Error('Electron Edit menu did not settle')
}

app.once('browser-window-created', (_event, window) => {
  window.webContents.once('did-finish-load', () => void (async () => {
    const evaluate = script => window.webContents.executeJavaScript(script)
    await until(() => evaluate(`(() => {
      const edit = [...document.querySelectorAll('[data-desktop-titlebar] button[aria-haspopup="menu"]')]
        .find(button => button.textContent === 'Edit')
      if (!edit) return false
      const dialog = document.querySelector('[role="dialog"][aria-modal="true"]')
      if (dialog) {
        const dismiss = [...dialog.querySelectorAll('button')].find(button => ['Continue', 'Close'].includes(button.textContent.trim()))
        if (dismiss) { dismiss.click(); return false }
      }
      edit.click()
      return true
    })()`))
    const labels = await until(() => evaluate(`(() => {
      const items = [...document.querySelectorAll('[role="menuitem"]')]
      return items.length && items.map(item => item.firstElementChild?.firstElementChild?.textContent).join('|')
    })()`))
    assert.equal(labels, snapshot)
    // Isolate the input from first-run focus changes in the Host renderer.
    const editor = new BrowserWindow({ show: true })
    await editor.loadURL('data:text/html,<input id="edit-reference-field">')
    editor.webContents.focus()
    const evaluateEdit = script => editor.webContents.executeJavaScript(script)
    const read = () => evaluateEdit("document.getElementById('edit-reference-field').value")
    const select = async (start, end) => {
      const selection = await evaluateEdit(`(() => {
        document.getElementById('edit-reference-field')?.remove()
        const input = document.createElement('input')
        input.id = 'edit-reference-field'
        input.value = 'Đầu – giữa – cuối'
        document.body.append(input)
        input.focus()
        input.setSelectionRange(${start}, ${end})
        return [document.activeElement === input, input.selectionStart, input.selectionEnd]
      })()`)
      assert.deepEqual(selection, [true, start, end])
    }
    await select(6, 10)
    editor.webContents.delete()
    const legacy = await until(async () => { const text = await read(); return text !== 'Đầu – giữa – cuối' && text })
    assert.equal(legacy, 'Đầu –  – cuối')
    await select(6, 10)
    await evaluateEdit(deleteSelection)
    assert.equal(await read(), legacy)
    await select(7, 7)
    editor.webContents.delete()
    await delay(150)
    const deletedAtCaret = await read()
    assert.equal(deletedAtCaret, 'Đầu – giữa – cuối')
    await select(7, 7)
    await evaluateEdit(deleteSelection)
    assert.equal(await read(), deletedAtCaret)
    const selectRich = () => evaluateEdit(`(() => {
      document.getElementById('edit-reference-rich')?.remove()
      const field = document.createElement('div')
      field.id = 'edit-reference-rich'
      field.contentEditable = 'true'
      field.textContent = 'Đầu – giữa – cuối'
      document.body.append(field)
      field.focus()
      document.getSelection().setBaseAndExtent(field.firstChild, 6, field.firstChild, 10)
    })()`)
    const readRich = () => evaluateEdit("document.getElementById('edit-reference-rich').textContent")
    await selectRich()
    editor.webContents.delete()
    const legacyRich = await until(async () => { const text = await readRich(); return text !== 'Đầu – giữa – cuối' && text })
    await selectRich()
    await evaluateEdit(deleteSelection)
    assert.equal(await readRich(), legacyRich)
    console.log('Electron Edit labels and Chromium Delete match the Rust reference.')
    editor.destroy()
    app.quit()
  })().catch(error => { console.error(error); app.exit(1) }))
})
require(join(baseline, 'apps/desktop/main.cjs'))
