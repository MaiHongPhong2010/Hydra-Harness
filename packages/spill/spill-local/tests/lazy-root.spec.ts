/** Default storage allocation stays deferred until the real service needs its root. */
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { basename, dirname, join } from 'node:path'
import { Context } from '@hydraharness/cordis'
import { CallId } from '@hydraharness/harness-llm'
import { SessionId } from '@hydraharness/harness-session'
import LocalSpillStore from '@hydraharness/harness-spill-local'

const temporary = vi.hoisted(() => ({ root: undefined as string | undefined }))

vi.mock('node:os', async (importOriginal) => {
  const actual = await importOriginal<typeof import('node:os')>()
  return { ...actual, tmpdir: () => temporary.root ?? actual.tmpdir() }
})

let root: string

beforeEach(async () => {
  const actual = await vi.importActual<typeof import('node:os')>('node:os')
  root = mkdtempSync(join(actual.tmpdir(), 'hydra-spill-lazy-test-'))
  temporary.root = root
})

afterEach(() => {
  temporary.root = undefined
  rmSync(root, { recursive: true, force: true })
})

it('leaves an unused default service empty, then creates and reuses its private root', async () => {
  const ctx = new Context()
  const fiber = await ctx.plugin(LocalSpillStore, {})
  expect(readdirSync(root)).toEqual([])
  const request = {
    owner: { sessionId: SessionId('lazy-session') },
    source: { toolName: 'web_fetch', callId: CallId('lazy-call'), label: 'result' },
    suggestedName: 'result.txt',
    content: 'first spill',
  }
  temporary.root = join(root, 'missing')
  await expect(ctx.spillStore.saveText(request)).rejects.toThrow()
  expect(readdirSync(root)).toEqual([])
  temporary.root = root
  const first = await ctx.spillStore.saveText(request)
  const allocated = dirname(dirname(first.locator))
  expect(dirname(allocated)).toBe(root)
  expect(basename(allocated)).toMatch(/^hydra-spill-/u)
  expect(readdirSync(root)).toEqual([basename(allocated)])
  expect((ctx.spillStore as LocalSpillStore).root).toBe(allocated)
  const second = await ctx.spillStore.saveText({ ...request, content: 'second spill' })
  expect(dirname(second.locator)).toBe(dirname(first.locator))
  expect(second.locator).not.toBe(first.locator)
  expect(readdirSync(root)).toEqual([basename(allocated)])
  expect(readFileSync(first.locator, 'utf8')).toBe('first spill')
  expect(readFileSync(second.locator, 'utf8')).toBe('second spill')
  await fiber.dispose()
  expect(readFileSync(first.locator, 'utf8')).toBe('first spill')
  expect(readFileSync(second.locator, 'utf8')).toBe('second spill')
})
