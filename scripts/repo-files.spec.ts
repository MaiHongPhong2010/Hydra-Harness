import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { expect, it } from 'vitest'
import { findReferenceViolations } from './repo-files.ts'

it('checks local references beside external repository URLs and inside link labels', () => {
  const root = mkdtempSync(join(tmpdir(), 'hydra-references-'))
  try {
    const file = join(root, 'references.md')
    writeFileSync(file, [
      '[external](https://github.com/example/project/blob/main/packages/host/example/index.ts) packages/obsolete',
      '[packages/local](../packages/removed)',
      'https://example.org/docs/page.md and `docs/stale.md`',
      'http://127.0.0.1:8080/packages/external [local](../../packages/old)',
    ].join('\n'))
    expect(findReferenceViolations(root, file, /\b(?:packages|docs)\/[A-Za-z0-9._/-]+/g, ref => ref, () => true))
      .toEqual([
        { file: 'references.md', line: 1, ref: 'packages/obsolete' },
        { file: 'references.md', line: 2, ref: 'packages/local' },
        { file: 'references.md', line: 2, ref: 'packages/removed' },
        { file: 'references.md', line: 3, ref: 'docs/stale.md' },
        { file: 'references.md', line: 4, ref: 'packages/old' },
      ])
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
})
