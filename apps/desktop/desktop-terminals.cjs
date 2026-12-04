'use strict'

const { spawn } = require('node:child_process')
const { existsSync } = require('node:fs')
const { stat } = require('node:fs/promises')
const { basename, join } = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
const nodePty = require('node-pty')

/** Node PTY ownership and workspace validation for a native Desktop window. */
function createDesktopTerminals({ registeredWorkspaceRoot, confinedPath, terminalShell, sendTerminalEvent }) {
  const terminals = new Map()
  const terminalTails = new Map()

  function terminalSize(value) {
    if (typeof value !== 'object' || value === null) return undefined
    const cols = Number(value.cols)
    const rows = Number(value.rows)
    if (!Number.isInteger(cols) || cols < 2 || cols > 500) return undefined
    if (!Number.isInteger(rows) || rows < 1 || rows > 200) return undefined
    return { cols, rows }
  }

  function terminalKey(event, value) {
    const id = terminalId(value)
    return id === undefined ? undefined : `${event.sender.id}:${id}`
  }

  function terminalId(value) {
    if (value === 'bottom' || value === 'right') return value
    if (typeof value !== 'string') return undefined
    const match = /^(?:right|bottom|term)(?:-[1-9]\d{0,15})+$/.exec(value)
    if (match === null) return undefined
    const parts = value.split('-').slice(1)
    return parts.every(part => Number.isSafeInteger(Number(part))) ? value : undefined
  }

  /** Serialize each PTY's start and stop so closing during startup cannot orphan its process. */
  async function queueTerminal(id, operation) {
    const previous = terminalTails.get(id) ?? Promise.resolve()
    const current = previous.catch(() => {}).then(operation)
    terminalTails.set(id, current)
    try {
      return await current
    } finally {
      if (terminalTails.get(id) === current) terminalTails.delete(id)
    }
  }

  function releaseTerminal(id, instance) {
    const record = terminals.get(id)
    if (record?.instance !== instance) return
    terminals.delete(id)
    for (const subscription of record.subscriptions) subscription.dispose()
  }

  async function startTerminal(id, size, workspaceId, owner, requestedCwd) {
    const current = terminals.get(id)
    if (current !== undefined) {
      if (current.workspaceId !== workspaceId) throw new Error('terminal belongs to another workspace')
      try { current.instance.resize(size.cols, size.rows) } catch {}
      return { running: true }
    }
    const root = workspaceId === undefined ? process.cwd() : await registeredWorkspaceRoot(workspaceId)
    const cwd = requestedCwd === undefined ? root : await confinedPath(root, requestedCwd)
    if (!(await stat(cwd)).isDirectory()) throw new Error('terminal directory is unavailable')
    const { scrubbedParentEnv } = await import('@hydraharness/harness-subprocess')
    const env = scrubbedParentEnv()
    let shell = env.SHELL ?? '/bin/sh'
    let shellName = shell.split('/').pop() || 'sh'
    if (process.platform === 'win32') {
      const pwsh7 = join(process.env.ProgramFiles ?? 'C:\\Program Files', 'PowerShell', '7', 'pwsh.exe')
      if (existsSync(pwsh7)) {
        shell = pwsh7
        shellName = 'pwsh.exe'
      } else {
        shell = 'powershell.exe'
        shellName = 'powershell.exe'
      }
    }
    const selectedShell = terminalShell()
    if (selectedShell !== '') { shell = selectedShell; shellName = basename(shell) }
    const args = /(?:powershell|pwsh)(?:\.exe)?$/iu.test(shellName) ? ['-NoLogo', '-NoProfile', '-NoExit']
      : process.platform === 'win32' ? [] : ['-i']
    const instance = nodePty.spawn(shell, args, {
      name: 'xterm-256color',
      cols: size.cols,
      rows: size.rows,
      cwd,
      env,
    })
    const record = { instance, subscriptions: [], output: '', shellName, workspaceId, owner }
    terminals.set(id, record)
    const data = instance.onData((value) => {
      record.output = (record.output + value).slice(-200_000)
      sendTerminalEvent(id, { type: 'data', data: value }, owner)
    })
    const exited = instance.onExit(({ exitCode }) => {
      releaseTerminal(id, instance)
      sendTerminalEvent(id, { type: 'exit', code: exitCode }, owner)
    })
    record.subscriptions = [data, exited]
    return { running: true }
  }

  async function stopTerminal(id) {
    const record = terminals.get(id)
    if (record === undefined) return
    const { instance } = record
    const exited = Promise.withResolvers()
    const wait = instance.onExit(() => { exited.resolve() })
    if (process.platform === 'win32') {
      await new Promise((resolve) => {
        const killer = spawn('taskkill.exe', ['/pid', String(instance.pid), '/t', '/f'], {
          stdio: 'ignore',
          windowsHide: true,
        })
        killer.once('error', resolve)
        killer.once('exit', resolve)
      })
    } else {
      try { instance.kill() } catch {}
    }
    try {
      await Promise.race([exited.promise, delay(2_000)])
      if (terminals.get(id)?.instance === instance) {
        instance.kill()
        await Promise.race([exited.promise, delay(2_000)])
        if (terminals.get(id)?.instance === instance) throw new Error(`Terminal ${id} did not exit`)
      }
    } finally {
      wait.dispose()
    }
  }

  return { terminalSize, terminalId, terminalKey, terminals, terminalTails, queueTerminal, startTerminal, stopTerminal }
}

module.exports = { createDesktopTerminals }
