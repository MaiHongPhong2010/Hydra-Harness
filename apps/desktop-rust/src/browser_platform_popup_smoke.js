// Private loopback controls for the hidden popup fixture.
((fixture, api, personal) => {
  const site = async (path, body) => {
    const response = await fetch(new URL('popup/' + path, fixture), body === undefined ? undefined
      : { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })
    if (!response.ok) throw new Error('Popup fixture ' + path + ' rejected its native proof')
    return response.json()
  }
  const until = async (label, read) => {
    for (let count = 0; count < 120; count++) {
      if (await read()) return
      await new Promise(resolve => setTimeout(resolve, 25))
    }
    throw new Error('Popup fixture ' + label + ' did not become ready')
  }
  const state = () => api.request({ kind: 'state' })
  let selected = false
  const rendered = new Set()
  return {
    async tick() {
      const stage = await site('stage')
      if (stage.selectPersonal && !selected) {
        await api.request({ kind: 'select', tab: personal })
        await until('personal selection', async () => {
          const snapshot = await state()
          const title = snapshot.tabs.find(tab => tab.id === personal)?.title
          const button = [...document.querySelectorAll('[aria-label="Browser tabs"] button[aria-pressed]')]
            .find(button => button.title === title)
          return snapshot.active === personal && button?.getAttribute('aria-pressed') === 'true'
        })
        await site('selected', { source: stage.source, personal, active: personal, renderedSelected: personal })
        selected = true
      }
      if (stage.child && !rendered.has(stage.child)) {
        const snapshot = await state()
        const child = snapshot.tabs.find(tab => tab.id === stage.child)
        const button = child && [...document.querySelectorAll('[aria-label="Browser tabs"] button[aria-pressed]')]
          .find(button => button.title === 'Agent · ' + child.title)
        if (snapshot.active === personal && button?.getAttribute('aria-pressed') === 'false') {
          await site('rendered', { child: stage.child, personalSelected: true, childRenderedUnselected: true })
          rendered.add(stage.child)
        }
      }
    },
    async prepareTakeover() {
      const { source } = await site('stage')
      if ((await state()).active !== personal) throw new Error('Agent popup displaced personal selection')
      await api.request({ kind: 'select', tab: source })
    },
    async manual(source) {
      const { child } = await api.request({ kind: 'smokePopup', tab: source })
      await until('settled user popup', async () => {
        const page = (await state()).tabs.find(tab => tab.id === child)
        return page?.url === new URL('popup-user-child', fixture).href && !page.loading && page.title === 'Isolated popup'
      })
      const before = await state()
      const childBefore = before.tabs.find(tab => tab.id === child)
      if (!childBefore?.agent || !childBefore.agentPaused || before.active !== child
        || !before.tabs.find(tab => tab.id === source)?.agentPaused) throw new Error('User popup did not retain paused isolated ownership')
      await api.request({ kind: 'agentPaused', tab: child, paused: false })
      await api.request({ kind: 'select', tab: source })
      const after = await state()
      await site('manual-proof', { source, child, states: {
        childInitiallyPaused: childBefore.agentPaused, sourceInitiallyPaused: before.tabs.find(tab => tab.id === source).agentPaused,
        childExplicitlyReturned: !after.tabs.find(tab => tab.id === child).agentPaused,
        sourceStillPaused: after.tabs.find(tab => tab.id === source).agentPaused, sourceSelected: after.active === source,
      } })
    },
    async finish() {
      await api.request({ kind: 'navigate', tab: personal, url: new URL('history-personal?popup-check=1', fixture).href })
      await until('unchanged personal cookie', async () => (await site('stage')).personalChecked)
    },
  }
})
