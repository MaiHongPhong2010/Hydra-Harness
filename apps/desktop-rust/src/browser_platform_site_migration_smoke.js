(async (fixture) => {
  const marker = 'browser-platform-smoke'
  const finish = (outcome, detail = '') => location.replace('/?' + new URLSearchParams({ [marker]: outcome, detail }))
  const until = async (label, check) => {
    for (let attempt = 0; attempt < 160; attempt++) {
      if (await check()) return
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  try {
    const base = new URL(fixture)
    if (base.protocol !== 'http:' || base.hostname !== '127.0.0.1' || base.pathname !== '/') {
      throw new Error('Expected the private IPv4 loopback fixture')
    }
    const read = await fetch(new URL('/fixture/config', base))
    if (!read.ok) throw new Error('Fixture configuration failed')
    const { stage, origin } = await read.json()
    if (!['import', 'edit', 'removed'].includes(stage) || origin !== base.origin) throw new Error('Invalid migration stage')
    const api = window.hydraBrowser
    if (!api?.basicNavigation || !api.siteSettings) throw new Error('Native Browser Site settings bridge is missing')
    const rows = await api.siteSettings.list()
    if (stage === 'removed') {
      if (rows.length !== 0) throw new Error('A removed native rule was restored from Electron')
    } else {
      const row = rows.find(row => row.origin === origin)
      if (rows.length !== 1 || row?.access !== (stage === 'import' ? 'block' : 'allow')
        || row.media !== 'block' || row.location !== 'block' || row.notifications !== 'block') {
        throw new Error('The imported rule or persisted native edit is incorrect')
      }
    }
    const created = await api.request({ kind: 'new' })
    const tab = created.active
    if (!Number.isSafeInteger(tab)) throw new Error('Native Browser tab was not created')
    const check = async (name) => {
      const response = await fetch(new URL('/fixture/check', base), {
        method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ stage, name }),
      })
      if (!response.ok) throw new Error('Fixture request check failed: ' + name)
    }
    const navigate = async (name, blocked) => {
      const target = new URL('/site-page?case=' + name, base).href
      let rejected = false
      try { await api.request({ kind: 'navigate', tab, url: target }) } catch { rejected = true }
      if (rejected !== blocked) throw new Error('Unexpected native navigation decision: ' + name)
      if (blocked) await new Promise(resolve => setTimeout(resolve, 250))
      else await until('native page ' + name, async () => {
        const state = await api.request({ kind: 'state' })
        return state.tabs.some(page => page.id === tab && page.url === target
          && page.title === 'Site migration ' + name && !page.loading)
      })
      await check(name)
    }
    const rule = access => ({ origin, access, media: 'block', location: 'block', notifications: 'block' })
    if (stage === 'import') {
      await navigate('import-blocked', true)
      await api.siteSettings.save(rule('allow'))
      await navigate('edited-allowed', false)
    } else if (stage === 'edit') {
      await navigate('edited-persisted', false)
      await api.siteSettings.save(rule('block'))
      await navigate('reblocked', true)
      await api.siteSettings.remove(origin)
      if ((await api.siteSettings.list()).length !== 0) throw new Error('Native site removal failed')
      await navigate('removed-allowed', false)
    } else {
      await navigate('removal-persisted', false)
    }
    await api.request({ kind: 'close', tab })
    await check('complete')
    finish('ok')
  } catch (error) {
    finish('error', String(error.message ?? error))
  }
})
