((windows, startupAvailable, expected) => {
  // This script is entered only via --smoke-terminal-window with a temporary profile.
  let output = ''
  let queryTail = ''
  let phase = 0
  let finished = false
  const finish = ok => {
    if (finished) return
    finished = true
    location.replace(ok ? '/?terminal-smoke=ok' : '/?terminal-smoke=error')
  }
  if (!window.hydraTerminal) return finish(false)
  const api = window.hydraTerminal
  const settings = window.hydraNativeSettings
  if (!settings || (typeof settings.openStartup === 'function') !== startupAvailable) return finish(false)
  const id = 'term-9002'
  let selectedShell
  const runningProcess = async () => (await api.list()).find(process => process.id === id)
  const start = async () => {
    const { running, created } = await api.start(id, { cols: 80, rows: 24 })
    const process = await runningProcess()
    if (!running || !created || !process?.pid) throw new Error('expected a new PTY with a process ID')
    const name = process.shell.toLowerCase()
    const code = expected[phase].exitCode
    if (phase === 0) {
      const { shells, startup } = await settings.status()
      if (startup.available !== startupAvailable) throw new Error('unexpected startup settings availability')
      selectedShell = shells.find(shell => shell.label.toLowerCase() !== name &&
        (!windows || shell.label.toLowerCase() === 'cmd.exe'))
      if (!selectedShell) throw new Error('no alternate shell was discovered')
      const rejected = await settings.configure({ terminalShell: 'hydra-unavailable-shell' }).then(() => false, () => true)
      if (!rejected) throw new Error('native preferences accepted an unavailable shell')
      const accepted = await settings.configure({ terminalShell: selectedShell.value })
      if (accepted.terminalShell !== selectedShell.value) throw new Error('native preferences did not apply the selected shell')
      const original = await runningProcess()
      if (original?.pid !== process.pid || original.shell !== process.shell) {
        throw new Error('changing the preference replaced the running shell')
      }
    } else if (name !== selectedShell.label.toLowerCase()) {
      throw new Error('the restarted terminal did not use the selected shell')
    }
    // The echoed command does not contain the contiguous result string.
    const line = name === 'cmd.exe' ? 'echo __HYDRA_PTY_RE^SULT__ & exit ' + code
      : /^(?:pwsh|powershell)(?:\.exe)?$/.test(name)
        ? "Write-Output ('__HYDRA_' + 'PTY_RESULT__'); exit " + code
        : "printf '__HYDRA_%s__\\n' PTY_RESULT; exit " + code
    api.write(id, line + '\r')
  }
  const startOrFail = () => {
    void start().catch(error => {
      console.error('Hydra terminal smoke:', error)
      finish(false)
    })
  }
  api.onEvent(id, event => {
    if (event.type === 'data') {
      const queries = queryTail + event.data
      for (const _request of queries.matchAll(/\x1b\[6n/g)) api.write(id, '\x1b[1;1R')
      queryTail = queries.slice(-3)
      output = (output + event.data).slice(-4096)
      return
    }
    if (event.code !== expected[phase].exitCode || !output.includes(expected[phase].marker)) return finish(false)
    if (++phase === expected.length) return finish(true)
    output = ''
    queryTail = ''
    startOrFail()
  })
  startOrFail()
})
