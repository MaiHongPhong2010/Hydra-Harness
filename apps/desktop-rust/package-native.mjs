/** Build a portable Rust desktop/Host directory from assembled browser assets. */
import { createHash } from 'node:crypto'
import { constants, createReadStream } from 'node:fs'
import fs from 'node:fs/promises'
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path'
import { fileURLToPath } from 'node:url'

const DESCRIPTOR = 'hydra-native.json'
const STAGING_PREFIX = '.hydra-native-'
const MAX_INDEX_BYTES = 4 * 1024 * 1024
const SURFACES = 'native-surfaces.json'
const PICKERS = { native: '@hydraharness/harness-client-ui-directory-picker-native', browse: '@hydraharness/harness-client-ui-directory-picker-browse' }
const LICENSES = [
  ['native-web-formatter.txt', fileURLToPath(new URL('./src/rust_host_web_formatter.licenses.txt', import.meta.url))],
  ['native-image-codecs.txt', fileURLToPath(new URL('./licenses/native-image-codecs.txt', import.meta.url))],
  ['native-web-auth.txt', fileURLToPath(new URL('./licenses/native-web-auth.txt', import.meta.url))],
]
const PRIVATE_NAMES = new Set([
  '.git', '.hydra', '.hydra-rust-chat', '.credentials.yaml', '.credentials.yml',
  '.credentials.json', 'settings.yaml', 'settings.yml', 'native-plugin-bundles.json',
  'sessions', 'storages', 'memories', 'memories.json', 'agents.md', 'agents.local.md',
  'claude.md', 'claude.local.md', 'node_modules', 'node', 'node.exe', 'nodejs',
])

function within(parent, child) {
  const path = relative(parent, child)
  return path === '' || (!isAbsolute(path) && path !== '..' && !path.startsWith(`..${sep}`))
}

function portableName(name) {
  return name.length > 0 && name !== '.' && name !== '..' && !/[\\:<>\u0000-\u001f\u007f"|?*]/u.test(name)
    && !/[. ]$/u.test(name)
}

async function absent(path) {
  try { await fs.lstat(path); return false }
  catch (error) { if (error.code === 'ENOENT') return true; throw error }
}

async function regular(path) {
  const stat = await fs.lstat(path)
  if (!stat.isFile() || stat.isSymbolicLink()) throw new Error(`expected an unlinked regular file: ${path}`)
  return stat
}

function unchanged(before, after) {
  return before.dev === after.dev && before.ino === after.ino && before.size === after.size
    && before.mtimeMs === after.mtimeMs && before.ctimeMs === after.ctimeMs
}

async function copyChecked(source, target, before) {
  const current = await regular(source)
  if (!unchanged(before, current)) throw new Error(`package input changed: ${source}`)
  await fs.copyFile(source, target, constants.COPYFILE_EXCL)
  await fs.chmod(target, before.mode & 0o777)
  if (!unchanged(before, await regular(source))) throw new Error(`package input changed: ${source}`)
}

async function filesUnder(root) {
  const rootStat = await fs.lstat(root)
  if (!rootStat.isDirectory() || rootStat.isSymbolicLink()) throw new Error('expected an unlinked frontend directory')
  const files = new Map()
  async function walk(directory, parts) {
    for (const name of (await fs.readdir(directory)).sort()) {
      const lower = name.toLowerCase()
      if (!portableName(name) || PRIVATE_NAMES.has(lower) || lower === '.env'
        || lower.startsWith('.env.') || lower.endsWith('.node')) {
        throw new Error(`frontend contains a private or Node runtime payload: ${[...parts, name].join('/')}`)
      }
      const path = join(directory, name)
      const stat = await fs.lstat(path)
      if (stat.isSymbolicLink()) throw new Error(`frontend contains a linked entry: ${path}`)
      if (stat.isDirectory()) await walk(path, [...parts, name])
      else if (stat.isFile()) files.set([...parts, name].join('/'), { path, stat })
      else throw new Error(`frontend contains a non-regular entry: ${path}`)
    }
  }
  await walk(root, [])
  return files
}

function localAsset(url) {
  const path = decodeURIComponent(url)
  const parts = path.slice(1).split('/')
  if (!path.startsWith('/assets/') || !parts.every(portableName)) throw new Error(`invalid shell asset path: ${url}`)
  return parts.join('/')
}

async function sha1(path) {
  const hash = createHash('sha1')
  for await (const chunk of createReadStream(path)) hash.update(chunk)
  return hash.digest('hex').slice(0, 12)
}

function exactKeys(value, keys) {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key))
}

