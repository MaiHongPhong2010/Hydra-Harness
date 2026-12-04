/** Deletes the retained Browser evidence for one workspace and site. */

import { existsSync } from 'node:fs'
import { isAbsolute, join, normalize } from 'node:path'
import { fileURLToPath } from 'node:url'
import { BrowserMemory } from './lib/index.js'

const [workspace, address] = process.argv.slice(2)
const url = typeof address === 'string' ? URL.parse(address) : null
if (!workspace || !isAbsolute(workspace) || !url || !['http:', 'https:'].includes(url.protocol) || url.username || url.password) {
  throw new Error('Pass an absolute Hydra workspace and the HTTP(S) site to forget.')
}

const root = fileURLToPath(new URL('../../../', import.meta.url))
const database = join(root, '.hydra-build', 'cef-lab', 'hydra-home', 'browser-memory.sqlite')
if (existsSync(database)) {
  const store = new BrowserMemory(database)
  try { store.forget({ workspace: normalize(workspace).toLowerCase(), profile: 'cef-lab' }, url.origin) }
  finally { store.close() }
}
