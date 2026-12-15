(async () => {
  const mark = (value, pid) => {
    const url = new URL(location.href)
    url.searchParams.set('general-popout', value)
    if (pid !== undefined) url.searchParams.set('terminal-pid', String(pid))
    location.replace(url)
  }
  const until = async (label, probe) => {
    for (let attempt = 0; attempt < 150; attempt++) {
      const value = await probe()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  try {
    const { preferences } = await window.hydraNativeSettings.status()
    if (preferences.terminalShell !== '/bin/bash') throw new Error('popout has different native settings')
    if (window.hydraFiles === undefined) throw new Error('popout has no Files bridge')
    await until('persisted dark appearance in the popout', () => document.documentElement.style.colorScheme === 'dark'
      && document.body.hasAttribute('data-ds-dark-theme'))
    const terminal = window.hydraTerminal
    if ((await terminal.list()).length !== 0) throw new Error('main-window terminals are visible in the popout')
    await until('chat tab in Full view', () => document.querySelector('[data-full-view="true"] [role="tab"][aria-selected="true"]'))
    const toggle = await until('popout bottom terminal control', () => document.querySelector('button[aria-label="Toggle bottom terminal"]'))
    const id = 'bottom-1-1'
    let output = ''
    let repaint = false
    requestAnimationFrame(() => { repaint = true })
    const unsubscribe = terminal.onEvent(id, event => { if (event.type === 'data') output += event.data })
    toggle.click()
    const process = await until('popout PTY started', async () => {
      const pane = document.querySelector('section[aria-label="Terminal"]')
      const error = pane?.querySelector('[role="alert"]')?.textContent
      if (error) throw new Error(error)
      return (await terminal.list()).find(item => item.id === id && item.shell === 'bash')
    }).catch(async error => {
      const running = await terminal.list()
      throw new Error(String(error.message ?? error) + ' (visibility: ' + document.visibilityState
        + ', animation frame: ' + repaint + ', processes: ' + JSON.stringify(running) + ')')
    })
    terminal.write(id, 'printf "HYDRA_POPOUT_WD:%s\\n" "$PWD"\r')
    await until('popout workspace in PTY output', () => /HYDRA_POPOUT_WD:[^\r\n]+\/popout workspace\r\n/.test(output))
    if (output.includes('HYDRA_MAIN_ONLY')) throw new Error('main-window output appeared in the popout')
    unsubscribe()
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'p', code: 'KeyP', ctrlKey: true, cancelable: true }))
    await until('popout Files workspace', () =>
      document.querySelector('[data-files-root]')?.getAttribute('data-files-root').endsWith('/popout workspace'))
    const file = await until('popout file row', () => [...document.querySelectorAll('[aria-label="Workspace files"] button')]
      .find(button => button.textContent.trim() === 'popout file.txt'))
    file.click()
    const editor = await until('popout editor', () => document.querySelector('textarea[aria-label="Editor for popout file.txt"]'))
    if (!['Popout workspace file.\n', 'Saved in the popout.\n'].includes(editor.value)) {
      const tab = document.querySelector('[aria-label="File editor"] [role="tab"][aria-selected="true"]')
      throw new Error('popout opened unexpected content ' + JSON.stringify(editor.value) + ' from ' + tab?.title)
    }
    if (editor.value === 'Popout workspace file.\n') {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(editor, 'Saved in the popout.\n')
      editor.dispatchEvent(new Event('input', { bubbles: true }))
      const save = await until('popout Save button', () => document.querySelector('[aria-label="File editor"] button[aria-label="Save"]:not(:disabled)'))
      save.click()
      await until('popout file saved', () => !document.querySelector('[aria-label="File editor"] [title="Unsaved changes"]'))
    }
    mark('ready', process.pid)
  } catch (error) {
    mark(String(error.message ?? error))
  }
})()
