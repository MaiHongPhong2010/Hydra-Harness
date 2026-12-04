/** Evaluate the shipped patch expressions that select the Browser settings owner. */
import { readFileSync } from 'node:fs'
import { expect, it } from 'vitest'
import * as yaml from 'js-yaml'
import { entryListSchema } from '@hydraharness/cordis-plugin-include'
import { evaluate } from '@hydraharness/cordis-plugin-loader'

interface Row {
  id?: string
  disabled?: { __jsExpr?: string }
  config?: { nativeBrowserDestinations?: { __jsExpr?: string } }
}

function rows(file: URL): Row[] {
  const parsed: unknown = yaml.load(readFileSync(file, 'utf8'), { schema: entryListSchema })
  if (!Array.isArray(parsed)) throw new TypeError('Bundle patch must contain an insert list')
  return (parsed as { insert?: Row[] }[]).flatMap(patch => patch.insert ?? [])
}

it.each([
  ['linux', '1', undefined, true, false],
  ['linux', '1', 'stdio', false, true],
  ['win32', '1', 'stdio', false, true],
  ['linux', undefined, undefined, false, true],
] as const)('selects one Browser settings owner for %s Rust=%s bridge=%s', (platform, desktop, bridge, layoutOwns, runtimeOwns) => {
  const layout = rows(new URL('../../web-app/cordis.patch.yml', import.meta.url)).find(row => row.id === 'ui-layout')
    ?.config?.nativeBrowserDestinations?.__jsExpr
  const browser = rows(new URL('../cordis.patch.yml', import.meta.url)).find(row => row.id === 'browser-runtime')
    ?.disabled?.__jsExpr
  if (layout === undefined || browser === undefined) throw new Error('Browser composition expressions must be present')
  const scope = { process: { platform, env: { HYDRA_RUST_DESKTOP_HOST: desktop, HYDRA_DESKTOP_BROWSER_BRIDGE: bridge } } }
  const ownsLayout = Boolean(evaluate(scope, layout))
  const ownsRuntime = !evaluate(scope, browser)
  expect(ownsLayout).toBe(layoutOwns)
  expect(ownsRuntime).toBe(runtimeOwns)
  expect(Number(ownsLayout) + Number(ownsRuntime)).toBe(1)
})
