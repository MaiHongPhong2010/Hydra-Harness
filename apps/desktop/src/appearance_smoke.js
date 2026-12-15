(async (reopening, popout) => {
  const until = async (label, probe) => {
    for (let attempt = 0; attempt < 180; attempt++) {
      if (await probe()) return
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const nativeDark = () => window.__TAURI_INTERNALS__.invoke('native_preferences', { request: { kind: 'appearance' } })
  const visibleScheme = scheme => document.documentElement.style.colorScheme === scheme
    && document.body.hasAttribute('data-ds-dark-theme') === (scheme === 'dark')
  const expectTheme = (scheme, dark = scheme === 'dark') => until(scheme + ' WebView and native window',
    async () => visibleScheme(scheme) && await nativeDark() === dark)
  const channel = new BroadcastChannel('hydra-desktop-appearance-smoke')
  const mark = (outcome, detail = '') => location.replace('/?' + new URLSearchParams({ 'appearance-smoke': outcome, detail }))
  const rpc = async (method, payload = {}) => {
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'desktop-appearance', method, payload }),
    })
    const { result } = await response.json()
    if (!response.ok || !result?.ok) throw new Error(method + ' did not succeed')
    return result.value
  }
  const preference = async () => (await rpc('settings.describe')).namespaces.find(item => item.ns === 'ui-theme')?.value.preference
  const dialog = title => [...document.querySelectorAll('[role="dialog"]')].find(node =>
    (node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent) === title)
  const button = (scope, text) => [...scope?.querySelectorAll('button') ?? []]
    .find(node => !node.disabled && node.textContent.trim() === text)
  const choose = async label => {
    await until(label + ' Appearance button', () => button(dialog('Settings'), label))
    button(dialog('Settings'), label).click()
    await until(label + ' preference persisted', async () => await preference() === label.toLowerCase()
      && button(dialog('Settings'), label)?.getAttribute('aria-pressed') === 'true')
  }

  try {
    if (popout) {
      // A pop-out may load in another WebKit process. Answer probes until the main
      // window has observed each state, including the initial page load.
      let observed = 'ready'
      let acknowledged
      channel.onmessage = ({ data }) => {
        if (data === 'probe') channel.postMessage(observed)
        else if (data === 'ack-' + observed) acknowledged = observed
      }
      await until('main window handshake', () => acknowledged === 'ready')
      for (const scheme of ['dark', 'light']) {
        await expectTheme(scheme)
        observed = scheme
        await until(scheme + ' acknowledgement', () => acknowledged === scheme)
      }
      return
    }
    if (reopening) {
      await until('persisted dark preference', async () => await preference() === 'dark')
      await expectTheme('dark')
      mark('ok')
      return
    }

    await until('Settings dialog', () => {
      const notice = dialog('Internal Testing Notice')
      if (notice) {
        button(notice, 'Continue')?.click()
        return false
      }
      if (dialog('Settings')) return true
      document.querySelector('button[aria-label="Settings"]')?.click()
      return false
    })
    await until('General settings', () => button(dialog('Settings'), 'General'))
    button(dialog('Settings'), 'General').click()
    await until('initial system preference', async () => await preference() === 'system')
    const systemDark = await nativeDark()
    const media = matchMedia('(prefers-color-scheme: dark)')
    const webSystemDark = media.matches

    await choose('Dark')
    await expectTheme('dark')
    const color = getComputedStyle(document.body).backgroundColor

    const reported = new Set()
    let popoutError
    channel.onmessage = event => {
      if (typeof event.data === 'string') reported.add(event.data)
      else popoutError = event.data?.error
    }
    const expectPopout = scheme => until(scheme + ' pop-out', () => {
      if (popoutError) throw new Error(popoutError)
      if (reported.has(scheme)) {
        channel.postMessage('ack-' + scheme)
        return true
      }
      channel.postMessage('probe')
      return false
    })
    const { sessionId } = await rpc('session.create', { projectless: true })
    await window.hydraOpenSessionWindow(sessionId)
    await expectPopout('ready')
    await expectPopout('dark')

    await choose('Light')
    await expectTheme('light')
    await expectPopout('light')
    if (color === getComputedStyle(document.body).backgroundColor) throw new Error('Theme did not change the WebView colors')

    await choose('System')
    await expectTheme(webSystemDark ? 'dark' : 'light', systemDark)
    if (media.matches !== webSystemDark) throw new Error('System did not restore the WebView color scheme')
    await choose('Dark')
    await expectTheme('dark')
    mark('ok')
  } catch (error) {
    const detail = String(error.message ?? error)
    if (popout) channel.postMessage({ error: detail })
    else mark('error', detail)
  } finally {
    channel.close()
  }
})
