/** Stores and revalidates redacted browser evidence for the Hydra session that collected it. */

import { DatabaseSync } from 'node:sqlite'
import type { Agent } from '@hydraharness/harness-agent'
import { evidenceFingerprint, pageText } from './observation.ts'
import type { Page, Region } from './observation.ts'

/** The delegating session and its workspace and profile. The origin comes from the live tab. */
export interface MemoryScope {
  readonly workspace: string
  readonly profile: string
  readonly sessionId: Agent['session']['id']
}

/** Recall returned to the agent only after verifying its region on the current page. */
export interface BrowserEvidence {
  readonly url: string
  readonly region: string
  readonly excerpt: string
  readonly verifiedAt: string
}

/** Verified evidence and any successful tab actions associated with its current fingerprint. */
export interface BrowserRecall extends BrowserEvidence {
  readonly steps?: readonly string[]
  /** The saved search found a changed source and returned newly read evidence. */
  readonly refreshed?: true
}

/** The exact search that supplied a retained region. An ordinary page observation has no search. */
export type FindQuery = { text: string } | { regex: string }

interface RecallView {
  readonly page: Page
  readonly source: FindQuery | undefined
  readonly read: (source: FindQuery | undefined) => Promise<Page>
}

interface VerifiedRecall {
  readonly evidence: BrowserRecall
  readonly page: Page
  readonly source: FindQuery | undefined
  readonly fingerprint: string
}

interface Candidate {
  readonly id: number
  readonly region: string
  readonly fingerprint: string
  readonly excerpt: string
  readonly steps: string
  readonly source: string | null
}

function retainSource(source: FindQuery | undefined): string | null {
  if (source !== undefined && pageText('text' in source ? source.text : source.regex, 2_048).includes('[redacted]')) return null
  return JSON.stringify(source ?? null)
}

function readSource(value: string): FindQuery | undefined {
  const query: unknown = JSON.parse(value)
  if (query === null) return undefined
  if (typeof query === 'object' && Object.keys(query).length === 1) {
    if ('text' in query && typeof query.text === 'string') return { text: query.text }
    if ('regex' in query && typeof query.regex === 'string') return { regex: query.regex }
  }
  throw new Error('Invalid retained Browser search')
}

function retainExcerpt(region: Region): string | undefined {
  const excerpt = pageText([region.label, ...region.entries.map(entry => entry.text)].join(' '), 700)
  return excerpt && !excerpt.includes('[redacted]') ? excerpt : undefined
}

/** One SQLite connection for the Browser lab's evidence store. */
export class BrowserMemory {
  private readonly db: DatabaseSync

