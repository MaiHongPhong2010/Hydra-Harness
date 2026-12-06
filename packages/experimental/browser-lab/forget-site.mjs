/** Deletes the retained Browser evidence for one workspace or standalone chat and site. */

import { existsSync } from 'node:fs'
import { isAbsolute, join, normalize } from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'
import { DatabaseSync } from 'node:sqlite'
import { BrowserMemory } from './lib/index.js'

const { positionals, values } = parseArgs({
  allowPositionals: true,
  options: { session: { type: 'string' }, database: { type: 'string' } },
})
const session = values.session
const [workspace, address] = session === undefined ? positionals : [session, positionals[0]]
const url = typeof address === 'string' ? URL.parse(address) : null
const count = session === undefined ? 2 : 1
const validScope = workspace !== undefined && (session === undefined ? isAbsolute(workspace) : /^[\w.-]{1,200}$/u.test(session))
if (positionals.length !== count || !validScope || !url || !['http:', 'https:'].includes(url.protocol) || url.username || url.password) {
  throw new Error('Usage: node forget-site.mjs <absolute-workspace> <site-url> [--database <absolute-path>] or node forget-site.mjs --session <id> <site-url> [--database <absolute-path>]')
}

const root = fileURLToPath(new URL('../../../', import.meta.url))
const database = values.database ?? join(root, '.hydra-build', 'cef-lab', 'hydra-home', 'browser-memory.sqlite')
if (!isAbsolute(database)) throw new Error('Pass an absolute Browser memory database path.')
let deleted = 0
if (existsSync(database)) {
  const inspection = new DatabaseSync(database, { readOnly: true })
  try {
    if (!inspection.prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='browser_memory'").get()) {
      throw new Error('The file is not a Browser memory database.')
    }
  } finally { inspection.close() }
  const store = new BrowserMemory(database)
  try {
    deleted = session === undefined
      ? store.forget({ workspace: normalize(workspace).toLowerCase(), profile: 'cef-lab' }, url.origin)
      : store.forgetSession({ profile: 'cef-lab', sessionId: session }, url.origin)
  } finally { store.close() }
}
console.log(JSON.stringify({ origin: url.origin, deleted }))
