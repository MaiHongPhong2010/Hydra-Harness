/**
 * Acceptance-path coverage for the rescope codemod's exact-edit classifier: a
 * duplicated insertion — what a non-idempotent apply produces — must be
 * rejected rather than applied again.
 */

import { describe, expect, it } from 'vitest'
import { exactEditState, rewriteVendorNames } from './rescope-vendor.ts'

const ANCHOR = '\n## Sync procedure'
const INSERTED = `\n15. **rescope**: one log entry.\n${ANCHOR}`
const PRESET = 'cor' + 'dis'

describe('rewriteVendorNames', () => {
  const snapshot = 'apps/desktop-rust/tests/snapshots/native-fixture.json'

  it.each(['presets', 'sameDirectoryAcrossPresets', 'presetRegistryShared', 'sameAccountAcrossPresets'])('preserves the %s preset roster and rewrites package references', (field) => {
    const source = `"${field}": [\n  "${PRESET}"\n],\n"module": "${PRESET}"\n`
    expect(rewriteVendorNames(source, snapshot).text)
      .toBe(`"${field}": [\n  "${PRESET}"\n],\n"module": "@hydraharness/${PRESET}"\n`)
  })

  it('preserves preset fields and counts without exempting package subpaths', () => {
    const source = `"preset": "${PRESET}",\n"effectivePresets": {\n  "${PRESET}": 0\n},\n"module": "${PRESET}/internal"`
    expect(rewriteVendorNames(source, snapshot).text)
      .toBe(source.replace(`"${PRESET}/internal"`, `"@hydraharness/${PRESET}/internal"`))
    expect(rewriteVendorNames(`"preset": "${PRESET}"`, 'package.json').text)
      .toBe(`"preset": "@hydraharness/${PRESET}"`)
  })

  it('rewrites module references on either side of an inline preset roster', () => {
    const source = `"before": "${PRESET}", "presets": ["${PRESET}"], "after": "${PRESET}"`
    expect(rewriteVendorNames(source, snapshot).text)
      .toBe(`"before": "@hydraharness/${PRESET}", "presets": ["${PRESET}"], "after": "@hydraharness/${PRESET}"`)
  })

  it.each([
    'packages/client/runtime/src/client/workspaces/service.ts',
    'packages/client/runtime/tests/creator-draft.client.spec.ts',
  ])('preserves agentPreset values while rewriting imports in %s', (file) => {
    const source = `import { Context } from '${PRESET}'\nselect({ agentPreset: '${PRESET}' })\nexpect(session.agentPreset).toBe('${PRESET}')\n`
    expect(rewriteVendorNames(source, file).text)
      .toBe(source.replace(`from '${PRESET}'`, `from '@hydraharness/${PRESET}'`))
    expect(rewriteVendorNames(`agentPreset: '${PRESET}'`, 'other.ts').text)
      .toBe(`agentPreset: '@hydraharness/${PRESET}'`)
  })
})

describe('exactEditState', () => {
  it('classifies an insertion by its target form, so a duplicate is invalid', () => {
    expect(exactEditState(`log\n${ANCHOR}\n`, ANCHOR, INSERTED, 1)).toBe('pending')
    expect(exactEditState(`log${INSERTED}\n`, ANCHOR, INSERTED, 1)).toBe('applied')
    // The anchor survives an insertion, so counting the source form would have
    // called this pending and inserted the entry a second time.
    expect(exactEditState(`log${INSERTED}${INSERTED}\n`, ANCHOR, INSERTED, 1)).toBe('invalid')
    expect(exactEditState('log\n', ANCHOR, INSERTED, 1)).toBe('invalid')
  })

  it('classifies a deletion by its source form, and requires its remainder to survive', () => {
    const remainder = 'exclude:\n'
    const withEntries = 'exclude:\n  - cordis@4\n'
    expect(exactEditState(withEntries, withEntries, remainder, 1)).toBe('pending')
    expect(exactEditState(remainder, withEntries, remainder, 1)).toBe('applied')
    // Upstream dropped the whole field: the source form is gone, but so is the
    // remainder, so this is a moved site rather than a completed deletion.
    expect(exactEditState('unrelated:\n', withEntries, remainder, 1)).toBe('invalid')
  })

  it('requires a replacement to leave no source form and the exact target count', () => {
    expect(exactEditState('a = 1\n', 'a = 1', 'b = 2', 1)).toBe('pending')
    expect(exactEditState('b = 2\n', 'a = 1', 'b = 2', 1)).toBe('applied')
    expect(exactEditState('b = 2\nb = 2\n', 'a = 1', 'b = 2', 1)).toBe('invalid')
    // A moved or partially applied site: neither state is complete.
    expect(exactEditState('a = 1\nb = 2\n', 'a = 1', 'b = 2', 1)).toBe('invalid')
    expect(exactEditState('x\n', 'a = 1', 'b = 2', 1)).toBe('invalid')
  })
})