  /** @param path - owner-selected SQLite path or `:memory:` for a fixture. */
  constructor(path: string) {
    this.db = new DatabaseSync(path)
    try {
      this.db.exec('PRAGMA busy_timeout = 3000; PRAGMA journal_mode = WAL; BEGIN IMMEDIATE;')
      const version = this.db.prepare('PRAGMA user_version').get()?.user_version
      if (version !== 0 && version !== 1 && version !== 2 && version !== 3 && version !== 4) {
        throw new Error('Unsupported Browser memory format')
      }
      const legacy = version === 1 || version === 2
      if (legacy) this.db.exec(`
        DROP TRIGGER browser_memory_insert;
        DROP TRIGGER browser_memory_delete;
        DROP TRIGGER browser_memory_update;
        DROP TABLE browser_memory_search;
        ALTER TABLE browser_memory RENAME TO browser_memory_legacy;
      `)
      if (version === 3) this.db.exec('ALTER TABLE browser_memory ADD COLUMN source TEXT;')
      this.db.exec(`
      CREATE TABLE IF NOT EXISTS browser_memory (
        id INTEGER PRIMARY KEY, workspace TEXT NOT NULL, profile TEXT NOT NULL, origin TEXT NOT NULL,
        session_id TEXT NOT NULL,
        url TEXT NOT NULL, region TEXT NOT NULL, fingerprint TEXT NOT NULL, excerpt TEXT NOT NULL,
        verified_at TEXT NOT NULL, steps TEXT NOT NULL DEFAULT '[]', source TEXT,
        UNIQUE(workspace, profile, origin, session_id, url, region)
      ) STRICT;
      ${legacy ? `
        INSERT INTO browser_memory(id, workspace, profile, origin, session_id, url, region, fingerprint, excerpt, verified_at, steps)
        SELECT id, workspace, profile, origin, '', url, region, fingerprint, excerpt, verified_at, ${version === 1 ? "'[]'" : 'steps'}
        FROM browser_memory_legacy;
        DROP TABLE browser_memory_legacy;
      ` : ''}
      CREATE VIRTUAL TABLE IF NOT EXISTS browser_memory_search USING fts5(excerpt, content='browser_memory', content_rowid='id');
      CREATE TRIGGER IF NOT EXISTS browser_memory_insert AFTER INSERT ON browser_memory BEGIN
        INSERT INTO browser_memory_search(rowid, excerpt) VALUES(new.id, new.excerpt);
      END;
      CREATE TRIGGER IF NOT EXISTS browser_memory_delete AFTER DELETE ON browser_memory BEGIN
        INSERT INTO browser_memory_search(browser_memory_search, rowid, excerpt) VALUES('delete', old.id, old.excerpt);
      END;
      CREATE TRIGGER IF NOT EXISTS browser_memory_update AFTER UPDATE OF excerpt ON browser_memory BEGIN
        INSERT INTO browser_memory_search(browser_memory_search, rowid, excerpt) VALUES('delete', old.id, old.excerpt);
        INSERT INTO browser_memory_search(rowid, excerpt) VALUES(new.id, new.excerpt);
      END;
      ${legacy ? "INSERT INTO browser_memory_search(browser_memory_search) VALUES('rebuild');" : ''}
      PRAGMA user_version = 4;
      COMMIT;
      `)
    } catch (error) {
      this.db.close()
      throw error
    }
  }

  /** Persist evidence from a complete observation and return its source.
   * @param scope - owner-supplied workspace, profile, and delegating session.
   * @param page - verified complete live page capture.
   * @param regionKey - observed region key.
   * @param steps - bounded, descriptive tab actions from the verified task.
   * @param source - search that supplied the region, when applicable.
   * @returns bounded evidence or undefined when the region cannot be safely retained.
   */
  save(scope: MemoryScope, page: Page, regionKey: string, steps: readonly string[] = [], source?: FindQuery): BrowserEvidence | undefined {
    if (!page.settled || page.truncated || page.url === '') return undefined
    const region = page.regions.find(entry => entry.key === regionKey)
    if (!region) return undefined
    const excerpt = retainExcerpt(region)
    if (excerpt === undefined) return undefined
    const verifiedAt = new Date().toISOString()
    const origin = new URL(page.url).origin
    const recordedSteps = steps.slice(0, 6).map(step => pageText(step, 120)).filter(step => step && !step.includes('[redacted]'))
    this.db.prepare(`INSERT INTO browser_memory(workspace, profile, origin, session_id, url, region,
      fingerprint, excerpt, verified_at, steps, source)
      VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(workspace, profile, origin, session_id, url, region)
      DO UPDATE SET fingerprint=excluded.fingerprint, excerpt=excluded.excerpt, verified_at=excluded.verified_at, source=excluded.source,
        steps=CASE WHEN excluded.steps='[]' AND excluded.fingerprint=browser_memory.fingerprint
          THEN browser_memory.steps ELSE excluded.steps END`)
      .run(scope.workspace, scope.profile, origin, scope.sessionId, page.url, region.key, evidenceFingerprint(region),
        excerpt, verifiedAt, JSON.stringify(recordedSteps), retainSource(source))
    return { url: page.url, region: region.key, excerpt, verifiedAt }
  }

