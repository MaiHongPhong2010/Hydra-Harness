/** Assemble browser plugins with the built CLI, then publish a Rust-only package. */
import { spawn } from 'node:child_process'
import fs from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, dirname, join, resolve, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { packageNative } from './package-native.mjs'

const CLI = fileURLToPath(new URL('../cli/lib/bin.js', import.meta.url))
const STAGE = fileURLToPath(new URL('./stage-rust-host-web.mjs', import.meta.url))
const FORMATTER = fileURLToPath(new URL('./build-rust-host-web-formatter.mjs', import.meta.url))
const PREFIX = 'hydra-native-build-'
const BOOTSTRAP = `
import { pathToFileURL } from 'node:url';
const cli = process.argv[1];
process.stdin.once('end', () => {
  if (!process.listenerCount('SIGTERM')) process.exit(0);
  process.emit('SIGTERM');
});
process.stdin.resume();
await import(pathToFileURL(cli).href);
`

function child(args, cwd, env) {
  const process = spawn(globalThis.process.execPath, args, {
    cwd, env, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'],
  })
  const state = { process, exited: false, error: undefined, closed: undefined }
  process.once('error', error => { state.error = error })
  process.stdin.on('error', error => {
    // EPIPE means the child closed its shutdown pipe before the parent ended it.
    if (error.code === 'EPIPE') return
    state.error = error
    process.kill('SIGKILL')
  })
  process.stderr.resume()
  state.closed = new Promise(resolve => process.once('close', (code, signal) => {
    state.exited = true
    resolve({ code, signal })
  }))
  return state
}

async function until(promise, signal) {
  let abort
  const aborted = new Promise((_, reject) => {
    abort = () => reject(signal.reason)
    if (signal.aborted) abort()
    else signal.addEventListener('abort', abort, { once: true })
  })
  try { return await Promise.race([promise, aborted]) }
  finally { signal.removeEventListener('abort', abort) }
}

async function ready(host, signal) {
  let pending = ''
  let onData
  const address = new Promise(resolve => {
    onData = data => {
      pending += data.toString()
      let newline
      while ((newline = pending.indexOf('\n')) !== -1) {
        const line = pending.slice(0, newline).replace(/\r$/, '')
        pending = pending.slice(newline + 1)
        const match = /^hydra web: http:\/\/127\.0\.0\.1:([0-9]+)$/.exec(line)
        if (match && Number(match[1]) > 0 && Number(match[1]) <= 65535) resolve(`http://127.0.0.1:${Number(match[1])}`)
      }
      if (pending.length > 65_536) pending = ''
    }
    host.process.stdout.on('data', onData)
  })
  try {
    return await until(Promise.race([address, host.closed.then(({ code }) => {
      throw new Error(`build Host exited before readiness (${code ?? host.error?.code ?? 'signal'})`)
    })]), signal)
  } finally {
    host.process.stdout.removeListener('data', onData)
    host.process.stdout.resume()
  }
}

async function stop(host, graceful) {
  if (!host) return
  if (host.exited) return host.closed
  if (graceful) host.process.stdin.end()
  else host.process.kill('SIGKILL')
  try {
    return await until(host.closed, AbortSignal.timeout(graceful ? 7_000 : 2_000))
  } catch (error) {
    if (!host.exited) {
      host.process.kill('SIGKILL')
      await until(host.closed, AbortSignal.timeout(2_000))
    }
    throw error
  }
}

async function plain(path, directory = false) {
  const stat = await fs.lstat(path)
  if (stat.isSymbolicLink() || (directory ? !stat.isDirectory() : !stat.isFile())) {
    throw new Error(`expected an unlinked ${directory ? 'directory' : 'file'}: ${path}`)
  }
}

function isolatedEnvironment(root) {
  const env = {}
  for (const [name, value] of Object.entries(process.env)) {
    if (/^(path|systemroot|windir|comspec|pathext|lang|lc_all|tz)$/i.test(name)) env[name] = value
  }
  return Object.assign(env, {
    HOME: join(root, 'home'), USERPROFILE: join(root, 'home'),
    APPDATA: join(root, 'home', 'roaming'), LOCALAPPDATA: join(root, 'home', 'local'),
    XDG_CONFIG_HOME: join(root, 'home', 'config'), XDG_DATA_HOME: join(root, 'home', 'data'),
    HYDRA_HOME: join(root, 'hydra'), HYDRA_AGENTS_HOME: join(root, 'agents'), AGENTS_HOME: join(root, 'agents'),
    HYDRA_TELEMETRY_DISABLED: '1', CI: '1',
    HYDRA_STAGE_NATIVE_WEB: '1',
    TEMP: join(root, 'tmp'), TMP: join(root, 'tmp'), TMPDIR: join(root, 'tmp'),
  })
}

