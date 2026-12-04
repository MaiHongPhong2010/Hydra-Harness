import { readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { runInNewContext } from 'node:vm'
import { build } from 'tsdown'

const output = process.argv[2]
if (!output) throw new Error('Expected a Cargo output directory')

const electron = new URL('../../../browser/browser-electron/', import.meta.url)
const playwright = new URL('node_modules/playwright-core/', electron)
const browserPackage = JSON.parse(await readFile(new URL('package.json', electron), 'utf8'))
const playwrightPackage = JSON.parse(await readFile(new URL('package.json', playwright), 'utf8'))
if (playwrightPackage.version !== browserPackage.dependencies['playwright-core']) {
  throw new Error('Install the Playwright version pinned by the Hydra Browser package')
}

const bundle = await readFile(new URL('lib/coreBundle.js', playwright), 'utf8')
const marker = '// packages/playwright-core/src/generated/injectedScriptSource.ts'
const generated = bundle.split(marker)[1]?.split('\n});')[0]
// Accept only the generated string literal from the installed npm package.
const literal = generated && /^    \w+ = ('(?:[^'\\]|\\.)*');$/mu.exec(generated)?.[1]
if (!literal) throw new Error('The Playwright package is missing its generated renderer source')

const renderer = runInNewContext(literal)
const exportsLine = 'module.exports = __toCommonJS(injectedScript_exports);'
const start = renderer.indexOf(exportsLine)
if (start < 0) throw new Error('The generated Playwright renderer exports changed')
const entry = join(output, 'selectors.mjs')
await writeFile(entry, renderer.slice(start + exportsLine.length) + `
const selectorFunctions = new Set(customCSSNames);
selectorFunctions.delete('text-matches');
export function uniqueOpenSelector(css) {
  const { selector } = parseCSS(css, selectorFunctions);
  const matches = new SelectorEvaluatorImpl().query({ scope: document, pierceShadow: true }, selector);
  return { ambiguous: matches.length > 1, element: matches.length === 1 ? matches[0] : null };
}
`)
await build({
  config: false,
  entry: [entry],
  outDir: join(output, 'browser'),
  format: 'iife',
  globalName: 'hydraCss',
  target: 'es2023',
  platform: 'browser',
  dts: false,
  clean: false,
})
