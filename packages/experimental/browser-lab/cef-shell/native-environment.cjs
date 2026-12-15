'use strict'

const { spawn } = require('node:child_process')
const { homedir } = require('node:os')
const { join } = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
const { createEnvironmentLauncher, launchWslHost } = require('./environment-launcher.cjs')

const pathFields = new Set(['path', 'filePath', 'directory', 'userDataDir', 'downloadDirectory', 'cwd', 'root', 'parentPath', 'oldPath', 'newPath', 'destinationDirectory'])

/** Owns the environment and translates only file paths; an optional CEF Linux scope reaches probe and Host startup. */
async function createNativeEnvironment(post, { cefLabWslScope } = {}) {
  const home = process.env.HYDRA_HOME || join(homedir(), '.hydra')
  const desktopProfile = join(home, 'desktop-electron')
  const adapter = createEnvironmentLauncher({ storePath: join(desktopProfile, 'environment.json'), cefLabWslScope })
  const selection = await adapter.initialize()
  const browserProfile = selection.value === 'native' ? desktopProfile : join(desktopProfile, 'environments', encodeURIComponent(selection.value))
  const labBrowserProfile = join(home, 'desktop-cef-lab', encodeURIComponent(selection.value))
  let remote
  let exited
  let forwarding = Promise.resolve()
  let receiving = Promise.resolve()
  const remoteBrowserConnections = new Set()

  async function map(value, convert, key) {
    if (typeof value === 'string' && pathFields.has(key)) return convert(value)
    if (Array.isArray(value)) return Promise.all(value.map(item => map(item, convert)))
    if (typeof value === 'object' && value !== null) return Object.fromEntries(await Promise.all(Object.entries(value).map(async ([field, item]) => [field, await map(item, convert, field)])))
    return value
  }

  const toNative = value => selection.value === 'native' ? value : map(value, path => path.startsWith('/') ? adapter.nativePath(path) : path)

  const toHost = value => selection.value === 'native' ? value : map(value, path => /^(?:[a-z]:\\|\\\\)/iu.test(path) ? adapter.hostPath(path) : path)

  async function receiveBrowserLine(frame) {
    const message = JSON.parse(frame.line)
    try {
      const request = await toNative(message)
      if (request.method === 'drop' && Array.isArray(request.args?.filePaths)) {
        const filePaths = []
        for (const filePath of request.args.filePaths) filePaths.push((await toNative({ filePath })).filePath)
        request.args.filePaths = filePaths
      }
      post({ ...frame, line: JSON.stringify(request) })
    } catch (error) {
      if (!Number.isSafeInteger(message?.id) || !remoteBrowserConnections.has(frame.connectionId)) throw error
      remote.postMessage({ ...frame, line: JSON.stringify({ id: message.id, ok: false,
        error: 'The WSL Browser request could not be translated to Windows' }) })
    }
  }

  function startRemote({ patch, browserBackend, labHome, browserLab }) {
    const runtime = browserBackend === 'cef' ? { ...selection, home: labHome ?? `${selection.home}-cef-lab` } : selection
    remote = launchWslHost(runtime, spawn, line => process.stdout.write(`${line}\n`), { patch, browserBackend, browserLab, cefLabWslScope })
    remote.stderr.pipe(process.stderr, { end: false })
    const closed = Promise.withResolvers()
    remote.once('error', error => process.stderr.write(`desktop WSL Host: ${error.message}\n`))
    remote.once('close', async code => {
      remoteBrowserConnections.clear()
      if (code !== 0) {
        try { await remote.cleanupBrowserLab() }
        catch (error) { process.stderr.write(`desktop WSL Host: ${error.message}\n`) }
      }
      closed.resolve(code)
      if (!closing) process.exit(code || 1)
    })
    remote.on('message', frame => {
      receiving = receiving.then(async () => {
        if (frame?.type === 'hydra-browser-line') {
          await receiveBrowserLine(frame)
        } else if (frame?.type === 'hydra-native-request' || frame?.type === 'hydra-browser-connect' || frame?.type === 'hydra-browser-disconnect') {
          const native = await toNative(frame)
          if (frame.type === 'hydra-browser-connect' && typeof frame.connectionId === 'string') {
            remoteBrowserConnections.add(frame.connectionId)
          }
          if (frame.type === 'hydra-browser-disconnect') remoteBrowserConnections.delete(frame.connectionId)
          post(native)
        }
      }).catch(error => {
        if (frame?.type === 'hydra-native-request') remote.postMessage({ type: 'hydra-native-result', requestId: frame.requestId, error: error.message })
        else process.stderr.write(`desktop WSL bridge: ${error.message}\n`)
      })
    })
    exited = closed.promise
  }

  function forward(frame) {
    const browserReply = ['hydra-browser-line', 'hydra-browser-error', 'hydra-browser-close'].includes(frame.type)
    if (remote === undefined || (browserReply && !remoteBrowserConnections.has(frame.connectionId))) {
      return post({ type: 'desktop-native-local-forward', frame })
    }
    if (frame.type === 'hydra-browser-close') remoteBrowserConnections.delete(frame.connectionId)
    forwarding = forwarding.then(async () => {
      if (frame.type === 'hydra-browser-line') frame = { ...frame, line: JSON.stringify(await toHost(JSON.parse(frame.line))) }
      if (frame.type === 'hydra-native-result' && typeof frame.value === 'string') frame = { ...frame, value: await adapter.hostPath(frame.value) }
      remote.postMessage(frame)
    }).catch(error => {
      if (frame.type === 'hydra-native-result') remote.postMessage({ type: frame.type, requestId: frame.requestId, error: error.message })
      else process.stderr.write(`desktop WSL bridge: ${error.message}\n`)
    })
  }

  let closing = false
  async function shutdown(clean) {
    closing = true
    if (remote !== undefined) {
      remote.postMessage({ type: 'shutdown' })
      const result = await Promise.race([exited, delay(4_500, undefined, { ref: false })])
      if (result !== 0) {
        if (result === undefined) {
          remote.stdin.end()
          remote.kill()
          await Promise.race([exited, delay(2_250, undefined, { ref: false })])
        }
        throw new Error('The WSL Host did not shut down gracefully')
      }
    }
    if (clean) await adapter.cleanShutdown()
  }

  return { adapter, selection, browserProfile, labBrowserProfile, toHost, toNative, forward, startRemote, shutdown }
}

module.exports = { createNativeEnvironment }
