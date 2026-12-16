/** Select required native builds from the tested commit and its event base. */
import { spawnSync } from 'node:child_process'
import { appendFileSync } from 'node:fs'

const { BASE_SHA, GITHUB_SHA, GITHUB_OUTPUT, GITHUB_STEP_SUMMARY } = process.env
const shared = [
  '.github/workflows/ci.yml', '.github/workflows/desktop.yml', '.github/workflows/browser-cef.yml',
  '.github/scripts/native-ci.mjs', 'scripts/ci-workflow.spec.ts', 'scripts/build.ts',
  'scripts/client-build-environment.ts', 'scripts/pnpm-invocation.ts', 'apps/cli', 'apps/web',
  'apps/desktop', 'vendor', 'pnpm-lock.yaml', 'pnpm-workspace.yaml',
  'package.json', 'tsconfig*.json', 'tsdown.config.ts', '.gitmodules', '.npmrc',
]
const cef = [
  ...shared, 'packages/browser', 'packages/experimental/browser-lab', 'packages/bundle',
  'packages/client/ui-layout', 'packages/client/ui-settings-*', 'packages/client/web',
  'packages/util/native-command',
]

function changed(paths) {
  // Treat both sides of a rename as changes, including moves out of a watched folder.
  const { status } = spawnSync('git', [
    'diff', '--quiet', '--no-renames', '--ignore-submodules=none', BASE_SHA, GITHUB_SHA, '--', ...paths,
  ])
  if (status === 0) return false
  if (status !== 1) console.warn('::warning::Unable to compare native inputs. Selecting the full native suite.')
  return true
}

const knownBase = /^[a-f0-9]{40}$/.test(BASE_SHA ?? '') && !/^0+$/.test(BASE_SHA)
const scope = !knownBase || changed(cef) ? 'cef' : changed(['packages', 'scripts/release', '.github/workflows/release-publish.yml']) ? 'desktop' : 'none'
const description = {
  cef: 'Six Desktop targets, Windows CEF worker and packaged CEF checks',
  desktop: 'Six Desktop targets',
  none: 'No native build inputs changed',
}
appendFileSync(GITHUB_OUTPUT, `scope=${scope}\n`)
appendFileSync(GITHUB_STEP_SUMMARY, `### Native checks\n\n${description[scope]}\n`)
