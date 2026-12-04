// Exercise the actual Linux Files worker without a desktop or a Host profile.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'

const binary = process.env.HYDRA_FILES_WORKER
assert.ok(binary?.startsWith('/'), 'Set HYDRA_FILES_WORKER to an absolute Linux helper path')
const distro = process.env.HYDRA_TEST_WSL_DISTRO
if (process.platform === 'win32') assert.ok(distro, 'Set HYDRA_TEST_WSL_DISTRO on Windows')
const run = (program, args, input) => {
  const windows = process.platform === 'win32'
  const result = spawnSync(windows ? 'wsl.exe' : program,
    windows ? ['--distribution', distro, '--exec', program, ...args] : args,
    { input, encoding: 'utf8', timeout: 15_000, maxBuffer: 9 * 1024 * 1024, windowsHide: true })
  assert.ifError(result.error)
  assert.equal(result.status, 0, result.stderr)
  return result.stdout
}
const root = '/tmp/hydra-files-worker-' + randomUUID()
const shell = script => run('/bin/sh', ['-eu', '-c', script, 'hydra-files-fixture', root])
const wire = input => JSON.parse(run(binary, [], typeof input === 'string' ? input : JSON.stringify(input)))
const call = request => {
  const result = wire({ protocol: 'hydra-files/1', root: root + '/work', request })
  assert.equal(result.protocol, 'hydra-files/1')
  assert.equal(result.result.ok, true, result.result.error)
  return result.result.value
}
const rejected = request => {
  const result = wire({ protocol: 'hydra-files/1', root: root + '/work', request })
  assert.equal(result.result.ok, false)
  return result.result.error
}

assert.equal(run(binary, ['--protocol']), 'hydra-files/1\n')
shell('mkdir -m 700 "$1"')
try {
  shell('mkdir "$1/work" "$1/outside"; printf sentinel > "$1/outside/keep.txt"; printf "\\357\\273\\277first\\r\\n" > "$1/work/note.txt"; chmod 640 "$1/work/note.txt"; ln -s "$1/outside" "$1/work/escape"')
  const path = root + '/work/note.txt'
  const first = call({ kind: 'read', path })
  assert.equal(first.content, 'first\n')
  assert.equal(call({ kind: 'root' }), root + '/work')
  assert.equal(call({ kind: 'list', path: root + '/work' }).length, 1)
  assert.equal(call({ kind: 'read', path }).version, first.version)
  assert.match(rejected({ kind: 'read', path: root + '/work/escape/keep.txt' }), /symlink|link|directory|workspace/i)
  rejected({ kind: 'read', path: root + '/work/../outside/keep.txt' })
  const saved = call({ kind: 'save', path, content: 'next\n', expectedVersion: first.version })
  assert.equal(call({ kind: 'read', path }).content, 'next\n')
  assert.equal(shell('stat -c %a "$1/work/note.txt"').trim(), '640')
  assert.equal(shell('od -An -tx1 "$1/work/note.txt"').trim().replaceAll(/\s+/g, ' '), 'ef bb bf 6e 65 78 74 0d 0a')
  rejected({ kind: 'save', path, content: 'stale', expectedVersion: first.version })
  assert.equal(call({ kind: 'read', path }).version, saved.version)
  const folder = call({ kind: 'create', parentPath: root + '/work', name: 'target', entryKind: 'directory' })
  const renamed = call({ kind: 'rename', path, newName: 'tiếng Việt.txt' })
  assert.equal(renamed.version.before, saved.version)
  const moved = call({ kind: 'move', path: renamed.path, destinationDirectory: folder.path })
  assert.equal(call({ kind: 'read', path: moved.path }).content, 'next\n')
  call({ kind: 'create', parentPath: root + '/work', name: 'collision.txt', entryKind: 'file' })
  rejected({ kind: 'rename', path: moved.path, newName: 'tiếng Việt.txt/invalid' })
  call({ kind: 'create', parentPath: folder.path, name: 'collision.txt', entryKind: 'file' })
  rejected({ kind: 'move', path: root + '/work/collision.txt', destinationDirectory: folder.path })
  assert.equal(call({ kind: 'read', path: moved.path }).content, 'next\n')
  assert.equal(call({ kind: 'search', query: 'tiếng' }).length, 1)
  shell('ln -s "$1/outside" "$1/work/target/escape"')
  call({ kind: 'delete', path: folder.path })
  assert.equal(shell('cat "$1/outside/keep.txt"'), 'sentinel')
  shell('mv "$1/work" "$1/original"; ln -s "$1/outside" "$1/work"')
  rejected({ kind: 'read', path: root + '/work/keep.txt' })
  shell('rm "$1/work"; mv "$1/original" "$1/work"')
  for (const input of ['{', JSON.stringify({ protocol: 'wrong', root, request: { kind: 'root' } }),
    JSON.stringify({ protocol: 'hydra-files/1', root, request: { kind: 'root', injected: true } }),
    ' '.repeat(8 * 1024 * 1024 + 1)]) {
    assert.equal(wire(input).result.ok, false)
  }
  rejected({ kind: 'openSystem', path: root + '/work' })
  console.log('Files worker: protocol, atomic save, mode/BOM/CRLF, stale versions, mutations and confinement passed')
} finally {
  shell('case "$1" in /tmp/hydra-files-worker-*) rm -rf -- "$1";; *) exit 1;; esac')
}
