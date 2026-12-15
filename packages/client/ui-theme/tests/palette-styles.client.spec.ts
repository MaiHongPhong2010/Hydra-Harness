/** Feature sheets must resolve their palette in both available color schemes. */
import { globSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { expect, it } from 'vitest'

const packages = fileURLToPath(new URL('../../../', import.meta.url))
const palette = readFileSync(new URL('../src/styles/design-platform.css', import.meta.url), 'utf8')
const sheets = globSync('*/*/src/**/*.css', { cwd: packages })

it.each(['body', 'body[data-ds-dark-theme]'])('defines the colors used by package stylesheets on %s', (selector) => {
  const definitions = new Set<string>()
  for (const [, rule, body] of palette.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    if (rule?.trim() !== selector) continue
    for (const [name] of (body ?? '').matchAll(/--dsw-[\w-]+(?=\s*:)/g)) definitions.add(name)
  }
  expect(definitions.has('--dsw-alias-brand-primary')).toBe(true)
  expect(sheets.length).toBeGreaterThan(0)
  const missing = new Set<string>()
  for (const file of sheets) {
    const source = readFileSync(join(packages, file), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '')
    for (const [, name] of source.matchAll(/var\(\s*(--dsw-(?:alias|specific)-[\w-]+)/g)) {
      if (name && !definitions.has(name)) missing.add(file + ' ' + name)
    }
  }
  expect([...missing]).toEqual([])
})
