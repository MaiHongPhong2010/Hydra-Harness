// Exercise native queued-shortcut rejection after real Browser state changes; no keyboard events are injected.
(async fixture => {
  const marker = 'browser-platform-smoke'
  const finish = (outcome, detail = '') => location.replace('/?' + new URLSearchParams({ [marker]: outcome, detail }))
  const until = async (label, read) => {
    for (let step = 0; step < 160; step++) {
      const value = await read()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload) => {
    const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: marker, method, payload }) })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' ' + JSON.stringify(result))
    return result.value
  }
  try {
    const owner = new URL(location.href)
    if (!owner.searchParams.has(marker)) {
      owner.searchParams.set('session', (await rpc('session.create', { projectless: true })).sessionId)
      owner.searchParams.set(marker, 'fixture')
      location.replace(owner)
      return
    }
    await until('Browser pane', () => {
      const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
      if (dialog) {
        const title = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
        const action = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : ''
        if (action) [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === action)?.click()
        return false
      }
      if (document.querySelector('input[aria-label="Browser address"]:not(:disabled)')) return true
      window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' }))
      return false
    })
    const api = window.hydraBrowser
    const sessionId = owner.searchParams.get('session')
    await api.bindSession(sessionId)
    const state = () => api.request({ kind: 'state' })
    const guard = capture => window.__TAURI_INTERNALS__.invoke('native_browser', { request: { kind: 'smokeShortcutGuard', capture } })
    const inventory = snapshot => JSON.stringify({ active: snapshot.active,
      tabs: snapshot.tabs.map(({ id, document, url }) => ({ id, document, url })) })
    const create = async name => {
      const created = await api.request({ kind: 'new' })
      const id = created.active
      await api.request({ kind: 'navigate', tab: id, url: new URL(name, fixture).href })
      await until(name, async () => (await state()).tabs.find(tab => tab.id === id && tab.title === name && !tab.loading))
      return id
    }
    const first = await create('shortcut-first')
    const second = await create('shortcut-second')
    const capture = async () => {
      const before = await state()
      const result = await guard(true)
      if (result.window !== 'main' || result.tab !== before.active
        || result.document !== before.tabs.find(tab => tab.id === before.active)?.document
        || result.session !== sessionId || result.unownedWindowRejected !== true || result.physicalInput !== false) {
        throw new Error('Native shortcut capture did not match its selected window, tab, document and conversation')
      }
      return result
    }
    const rejected = async name => {
      const before = await state()
      const result = await guard(false)
      const after = await state()
      if (result.rejected !== true || result.physicalInput !== false || inventory(after) !== inventory(before)) {
        throw new Error(name + ' changed Browser tabs instead of rejecting the captured shortcut')
      }
      if (!result.reason.includes('Browser shortcut')) throw new Error(name + ' did not reach the native shortcut guard')
      const response = await fetch(new URL('shortcut-guard-receipt', fixture), {
        method: 'POST', body: JSON.stringify({ name, rejected: result.rejected, physicalInput: result.physicalInput }),
      })
      if (!response.ok) throw new Error('The shortcut guard receipt failed')
    }
    await capture()
    const firstButton = await until('first native tab button', () =>
      [...document.querySelectorAll('[aria-label="Browser tabs"] button[aria-pressed]')].find(button => button.title === 'shortcut-first'))
    firstButton.click()
    await until('user-selected first tab', async () => (await state()).active === first)
    await rejected('selected-tab')
    const source = await capture()
    const changed = new URL('shortcut-first?document=changed', fixture).href
    await api.request({ kind: 'navigate', tab: first, url: changed })
    await until('replacement source document', async () => (await state()).tabs.some(tab => tab.id === first
      && tab.document !== source.document && tab.url === changed && !tab.loading))
    await rejected('document')
    await capture()
    await api.bindSession(null)
    await rejected('session-binding')
    await api.bindSession(sessionId)
    await capture()
    window.dispatchEvent(new Event('hydra:open-settings'))
    const settings = await until('Settings shell view', () => [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')]
      .find(node => (node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent) === 'Settings'))
    await until('Browser child hidden behind Settings', async () => (await state()).placement === null)
    await rejected('shell-view')
    ;[...settings.querySelectorAll('button')].find(button => button.textContent.trim() === 'Close').click()
    await until('Browser child restored', async () => (await state()).placement !== null)
    const closed = await capture()
    await api.request({ kind: 'close', tab: closed.tab })
    await rejected('closed-tab')
    const unrelated = closed.tab === first ? second : first
    if (!(await state()).tabs.some(tab => tab.id === unrelated)) throw new Error('A rejected shortcut closed the unrelated tab')
    finish('ok')
  } catch (error) { finish('error', String(error.message ?? error)) }
})
