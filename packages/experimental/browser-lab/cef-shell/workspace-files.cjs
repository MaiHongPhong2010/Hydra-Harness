'use strict'

const { randomUUID } = require('node:crypto')
const { existsSync } = require('node:fs')
const { glob, mkdir, open, readdir, realpath, rename, rm, stat } = require('node:fs/promises')
const { basename, dirname, isAbsolute, join, relative, sep } = require('node:path')

const HOST_REQUEST_TIMEOUT_MS = 15_000
const MAX_EDITABLE_FILE_BYTES = 1_000_000

/** Workspace operations shared by the two native window launchers. */
function createWorkspaceFiles({ hostOrigin, environmentLauncher, reveal }) {
  const fileSaveTails = new Map()

  async function hostRequest(method, payload = {}) {
    const hostBaseUrl = hostOrigin()
    if (hostBaseUrl === undefined) throw new Error('Host is unavailable')
    const rpcId = randomUUID()
    const response = await fetch(new URL(`/api/${method}`, hostBaseUrl), {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId, method, payload }),
      signal: AbortSignal.timeout(HOST_REQUEST_TIMEOUT_MS),
    })
    if (!response.ok) throw new Error(`${method} failed: HTTP ${response.status}`)
    const message = await response.json()
    const result = message?.result
    if (message?.rpcId !== rpcId || typeof result?.ok !== 'boolean') {
      throw new Error(`${method} returned an invalid response`)
    }
    if (!result.ok) throw new Error(`${method} failed: ${result.error?.message ?? 'unknown error'}`)
    return result.value
  }

  async function registeredWorkspaceRoot(workspaceId) {
    if (typeof workspaceId !== 'string' || workspaceId === '') throw new Error('workspace is unavailable')
    const value = await hostRequest('workspace.list')
    if (!Array.isArray(value?.items)) throw new Error('workspace.list returned an invalid response')
    const workspace = value.items.find(item => item?.workspaceId === workspaceId)
    if (typeof workspace?.path !== 'string') throw new Error('workspace is not registered')
    const root = await realpath(await environmentLauncher.nativePath(workspace.path))
    if (!(await stat(root)).isDirectory()) throw new Error('workspace path is invalid')
    return root
  }

  async function confinedPath(root, target = root) {
    if (environmentLauncher.active().value !== 'native' && typeof target === 'string' && target.startsWith('/')) target = await environmentLauncher.nativePath(target)
    if (typeof root !== 'string' || !isAbsolute(root)
      || typeof target !== 'string' || !isAbsolute(target)) {
      throw new Error('workspace path is invalid')
    }
    const base = await realpath(root)
    if (!(await stat(base)).isDirectory()) throw new Error('workspace path is invalid')
    const candidate = await realpath(target)
    const inside = relative(base, candidate)
    if (inside === '..' || inside.startsWith(`..${sep}`) || isAbsolute(inside)) {
      throw new Error('path is outside the workspace')
    }
    return candidate
  }

  async function listFiles(root, target = root) {
    const path = await confinedPath(root, target)
    const entries = await readdir(path, { withFileTypes: true })
    return entries
      .filter(entry => !entry.isSymbolicLink())
      .map(entry => ({ name: entry.name, path: join(path, entry.name), directory: entry.isDirectory() }))
      .sort((left, right) => Number(right.directory) - Number(left.directory) || left.name.localeCompare(right.name))
  }

  async function searchFiles(root, query) {
    if (typeof query !== 'string' || query.length > 256) throw new Error('file search is invalid')
    const needle = query.trim().toLocaleLowerCase().replaceAll('\\', '/')
    if (needle === '') return []
    const base = await confinedPath(root)
    const matches = []
    // Substring search stops at 200 hits; add an index only if large workspaces need ranked results.
    for await (const entry of glob('**/*', {
      cwd: base,
      exclude: entry => entry.isSymbolicLink() || entry.name === '.git' || entry.name === 'node_modules',
      withFileTypes: true,
    })) {
      if (!entry.isFile()) continue
      const candidate = join(entry.parentPath, entry.name)
      const name = relative(base, candidate).split(sep).join('/')
      if (!name.toLocaleLowerCase().includes(needle)) continue
      let path
      try { path = await confinedPath(base, candidate) } catch { continue }
      matches.push({ name, path, directory: false })
      if (matches.length === 200) break
    }
    return matches.sort((left, right) => left.name.localeCompare(right.name))
  }

  function fileVersion(metadata) {
    return `${metadata.dev}:${metadata.ino}:${metadata.size}:${metadata.mtimeNs}:${metadata.ctimeNs}`
  }

  function normalizeNewlines(content) {
    return content.replaceAll('\r\n', '\n').replaceAll('\r', '\n')
  }

  function lineEndingOf(content) {
    let crlf = 0
    let lf = 0
    for (let index = 0; index < content.length; index += 1) {
      if (content[index] !== '\n') continue
      if (content[index - 1] === '\r') crlf += 1
      else lf += 1
    }
    return crlf > lf ? 'CRLF' : 'LF'
  }

  async function readWorkspaceText(root, target) {
    const path = await confinedPath(root, target)
    const handle = await open(path, 'r')
    try {
      const before = await handle.stat({ bigint: true })
      if (!before.isFile()) throw new Error('path is not a file')
      if (before.size > BigInt(MAX_EDITABLE_FILE_BYTES)) throw new Error('file is larger than 1 MB')
      const capacity = Math.max(1, Number(before.size) + 1)
      const buffer = Buffer.allocUnsafe(capacity)
      let length = 0
      while (length < capacity) {
        const chunk = await handle.read(buffer, length, capacity - length, null)
        if (chunk.bytesRead === 0) break
        length += chunk.bytesRead
      }
      const after = await handle.stat({ bigint: true })
      if (fileVersion(before) !== fileVersion(after)) throw new Error('file changed while it was being read')
      if (length > MAX_EDITABLE_FILE_BYTES) throw new Error('file is larger than 1 MB')
      const bytes = buffer.subarray(0, length)
      if (bytes.includes(0)) throw new Error('binary files are not editable')
      const bom = bytes.length >= 3 && bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf
      const decoded = new TextDecoder('utf-8', { fatal: true }).decode(bom ? bytes.subarray(3) : bytes)
      return {
        path,
        content: normalizeNewlines(decoded),
        version: fileVersion(after),
        mode: Number(after.mode & 0o777n),
        lineEnding: lineEndingOf(decoded),
        bom,
      }
    } finally {
      await handle.close()
    }
  }

  async function readWorkspaceFile(root, target) {
    const { path, content, version } = await readWorkspaceText(root, target)
    return { path, content, version }
  }

  function validateEntryName(name) {
    if (typeof name !== 'string' || name === '' || name !== name.trim()
      || name === '.' || name === '..' || /[\\/:*?"<>|\0]/u.test(name)) {
      throw new Error('file name is invalid')
    }
  }

  async function createWorkspaceEntry(root, parentTarget, name, kind) {
    validateEntryName(name)
    if (kind !== 'file' && kind !== 'directory') throw new Error('file kind is invalid')
    const parent = await confinedPath(root, parentTarget)
    if (!(await stat(parent)).isDirectory()) throw new Error('parent path is not a directory')
    const target = join(parent, name)
    if (kind === 'directory') {
      await mkdir(target)
    } else {
      const handle = await open(target, 'wx')
      await handle.close()
    }
    const path = await confinedPath(root, target)
    return { name, path, directory: kind === 'directory' }
  }

  async function renameWorkspaceEntry(root, target, newName) {
    validateEntryName(newName)
    const currentPath = await confinedPath(root, target)
    const rootCanonical = await realpath(root)
    if (currentPath === rootCanonical) throw new Error('cannot rename workspace root')
    const parent = dirname(currentPath)
    const destination = join(parent, newName)
    const targetStat = await stat(currentPath, { bigint: true })
    if (existsSync(destination)) throw new Error('a file or folder with this name already exists')
    await rename(currentPath, destination)
    const newConfined = await confinedPath(root, destination)
    const version = targetStat.isFile() ? relocatedFileVersion(targetStat, await stat(newConfined, { bigint: true })) : undefined
    return { oldPath: currentPath, path: newConfined, name: newName, directory: targetStat.isDirectory(), version }
  }

  function relocatedFileVersion(before, after) {
    // Rename may change ctime; preserve conflicts for changed file identity, size, or modification time.
    if (before.dev !== after.dev || before.ino !== after.ino || before.size !== after.size || before.mtimeNs !== after.mtimeNs) return undefined
    return { before: fileVersion(before), after: fileVersion(after) }
  }

  async function moveWorkspaceEntry(root, target, destinationTarget) {
    const currentPath = await confinedPath(root, target)
    const destinationDirectory = await confinedPath(root, destinationTarget)
    const rootCanonical = await realpath(root)
    if (currentPath === rootCanonical) throw new Error('cannot move workspace root')
    if (!(await stat(destinationDirectory)).isDirectory()) throw new Error('destination path is not a directory')
    const targetStat = await stat(currentPath, { bigint: true })
    if (targetStat.isDirectory() && (destinationDirectory === currentPath
      || destinationDirectory.startsWith(`${currentPath}${sep}`))) {
      throw new Error('cannot move a folder into itself')
    }
    const destination = join(destinationDirectory, basename(currentPath))
    if (existsSync(destination)) throw new Error('a file or folder with this name already exists')
    await rename(currentPath, destination)
    const newConfined = await confinedPath(root, destination)
    const version = targetStat.isFile() ? relocatedFileVersion(targetStat, await stat(newConfined, { bigint: true })) : undefined
    return { oldPath: currentPath, path: newConfined, name: basename(newConfined), directory: targetStat.isDirectory(), version }
  }

  async function deleteWorkspaceEntry(root, target) {
    const currentPath = await confinedPath(root, target)
    const rootCanonical = await realpath(root)
    if (currentPath === rootCanonical) throw new Error('cannot delete workspace root')
    await rm(currentPath, { recursive: true, force: true })
    return { path: currentPath }
  }

  async function revealWorkspaceEntry(root, target) {
    const currentPath = await confinedPath(root, target)
    await reveal(currentPath)
    return true
  }

  async function serializeFileSave(path, operation) {
    const previous = fileSaveTails.get(path) ?? Promise.resolve()
    const current = previous.catch(() => {}).then(operation)
    fileSaveTails.set(path, current)
    try {
      return await current
    } finally {
      if (fileSaveTails.get(path) === current) fileSaveTails.delete(path)
    }
  }

  async function saveWorkspaceFile(root, target, content, expectedVersion) {
    if (typeof content !== 'string' || content.includes('\0')
      || Buffer.byteLength(content, 'utf8') > MAX_EDITABLE_FILE_BYTES
      || typeof expectedVersion !== 'string' || expectedVersion === '' || expectedVersion.length > 256) {
      throw new Error('file save is invalid')
    }
    const path = await confinedPath(root, target)
    return await serializeFileSave(path, async () => {
      const current = await readWorkspaceText(root, path)
      if (current.version !== expectedVersion) throw new Error('file changed since it was opened')
      const normalized = normalizeNewlines(content)
      const body = current.lineEnding === 'CRLF' ? normalized.replaceAll('\n', '\r\n') : normalized
      const output = current.bom ? `\ufeff${body}` : body
      if (Buffer.byteLength(output, 'utf8') > MAX_EDITABLE_FILE_BYTES) throw new Error('file is larger than 1 MB')
      const { writeFileAtomic } = await import('@hydraharness/harness-atomic-write')
      const publicationPath = await confinedPath(root, current.path)
      await writeFileAtomic(publicationPath, output, { mode: current.mode })
      const saved = await readWorkspaceText(root, publicationPath)
      if (saved.content !== normalized) throw new Error('file changed immediately after it was saved')
      return { path: saved.path, version: saved.version }
    })
  }

  async function formatWorkspaceFile(root, target, content) {
    if (typeof content !== 'string' || content.includes('\0')
      || Buffer.byteLength(content, 'utf8') > MAX_EDITABLE_FILE_BYTES) {
      throw new Error('file format is invalid')
    }
    const { path } = await readWorkspaceText(root, target)
    const { format } = await import('prettier')
    const formatted = normalizeNewlines(await format(content, { filepath: path }))
    if (formatted.includes('\0') || Buffer.byteLength(formatted, 'utf8') > MAX_EDITABLE_FILE_BYTES) {
      throw new Error('formatted file is larger than 1 MB')
    }
    return formatted
  }

  return {
    hostRequest, registeredWorkspaceRoot, confinedPath, listFiles, searchFiles, readWorkspaceFile,
    createWorkspaceEntry, renameWorkspaceEntry, moveWorkspaceEntry, deleteWorkspaceEntry,
    revealWorkspaceEntry, saveWorkspaceFile, formatWorkspaceFile,
  }
}

module.exports = { createWorkspaceFiles }
