import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/native_preferences_bridge.js', import.meta.url), 'utf8')

test('Windows WSL uses the distro shell while retaining other native preferences', () => {
  const window = { addEventListener() {} }
  runInNewContext(source, {
    window, linux: false, mac: false, nativeNotifications: false, applySavedPreferences: true, windowsWsl: true,
  })
  assert.deepEqual(Array.from(window.hydraNativeSettings.fields), ['closeConfirmation', 'popoutHotkey', 'popoutStandalone'])
})

for (const [platform, mac] of [['Windows', false], ['macOS', true]]) {
  test(`${platform} sends only the fixed startup settings action`, async () => {
    const calls = []
    const window = {
      __TAURI_INTERNALS__: { async invoke(command, { request }) {
        calls.push([command, request.kind, Object.keys(request).length])
      } },
      addEventListener() {},
    }
    runInNewContext(source, { window, linux: false, mac, nativeNotifications: false, applySavedPreferences: true, windowsWsl: false })
    await window.hydraNativeSettings.openStartup()
    assert.deepEqual(calls, [['native_preferences', 'openStartup', 1]])
  })

  test(`${platform} identifies Close and Quit keyboard shortcuts once`, () => {
    const calls = []
    let listener
    const window = {
      __TAURI_INTERNALS__: { async invoke(command, { request }) {
        assert.equal(command, 'native_preferences')
        calls.push([request.kind, request.quit])
      } },
      addEventListener(type, callback, capture) {
        assert.equal(type, 'keydown')
        assert.equal(capture, true)
        listener = callback
      },
    }
    runInNewContext(source, { window, linux: false, mac, nativeNotifications: false, applySavedPreferences: true, windowsWsl: false })
    assert.deepEqual(Array.from(window.hydraNativeSettings.fields), ['terminalShell', 'closeConfirmation', 'popoutHotkey', 'popoutStandalone'])

    function dispatch(overrides, suppressed) {
      let prevented = false
      let stopped = false
      listener({
        key: 'w',
        isTrusted: true,
        metaKey: mac,
        ctrlKey: !mac,
        preventDefault() { prevented = true },
        stopImmediatePropagation() { stopped = true },
        ...overrides,
      })
      assert.equal(prevented, suppressed)
      assert.equal(stopped, suppressed)
    }
    dispatch({}, true)
    dispatch({ key: 'Q' }, true)
    dispatch({ repeat: true }, true)
    dispatch({ isTrusted: false }, false)
    dispatch({ metaKey: !mac, ctrlKey: mac }, false)
    dispatch({ shiftKey: true }, false)
    dispatch({ altKey: true }, false)
    dispatch({ key: 'o' }, false)
    if (!mac) dispatch({ target: { closest: selector => selector === '[data-native-browser-shortcuts]' } }, false)
    assert.deepEqual(calls, [['closeShortcut', false], ['closeShortcut', true]])
  })
}

test('Linux leaves the legacy startup settings action unavailable', () => {
  const window = {}
  runInNewContext(source, { window, linux: true, mac: false, nativeNotifications: false, applySavedPreferences: true, windowsWsl: false })
  assert.equal(window.hydraNativeSettings.openStartup, undefined)
})

test('the desktop bridge publishes workspace switches in order', async () => {
  const calls = []
  const first = Promise.withResolvers()
  const window = { addEventListener() {}, __TAURI_INTERNALS__: { async invoke(command, { request }) {
    calls.push([command, request.kind, request.workspaceId])
    if (calls.length === 1) await first.promise
  } } }
  runInNewContext(source, { window, linux: false, mac: true, nativeNotifications: false, applySavedPreferences: false, windowsWsl: false })
  window.hydraNativeSettings.setContext('project-1')
  window.hydraNativeSettings.setContext('project-2')
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(calls, [['native_preferences', 'context', 'project-1']])
  first.resolve()
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(calls, [
    ['native_preferences', 'context', 'project-1'],
    ['native_preferences', 'context', 'project-2'],
  ])
})

