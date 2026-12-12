/** Reproduce the sealed native formatter from the repository's canonical HTML conversion. */
import { createRequire } from 'node:module'
import { createHash } from 'node:crypto'
import { readFile, writeFile, mkdir, mkdtemp, rm, readdir } from 'node:fs/promises'
import { dirname, join, relative, resolve, sep } from 'node:path'
import { tmpdir } from 'node:os'
import { fileURLToPath, pathToFileURL } from 'node:url'

const root = resolve(fileURLToPath(new URL('../..', import.meta.url)))
const generator = fileURLToPath(import.meta.url)
const resource = join(root, 'apps/desktop-rust/src/rust_host_web_formatter.js')
const receipt = join(root, 'apps/desktop-rust/src/rust_host_web_formatter.manifest.json')
const licenses = join(root, 'apps/desktop-rust/src/rust_host_web_formatter.licenses.txt')
const canonical = join(root, 'packages/web/tool-web/src/fetch.ts')
const declarations = [
  'turndown', 'renderTableCell', 'isTableHeadingRow', 'tableBorder', 'MAX_CONVERSION_DEPTH',
  'VOID_ELEMENTS', 'RAW_TEXT_ELEMENTS', 'isTagBoundary', 'findRawTextEnd', 'exceedsConversionDepth', 'renderBody',
]
const digest = bytes => createHash('sha256').update(bytes).digest('hex')
const repoPath = path => relative(root, path).split(sep).join('/')
const readDigest = async path => digest(await readFile(path))