  /** Retrieve up to three keyword matches verified or refreshed in their original observation scope.
   * @param scope - owner-supplied workspace, profile, and delegating session.
   * @param view - live document, active search, and a reader for saved searches in that document.
   * @param query - the task's relevant labels or search terms.
   * @returns current matches with revalidation timestamps and their verified observations.
   */
  async recall(scope: MemoryScope, view: RecallView, query: string): Promise<VerifiedRecall[]> {
    const { page } = view
    if (!page.settled || page.url === '') return []
    const search = [...new Set(pageText(query, 240).toLowerCase().match(/[\p{L}\p{N}]{2,}/gu) ?? [])].slice(0, 10)
      .map(word => `"${word}"`).join(' OR ')
    if (search === '') return []
    const origin = new URL(page.url).origin
    const rows = this.db.prepare(`SELECT m.id, m.region, m.fingerprint, m.excerpt, m.steps, m.source
      FROM browser_memory_search s JOIN browser_memory m ON m.id=s.rowid
      WHERE browser_memory_search MATCH ? AND m.workspace=? AND m.profile=? AND m.origin=? AND m.session_id=? AND m.url=?
      ORDER BY bm25(browser_memory_search), m.id LIMIT 3`)
      .all(search, scope.workspace, scope.profile, origin, scope.sessionId, page.url) as unknown as Candidate[]
    const observed = new Map([[JSON.stringify(view.source ?? null), page]])
    const output: VerifiedRecall[] = []
    const verifiedAt = new Date().toISOString()
    for (const row of rows) {
      const source = row.source === null ? view.source : readSource(row.source)
      const key = JSON.stringify(source ?? null)
      const currentPage = observed.get(key) ?? await view.read(source)
      if (currentPage.document !== page.document || currentPage.frame !== page.frame || currentPage.url !== page.url) return []
      observed.set(key, currentPage)
      if (!currentPage.settled || currentPage.truncated) continue
      const current = currentPage.regions.find(region => region.key === row.region)
      if (!current && row.source === null) continue
      const fingerprint = current && evidenceFingerprint(current)
      if (fingerprint !== row.fingerprint) {
        const removed = this.db.prepare('DELETE FROM browser_memory WHERE id=? AND fingerprint=?').run(row.id, row.fingerprint)
        if (!current || !fingerprint || row.source === null || source === undefined || removed.changes === 0) continue
        const excerpt = retainExcerpt(current)
        if (excerpt === undefined) continue
        output.push({ page: currentPage, source, fingerprint,
          evidence: { url: page.url, region: current.key, excerpt, verifiedAt, refreshed: true } })
        continue
      }
      const steps: unknown = JSON.parse(row.steps)
      if (!Array.isArray(steps) || !steps.every(step => typeof step === 'string')) throw new Error('Invalid retained browser steps')
      const timestamp = this.db.prepare(`UPDATE browser_memory SET verified_at=?, source=COALESCE(source, ?)
        WHERE id=? AND fingerprint=?`)
        .run(verifiedAt, retainSource(source), row.id, row.fingerprint)
      if (timestamp.changes === 0) continue
      output.push({ page: currentPage, source, fingerprint: row.fingerprint,
        evidence: { url: page.url, region: row.region, excerpt: row.excerpt, verifiedAt, ...(steps.length ? { steps } : {}) } })
    }
    return output
  }

  /** Delete retained site evidence from every session and legacy record in a workspace and profile.
   * @param scope - owner-supplied workspace and profile.
   * @param origin - exact HTTP(S) origin.
   * @returns The number of evidence records removed.
   */
  forget(scope: Omit<MemoryScope, 'sessionId'>, origin: string): number {
    const result = this.db.prepare('DELETE FROM browser_memory WHERE workspace=? AND profile=? AND origin=?')
      .run(scope.workspace, scope.profile, origin)
    return Number(result.changes)
  }

  /** Delete retained site evidence owned by a specific chat.
   * @param scope - owner-supplied profile and session.
   * @param origin - exact HTTP(S) origin.
   * @returns The number of evidence records removed.
   */
  forgetSession(scope: Omit<MemoryScope, 'workspace'>, origin: string): number {
    const result = this.db.prepare('DELETE FROM browser_memory WHERE profile=? AND session_id=? AND origin=?')
      .run(scope.profile, scope.sessionId, origin)
    return Number(result.changes)
  }

  /** Close the store after its tool handlers have been removed. */
  close(): void { this.db.close() }
}
