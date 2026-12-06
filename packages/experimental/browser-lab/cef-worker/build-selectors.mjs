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
function queryOpenSelector(css, decisions) {
  const { selector } = parseCSS(css, customCSSNames);
  const evaluator = new SelectorEvaluatorImpl();
  const known = new Map(decisions.map(([group, match]) => [JSON.stringify(group), match]));
  const pending = new Map();
  let bytes = 0;
  for (const key of known.keys()) bytes += key.length;
  evaluator._engines.set('text-matches', {
    matches(element, args) {
      if (args.length < 1 || args.length > 2 || args.some(arg => typeof arg !== 'string')) {
        throw new Error('text-matches expects a pattern and optional flags');
      }
      const group = [args[0], args[1] ?? ''];
      // Playwright tests the element first, then its children with the same expression.
      elementMatchesText(evaluator._cacheText, element, entry => {
        group.push(entry.full);
        return group.length === 3;
      });
      if (group.length === 2) return false;
      const key = JSON.stringify(group);
      if (known.has(key)) return known.get(key);
      if (!pending.has(key)) {
        bytes += key.length;
        if (known.size + pending.size >= 4000 || bytes > 1000000) {
          throw new Error('The Browser CSS regular expression input exceeds its limit');
        }
        pending.set(key, group);
      }
      return false;
    },
  });
  const matches = evaluator.query({ scope: document, pierceShadow: true }, selector);
  return { matches, groups: [...pending.values()] };
}
export function planOpenSelector(css, decisions) {
  return queryOpenSelector(css, decisions).groups;
}
export function uniqueOpenSelector(css, decisions) {
  const { matches, groups } = queryOpenSelector(css, decisions);
  if (groups.length) throw new Error('The Browser selector text changed during matching');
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
