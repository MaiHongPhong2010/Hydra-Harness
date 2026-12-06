(async (fixture, cookiePhase, popupFixture) => {
  const marker = 'browser-platform-smoke'
  const finish = (outcome, detail = '') =>
    location.replace('/?' + new URLSearchParams({ [marker]: outcome, detail }))
  const until = async (label, check, timeout = 8_000) => {
    for (let attempt = 0; attempt < timeout / 50; attempt++) {
      const result = await check()
      if (result) return result
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload) => {
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        type: 'client-request', rpcId: marker, method, payload,
      }),
    })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' ' + JSON.stringify(result.error))
    return result.value
  }
  const createSession = async () => (await rpc('session.create', { projectless: true })).sessionId
  const select = label => document.querySelector('button[aria-label="' + label + '"]:not(:disabled)')
  const click = async label => (await until(label, () => select(label))).click()
  const address = () => document.querySelector('input[aria-label="Browser address"]:not(:disabled)')
  const tab = title => [...document.querySelectorAll('[aria-label="Browser tabs"] button[aria-pressed]')]
    .find(node => node.title === title)
  const enter = async url => {
    const field = await until('Browser address field', address)
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, url)
    field.dispatchEvent(new Event('input', { bubbles: true }))
    await click('Open browser address')
  }
  const active = (url, title) => until(title, () =>
    address()?.value === url && tab(title)?.getAttribute('aria-pressed') === 'true')
  try {
    const api = window.hydraBrowser
    if (!api?.basicNavigation) throw new Error('the window has no native navigation bridge')
    const owner = new URL(location.href)
    if (!owner.searchParams.has(marker)) {
      owner.searchParams.set('session', await createSession())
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
      if (address()) return true
      window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' }))
      return false
    })
    if (cookiePhase === 'write' || cookiePhase === 'read') {
      window.dispatchEvent(new Event('hydra:open-settings'))
      const dialog = await until('Settings dialog', () => [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')]
        .find(node => (node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent) === 'Settings'))
      const browserSection = await until('Browser Settings item', () => [...dialog.querySelectorAll('nav button')]
        .find(button => button.textContent.trim() === 'Browser'))
      const navigation = [...dialog.querySelectorAll('nav button')].map(button => button.textContent.trim())
      const index = navigation.indexOf('Browser')
      if (navigation[index - 1] !== 'Personalization' || navigation[index + 1] !== 'Models') {
        throw new Error('Browser Settings is out of order')
      }
      browserSection.click()
      const control = () => [...dialog.querySelectorAll('[aria-labelledby="settings-browser-title"] [role="switch"]')]
        .find(button => document.getElementById(button.getAttribute('aria-labelledby'))?.textContent === 'Agent browser control')
      const enabled = cookiePhase === 'write'
      await until('persisted Agent browser control', () => control()?.getAttribute('aria-checked') === String(enabled))
      if (enabled) {
        control().click()
        await until('Agent browser control saved to Host', async () => {
          const { namespaces } = await rpc('settings.describe', {})
          return namespaces.find(item => item.ns === 'browser-electron')?.value?.controlEnabled === false
        })
      }
      const destination = label => [...dialog.querySelectorAll('select')]
        .find(select => document.getElementById(select.getAttribute('aria-labelledby'))?.textContent === label)
      const web = await until('Web link destination setting', () => destination('Web URL and link open destination'))
      const local = await until('Local link destination setting', () => destination('Local URL open destination'))
      if (web.value !== (enabled ? 'hydra' : 'system') || local.value !== 'hydra') {
        throw new Error('The saved link destinations did not persist')
      }
      if (enabled) {
        for (const [select, name] of [[web, 'webDestination'], [local, 'localDestination']]) {
          Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(select, 'system')
          select.dispatchEvent(new Event('change', { bubbles: true }))
          await until(name + ' saved to Host', async () => {
            const { namespaces } = await rpc('settings.describe', {})
            return namespaces.find(item => item.ns === 'browser-electron')?.value?.[name] === 'system'
          })
          await until(name + ' no longer busy', () => !select.disabled)
        }
      }
      const close = [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === 'Close')
      if (!close) throw new Error('Settings Close button is missing')
      close.click()
    }
    const snapshot = () => api.request({ kind: 'state' })
    if (cookiePhase === 'permissions') {
      const origin = new URL(fixture).origin
      const rule = media => ({ origin, access: 'allow', media, location: 'block', notifications: 'block' })
      await api.siteSettings.save(rule('allow'))
      let revision = 0
      const visit = async permission => {
        const url = new URL('first?permission=' + permission + '&revision=' + (++revision), fixture).href
        await enter(url)
        await active(url, 'Permission ready')
        await until('loaded permission fixture', async () => (await snapshot()).tabs.some(row => row.url === url && !row.loading))
        return url
      }
      const request = async (permission, allow, synthetic, expected) => {
        const url = await visit(permission)
        await api.request({ kind: 'smokePermissionClick', allow, frame: permission === 'frame', synthetic })
        await active(url, 'Permission ' + expected)
      }
      await request('camera', false, false, 'denied')
      await request('camera', null, true, 'denied')
      await request('camera', true, false, 'granted')
      const tab = (await snapshot()).active
      await api.siteSettings.save(rule('block'))
      await until('revoked camera document', async () => {
        const state = await snapshot()
        return state.active === tab && state.tabs.some(row => row.id === tab && row.url === '')
      })
      await request('camera', null, false, 'denied')
      await api.siteSettings.save(rule('allow'))
      await request('frame', null, false, 'denied')
      await request('microphone', true, false, 'granted')
      await api.siteSettings.remove(origin)
      await until('revoked microphone document', async () => (await snapshot()).tabs.some(row => row.id === tab && row.url === ''))
      finish('ok')
      return
    }
    if (cookiePhase.startsWith('vault-')) {
      const vault = api.autofill
      if (!vault || !(await vault.status()).available) throw new Error('The Windows Browser vault is unavailable')
      const button = (root, label) => [...(root?.querySelectorAll('button:not(:disabled)') ?? [])]
        .find(node => node.getAttribute('aria-label') === label || node.textContent.trim() === label)
      const dialog = title => [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')]
        .find(node => (node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent) === title)
      const press = async (title, label) => (await until(title + ' ' + label, () => button(dialog(title), label))).click()
      const fill = async (form, label, value) => {
        const field = await until(label, () => [...document.querySelectorAll('#' + form + ' label')]
          .find(node => node.querySelector('span')?.textContent === label)?.querySelector('input'))
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, value)
        field.dispatchEvent(new Event('input', { bubbles: true }))
      }
      window.dispatchEvent(new Event('hydra:open-settings'))
      const settings = await until('Settings', () => dialog('Settings'))
      ;(await until('Browser Settings', () => button(settings, 'Browser'))).click()
      const manage = async title => {
        const section = await until('Browser settings content', () => document.querySelector('[aria-labelledby="settings-browser-title"]'))
        const heading = [...section.querySelectorAll('div')].find(node => !node.children.length && node.textContent === title)
        ;(await until(title + ' Manage', () => button(heading?.parentElement?.parentElement, 'Manage'))).click()
        await until(title, () => dialog(title))
      }
      if (cookiePhase === 'vault-write') {
        await manage('Password manager')
        await press('Password manager', '+ Add')
        await fill('browser-login-form', 'Website origin', 'https://vault-fixture.invalid/account?private=fixture')
        await fill('browser-login-form', 'Username', 'fixture-user')
        await fill('browser-login-form', 'Password', 'Synthetic-vault-password-731')
        await press('Add saved login', 'Save')
        await until('stored login', async () => (await vault.logins()).length === 1)
        const [login] = await vault.logins()
        if (login.origin !== 'https://vault-fixture.invalid' || 'password' in login) throw new Error('Login metadata exposed its secret or path')
        await press('Password manager', 'Edit')
        await fill('browser-login-form', 'Username', 'fixture-edited')
        if (document.querySelector('#browser-login-form input[name="password"]').value !== '') throw new Error('The editor revealed the saved password')
        await press('Edit saved login', 'Save')
        await until('edited login', async () => (await vault.logins())[0]?.username === 'fixture-edited')
        await press('Password manager', 'Close')
        await manage('Contact info')
        await press('Contact info', '+ Add')
        await fill('browser-contact-form', 'Contact label', 'Synthetic contact')
        await fill('browser-contact-form', 'Full name', 'Fixture Person')
        await fill('browser-contact-form', 'Email', 'fixture@example.invalid')
        await fill('browser-contact-form', 'Country code', 'vn')
        await press('Add contact', 'Save')
        await until('stored contact', async () => (await vault.contacts()).length === 1)
      } else {
        const [login] = await vault.logins()
        const [contact] = await vault.contacts()
        if (login?.username !== 'fixture-edited' || contact?.label !== 'Synthetic contact') throw new Error('The Browser vault did not survive restart')
        if ('password' in login || 'fields' in contact) throw new Error('Vault lists returned private record contents')
        await manage('Contact info')
        await press('Contact info', 'Edit')
        await until('contact fields loaded', () => document.querySelector('#browser-contact-form input[maxlength="2"]')?.value === 'VN')
        await fill('browser-contact-form', 'Full name', 'Updated Person')
        await press('Edit contact', 'Save')
        await until('updated contact', async () => (await vault.getContact(contact.id)).fields.name === 'Updated Person')
        await press('Contact info', 'Remove')
        await until('contact removal', async () => (await vault.contacts()).length === 0)
        await press('Contact info', 'Close')
        await manage('Password manager')
        await press('Password manager', 'Remove')
        await until('login removal', async () => (await vault.logins()).length === 0)
      }
      finish('ok')
      return
    }
    if (cookiePhase === 'write') {
      const before = await snapshot()
      if (await api.openLink(new URL('system-route', fixture).href)) {
        throw new Error('The system destination opened a Hydra tab')
      }
      if (JSON.stringify((await snapshot()).tabs) !== JSON.stringify(before.tabs)) {
        throw new Error('The system destination changed Hydra tabs')
      }
      await rpc('settings.update', { ns: 'browser-electron', patch: { localDestination: 'hydra' } })
      if (!await api.openLink(new URL('first', fixture).href)) {
        throw new Error('The local Hydra destination followed the web system preference')
      }
      const routed = await snapshot()
      await api.request({ kind: 'close', tab: routed.active })
      if ((await snapshot()).tabs.length !== before.tabs.length) throw new Error('The local route retained its test tab')
    }
    if (cookiePhase === 'agent-drop') {
      if (api.agentDrops !== true) throw new Error('The native Browser drop capability is unavailable')
      const server = async (path, value) => {
        const response = await fetch(new URL(path, fixture), value === undefined ? {} : {
          method: 'POST', body: JSON.stringify(value),
        })
        if (!response.ok) throw new Error(path + ' returned ' + response.status + ' ' + await response.text())
        return response.json()
      }
      const manifest = await server('drop/manifest')
      const sessionId = owner.searchParams.get('session')
      await api.bindSession(sessionId)
      await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
      const state = () => api.request({ kind: 'state' })
      const policy = async uploads => {
        await rpc('settings.update', { ns: 'browser-electron', patch: {
          controlEnabled: true, browserPermissions: { browsing: 'allow', downloads: 'block', uploads },
        } })
        await until('saved drop policy', async () => {
          const { namespaces } = await rpc('settings.describe', {})
          const selected = namespaces.find(entry => entry.ns === 'browser-electron')?.value?.browserPermissions
          return selected?.uploads === uploads && selected.browsing === 'allow'
        })
      }
      const prompt = text => rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text }] })
      await policy('ask')
      await prompt('Drop fixture open')
      await until('Drop tab ready', () => document.body.innerText.includes('Drop tab ready'), 20_000)
      const [agent] = (await state()).tabs.filter(tab => tab.agent)
      if (!agent) throw new Error('No owned Agent drop tab')
      const personal = (await api.request({ kind: 'new' })).active
      const personalUrl = new URL('drop/personal', fixture).href
      await api.request({ kind: 'navigate', tab: personal, url: personalUrl })
      const keptPersonal = async () => {
        const current = await state()
        return current.active === personal && current.tabs.some(tab => tab.id === personal && tab.url === personalUrl && !tab.agent)
      }
      await until('personal foreground before Agent drops', keptPersonal)
      await server('drop/register', { tabId: agent.id })

      const handled = new Set()
      const run = async (goal, permission, paths = [], { reject = false, revoke = false } = {}) => {
        await policy(permission)
        await prompt(goal)
        const seen = []
        await until(goal, async () => {
          const buttons = [...document.querySelectorAll('[data-approval-key] button')]
          const button = buttons.find(candidate => candidate.textContent.trim() === (reject ? 'Reject' : 'Allow once'))
          const card = button?.closest('[data-approval-key]')
          const key = card?.getAttribute('data-approval-key')
          if (key && !handled.has(key)) {
            const next = paths[seen.length]
            if (!next || !card.innerText.includes(next) || !card.innerText.includes(String(agent.id))) {
              throw new Error('The drop approval does not identify the exact file and assigned tab')
            }
            handled.add(key)
            seen.push(next)
            if (revoke) {
              const before = (await state()).tabs.find(tab => tab.id === agent.id)
              await api.request({ kind: 'agentPaused', tab: agent.id, paused: true })
              if (!(await state()).tabs.some(tab => tab.id === agent.id && tab.agentPaused)) throw new Error('Drop takeover did not pause control')
              await until('revoked Drop approval', () => !card.isConnected)
              await api.request({ kind: 'agentPaused', tab: agent.id, paused: false })
              if (!(await state()).tabs.some(tab => tab.id === agent.id && tab.document === before.document
                && tab.url === before.url && !tab.agentPaused)) throw new Error('Drop takeover changed the document')
            } else button.click()
          }
          return document.body.innerText.includes(goal + ' finished')
        }, 20_000)
        if (seen.length !== paths.length || !await keptPersonal()) {
          throw new Error(goal + ' changed approvals or personal foreground')
        }
      }
      await run('Drop approved files', 'ask', manifest.approvedPaths)
      await run('Drop plain text', 'block')
      await run('Drop blocked files', 'block')
      await run('Drop rejected files', 'ask', [manifest.revokedPath], { reject: true })
      await run('Drop stale element', 'allow')
      await run('Drop stale document', 'allow')
      await run('Drop revoked files', 'ask', [manifest.revokedPath], { revoke: true })
      await run('Drop fresh files', 'ask', [manifest.approvedPaths[0]])
      await server('drop/verified', { tabId: agent.id, personalPreserved: true, textWhileUploadsBlocked: true })
      finish('ok')
      return
    }
    if (cookiePhase === 'uploads') {
      const manifest = await (await fetch(new URL('upload-manifest', fixture))).json()
      const sessionId = owner.searchParams.get('session')
      await api.bindSession(sessionId)
      await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
      if (api.agentUploads !== true) throw new Error('The Windows Agent upload capability is unavailable')
      await rpc('settings.update', { ns: 'browser-electron',
        patch: { browserPermissions: { browsing: 'allow', downloads: 'block', uploads: 'block' } } })
      const approvals = new Set()
      const run = async (policy, goal, answer, { reject = false, beforeApproval } = {}) => {
        window.dispatchEvent(new Event('hydra:open-settings'))
        const settings = await until('Upload Settings dialog', () => [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')]
          .find(node => (node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent) === 'Settings'))
        ;(await until('Upload Browser Settings item', () => [...settings.querySelectorAll('nav button')]
          .find(button => button.textContent.trim() === 'Browser'))).click()
        const upload = await until('Agent Uploads setting', () => [...settings.querySelectorAll('select:not(:disabled)')]
          .find(node => document.getElementById(node.getAttribute('aria-labelledby'))?.textContent === 'Uploads'))
        Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(upload, policy)
        upload.dispatchEvent(new Event('change', { bubbles: true }))
        await until('Upload policy saved with Browsing and Downloads preserved', async () => {
          const { namespaces } = await rpc('settings.describe', {})
          const current = namespaces.find(item => item.ns === 'browser-electron')?.value?.browserPermissions
          return current?.uploads === policy && current.browsing === 'allow' && current.downloads === 'block'
        })
        await until('Upload Settings saved', () => !upload.disabled)
        ;[...settings.querySelectorAll('button')].find(button => button.getAttribute('aria-label') === 'Close' || button.textContent.trim() === 'Close').click()
        await rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: goal }] })
        await until(answer, async () => {
          const button = [...document.querySelectorAll('[data-approval-key] button')]
            .find(button => button.textContent.trim() === (reject ? 'Reject' : 'Allow once'))
          if (button) {
            const card = button.closest('[data-approval-key]')
            const key = card.getAttribute('data-approval-key')
            if (!approvals.has(key)) {
              const approvedPath = beforeApproval ? manifest.stalePath : manifest.path
              if (!card.innerText.includes(approvedPath)) {
                throw new Error('The upload approval did not identify the exact Host file path')
              }
              approvals.add(key)
              if (beforeApproval) await beforeApproval(card)
              else button.click()
            }
          }
          return document.body.innerText.includes(answer)
        })
      }
      await run('ask', 'Test the approved native upload and its old input.', 'Hydra upload fixture finished')
      if (approvals.size !== 2) throw new Error('The file selections did not each request approval')
      await run('block', 'Test the blocked native upload.', 'Hydra upload blocked')
      if (approvals.size !== 2) throw new Error('A blocked upload prompted for approval')
      await run('allow', 'Test the allowed native upload.', 'Hydra upload allowed')
      if (approvals.size !== 2) throw new Error('An allowed upload prompted for approval')
      await run('ask', 'Test the rejected native upload.', 'Hydra upload rejected', { reject: true })
      if (approvals.size !== 3) throw new Error('The rejected upload did not request approval')
      const tabs = async () => (await api.request({ kind: 'state' })).tabs
      await run('ask', 'Test an upload approval interrupted by takeover.', 'Hydra upload revoked', {
        beforeApproval: async card => {
          const owned = (await tabs()).filter(tab => tab.agent)
          if (owned.length !== 1 || owned[0].agentPaused) throw new Error('Expected one controlled upload tab')
          const [source] = owned
          await api.request({ kind: 'agentPaused', tab: source.id, paused: true })
          if (!(await tabs()).some(tab => tab.id === source.id && tab.agentPaused)) {
            throw new Error('Upload tab takeover did not pause Agent control')
          }
          await until('revoked Uploads approval', () => !card.isConnected)
          await api.request({ kind: 'agentPaused', tab: source.id, paused: false })
          if (!(await tabs()).some(tab => tab.id === source.id && tab.document === source.document
            && tab.url === source.url && !tab.agentPaused)) {
            throw new Error('Upload tab did not return with the same document')
          }
        },
      })
      if (approvals.size !== 4) throw new Error('The interrupted upload did not request approval')
      await run('ask', 'Test a fresh upload approval after control returns.', 'Hydra upload resumed')
      if (approvals.size !== 5) throw new Error('The resumed upload did not request fresh approval')
      finish('ok')
      return
    }
    if (cookiePhase === 'agent') {
      const sessionId = owner.searchParams.get('session')
      await api.bindSession(sessionId)
      if (!api.history) throw new Error('The personal history bridge is missing')
      const personal = new URL('history-personal', fixture).href
      await enter(personal)
      await active(personal, 'Personal history fixture')
      const popup = typeof popupFixture === 'function' ? popupFixture(fixture, api, (await snapshot()).active) : undefined
      await until('persisted personal visit', async () => (await api.history.list()).some(row => row.url === personal))
      await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
      const prompt = text => rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text }] })
      const historyApprovals = new Set()
      const completed = text => until(text, async () => {
        await popup?.tick()
        const cards = [...document.querySelectorAll('[data-approval-key]')]
        const sensitive = cards.find(card => card.textContent.includes('Search sensitive Browser history for'))
        if (sensitive) historyApprovals.add(sensitive.getAttribute('data-approval-key'))
        const approve = cards.flatMap(card => [...card.querySelectorAll('button')])
          .find(button => button.textContent.trim() === 'Allow once')
        approve?.click()
        return document.body.innerText.includes(text)
      })
      await prompt('Test the integrated Browser.')
      await completed('Hydra agent fixture finished')
      await popup?.prepareTakeover()
      await until('Agent tab inside Hydra', async () => {
        return (await snapshot()).tabs.some(tab => tab.agent && tab.title === 'Agent fixture')
      })
      const takeover = await until('Take over on the rendered Agent tab', async () => {
        const state = await snapshot()
        const index = state.tabs.findIndex(tab => tab.id === state.active && tab.agent)
        const rendered = [...document.querySelectorAll('[aria-label="Browser tabs"] button[aria-pressed]')]
        if (index < 0 || rendered.length !== state.tabs.length
          || rendered[index]?.getAttribute('aria-pressed') !== 'true') return false
        const button = [...document.querySelectorAll('button')].find(button => button.textContent.trim() === 'Take over')
        return button && { button, tabId: state.tabs[index].id }
      })
      takeover.button.click()
      await until('Selected Agent tab paused', async () => (await snapshot()).tabs
        .some(tab => tab.id === takeover.tabId && tab.agentPaused))
      await popup?.manual(takeover.tabId)
      await prompt('Test the Browser while I have control.')
      await completed('Hydra agent paused')
      const returned = await until('Return control', () => [...document.querySelectorAll('button')]
        .find(button => button.textContent.trim() === 'Return control'))
      returned.click()
      await until('Selected Agent tab returned', async () => (await snapshot()).tabs
        .some(tab => tab.id === takeover.tabId && !tab.agentPaused))
      await prompt('Test the Browser after I return control.')
      await completed('Hydra agent resumed')
      if ((await api.history.list()).some(row => row.title === 'Agent fixture')) {
        throw new Error('Agent tabs leaked into personal history')
      }
      await rpc('settings.update', { ns: 'browser-electron', patch: { historyAccessPolicy: 'ask' } })
      await prompt('Find the personal history fixture in my Browser history.')
      await completed('Hydra history approved')
      if (historyApprovals.size !== 1) throw new Error('History did not require a separate sensitive-data approval')
      await rpc('settings.update', { ns: 'browser-electron', patch: { historyAccessPolicy: 'block' } })
      await prompt('Try that Browser history search again.')
      await completed('Hydra history blocked')
      if (historyApprovals.size !== 1 || !(await api.history.list()).some(row => row.url === personal)) {
        throw new Error('The model history policy changed the personal manager or requested another approval')
      }
      await popup?.finish()
      finish('ok')
      return
    }
    const first = new URL('first', fixture).href
    const second = new URL('second', fixture).href
    if (cookiePhase === 'page-menu') {
      const original = first + '?page-menu=1#source'
      await enter(original)
      await active(original, 'Page menu fixture')
      const initial = await snapshot()
      const sourceTab = initial.active
      const native = request => window.__TAURI_INTERNALS__.invoke('native_browser', { request })
      await native({ kind: 'smokePageMenu', click: false })
      await new Promise(resolve => setTimeout(resolve, 300))
      if ((await snapshot()).tabs.length !== initial.tabs.length) throw new Error('An unsolicited popup opened a tab')
      await native({ kind: 'smokePageMenu', click: true })
      await until('user-clicked owned tab', async () => {
        const state = await snapshot()
        return state.tabs.length === initial.tabs.length + 1 && state.tabs.some(page => page.id === state.active && page.url === second)
      })
      await api.request({ kind: 'select', tab: sourceTab })
      await active(original, 'Page menu fixture')
      await native({ kind: 'smokePageMenu', click: true, host: true })
      await new Promise(resolve => setTimeout(resolve, 300))
      if ((await snapshot()).tabs.length !== initial.tabs.length + 1) throw new Error('A user-clicked Host URL opened a tab')
      await api.request({ kind: 'reload', tab: sourceTab })
      await active(original, 'Page menu fixture')
      for (const [menu, destination] of [['link', second], ['image', new URL('page-icon.png?menu=1', fixture).href]]) {
        const before = (await snapshot()).tabs.length
        await native({ kind: 'smokePageMenu', click: false, menu })
        const opened = await until(`owned ${menu} from the context menu`, async () => {
          const state = await snapshot()
          return state.tabs.length === before + 1 && state.tabs.find(page => page.id === state.active
            && page.url === destination && page.id !== sourceTab && !page.loading)
        })
        await api.request({ kind: 'close', tab: opened.id })
        await api.request({ kind: 'select', tab: sourceTab })
        await active(original, 'Page menu fixture')
      }
      await native({ kind: 'smokeQuickAnnotation', tab: sourceTab, zoom: false })
      const source = await until('inert page source tab', async () => {
        const state = await snapshot()
        return state.tabs.find(page => page.id === state.active && page.url === 'view-source:' + original && !page.loading)
      })
      const contents = await native({ kind: 'smokePageMenu', click: false })
      if (!contents.text?.includes('<p id="original">Original response marker</p>') || contents.bridge || contents.opener || contents.origin !== 'null') {
        throw new Error('The source tab did not show the original response as isolated text')
      }
      await api.request({ kind: 'reload', tab: source.id })
      await api.request({ kind: 'duplicate', tab: source.id })
      await until('duplicated source', async () => (await snapshot()).tabs.filter(page => page.url === source.url).length === 2)
      finish('ok')
      return
    }
    if (cookiePhase === 'page-controls') {
      if (!api.pageControls) throw new Error('Native page controls are unavailable')
      const source = (await snapshot()).active
      const row = async id => (await snapshot()).tabs.find(tab => tab.id === id)
      const retry = first + '?retry'
      await enter(retry)
      await until('WebView2 load failure', async () => {
        const page = await row(source)
        return page.url === retry && page.loadFailed && !page.loading
          && document.querySelector('[role="alert"]')?.textContent.includes('Page could not load.')
      })
      if (select('Find in page') || select('Bookmark this page')
        || (await api.history.list()).some(visit => visit.url === retry)) {
        throw new Error('The failed page exposed website actions or added a visit')
      }
      await fetch(new URL('restore-connection', fixture), { method: 'POST', mode: 'no-cors' })
      await click('Reload browser page')
      await until('recovered page and saved visit', async () => {
        const page = await row(source)
        return page.url === retry && page.title === 'Hydra fixture first' && !page.loadFailed && !page.loading
          && (await api.history.list()).filter(visit => visit.url === retry).length === 1
      })
      await enter(first)
      await active(first, 'Hydra fixture first')
      await until('Chromium PNG favicon', async () => (await row(source)).favicon?.startsWith('data:image/png;base64,'))
      await click('Zoom in browser page')
      await until('page zoom acknowledgement', async () => (await row(source)).zoomPercent === 110)
      await click('Find in page')
      const find = await until('Find text', () => document.querySelector('input[aria-label="Find in page"]'))
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(find, 'Hydra page needle')
      find.dispatchEvent(new Event('input', { bubbles: true }))
      await until('native Find match count', async () => {
        const result = (await row(source)).find
        return result?.count === 3 && result.index === 1
      })
      await click('Next match')
      await until('native Find next', async () => (await row(source)).find?.index === 2)
      await click('Previous match')
      await until('native Find previous', async () => (await row(source)).find?.index === 1)
      await click('Close find bar')
      await until('native Find stopped', async () => (await row(source)).find === null)
      await api.request({ kind: 'setMuted', tab: source, muted: true })
      if (!(await row(source)).muted) throw new Error('Native tab mute did not acknowledge')
      await click('New browser tab')
      const other = await until('new active Browser tab', async () => {
        const state = await snapshot()
        return state.active !== source && state.tabs.some(tab => tab.id === state.active && !tab.url)
          && address()?.value === '' && state.active
      })
      await enter(second)
      await active(second, 'Hydra fixture second')
      if ((await snapshot()).active !== other) throw new Error('Navigation changed the selected Browser tab')
      await api.request({ kind: 'setMuted', tab: other, muted: false })
      await api.request({ kind: 'pageZoom', tab: other, action: 'reset' })
      if (!(await row(source)).muted || (await row(source)).zoomPercent !== 110 || (await row(other)).muted) {
        throw new Error('Page controls changed an unrelated tab')
      }
      await api.request({ kind: 'select', tab: source })
      await api.request({ kind: 'pageZoom', tab: source, action: 'reset' })
      if ((await row(source)).zoomPercent !== 100) throw new Error('Native page zoom did not reset')
      finish('ok')
      return
    }
    if (cookiePhase.startsWith('bookmarks-')) {
      if (!api.bookmarks || !api.removeBookmark) throw new Error('The personal bookmark bridge is missing')
      if (cookiePhase === 'bookmarks-removed') {
        if ((await api.bookmarks()).length !== 0) throw new Error('Removed bookmarks returned after restart')
        finish('ok')
        return
      }
      await enter(first)
      await active(first, 'Hydra fixture first')
      const current = (await snapshot()).active
      const star = await until('bookmark star', () => select('Bookmark this page'))
      if (cookiePhase === 'bookmarks-write') {
        if ((await api.bookmarks()).length !== 0) throw new Error('Fixture bookmarks were not isolated')
        star.click()
        await until('saved bookmark acknowledgement', () => star.getAttribute('aria-pressed') === 'true')
        await api.request({ kind: 'setBookmark', tab: current, url: first, saved: true })
      }
      const rows = await api.bookmarks()
      if (rows.length !== 1 || rows[0].url !== first || rows[0].title !== 'Hydra fixture first') {
        throw new Error('The bookmark did not persist without duplicates')
      }
      await enter(second)
      await active(second, 'Hydra fixture second')
      let rejected = false
      try { await api.request({ kind: 'setBookmark', tab: current, url: first, saved: true }) } catch { rejected = true }
      if (!rejected) throw new Error('An outdated page address was bookmarked')
      const bar = await until('bookmark bar', () => document.querySelector('[aria-label="Browser bookmarks"]'))
      ;[...bar.querySelectorAll('button')].find(button => button.title === first).click()
      await active(first, 'Hydra fixture first')
      if (cookiePhase === 'bookmarks-read') {
        await click('Remove bookmark Hydra fixture first')
        await until('removed bookmark acknowledgement', async () => (await api.bookmarks()).length === 0)
        rejected = false
        try { await api.request({ kind: 'openBookmark', tab: current, id: rows[0].id }) } catch { rejected = true }
        if (!rejected) throw new Error('A removed bookmark was opened')
      }
      finish('ok')
      return
    }
    if (cookiePhase === 'sites-write' || cookiePhase === 'sites-read') {
      const site = new URL(fixture).origin
      const settings = async () => {
        window.dispatchEvent(new Event('hydra:open-settings'))
        const dialog = await until('Settings dialog', () => [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')]
          .find(node => (node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent) === 'Settings'))
        ;(await until('Browser section', () => [...dialog.querySelectorAll('nav button')]
          .find(button => button.textContent.trim() === 'Browser'))).click()
        await until('native Site permissions', () => dialog.querySelector('[aria-label="Site permissions"]'))
        return dialog
      }
      const closeSettings = dialog => [...dialog.querySelectorAll('button')].find(button => button.getAttribute('aria-label') === 'Close' || button.textContent.trim() === 'Close').click()
      const edit = async access => {
        const dialog = await settings()
        const permissions = dialog.querySelector('[aria-label="Site permissions"]')
        const row = [...permissions.querySelectorAll('li')].find(row => row.textContent.includes(site))
        ;[...(row ?? permissions).querySelectorAll('button')].find(button => button.textContent.trim() === (row ? 'Edit' : '+ Add')).click()
        const form = await until('site editor', () => document.querySelector('#native-browser-site'))
        const input = form.querySelector('input')
        if (!row) {
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, site + '/normalized?private=x')
          input.dispatchEvent(new Event('input', { bubbles: true }))
        }
        const select = form.querySelector('select:not(:disabled)')
        Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(select, access)
        select.dispatchEvent(new Event('change', { bubbles: true }))
        const modal = form.closest('[role="dialog"]')
        ;[...modal.querySelectorAll('button')].find(button => button.textContent.trim() === 'Save').click()
        await until('saved site rule', async () => {
          const entries = await api.siteSettings.list()
          return entries.length === 1 && entries[0].origin === site && entries[0].access === access && !document.querySelector('#native-browser-site')
        })
        closeSettings(dialog)
      }
      if (cookiePhase === 'sites-write') {
        await edit('block')
        await enter(first)
        await until('blocked manual destination', () => [...document.querySelectorAll('[role="alert"]')]
          .some(node => node.textContent.includes('address cannot be opened')))
        await edit('allow')
        await enter(first)
        await active(first, 'Hydra fixture first')
        const opened = (await snapshot()).active
        await edit('block')
        const preserved = await snapshot()
        if (preserved.active !== opened || !preserved.tabs.some(tab => tab.id === opened && tab.url === first)) {
          throw new Error('Saving Block replaced an open user tab')
        }
        await click('Reload browser page')
        await until('blocked reload', () => [...document.querySelectorAll('[role="alert"]')]
          .some(node => node.textContent.includes('address cannot be opened')))
      } else {
        const entries = await api.siteSettings.list()
        if (entries.length !== 1 || entries[0].origin !== site || entries[0].access !== 'block') throw new Error('Site rule did not persist')
        const dialog = await settings()
        const remove = dialog.querySelector('[aria-label="Remove ' + site + '"]')
        if (!remove) throw new Error('Saved site rule is missing from Settings')
        remove.click()
        await until('removed site rule', async () => (await api.siteSettings.list()).length === 0)
        closeSettings(dialog)
        await enter(first)
        await active(first, 'Hydra fixture first')
      }
      finish('ok')
      return
    }
    if (cookiePhase === 'downloads') {
      const native = request => window.__TAURI_INTERNALS__.invoke('native_browser', { request })
      const history = () => api.downloadManagement.downloads()
      const directory = await native({ kind: 'smokeDownloadDirectory' })
      await rpc('settings.update', { ns: 'browser-electron', patch: {
        downloadDirectory: directory, askWhereToSave: false,
        browserPermissions: { browsing: 'ask', uploads: 'block', downloads: 'allow' },
      } })
      await enter(first)
      await active(first, 'Hydra fixture first')
      await native({ kind: 'smokeDownloadClick' })
      await until('first completed download', async () => {
        const state = await snapshot()
        if (state.downloadStatus && state.downloadStatus !== 'Download completed') throw new Error(state.downloadStatus)
        return (await history()).filter(entry => entry.state === 'completed').length === 1
      })
      // DOM clicks have no user gesture; a fresh native tab keeps Chromium's automatic-download denial intact.
      const nextDownloadTab = async label => {
        const url = first + '?download=' + label
        const created = await api.request({ kind: 'new' })
        const target = created.active
        if (!target) throw new Error('The download fixture tab was not created')
        await api.request({ kind: 'navigate', tab: target, url })
        await until('download fixture ' + label, async () => {
          const state = await snapshot()
          const page = state.tabs.find(page => page.id === target)
          return state.active === target && page?.url === url && !page.loading && page.title === 'Hydra fixture first'
        })
      }
      await nextDownloadTab('duplicate')
      await native({ kind: 'smokeDownloadClick' })
      await until('second completed download', async () => {
        const state = await snapshot()
        if (state.downloadStatus && state.downloadStatus !== 'Download completed') throw new Error(state.downloadStatus)
        return (await history()).filter(entry => entry.state === 'completed').length === 2
      })
      const entries = await history()
      if (entries[0].path === entries[1].path || !entries.every(entry => entry.path.startsWith(directory))) {
        throw new Error('The Browser download destination or duplicate filename is wrong')
      }
      await rpc('settings.update', { ns: 'browser-electron', patch: {
        browserPermissions: { browsing: 'ask', uploads: 'block', downloads: 'ask' },
      } })
      await nextDownloadTab('approval')
      await native({ kind: 'smokeDownloadClick', cancelDialog: 'approval' })
      await until('cancelled native download approval', async () => (await history()).filter(entry => entry.state === 'cancelled').length === 1)
      await rpc('settings.update', { ns: 'browser-electron', patch: {
        askWhereToSave: true, browserPermissions: { browsing: 'ask', uploads: 'block', downloads: 'allow' },
      } })
      await nextDownloadTab('save')
      await native({ kind: 'smokeDownloadClick', cancelDialog: 'save' })
      await until('cancelled native Save As', async () => (await history()).filter(entry => entry.state === 'cancelled').length === 2)
      await rpc('settings.update', { ns: 'browser-electron', patch: {
        askWhereToSave: false,
        browserPermissions: { browsing: 'ask', uploads: 'block', downloads: 'block' },
      } })
      await nextDownloadTab('block')
      await native({ kind: 'smokeDownloadClick' })
      await until('blocked download receipt', async () => (await history()).filter(entry => entry.state === 'cancelled').length === 3)
      window.dispatchEvent(new Event('hydra:open-settings'))
      const dialogs = () => [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')]
      const title = node => node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent
      const settings = await until('Downloads Settings dialog', () => dialogs().find(node => title(node) === 'Settings'))
      const browserSection = await until('Downloads Browser Settings item', () => [...settings.querySelectorAll('nav button')]
        .find(button => button.textContent.trim() === 'Browser'))
      browserSection.click()
      const rowButton = label => [...settings.querySelectorAll('button')].find(button => !button.disabled
        && button.getAttribute('aria-labelledby')?.split(' ').some(id => document.getElementById(id)?.textContent === label))
      const saveAs = await until('native Save As Settings switch', () => rowButton('Ask where to save downloads'))
      if (saveAs.getAttribute('aria-checked') !== 'false') throw new Error('The Save As preference was not restored')
      saveAs.click()
      await until('native Save As Settings acknowledgement', async () => {
        const { namespaces } = await rpc('settings.describe', {})
        return namespaces.find(item => item.ns === 'browser-electron')?.value?.askWhereToSave === true
      })
      ;(await until('Download history Settings control', () => rowButton('Download history'))).click()
      const manager = await until('Download history manager', () => dialogs().find(node => title(node) === 'Download history'))
      const remove = await until('download receipt Remove action', () => manager.querySelector('button[aria-label="Remove report.txt"]:not(:disabled)'))
      remove.click()
      await until('native receipt removal acknowledgement', async () => (await history()).length === entries.length + 2)
      const clear = [...manager.querySelectorAll('button')].find(button => button.textContent.trim() === 'Clear download history')
      if (!clear) throw new Error('The download history Clear action is missing')
      clear.click()
      const confirmation = await until('download history clear acknowledgement', () => dialogs().find(node => title(node) === 'Clear download history'))
      const confirm = [...confirmation.querySelectorAll('button')].find(button => button.textContent.trim() === 'Clear download history')
      if (!confirm?.disabled) throw new Error('Clearing download history did not require acknowledgement')
      confirmation.querySelector('[role="checkbox"], input[type="checkbox"]').click()
      ;(await until('acknowledged download history Clear action', () => confirm.disabled ? null : confirm)).click()
      await until('native receipt clear acknowledgement', async () => (await history()).length === 0)
      finish('ok')
      return
    }
    if (cookiePhase === 'data' || cookiePhase === 'data-all') {
      const seed = first + '?data=seed'
      const inspect = first + '?data=inspect'
      await enter(seed)
      await active(seed, 'Data true true true true true 1')
      const clear = async scope => {
        window.dispatchEvent(new Event('hydra:open-settings'))
        const dialog = await until('Settings dialog', () => [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')]
          .find(node => (node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent) === 'Settings'))
        const button = await until('Browser Settings item', () => [...dialog.querySelectorAll('nav button')]
          .find(button => button.textContent.trim() === 'Browser'))
        button.click()
        const section = await until('Browser data section', () => dialog.querySelector('[aria-labelledby="settings-browser-title"]'))
        const choice = [...section.querySelectorAll('select')].find(node =>
          document.getElementById(node.getAttribute('aria-labelledby'))?.textContent === 'Data to clear')
        if (!choice || [...choice.options].map(option => option.value).join() !== 'all,history,site-data,cache,downloads') {
          throw new Error('The Windows Browser advertised unsupported data scopes')
        }
        Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(choice, scope)
        choice.dispatchEvent(new Event('change', { bubbles: true }))
        ;[...section.querySelectorAll('button')].find(node => node.textContent.trim() === 'Clear browsing data').click()
        const confirmation = await until('clear-data acknowledgement', () => [...document.querySelectorAll('[role="dialog"]')]
          .find(node => node.querySelector('input[type="checkbox"]')))
        const confirm = [...confirmation.querySelectorAll('button')].find(node => node.textContent.trim() === 'Clear browsing data')
        if (!confirm?.disabled) throw new Error('Clearing data did not require acknowledgement')
        confirmation.querySelector('input[type="checkbox"]').click()
        await until('enabled clear-data confirmation', () => !confirm.disabled)
        confirm.click()
        await until('clear-data completion', () => {
          const error = section.querySelector('[role="alert"]')
          if (error) throw new Error('Clear browsing data: ' + error.textContent)
          return !confirmation.isConnected
        }, 25_000)
        const close = [...dialog.querySelectorAll('button')].find(node => node.getAttribute('aria-label') === 'Close' || node.textContent.trim() === 'Close')
        close.click()
      }
      if (cookiePhase === 'data-all') {
        const receipts = () => api.downloadManagement.downloads()
        const native = request => window.__TAURI_INTERNALS__.invoke('native_browser', { request })
        const directory = await native({ kind: 'smokeDownloadDirectory' })
        await rpc('settings.update', { ns: 'browser-electron', patch: {
          downloadDirectory: directory, askWhereToSave: false,
          browserPermissions: { browsing: 'ask', uploads: 'block', downloads: 'allow' },
        } })
        const site = { origin: 'https://preserve.example.invalid', access: 'block', media: 'block' }
        await api.siteSettings.save(site)
        const login = await api.autofill.saveLogin({ origin: site.origin, username: 'clear-fixture', password: 'Synthetic-clear-password' })
        const contact = await api.autofill.saveContact({ label: 'Clear fixture', fields: { email: 'clear@example.invalid' } })
        const preserved = async () => {
          if (!(await api.siteSettings.list()).some(row => row.origin === site.origin && row.access === site.access && row.media === site.media)
            || !(await api.autofill.logins()).some(row => row.id === login.id)
            || !(await api.autofill.contacts()).some(row => row.id === contact.id)) {
            throw new Error('Clearing Browser data changed a site rule or vault record')
          }
        }
        const download = async label => {
          const created = await api.request({ kind: 'new' })
          const url = first + '?download=' + label
          await api.request({ kind: 'navigate', tab: created.active, url })
          await until('clear-data download page', async () => (await snapshot()).tabs.some(page =>
            page.id === created.active && page.url === url && !page.loading && page.title === 'Hydra fixture first'))
          await native({ kind: 'smokeDownloadClick' })
          await until('clear-data download receipt', async () => (await receipts()).some(row => row.state === 'completed'))
          await api.request({ kind: 'close', tab: created.active })
        }
        await download('before-download-clear')
        await clear('downloads')
        if ((await receipts()).length || !(await api.history.list()).length) throw new Error('Download-only clearing changed the wrong records')
        await preserved()
        await enter(inspect)
        await active(inspect, 'Data true true true true true 1')
        await download('before-all-clear')
        await clear('all')
        if ((await receipts()).length || (await api.history.list()).length) throw new Error('All-data clearing retained saved history')
        await preserved()
        const state = await snapshot()
        if (!state.tabs.find(page => page.id === state.active)?.canGoBack) {
          throw new Error('Clearing saved Browser data removed live navigation history')
        }
        await enter(inspect)
        await active(inspect, 'Data false false false false false 2')
        await api.request({ kind: 'close', tab: (await snapshot()).active })
        await clear('all')
        if ((await snapshot()).tabs.length) throw new Error('All-data clearing created a visible Browser tab')
        await preserved()
        finish('ok')
        return
      }
      if (!(await api.history.list()).length) throw new Error('The data fixture did not record its visit')
      await clear('history')
      if ((await api.history.list()).length) throw new Error('Saved Browser history survived clearing')
      await enter(inspect)
      await active(inspect, 'Data true true true true true 1')
      const tabBeforeBack = (await snapshot()).active
      await click('Browser back')
      await until('Back to the seeded page after clearing saved history', async () => {
        const { active, tabs } = await snapshot()
        const page = tabs.find(entry => entry.id === active)
        return active === tabBeforeBack && page?.url === seed && page.canGoForward
      })
      await clear('cache')
      await enter(inspect)
      await active(inspect, 'Data true true true false true 2')
      await clear('site-data')
      await enter(inspect)
      await active(inspect, 'Data false false false false false 2')
      const current = (await snapshot()).active
      await api.request({ kind: 'close', tab: current })
      await clear('cache')
      if ((await snapshot()).tabs.length !== 0) throw new Error('Clearing data opened a visible Browser tab')
      finish('ok')
      return
    }
    if (cookiePhase === 'annotation-ask') {
      await api.bindSession(owner.searchParams.get('session'))
      const framePage = first + '?private=fixture&annotation-frame=1#fragment'
      await enter(framePage)
      await active(framePage, 'Hydra fixture iframe ready')
      const invoke = request => window.__TAURI_INTERNALS__.invoke('native_browser', { request })
      const ask = async action => invoke({ kind: 'smokeAnnotationAsk', tab: (await snapshot()).active, action })
      const start = async (quick = false) => {
        const url = address().value
        return until('finished annotation Ask page ' + url, async () => {
          const state = await snapshot()
          if (!state.tabs.some(tab => tab.id === state.active && tab.url === url && !tab.loading)) return
          try {
            return (await ask({ operation: 'start', quick })).ticket
          } catch (error) {
            if (String(error) !== 'Open a finished website to annotate it') throw error
          }
        })
      }
      const poll = (ticket, decision, invalid = null) => ask({ operation: 'poll', ticket, decision, invalid })
      const complete = (ticket, decision, invalid) => until('injected Ask ' + decision, async () => {
        const reply = await poll(ticket, decision, invalid)
        if (reply.decisionSource !== 'injected') throw new Error('Ask decision source was not reported')
        return reply.result.pending ? undefined : reply
      })
      const gesture = region => invoke({ kind: 'smokeAnnotationGesture', region })
      const verify = (reply, screenshot, prompted = true, kind = 'browser-element') => {
        const annotation = reply.result.annotation
        if (reply.prompted !== prompted || !annotation || annotation.kind !== kind || annotation.url !== first
          || annotation.sessionId !== owner.searchParams.get('session')) {
          throw new Error('Ask prompt or annotation ownership does not match')
        }
        if (screenshot) {
          const bytes = atob(annotation.screenshot?.data ?? '')
          const view = new DataView(Uint8Array.from(bytes, char => char.charCodeAt(0)).buffer)
          if (annotation.screenshot?.mediaType !== 'image/png' || bytes.slice(1, 4) !== 'PNG'
            || view.getUint32(16) < 1 || view.getUint32(20) < 1) throw new Error('Ask accepted without PNG evidence')
        } else if (annotation.screenshot !== undefined) throw new Error('Ask denial retained PNG evidence')
      }
      await rpc('settings.update', { ns: 'browser-electron', patch: { annotationScreenshots: 'never' } })
      try { await start(); throw new Error('Ask fixture ignored the saved screenshot preference') }
      catch (error) { if (!String(error).includes('saved Ask screenshot preference')) throw error }
      await rpc('settings.update', { ns: 'browser-electron', patch: { annotationScreenshots: 'ask' } })
      for (const decision of ['yes', 'no', 'cancel']) {
        const ticket = await start()
        const waiting = await poll(ticket, decision)
        if (waiting.prompted || waiting.result.pending !== true) throw new Error('Ask prompted before a selection')
        await gesture(decision !== 'yes')
        const reply = await complete(ticket, decision)
        verify(reply, decision === 'yes', true, decision === 'yes' ? 'browser-element' : 'browser-region')
        if (decision === 'yes' && reply.result.annotation.preview !== '<iframe>') throw new Error('The picker missed the iframe')
        const consumed = await poll(ticket, decision)
        if (consumed.prompted || consumed.result.annotation) throw new Error('Ask selection was delivered twice')
        if (decision === 'yes') {
          await enter(first + '?private=fixture#fragment')
          await active(first + '?private=fixture#fragment', 'Hydra fixture first')
        }
      }
      for (const [query, title] of [
        ['?annotation-shadow', 'Hydra fixture first'],
        ['?annotation-frame=same', 'Hydra fixture iframe ready'],
      ]) {
        const target = first + query
        await enter(target)
        await active(target, title)
        const ticket = await start()
        await gesture(false)
        const reply = await complete(ticket, 'yes')
        verify(reply, true)
        const { preview, rect } = reply.result.annotation
        if (preview !== '<button>Invoice status' || rect.x !== 8 || rect.y !== 10 || rect.width !== 110 || rect.height !== 35) {
          throw new Error('The picker did not crop the Web Component button ' + JSON.stringify({ query, preview, rect }))
        }
      }
      await enter(first + '?private=fixture#fragment')
      await active(first + '?private=fixture#fragment', 'Hydra fixture first')
      for (const invalid of ['viewport', 'rectangle']) {
        const ticket = await start()
        await gesture(false)
        verify(await complete(ticket, 'yes', invalid), false, false)
      }
      for (const decision of ['yes', 'no', 'cancel']) {
        verify(await complete(await start(true), decision), decision === 'yes')
      }
      const cancelled = await start()
      await invoke({ kind: 'cancelAnnotation', ticket: cancelled })
      const afterCancel = await poll(cancelled, 'yes')
      if (afterCancel.prompted || afterCancel.result.annotation) throw new Error('Cancelled picker prompted')
      const documentTicket = await start()
      await gesture(false)
      await enter(second)
      await active(second, 'Hydra fixture second')
      const afterDocument = await poll(documentTicket, 'yes')
      if (afterDocument.prompted || afterDocument.result.annotation) throw new Error('Old document prompted')
      const sessionTicket = await start()
      await gesture(false)
      await api.bindSession(await createSession())
      const afterSession = await poll(sessionTicket, 'yes')
      if (afterSession.prompted || afterSession.result.annotation) throw new Error('Old conversation prompted')
      await api.bindSession(owner.searchParams.get('session'))
      finish('ok', 'Annotation Ask: cross-site iframe selection, injected Yes/No/Cancel, PNG evidence, invalid selection and ownership')
      return
    }
    if (cookiePhase === 'quick-annotation') {
      await api.bindSession(owner.searchParams.get('session'))
      const selected = []
      window.addEventListener('hydra:native-browser-annotation', event => { selected.push(event.detail) })
      await rpc('settings.update', { ns: 'browser-electron', patch: { annotationScreenshots: 'include' } })
      const openMenuPage = async mode => {
        const url = first + '?private=fixture&annotation-menu=' + mode + '#fragment'
        await enter(url)
        await active(url, 'Hydra fixture first')
        await until('loaded annotation menu page', async () => {
          const state = await snapshot()
          return state.tabs.some(tab => tab.id === state.active && tab.url === url && !tab.loading)
        })
      }
      const invoke = request => window.__TAURI_INTERNALS__.invoke('native_browser', { request })
      const openMenu = async zoom => invoke({ kind: 'smokeQuickAnnotation', tab: (await snapshot()).active, zoom })
      await openMenuPage('quick')
      for (const zoom of [false, true]) {
        const before = selected.length
        await openMenu(zoom)
        await until('Quick annotate draft at ' + (zoom ? '150%' : '100%'), () => selected.length === before + 1)
        const annotation = selected.at(-1)
        if (annotation.preview !== '<p>Native Browser fixture' || annotation.url !== first
          || annotation.sessionId !== owner.searchParams.get('session')
          || !annotation.screenshot?.data?.startsWith('iVBORw0KGgo')) {
          throw new Error('Quick annotate selected an incorrect element, chat or screenshot')
        }
      }
      await openMenuPage('picker')
      await openMenu(false)
      await until('Annotate menu picker', () => [...document.querySelectorAll('button[aria-pressed="true"]')]
        .some(button => button.textContent.trim() === 'Cancel annotation'))
      if (selected.length !== 2) throw new Error('Opening the picker created an annotation before selection')
      await invoke({ kind: 'smokeAnnotationGesture', region: true })
      await until('region annotation draft', () => selected.length === 3)
      const region = selected.at(-1)
      if (region.kind !== 'browser-region' || region.rect.width !== 118 || region.rect.height !== 49
        || region.url !== first || region.sessionId !== owner.searchParams.get('session')
        || !region.screenshot?.data?.startsWith('iVBORw0KGgo')) {
        throw new Error('Annotate menu picker attached the wrong region, chat or screenshot')
      }
      await enter(second)
      await active(second, 'Hydra fixture second')
      if (document.querySelectorAll('[aria-label="Pending browser annotations"] button[aria-label^="Remove"]').length !== 3) {
        throw new Error('The Browser annotation menu did not attach all three drafts')
      }
      finish('ok')
      return
    }
    if (cookiePhase === 'annotation') {
      if (!api.annotations) throw new Error('The native annotation bridge is missing')
      await api.bindSession(owner.searchParams.get('session'))
      const selected = []
      window.addEventListener('hydra:native-browser-annotation', event => { selected.push(event.detail) })
      const chooseAnnotation = () => [...document.querySelectorAll('button:not(:disabled)')]
        .find(button => button.textContent.trim() === 'Annotate')
      const begin = async label => {
        const button = await until('Annotate command', chooseAnnotation).catch(async (error) => {
          const { active, canAnnotate, tabs } = await snapshot()
          const tab = tabs.find(page => page.id === active)
          throw new Error(`${error.message} (eligible=${canAnnotate}, loading=${tab?.loading}, url=${tab?.url})`)
        })
        button.click()
        const panel = document.querySelector('[aria-label="Browser page"]')?.parentElement
        await until(label + ' picker', () => {
          const alert = panel?.querySelector('[role="alert"]')?.textContent
          if (alert) throw new Error(label + ' picker failed: ' + alert)
          return [...document.querySelectorAll('button')].some(button =>
            button.textContent.trim() === 'Cancel annotation')
        })
      }
      const gesture = region => window.__TAURI_INTERNALS__.invoke('native_browser', {
        request: { kind: 'smokeAnnotationGesture', region },
      })
      const draftCards = () => document.querySelectorAll('[aria-label="Pending browser annotations"] button[aria-label^="Remove"]')
      await enter(first + '?private=fixture#fragment')
      await active(first + '?private=fixture#fragment', 'Hydra fixture first')
      await rpc('settings.update', { ns: 'browser-electron', patch: { annotationScreenshots: 'include' } })
      await begin('Element annotation')
      await gesture(false)
      await until('element annotation draft', () => draftCards().length === 1)
      const [element] = selected
      if (element.kind !== 'browser-element' || element.preview !== '<p>Native Browser fixture'
          || element.url !== first || element.sessionId !== owner.searchParams.get('session')
          || element.screenshot?.mediaType !== 'image/png' || !element.screenshot?.data?.startsWith('iVBORw0KGgo')) {
        throw new Error('The visible element, clipped screenshot, or owning chat does not match')
      }
      await rpc('settings.update', { ns: 'browser-electron', patch: { annotationScreenshots: 'never' } })
      await begin('Region annotation')
      await gesture(true)
      await until('region annotation draft', () => draftCards().length === 2)
      const [, region] = selected
      if (region.kind !== 'browser-region' || region.rect.width !== 118 || region.rect.height !== 49
          || region.screenshot !== undefined) {
        throw new Error('The region or its screenshot preference does not match')
      }
      await begin('Annotation before navigation')
      await enter(second)
      await active(second, 'Hydra fixture second')
      await until('picker cancelled after navigation', chooseAnnotation)
      if (draftCards().length !== 2 || selected.length !== 2) throw new Error('Navigation left a stale annotation')
      finish('ok')
      return
    }
    if (cookiePhase === 'history') {
      const history = api.history
      if (!history) throw new Error('The Browser history bridge is missing')
      const before = await history.list()
      const saved = before.find(entry => entry.url === first)
      if (!saved || before.some(entry => new URL(entry.url).origin === owner.origin)) {
        throw new Error('Personal Browser visits did not persist across restarts')
      }
      await history.open(saved.id)
      await active(first, 'Hydra fixture first')
      await history.remove(saved.id)
      if ((await history.list()).some(entry => entry.id === saved.id)) throw new Error('The removed visit survived')
      window.dispatchEvent(new Event('hydra:open-settings'))
      const settings = await until('Settings dialog', () => [...document.querySelectorAll('[role="dialog"]')]
        .find(node => node.querySelector('nav')))
      ;[...settings.querySelectorAll('nav button')].find(button => button.textContent.trim() === 'Browser').click()
      const manage = await until('Browsing history manager', () => [...settings.querySelectorAll('[aria-labelledby="settings-browser-title"] button')]
        .find(button => button.textContent.trim() === 'Manage'
          && button.parentElement?.parentElement?.textContent.includes('Browsing history')))
      manage.click()
      const manager = await until('History entries', () => [...document.querySelectorAll('[role="dialog"]')]
        .find(node => node.textContent.includes('Search browsing history') && node.querySelector('li')))
      const count = (await history.list()).length
      ;[...manager.querySelectorAll('button')].find(button => button.getAttribute('aria-label')?.startsWith('Remove ')).click()
      await until('removed history row', async () => (await history.list()).length === count - 1)
      const clearHistory = await until('enabled Clear history command', () => [...manager.querySelectorAll('button:not(:disabled)')]
        .find(button => button.textContent.trim() === 'Clear saved browsing history'))
      clearHistory.click()
      const confirmation = await until('Clear history confirmation', () => [...document.querySelectorAll('[role="dialog"]')]
        .find(node => node.querySelector('input[type="checkbox"]')))
      confirmation.querySelector('input[type="checkbox"]').click()
      const confirmClear = await until('acknowledged Clear history command', () => [...confirmation.querySelectorAll('button:not(:disabled)')]
        .find(button => button.textContent.trim() === 'Clear saved browsing history'))
      confirmClear.click()
      await until('cleared Browser visit history', async () => (await history.list()).length === 0)
      finish('ok')
      return
    }
    if (cookiePhase === 'read') {
      const persisted = new URL(first)
      persisted.searchParams.set('cookie', 'read')
      await enter(persisted.href)
      await active(persisted.href, 'Hydra fixture cookie persisted')
      finish('ok')
      return
    }
    const addressWithoutScheme = new URL(first)
    await enter(addressWithoutScheme.host + addressWithoutScheme.pathname)
    await active(first, 'Hydra fixture first')
    const firstTab = (await snapshot()).active
    await enter(second)
    await active(second, 'Hydra fixture second')
    await click('Browser back')
    await active(first, 'Hydra fixture first')
    await click('Browser forward')
    await active(second, 'Hydra fixture second')
    await click('New browser tab')
    await until('new browser tab', async () => {
      const state = await snapshot()
      return state.tabs.length === 2 && state.active !== firstTab
    })
    await enter(first)
    await active(first, 'Hydra fixture first')
    ;(await until('first tab with history', () => tab('Hydra fixture second'))).click()
    await active(second, 'Hydra fixture second')

    const viewport = document.querySelector('[aria-label="Browser page"]')
    await until('native viewport placement', async () => {
      const { placement } = await snapshot()
      const rect = viewport?.getBoundingClientRect()
      return placement && rect && placement.width > 0 && placement.height > 0
        && Math.abs(placement.x - rect.x) <= 2 && Math.abs(placement.y - rect.y) <= 2
        && Math.abs(placement.width - rect.width) <= 2 && Math.abs(placement.height - rect.height) <= 2
    })
    const overlay = document.createElement('div')
    overlay.setAttribute('role', 'dialog')
    overlay.setAttribute('aria-modal', 'true')
    document.body.append(overlay)
    await until('child hidden for shell dialog', async () => (await snapshot()).placement === null)
    overlay.remove()
    await until('child visible again', async () => (await snapshot()).placement)

    await enter(owner.origin)
    await until('typed Host address rejected', () => [...document.querySelectorAll('[role="alert"]')]
      .some(node => node.textContent.includes('address cannot be opened')))
    const probe = new URL(first)
    probe.searchParams.set('attemptHostPort', owner.port)
    if (cookiePhase === 'write') {
      probe.searchParams.set('resource', '1')
      await enter(probe.href)
      await active(probe.href, 'Hydra fixture resource')
      await until('website request to Host rejected', async () =>
        (await snapshot()).tabs.find(entry => entry.id === firstTab)?.blockedHostRequest)
      probe.searchParams.delete('resource')
    }
    await enter(probe.href)
    await until('website-initiated Host navigation rejected', async () => {
      const state = await snapshot()
      const page = state.tabs.find(entry => entry.id === firstTab)
      return page?.blockedHost && page?.url === probe.href && page.title === 'Hydra fixture probe'
    })
    await click('Close browser tab Hydra fixture first')
    if ((await snapshot()).tabs.length !== 1) throw new Error('the closed Browser tab survived')

    const channel = new BroadcastChannel('hydra-browser-smoke-popout')
    try {
      let popout
      channel.addEventListener('message', event => { popout = event.data }, { once: true })
      await window.hydraOpenSessionWindow(await createSession())
      await until('pop-out Browser tab', () => popout)
      if (!popout.tab || popout.tab === firstTab) throw new Error(popout.error ?? 'the pop-out reused a main-window tab')
    } finally {
      channel.close()
    }
    if (cookiePhase === 'write') {
      const persisted = new URL(first)
      persisted.searchParams.set('cookie', 'write')
      await enter(persisted.href)
      await active(persisted.href, 'Hydra fixture first')
    }
    finish('ok')
  } catch (error) {
    finish('error', String(error.message ?? error))
  }
})