async function surfaceBundles(files, graph, ids) {
  const mounted = graph.entries.filter(entry => Object.values(PICKERS).includes(entry.id))
  const file = files.get(SURFACES)
  if (mounted.length > 1) throw new Error('the Web boot graph mounts both directory-picker surfaces')
  if (!mounted.length) {
    if (file) throw new Error('native surface metadata has no mounted directory-picker entry')
    return
  }
  if (!file || !file.stat.size || file.stat.size > 16 * 1024) throw new Error('expected bounded native directory-picker surface metadata')
  const metadata = JSON.parse(await fs.readFile(file.path, 'utf8'))
  if (!exactKeys(metadata, ['formatVersion', 'directoryPicker']) || metadata.formatVersion !== 1
    || !exactKeys(metadata.directoryPicker, ['native', 'browse'])) {
    throw new Error('invalid native directory-picker surface metadata')
  }
  for (const [kind, id] of Object.entries(PICKERS)) {
    const entry = metadata.directoryPicker[kind]
    if (!exactKeys(entry, ['id', 'rev', 'url']) || entry.id !== id || typeof entry.rev !== 'string' || !/^[a-f0-9]{12}$/.test(entry.rev)
      || entry.url !== `/plugins/${id}/client.js?rev=${entry.rev}`) {
      throw new Error('invalid native directory-picker surface entry')
    }
    const bundle = files.get(`plugins/${id}/client.js`)
    if (!bundle) throw new Error(`missing or changed native directory-picker client bundle: ${id}`)
    if (!bundle.stat.size || bundle.stat.size > 16 * 1024 * 1024) throw new Error(`expected a nonempty native directory-picker client bundle of at most 16 MiB: ${id}`)
    if (await sha1(bundle.path) !== entry.rev) throw new Error(`missing or changed native directory-picker client bundle: ${id}`)
    if (id === mounted[0].id && (entry.rev !== mounted[0].rev || entry.url !== mounted[0].url)) {
      throw new Error('native directory-picker metadata differs from its mounted boot entry')
    }
    ids.add(id)
  }
}