if (process.argv.slice(2).some(arg => arg !== '--check')) throw new Error('usage: node build-rust-host-web-formatter.mjs [--check]')
if (process.argv.includes('--check')) {
  const record = JSON.parse(await readFile(receipt, 'utf8'))
  if (record.formatVersion !== 1 || record.guestABI !== 1) throw new Error('native Web formatter receipt version is invalid')
  for (const [name, expected] of Object.entries(record.inputs)) {
    const path = resolve(root, name)
    if (!path.startsWith(root + sep) || await readDigest(path) !== expected) throw new Error(`native Web formatter input changed: ${name}`)
  }
  if (await readDigest(resource) !== record.resourceSha256 || await readDigest(licenses) !== record.licensesSha256) {
    throw new Error('native Web formatter resource or license receipt changed; regenerate it')
  }
  console.log(`Native Web formatter matches ${Object.keys(record.inputs).length} source/dependency inputs`)
} else {
  const require = createRequire(join(root, 'package.json'))
  const webRequire = createRequire(join(root, 'packages/web/tool-web/package.json'))
  const ts = require('typescript')
  const rolldownRequire = createRequire(require.resolve('tsdown'))
  const { rolldown } = await import(pathToFileURL(rolldownRequire.resolve('rolldown')))
  const source = await readFile(canonical, 'utf8')
  const parsed = ts.createSourceFile(canonical, source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS)
  const names = new Set(declarations)
  const found = new Set()
  const statements = []
  let setupCalls = 0
  for (const statement of parsed.statements) {
    const name = ts.isFunctionDeclaration(statement) ? statement.name?.text
      : ts.isVariableStatement(statement) && statement.declarationList.declarations.length === 1
        ? statement.declarationList.declarations[0].name.getText(parsed) : undefined
    if (name && names.has(name)) {
      found.add(name)
      statements.push(statement.getFullText(parsed))
    } else if (ts.isExpressionStatement(statement) && statement.expression.getText(parsed).startsWith('turndown.')) {
      statements.push(statement.getFullText(parsed))
      setupCalls++
    }
  }
  if (found.size !== names.size || setupCalls !== 4) throw new Error('canonical native Web formatter extraction must be reviewed')
  const turndown = webRequire.resolve('turndown')
  const gfm = webRequire.resolve('@joplin/turndown-plugin-gfm')
  const domino = createRequire(turndown).resolve('@mixmark-io/domino')
  const never = join(root, 'packages/llm/llm/src/never.ts')
  const imports = [
    `import TurndownService from ${JSON.stringify(turndown.split(sep).join('/'))};`,
    `import { gfm } from ${JSON.stringify(gfm.split(sep).join('/'))};`,
    `import { assertNever } from ${JSON.stringify(never.split(sep).join('/'))};`,
  ]
  const inputs = new Map([[generator, await readDigest(generator)], [canonical, digest(source)],
    [join(root, 'pnpm-lock.yaml'), await readDigest(join(root, 'pnpm-lock.yaml'))]])
  const versions = {}
  const licenseTexts = []
  for (const entry of [turndown, gfm, domino]) {
    let directory = dirname(entry)
    let manifest
    for (;;) {
      try { manifest = JSON.parse(await readFile(join(directory, 'package.json'), 'utf8')); break } catch (error) {
        if (error.code !== 'ENOENT') throw error
        const parent = dirname(directory)
        if (parent === directory) throw new Error(`missing dependency manifest for ${entry}`)
        directory = parent
      }
    }
    versions[manifest.name] = manifest.version
    const manifestPath = join(directory, 'package.json')
    inputs.set(manifestPath, await readDigest(manifestPath))
    const filename = (await readdir(directory)).find(name => /^(LICENSE|LICENCE|COPYING)(\.|$)/i.test(name))
    if (!filename) throw new Error(`missing license for ${manifest.name}`)
    const path = join(directory, filename)
    const text = await readFile(path, 'utf8')
    inputs.set(path, digest(text))
    // Git checks out this generated text file with LF. Keep the raw dependency hash above.
    licenseTexts.push(`${manifest.name} ${manifest.version}\n${manifest.license ?? ''}\n\n${text.trim().replace(/\r\n?/g, '\n')}\n`)
  }
  const temporary = await mkdtemp(join(tmpdir(), 'hydra-web-formatter-'))
  try {
    const entry = join(temporary, 'formatter.ts')
    await writeFile(entry, imports.join('\n') + '\n' + statements.join('\n') + '\nexport { renderBody };\n')
    const bundle = await rolldown({
      input: entry, cwd: root, platform: 'neutral', resolve: { mainFields: ['module', 'main'] }, treeshake: true,
      onwarn(warning) { throw new Error(warning.message) },
    })
    let output
    try { output = await bundle.generate({ format: 'iife', name: 'HydraCanonicalFormatter', minify: true, comments: { legal: true } }) }
    finally { await bundle.close() }
    if (output.output.length !== 1 || output.output[0].type !== 'chunk' || output.output[0].imports.length !== 0) {
      throw new Error('native Web formatter must be one closed script without imports')
    }
    const chunk = output.output[0]
    for (const path of Object.keys(chunk.modules)) {
      if (path === entry || path.startsWith('\0')) continue
      inputs.set(path, await readDigest(path))
    }
    const code = '// Generated by build-rust-host-web-formatter.mjs. See the adjacent license receipt.\n'
      + 'var HydraWebFormatter=(()=>{let timerUsed=false;const quiet=()=>{};'
      + 'const console=Object.freeze(Object.assign(Object.create(null),{log:quiet,info:quiet,warn:quiet,error:quiet,debug:quiet,assert:quiet,trace:quiet}));'
      + 'const unavailable=()=>{timerUsed=true;throw new Error("CONVERSION_FAILED: timers are unavailable");};'
      + 'const setTimeout=unavailable,clearTimeout=unavailable,setInterval=unavailable,clearInterval=unavailable;'
      + chunk.code + ';return Object.freeze({convert(body,cap){timerUsed=false;const result=HydraCanonicalFormatter.renderBody(body,cap);'
      + 'if(timerUsed)throw new Error("CONVERSION_FAILED: formatter attempted a timer");return result;}});})();\n'
    const licenseText = 'Native Web HTML formatter third-party notices\n\n' + licenseTexts.join('\n---\n\n')
    const record = {
      formatVersion: 1, guestABI: 1, canonicalDeclarations: declarations, versions,
      inputs: Object.fromEntries([...inputs].map(([path, hash]) => [repoPath(path), hash]).sort(([a], [b]) => a.localeCompare(b))),
      resourceSha256: digest(code), licensesSha256: digest(licenseText),
    }
    await mkdir(dirname(resource), { recursive: true })
    await writeFile(resource, code)
    await writeFile(licenses, licenseText)
    await writeFile(receipt, JSON.stringify(record, null, 2) + '\n')
    console.log(`Generated sealed native Web formatter (${Buffer.byteLength(code)} bytes; ${inputs.size} inputs)`)
  } finally {
    await rm(temporary, { recursive: true, force: true })
  }
}