/**
 * Assemble with an isolated build-time Node Host and publish after it exits.
 * @param {object} options - Explicit built artifacts and an absent output directory.
 * @param {string} options.desktop - Built canonical Rust desktop executable.
 * @param {string} options.host - Built canonical Rust Host executable.
 * @param {string} options.frontend - Matching normal Web frontend dist directory.
 * @param {string} options.output - Absent package destination with an existing parent.
 * @param {string} [options.cliEntry] - Built CLI entry; defaults to apps/cli/lib/bin.js.
 * @param {AbortSignal} [options.signal] - Cancellation; defaults to a 90-second assembly deadline.
 * @returns {Promise<{output: string, clientBundles: number}>} Published native package.
 */
export async function buildNativePackage({ desktop, host, frontend, output, cliEntry = CLI, signal = AbortSignal.timeout(90_000) }) {
  signal = AbortSignal.any([signal, AbortSignal.timeout(90_000)])
  const binary = resolve(desktop)
  const hostBinary = resolve(host)
  const dist = resolve(frontend)
  const cli = resolve(cliEntry)
  const destination = resolve(output)
  signal.throwIfAborted()
  await plain(cli)
  await plain(binary)
  await plain(hostBinary)
  await plain(dist, true)
  await plain(join(dist, 'index.html'))
  await fs.realpath(dirname(destination))
  try {
    await fs.lstat(destination)
    throw new Error('the package output directory already exists')
  } catch (error) { if (error.code !== 'ENOENT') throw error }
  const temporary = await fs.realpath(tmpdir())
  const root = await fs.mkdtemp(join(temporary, PREFIX))
  let assembly
  let staging
  try {
    const env = isolatedEnvironment(root)
    const cwd = join(root, 'workspace')
    await Promise.all([...new Set([cwd, ...Object.values(env).filter(path => path.startsWith(`${root}${sep}`))])]
      .map(path => fs.mkdir(path, { recursive: true })))
    staging = child([FORMATTER, '--check'], cwd, env)
    staging.process.stdout.resume()
    const checked = await until(staging.closed, signal)
    if (staging.error || checked.code !== 0) throw new Error('Native Web formatter check failed; regenerate it with build-rust-host-web-formatter.mjs')
    assembly = child(['--input-type=module', '--eval', BOOTSTRAP, '--', cli,
      'web', '--no-open', '--host', '127.0.0.1', '--port', '0'], cwd, env)
    const origin = await ready(assembly, signal)
    const assembled = join(root, 'web-dist')
    staging = child([STAGE, origin, dist, assembled], cwd, env)
    staging.process.stdout.resume()
    const result = await until(staging.closed, signal)
    if (staging.error || result.code !== 0) throw new Error(`Web staging failed (${staging.error?.code ?? result.code ?? 'signal'})`)
    const stopped = await stop(assembly, true)
    if (assembly.error || stopped.code !== 0) throw new Error(`build Host did not shut down successfully (${assembly.error?.code ?? stopped.code ?? 'signal'})`)
    signal.throwIfAborted()
    return await packageNative(binary, hostBinary, assembled, destination)
  } finally {
    try { await stop(staging, false) }
    finally {
      try { await stop(assembly, true) }
      finally {
        if (dirname(root) !== temporary || !basename(root).startsWith(PREFIX)
          || await fs.realpath(root) !== root || (await fs.lstat(root)).isSymbolicLink()) {
          throw new Error('owned native build directory changed')
        }
        await fs.rm(root, { recursive: true })
      }
    }
  }
}

if (import.meta.main) {
  const [desktop, host, frontend, output, cliEntry, ...extra] = process.argv.slice(2)
  if (!desktop || !host || !frontend || !output || extra.length) {
    throw new Error('usage: node build-native-package.mjs <desktop> <host> <frontend-dist> <output> [built-cli-entry]')
  }
  const result = await buildNativePackage({ desktop, host, frontend, output, cliEntry })
  console.log(`Built native package with ${result.clientBundles} browser client bundles at ${result.output}`)
}