async function frontend(root) {
  const files = await filesUnder(root)
  const index = files.get('index.html')
  if (!index || index.stat.size === 0 || index.stat.size > MAX_INDEX_BYTES) throw new Error('expected a bounded assembled frontend index.html')
  const html = await fs.readFile(index.path, 'utf8')
  const assets = [...html.matchAll(/\b(?:src|href)="(\/assets\/[^"?#]+)"/g)].map(([, path]) => localAsset(path))
  if (assets.length === 0 || assets.some(path => !files.has(path))) throw new Error('assembled frontend has missing shell assets')
  const manifests = [...html.matchAll(/<script>globalThis\["__HYDRA_BOOT__"\] = (.*?)<\/script>/gs)]
  if (manifests.length !== 1) throw new Error('expected one assembled Web boot manifest')
  const graph = JSON.parse(manifests[0][1])
  if (!Array.isArray(graph?.entries) || graph.entries.length === 0) throw new Error('assembled Web boot graph is empty')
  const ids = new Set()
  for (const entry of graph.entries) {
    const { id, rev, url } = entry ?? {}
    if (typeof id !== 'string' || !/^@[a-z0-9_-]+\/[a-z0-9_-]+$/.test(id)
      || typeof rev !== 'string' || !/^[a-f0-9]{12}$/.test(rev)
      || url !== `/plugins/${id}/client.js?rev=${rev}` || ids.has(id)) {
      throw new Error('invalid or duplicate Web client bundle entry')
    }
    ids.add(id)
    const bundle = files.get(`plugins/${id}/client.js`)
    if (!bundle || await sha1(bundle.path) !== rev) throw new Error(`missing or changed Web client bundle: ${id}`)
  }
  await surfaceBundles(files, graph, ids)
  return { files, bundles: ids.size }
}

async function removeStaging(parent, staging) {
  if (dirname(staging) !== parent || !basename(staging).startsWith(STAGING_PREFIX)) throw new Error('invalid owned staging path')
  const stat = await fs.lstat(staging).catch(error => { if (error.code !== 'ENOENT') throw error })
  if (!stat) return
  if (stat.isSymbolicLink()) { await fs.unlink(staging); return }
  if (!stat.isDirectory() || await fs.realpath(staging) !== staging) throw new Error('owned staging directory changed')
  await fs.rm(staging, { recursive: true })
}

/**
 * Copy Rust binaries, validated browser assets and notices for embedded components.
 * @param {string} desktopPath - Built hydra-desktop-rust executable.
 * @param {string} hostPath - Built hydra-host-rust executable for the same platform.
 * @param {string} frontendPath - Assembled output of stage-rust-host-web.mjs.
 * @param {string} outputPath - Absent destination whose parent already exists.
 * @returns {Promise<{output: string, clientBundles: number}>} Published directory and client-bundle count.
 */
export async function packageNative(desktopPath, hostPath, frontendPath, outputPath) {
  const desktopInput = resolve(desktopPath)
  const hostInput = resolve(hostPath)
  const frontendInput = resolve(frontendPath)
  const desktopName = basename(desktopInput)
  const suffix = desktopName === 'hydra-desktop-rust.exe' ? '.exe' : ''
  if (desktopName !== `hydra-desktop-rust${suffix}` || basename(hostInput) !== `hydra-host-rust${suffix}`) {
    throw new Error('expected matching canonical Rust desktop and Host executable names')
  }
  const desktopStat = await regular(desktopInput)
  const hostStat = await regular(hostInput)
  if (!desktopStat.size || !hostStat.size || (desktopStat.dev === hostStat.dev && desktopStat.ino === hostStat.ino)
    || (!suffix && (!(desktopStat.mode & 0o111) || !(hostStat.mode & 0o111)))) {
    throw new Error('expected two distinct nonempty built executables')
  }
  const assets = await frontend(frontendInput)
  const licenses = await Promise.all(LICENSES.map(async ([name, path]) => {
    const stat = await regular(path)
    if (!stat.size || stat.size > 1024 * 1024) throw new Error(`expected a bounded native license notice: ${name}`)
    return { name, path, stat, real: await fs.realpath(path) }
  }))
  const desktop = await fs.realpath(desktopInput)
  const host = await fs.realpath(hostInput)
  const source = await fs.realpath(frontendInput)
  const outputInput = resolve(outputPath)
  const parent = await fs.realpath(dirname(outputInput))
  const output = join(parent, basename(outputInput))
  if ([desktop, host, source, ...licenses.map(license => license.real)].some(input => within(input, output) || within(output, input))) {
    throw new Error('package destination and inputs must not contain one another')
  }
  if (!await absent(output)) throw new Error('the package output directory already exists')
  const lockPath = join(parent, `.${basename(output)}.hydra-native-lock`)
  const lock = await fs.open(lockPath, 'wx', 0o600)
  let staging
  try {
    if (!await absent(output)) throw new Error('the package output directory already exists')
    staging = await fs.mkdtemp(join(parent, STAGING_PREFIX))
    await copyChecked(desktopInput, join(staging, desktopName), desktopStat)
    await copyChecked(hostInput, join(staging, basename(hostInput)), hostStat)
    await fs.mkdir(join(staging, 'licenses'))
    for (const { name, path, stat } of licenses) await copyChecked(path, join(staging, 'licenses', name), stat)
    const web = join(staging, 'web-dist')
    await fs.mkdir(web)
    for (const [name, file] of assets.files) {
      const target = join(web, ...name.split('/'))
      await fs.mkdir(dirname(target), { recursive: true })
      await copyChecked(file.path, target, file.stat)
    }
    await frontend(web)
    const descriptor = { formatVersion: 1, desktop: desktopName, host: basename(hostInput), frontend: 'web-dist' }
    await fs.writeFile(join(staging, DESCRIPTOR), `${JSON.stringify(descriptor, null, 2)}\n`, { flag: 'wx' })
    if (!await absent(output)) throw new Error('the package output directory appeared during packaging')
    await fs.rename(staging, output)
    staging = undefined
    return { output, clientBundles: assets.bundles }
  } finally {
    try {
      if (staging) await removeStaging(parent, staging)
    } finally {
      try { await lock.close() }
      finally { await fs.unlink(lockPath) }
    }
  }
}

if (import.meta.main) {
  const [desktop, host, web, output, ...extra] = process.argv.slice(2)
  if (!desktop || !host || !web || !output || extra.length) {
    throw new Error('usage: node package-native.mjs <desktop-executable> <host-executable> <staged-frontend> <output-directory>')
  }
  const packaged = await packageNative(desktop, host, web, output)
  console.log(`Packaged native desktop, Host and ${packaged.clientBundles} browser client bundles at ${packaged.output}`)
}