for (const [platform, mac] of [['Windows', false], ['macOS', true]]) test(`${platform} uses system notifications when the adapter is available`, async () => {
  const calls = []
  const window = { addEventListener() {}, __TAURI_INTERNALS__: { async invoke(command, { request }) {
    calls.push([command, request])
  } } }
  runInNewContext(source, { window, linux: false, mac, nativeNotifications: true, applySavedPreferences: true, windowsWsl: false })
  const request = { id: 'notification-1' }
  await window.hydraNativeSettings.notifications.notify(request)
  await window.hydraNativeSettings.notifications.openNotificationSettings()
  assert.equal(calls.length, 2)
  assert.equal(calls[0][0], 'native_notify')
  assert.equal(calls[0][1], request)
  assert.equal(calls[1][0], 'native_preferences')
  assert.equal(calls[1][1].kind, 'openNotificationSettings')
  assert.deepEqual(Object.keys(calls[1][1]), ['kind'])

  const cliWindow = { addEventListener() {} }
  runInNewContext(source, { window: cliWindow, linux: false, mac, nativeNotifications: false, applySavedPreferences: true, windowsWsl: false })
  assert.equal(cliWindow.hydraNativeSettings.notifications, undefined)
})

test('macOS routes the Electron zoom keys and keeps close and unrelated input separate', async () => {
  const calls = []
  let keydown
  const window = {
    addEventListener(type, callback) {
      assert.equal(type, 'keydown')
      keydown = callback
    },
    __TAURI_INTERNALS__: { async invoke(command, { request }) {
      assert.equal(command, 'native_preferences')
      assert.equal(request.kind, 'zoomShortcut')
      calls.push(request.action)
    } },
  }
  runInNewContext(source, { window, linux: false, mac: true, nativeNotifications: false, applySavedPreferences: true, windowsWsl: false })
  function dispatch(overrides, handled) {
    let prevented = false
    let stopped = false
    keydown({
      key: '=', ctrlKey: true, metaKey: false, isTrusted: true,
      preventDefault() { prevented = true },
      stopImmediatePropagation() { stopped = true },
      ...overrides,
    })
    assert.equal(prevented, handled)
    assert.equal(stopped, handled)
  }

  let zoom = 0
  const snapshot = readFileSync(new URL('./snapshots/zoom-shortcuts.expected.md', import.meta.url), 'utf8')
  const inputs = {
    'Ctrl+=': { key: '=' },
    'Ctrl+-': { key: '-' },
    'Ctrl+Shift+=': { key: '+', shiftKey: true },
    'Ctrl+0': { key: '0' },
    'Ctrl+Alt+=': { altKey: true },
    'Ctrl+Shift+-': { key: '_', shiftKey: true },
  }
  for (const [, chord, percent] of snapshot.matchAll(/^(Ctrl\+[^:]+): (\d+)%$/gmu)) {
    assert.ok(Object.hasOwn(inputs, chord), chord)
    dispatch(inputs[chord], chord !== 'Ctrl+Alt+=' && chord !== 'Ctrl+Shift+-')
    const action = calls.shift()
    if (action === 'in') zoom++
    else if (action === 'out') zoom--
    else if (action === 'reset') zoom = 0
    assert.equal(Math.round(100 * 1.2 ** zoom), Number(percent), chord)
  }

  dispatch({ key: '+', shiftKey: true, ctrlKey: false, metaKey: true }, true)
  dispatch({ isComposing: true }, false)
  dispatch({ isTrusted: false }, false)
  dispatch({ metaKey: true }, false)
  dispatch({ ctrlKey: false }, false)
  assert.deepEqual(calls, ['in'])
})

for (const [platform, linux, mac] of [['Linux', true, false], ['Windows', false, false], ['macOS', false, true]]) {
  test(`${platform} delivers Appearance changes in order`, async () => {
    const calls = []
    const first = Promise.withResolvers()
    const window = { addEventListener() {}, __TAURI_INTERNALS__: { async invoke(command, { request }) {
      assert.equal(command, 'native_preferences')
      assert.equal(request.kind, 'appearance')
      calls.push(request.preference)
      if (calls.length === 1) await first.promise
    } } }
    runInNewContext(source, { window, linux, mac, nativeNotifications: false, applySavedPreferences: true, windowsWsl: false })
    for (const preference of ['dark', 'light', 'system']) window.hydraNativeSettings.setAppearance(preference)
    await new Promise(resolve => setImmediate(resolve))
    assert.deepEqual(calls, ['dark'])
    first.resolve()
    await new Promise(resolve => setImmediate(resolve))
    assert.deepEqual(calls, ['dark', 'light', 'system'])
  })
}
