/** Stores and revalidates redacted browser evidence for the Hydra session that collected it. */

import { DatabaseSync } from 'node:sqlite'
import type { Agent } from '@hydraharness/harness-agent'
import { evidenceFingerprint, pageText } from './observation.ts'
import type { Page } from './observation.ts'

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

/** Verified evidence and the successful tab actions leading to it. */
export interface BrowserRecall extends BrowserEvidence {
  readonly steps?: readonly string[]
}

interface Candidate {
  readonly id: number
  readonly region: string
  readonly fingerprint: string
  readonly excerpt: string
  readonly steps: string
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
      if (version !== 0 && version !== 1 && version !== 2 && version !== 3) throw new Error('Unsupported Browser memory format')
      const legacy = version === 1 || version === 2
      if (legacy) this.db.exec(`
        DROP TRIGGER browser_memory_insert;
        DROP TRIGGER browser_memory_delete;
        DROP TRIGGER browser_memory_update;
        DROP TABLE browser_memory_search;
        ALTER TABLE browser_memory RENAME TO browser_memory_legacy;
      `)
      this.db.exec(`
      CREATE TABLE IF NOT EXISTS browser_memory (
        id INTEGER PRIMARY KEY, workspace TEXT NOT NULL, profile TEXT NOT NULL, origin TEXT NOT NULL,
        session_id TEXT NOT NULL,
        url TEXT NOT NULL, region TEXT NOT NULL, fingerprint TEXT NOT NULL, excerpt TEXT NOT NULL,
        verified_at TEXT NOT NULL, steps TEXT NOT NULL DEFAULT '[]', UNIQUE(workspace, profile, origin, session_id, url, region)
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
      PRAGMA user_version = 3;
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
   * @returns bounded evidence or undefined when the region cannot be safely retained.
   */
  save(scope: MemoryScope, page: Page, regionKey: string, steps: readonly string[] = []): BrowserEvidence | undefined {
    if (!page.settled || page.truncated || page.url === '') return undefined
    const region = page.regions.find(entry => entry.key === regionKey)
    if (!region) return undefined
    const excerpt = pageText([region.label, ...region.entries.map(entry => entry.text)].join(' '), 700)
    if (excerpt === '' || excerpt.includes('[redacted]')) return undefined
    const verifiedAt = new Date().toISOString()
    const origin = new URL(page.url).origin
    const recordedSteps = steps.slice(0, 6).map(step => pageText(step, 120)).filter(step => step && !step.includes('[redacted]'))
    this.db.prepare(`INSERT INTO browser_memory(workspace, profile, origin, session_id, url, region, fingerprint, excerpt, verified_at, steps)
      VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(workspace, profile, origin, session_id, url, region)
      DO UPDATE SET fingerprint=excluded.fingerprint, excerpt=excluded.excerpt, verified_at=excluded.verified_at,
        steps=CASE WHEN excluded.steps='[]' AND excluded.fingerprint=browser_memory.fingerprint THEN browser_memory.steps ELSE excluded.steps END`)
      .run(scope.workspace, scope.profile, origin, scope.sessionId, page.url, region.key, evidenceFingerprint(region),
        excerpt, verifiedAt, JSON.stringify(recordedSteps))
    return { url: page.url, region: region.key, excerpt, verifiedAt }
  }

  /** Retrieve up to three keyword matches verified against the current page.
   * @param scope - owner-supplied workspace, profile, and delegating session.
   * @param page - freshly observed page and region fingerprints.
   * @param query - the task's relevant labels or search terms.
   * @returns current matches with revalidation timestamps.
   */
  recall(scope: MemoryScope, page: Page, query: string): BrowserRecall[] {
    if (!page.settled || page.truncated || page.url === '') return []
    const search = [...new Set(pageText(query, 240).toLowerCase().match(/[\p{L}\p{N}]{2,}/gu) ?? [])].slice(0, 10)
      .map(word => `"${word}"`).join(' OR ')
    if (search === '') return []
    const origin = new URL(page.url).origin
    const rows = this.db.prepare(`SELECT m.id, m.region, m.fingerprint, m.excerpt, m.steps
      FROM browser_memory_search s JOIN browser_memory m ON m.id=s.rowid
      WHERE browser_memory_search MATCH ? AND m.workspace=? AND m.profile=? AND m.origin=? AND m.session_id=? AND m.url=?
      ORDER BY bm25(browser_memory_search), m.id LIMIT 12`)
      .all(search, scope.workspace, scope.profile, origin, scope.sessionId, page.url) as unknown as Candidate[]
    const output: BrowserRecall[] = []
    const verifiedAt = new Date().toISOString()
    for (const row of rows) {
      const current = page.regions.find(region => region.key === row.region)
      if (!current || evidenceFingerprint(current) !== row.fingerprint) {
        this.db.prepare('DELETE FROM browser_memory WHERE id=? AND fingerprint=?').run(row.id, row.fingerprint)
      } else if (output.length < 3) {
        this.db.prepare('UPDATE browser_memory SET verified_at=? WHERE id=?').run(verifiedAt, row.id)
        const steps: unknown = JSON.parse(row.steps)
        if (!Array.isArray(steps) || !steps.every(step => typeof step === 'string')) throw new Error('Invalid retained browser steps')
        output.push({ url: page.url, region: row.region, excerpt: row.excerpt, verifiedAt, ...(steps.length ? { steps } : {}) })
      }
    }
    return output
  }

  /** Delete retained site evidence from every session and legacy record in a workspace and profile.
   * @param scope - owner-supplied workspace and profile.
   * @param origin - exact HTTP(S) origin.
   */
  forget(scope: Omit<MemoryScope, 'sessionId'>, origin: string): void {
    this.db.prepare('DELETE FROM browser_memory WHERE workspace=? AND profile=? AND origin=?')
      .run(scope.workspace, scope.profile, origin)
  }

  /** Close the store after its tool handlers have been removed. */
  close(): void { this.db.close() }
}
