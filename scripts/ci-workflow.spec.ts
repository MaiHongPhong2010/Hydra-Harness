import { mkdtempSync, mkdirSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { devNull, tmpdir } from 'node:os'
import { spawnSync } from 'node:child_process'
import { resolve } from 'node:path'
import * as yaml from 'js-yaml'
import { describe, expect, it, vi } from 'vitest'
import { gatesForMode } from './run-gates.ts'

const root = resolve(import.meta.dirname, '..')
const runnerPrivatePnpmDestination = '${{ runner.temp }}/setup-pnpm'
const nativeWindowsPnpmDestination = '${{ runner.temp }}/setup-pnpm-js'

describe('CI workflow', () => {
  it.each([
    ['.github/workflows/ci.yml', 'node-24-coverage', 'Run exhaustive coverage'],
    ['.github/workflows/ci.yml', 'windows-native', 'Run complete native Windows gate inventory'],
    ['.github/workflows/ci-master.yml', 'serial-linux-selfhosted', 'Run complete unsharded primary Node CI serially'],
    ['.github/workflows/ci-master.yml', 'serial-macos', 'Run complete unsharded primary Node CI serially'],
    ['.github/workflows/ci-master.yml', 'serial-windows', 'Run complete unsharded Windows gate inventory serially'],
  ])('provisions Chromium before the real Browser gate in %s / %s', (path, id, gate) => {
    const job = workflowJob(loadWorkflow(path), id)
    if (!Array.isArray(job.steps)) throw new TypeError('Browser gate steps are missing')
    const steps = job.steps.filter(isRecord)
    const provision = steps.findIndex(step => typeof step.run === 'string' && step.run.includes('playwright install'))
    const execution = steps.findIndex(step => step.name === gate)
    expect(provision).toBeGreaterThanOrEqual(0)
    expect(execution).toBeGreaterThan(provision)
    expect(steps[provision]?.run).toContain('@hydraharness/harness-browser-runtime exec playwright-core install chromium')
    expect(steps[provision]?.run).toContain('chromium')
  })

  it('resolves policy API calls to the event repository while retaining trusted policy settings', () => {
    const job = workflowJob(loadWorkflow('.github/workflows/issue-policy.yml'), 'policy')
    if (!Array.isArray(job.steps)) throw new TypeError('policy steps are missing')
    const checkout: unknown = job.steps.find(step => isRecord(step) && step.name === 'Check out trusted policy')
    expect(checkout).toMatchObject({ with: { ref: '${{ github.event.repository.default_branch }}' } })
    const step: unknown = job.steps.find(step => isRecord(step) && step.name === 'Resolve repository identity')
    if (!isRecord(step) || typeof step.run !== 'string') throw new TypeError('repository identity step is missing')
    const source = step.run.split("<<'NODE'\n")[1]?.split('\nNODE')[0]
    if (!source) throw new TypeError('repository identity script is missing')
    const directory = mkdtempSync(resolve(tmpdir(), 'hydra-policy-repository-'))
    try {
      mkdirSync(resolve(directory, '.github/issue-management'), { recursive: true })
      const path = resolve(directory, '.github/issue-management/config.json')
      const config = { organization: 'old-owner', repository: 'old-repo', statuses: ['Inbox', 'Done'], projectNumber: 1 }
      for (const repository of ['MaiHongPhong2010/Hydra-Harness', 'fixture-owner/fork']) {
        writeFileSync(path, JSON.stringify(config))
        const result = spawnSync(process.execPath, ['--input-type=module', '-e', source], {
          cwd: directory, encoding: 'utf8', env: { ...process.env, GITHUB_REPOSITORY: repository },
        })
        expect(result.status, result.stderr).toBe(0)
        const [organization, name] = repository.split('/')
        expect(JSON.parse(readFileSync(path, 'utf8'))).toEqual({ ...config, organization, repository: name })
      }
    } finally {
      rmSync(directory, { recursive: true, force: true })
    }
  })

  it('routes the complete Git diff, including deletions and moves out of native paths', { timeout: 30_000 }, () => {
    const job = workflowJob(loadWorkflow('.github/workflows/ci.yml'), 'native-plan')
    if (!Array.isArray(job.steps)) throw new TypeError('Native plan steps are missing')
    const check = job.steps.filter(isRecord).find(step => step.id === 'select')
    expect(check).toMatchObject({
      env: { BASE_SHA: '${{ github.event.pull_request.base.sha || github.event.before }}' },
      run: 'node .github/scripts/native-ci.mjs',
    })
    const cwd = mkdtempSync(resolve(tmpdir(), 'hydra-native-plan-'))
    const output = resolve(cwd, '.git', 'scope')
    const plan = (base: string, head: string) => {
      writeFileSync(output, '')
      const result = spawnSync(process.execPath, [resolve(root, '.github/scripts/native-ci.mjs')], {
        cwd, encoding: 'utf8', env: {
          ...process.env, BASE_SHA: base, GITHUB_SHA: head, GITHUB_OUTPUT: output,
          GITHUB_STEP_SUMMARY: resolve(cwd, '.git', 'summary'),
        },
      })
      expect(result.status, result.stderr).toBe(0)
      return readFileSync(output, 'utf8').trim()
    }
    try {
      git(cwd, 'init')
      git(cwd, 'commit', '--allow-empty', '-m', 'baseline')
      const initial = git(cwd, 'rev-parse', 'HEAD')
      expect(plan('', initial)).toBe('scope=cef')
      expect(plan('0'.repeat(40), initial)).toBe('scope=cef')
      expect(plan('1'.repeat(40), initial)).toBe('scope=cef')
      for (const [path, scope] of [
        ['docs/testing.md', 'none'], ['packages/core/session/src/index.ts', 'desktop'],
        ['scripts/release/pack-desktop.ts', 'desktop'], ['.github/workflows/release-publish.yml', 'desktop'],
        ['packages/client/ui-settings-browser/src/app.ts', 'cef'], ['packages/experimental/browser-lab/cef-shell/native/src/main.rs', 'cef'],
        ['packages/experimental/browser-lab/cef-worker/src/lib.rs', 'cef'], ['apps/desktop/src/host.rs', 'cef'],
        ['.github/workflows/ci.yml', 'cef'], ['tsconfig.test.json', 'cef'], ['pnpm-lock.yaml', 'cef'],
      ] as const) {
        const before = git(cwd, 'rev-parse', 'HEAD')
        mkdirSync(resolve(cwd, path, '..'), { recursive: true })
        writeFileSync(resolve(cwd, path), path)
        git(cwd, 'add', '--', path)
        git(cwd, 'commit', '-m', 'fixture')
        const after = git(cwd, 'rev-parse', 'HEAD')
        expect(plan(before, after), path).toBe(`scope=${scope}`)
        if (scope === 'cef' && path.endsWith('host.rs')) {
          git(cwd, 'mv', path, 'moved.rs')
          git(cwd, 'commit', '-m', 'move')
          expect(plan(after, git(cwd, 'rev-parse', 'HEAD'))).toBe('scope=cef')
        }
      }
      expect(plan(git(cwd, 'rev-parse', 'HEAD'), initial)).toBe('scope=cef')
    } finally {
      rmSync(cwd, { recursive: true, force: true })
    }
  })

  it('joins the built Windows x64 Desktop and CEF artifacts from the same run', () => {
    const ci = loadWorkflow('.github/workflows/ci.yml')
    const desktop = workflowJob(ci, 'desktop')
    const worker = workflowJob(ci, 'browser-cef')
    const packaged = workflowJob(ci, 'native-cef')
    expect(desktop).toMatchObject({
      uses: './.github/workflows/desktop.yml', needs: 'native-plan',
      if: "needs.native-plan.outputs.scope == 'desktop' || needs.native-plan.outputs.scope == 'cef'",
    })
    expect(worker).toMatchObject({
      uses: './.github/workflows/browser-cef.yml', needs: 'native-plan', with: { 'share-runtime': true },
      if: "needs.native-plan.outputs.scope == 'cef'",
    })
    for (const name of ['desktop', 'browser-cef']) {
      const workflow = loadWorkflow(`.github/workflows/${name}.yml`)
      if (!isRecord(workflow.on)) throw new TypeError('Missing native triggers')
      expect(Object.keys(workflow.on).sort()).toEqual(['workflow_call', 'workflow_dispatch'])
      expect(workflow.concurrency).not.toEqual(ci.concurrency)
    }
    expect(packaged).toMatchObject({
      needs: ['native-plan', 'desktop', 'browser-cef'], if: "!cancelled() && needs.native-plan.outputs.scope == 'cef'",
      'runs-on': 'windows-2025',
      defaults: { run: { shell: 'pwsh' } },
    })
    if (!Array.isArray(packaged.steps)) throw new TypeError('Missing native package checks')
    const steps = packaged.steps.filter(isRecord)
    const inputs = steps.filter(step => step.uses === 'actions/download-artifact@v4')
    expect(inputs.map(step => step.with)).toEqual([
      { name: 'hydra-native-x86_64-pc-windows-msvc-evaluation', path: '${{ runner.temp }}/native-input' },
      { name: 'cef-worker-windows-x64', path: '${{ runner.temp }}/cef-input' },
    ])
    const probe = steps.findIndex(step => String(step.run).includes('ci-cef-package.ps1'))
    expect(probe).toBeGreaterThan(steps.indexOf(inputs[1]!))
    expect(steps[probe]?.run).toContain('tar -xzf')
    expect(steps.some(step => /cargo build|pnpm install/.test(String(step.run)))).toBe(false)
    expect(steps[probe + 1]).toMatchObject({
      if: 'always()', with: { path: '${{ runner.temp }}/hcf/receipts', 'if-no-files-found': 'error' },
    })
    expect(steps[probe + 2]).toMatchObject({
      uses: 'actions/upload-artifact@v4', with: { path: '${{ runner.temp }}/hcf/native-cef' },
    })
    expect(steps[probe + 2]?.if).toBeUndefined()
  })

  it('permits only planned skips and rejects failed, cancelled and missing native checks', { timeout: 30_000 }, () => {
    const job = workflowJob(loadWorkflow('.github/workflows/ci.yml'), 'all-checks-passed')
    if (!Array.isArray(job.steps) || !Array.isArray(job.needs)) throw new TypeError('Missing verdict dependencies')
    const required = ['node-24', 'node-24-coverage', 'node-24-consumers', 'node-compat', 'python-sdk',
      'python-runtime', 'windows', 'native-plan', 'desktop', 'browser-cef', 'native-cef']
    expect(job.needs).toEqual(required)
    const verdict = job.steps.filter(isRecord).find(step => typeof step.run === 'string')
    expect(verdict?.env).toEqual({ JOB_RESULTS: '${{ toJSON(needs) }}' })
    const source = String(verdict?.run).split("<<'NODE'\n")[1]?.split('\nNODE')[0]
    if (!source) throw new TypeError('Missing CI result check')
    const check = (scope: string, override: Record<string, string> = {}) => {
      const jobs = Object.fromEntries(required.map((id) => {
        const skip = (id === 'desktop' && scope === 'none')
          || (['browser-cef', 'native-cef'].includes(id) && scope !== 'cef')
        return [id, { result: override[id] ?? (skip ? 'skipped' : 'success'), outputs: { scope } }]
      }))
      for (const id of required) {
        if (override[id] === 'missing') Reflect.deleteProperty(jobs, id)
      }
      return spawnSync(process.execPath, ['--input-type=module', '-e', source], {
        encoding: 'utf8', env: { ...process.env, GITHUB_STEP_SUMMARY: devNull, JOB_RESULTS: JSON.stringify(jobs) },
      }).status
    }
    for (const scope of ['none', 'desktop', 'cef']) expect(check(scope)).toBe(0)
    expect(check('')).toBe(1)
    expect(check('none', { 'node-24-coverage': 'skipped' })).toBe(1)
    expect(check('none', { 'native-plan': 'failure' })).toBe(1)
    expect(check('desktop', { 'desktop': 'cancelled' })).toBe(1)
    expect(check('cef', { 'browser-cef': 'failure' })).toBe(1)
    expect(check('cef', { 'native-cef': 'skipped' })).toBe(1)
    expect(check('cef', { 'native-cef': 'missing' })).toBe(1)
    expect(check('none', { 'native-cef': 'failure' })).toBe(1)
  })

  it('checks the CEF integration shell on Windows x64 with bounded native fixtures and failure receipts', () => {
    const workflow = loadWorkflow('.github/workflows/browser-cef.yml')
    expect(workflow.permissions).toEqual({ contents: 'read' })
    expect(workflowEvent(workflow, 'workflow_call').inputs).toMatchObject({
      'share-runtime': { type: 'boolean', default: false },
    })
    const job = workflowJob(workflow, 'cef-windows')
    expect(job['runs-on']).toBe('windows-2025')
    expect(job.defaults).toEqual({ run: { shell: 'pwsh' } })
    if (!Array.isArray(job.steps)) throw new TypeError('CEF steps are missing')
    const steps = job.steps.filter(isRecord)
    const preflight = steps.find(step => step.name === 'Verify standard-user process and profile access')
    expect(preflight?.run).toContain('--probe-only')
    expect(preflight?.run).toContain('if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }')
    expect(steps.indexOf(preflight!)).toBeLessThan(steps.findIndex(step => step.name === 'Build Host and renderer'))
    const build = steps.find(step => step.name === 'Build and test CEF integration shell and sandboxed worker')
    expect(build?.run).toContain('build-cef.ps1 -Release -TargetDir')
    expect(build?.run).toContain('--manifest-path packages/experimental/browser-lab/cef-shell/native/Cargo.toml')
    expect(build?.run).toContain('--target-dir "$scratch/cef-shell"')
    const smoke = steps.find(step => step.name === 'Verify worker lifecycle and assigned-tab input on a private desktop')
    if (typeof smoke?.run !== 'string') throw new TypeError('CEF fixture step is missing')
    expect(smoke.run).toContain('$scratch/cef-shell/release/hydra-cef-fixture.exe')
    expect(smoke.run).toContain('packages/experimental/browser-lab/cef-shell/native-host.cjs')
    for (const fixture of ['cef-worker-shutdown.py', 'cef-desktop-agent-input.py', 'cef-desktop-site-permissions.py']) {
      expect(smoke.run).toContain(fixture)
    }
    expect(smoke.run.match(/if \(\$LASTEXITCODE -ne 0\)/g)).toHaveLength(3)
    const lifecycle = steps.find(step => step.name === 'Verify native package lifecycle and invalid inputs')
    expect(lifecycle?.run).toBe('pwsh -NoProfile -File ./apps/desktop/tests/package-cef-native.test.ps1 -TemporaryRoot $env:RUNNER_TEMP')
    const transfer = steps.find(step => step.if === 'inputs.share-runtime')
    expect(transfer).toMatchObject({
      uses: 'actions/upload-artifact@v4', with: { name: 'cef-worker-windows-x64', 'if-no-files-found': 'error' },
    })
    expect(steps.indexOf(transfer!)).toBeLessThan(steps.indexOf(smoke))
    if (!isRecord(transfer?.with)) throw new TypeError('Missing worker artifact')
    for (const file of ['archive.json', 'CREDITS.html', 'hydra_cef_worker.exe', '*.dll', 'locales/*.pak', 'profile-data/']) {
      expect(transfer.with.path).toContain(file)
    }
    expect(steps.find(step => step.name === 'Upload native fixture receipts')).toMatchObject({ if: 'always()' })
  })

  it('uses the physical runner directory for native profiles and rejects an invalid fixture root', () => {
    const job = workflowJob(loadWorkflow('.github/workflows/desktop.yml'), 'desktop')
    if (!Array.isArray(job.steps)) throw new TypeError('Desktop steps are missing')
    const steps = job.steps.filter(isRecord)
    const setup = steps.find(step => step.name === 'Use the physical runner directory for native fixtures')
    if (setup?.shell !== 'node {0}' || typeof setup.run !== 'string') throw new TypeError('Missing fixture setup')
    for (const name of ['Test native bridge scripts', 'Test and build native app']) {
      expect(steps.findIndex(step => step.name === name)).toBeGreaterThan(steps.indexOf(setup))
    }
    const root = mkdtempSync(resolve(tmpdir(), 'native fixture '))
    try {
      const script = resolve(root, 'step.tmp')
      const output = resolve(root, 'env')
      const physical = resolve(root, 'real directory')
      const alias = resolve(root, 'alias')
      mkdirSync(physical)
      symlinkSync(physical, alias, process.platform === 'win32' ? 'junction' : 'dir')
      writeFileSync(script, setup.run)
      const run = (path: string) => spawnSync(process.execPath, [script], {
        env: { ...process.env, RUNNER_TEMP: path, GITHUB_ENV: output },
      })
      expect(run(alias).status).toBe(0)
      expect(run(script).status).toBe(1)
      const target = realpathSync.native(physical)
      expect(readFileSync(output, 'utf8')).toBe('TMPDIR=' + target + '\nTMP=' + target + '\nTEMP=' + target + '\n')
    } finally { rmSync(root, { recursive: true, force: true }) }
  })

  it('keeps native packages separate from shell regression artifacts', () => {
    const workflow = loadWorkflow('.github/workflows/desktop.yml')
    const job = workflowJob(workflow, 'desktop')
    if (!isRecord(job.env) || !Array.isArray(job.steps)) throw new TypeError('Desktop package settings are missing')
    const steps = job.steps.filter(isRecord)
    const step = (name: string): Record<string, unknown> => {
      const found = steps.find(step => step.name === name)
      if (!found) throw new TypeError(`Desktop step is missing: ${name}`)
      return found
    }
    const build = step('Test and build native app')
    if (typeof build.run !== 'string') throw new TypeError('Desktop Cargo commands are missing')
    expect(build.run.match(/--features desktop,rust-host/g)).toHaveLength(2)
    expect(build.run.match(/ test --release /g)).toHaveLength(1)
    expect(build.run).toContain("${{ runner.os == 'Linux' && 'xvfb-run -a dbus-run-session -- env GDK_BACKEND=x11 ' || '' }}cargo")
    expect(build.run.match(/ build --release /g)).toHaveLength(1)
    expect(build.run).toContain('--bins')
    expect(job.env.CARGO_BUILD_JOBS).toBe('2')
    expect(job.env.TZ).toBe('UTC')
    const suffix = "${{ endsWith(matrix.target, '-msvc') && '.exe' || '' }}"
    expect(job.env.DESKTOP_BINARY).toBe('hydra-desktop' + suffix)
    expect(job.env.HOST_BINARY).toBe('hydra-harness' + suffix)
    expect(new Set([job.env.DESKTOP_STAGE, job.env.NATIVE_PACKAGE, job.env.NATIVE_STAGE]).size).toBe(3)
    const legacy = step('Archive and extract release executable')
    expect(legacy.run).toContain('"${{ env.DESKTOP_BINARY }}"')
    expect(legacy.run).not.toContain('NATIVE_')
    expect(step('Verify extracted release with the Desktop CLI')).toMatchObject({
      env: { HYDRA_DESKTOP_BIN: '${{ github.workspace }}/${{ env.DESKTOP_STAGE }}/${{ env.DESKTOP_BINARY }}' },
    })
    const assemble = step('Assemble native package with isolated build Host')
    const webBuild = step('Build Web Host')
    expect(webBuild.run).toBe('pnpm install --frozen-lockfile --ignore-scripts && pnpm run build:official')
    expect(steps.indexOf(webBuild)).toBeLessThan(steps.indexOf(assemble))
    expect(assemble.run).toContain('node apps/desktop/build-native-package.mjs')
    expect(assemble.run).toContain('${{ env.DESKTOP_BINARY }}')
    expect(assemble.run).toContain('${{ env.HOST_BINARY }}')
    expect(assemble.run).toContain('apps/web/dist "${{ env.NATIVE_PACKAGE }}"')
    const archive = step('Archive and extract native package')
    expect(archive.run).toContain('-C "${{ env.NATIVE_PACKAGE }}" .')
    expect(archive.run).toContain('tar -xzf "${{ env.NATIVE_ARCHIVE }}" -C "${{ env.NATIVE_STAGE }}"')
    const smoke = step('Verify extracted native package without app Node')
    expect(smoke.run).toContain('native-release-smoke.mjs "${{ github.workspace }}/${{ env.NATIVE_STAGE }}"')
    expect(steps.indexOf(assemble)).toBeGreaterThan(steps.indexOf(legacy))
    expect(steps.indexOf(archive)).toBeGreaterThan(steps.indexOf(assemble))
    expect(steps.indexOf(smoke)).toBeGreaterThan(steps.indexOf(archive))
    const evaluation = step('Evaluate Headless coding checks against the packaged Host')
    expect(evaluation.run).toContain('native-coding-eval.mjs "${{ github.workspace }}/${{ env.NATIVE_STAGE }}/${{ env.HOST_BINARY }}"')
    expect(steps.indexOf(evaluation)).toBeGreaterThan(steps.indexOf(archive))
    const uploads = steps.filter(step => step.uses === 'actions/upload-artifact@v4')
    expect(uploads).toEqual(expect.arrayContaining([
      expect.objectContaining({ with: {
        name: 'hydra-desktop-${{ matrix.target }}-evaluation',
        path: '${{ env.DESKTOP_ARCHIVE }}', 'if-no-files-found': 'error',
      } }),
      expect.objectContaining({ with: {
        name: 'hydra-native-${{ matrix.target }}-evaluation',
        path: '${{ env.NATIVE_ARCHIVE }}', 'if-no-files-found': 'error',
      } }),
    ]))
    expect(job.env.NATIVE_ARCHIVE).toBe('hydra-native-${{ matrix.target }}.tar.gz')
    expect(workflow.permissions).toEqual({ contents: 'read' })
  })

  it('checks native Desktop dependency changes and retains native Windows and legacy Linux checks', () => {
    const workflow = loadWorkflow('.github/workflows/desktop.yml')
    const job = workflowJob(workflow, 'desktop')
    if (!Array.isArray(job.steps)) throw new TypeError('Desktop steps are missing')
    const steps = job.steps.filter(isRecord)
    const cookies = steps.find(step => step.name === 'Verify packaged Windows Agent cookies')
    expect(cookies).toMatchObject({ if: "runner.os == 'Windows'", shell: 'pwsh' })
    expect(cookies?.run).toContain('browser-native-agent-smoke.mjs rust-native')
    expect(cookies?.run).toContain('${{ env.NATIVE_STAGE }}/${{ env.DESKTOP_BINARY }}')
    const linux = steps.find(step => step.name === 'Verify Linux desktop integrations')
    expect(linux).toMatchObject({ if: "matrix.target == 'x86_64-unknown-linux-gnu'", shell: 'bash' })
    for (const fixture of ['wsl-host-bootstrap.mjs', 'hotkeys.py --workspace', 'browser-smoke.py',
      'files-workspace.mjs x11', 'general-settings.mjs', 'notifications.py', 'hotkeys.py --zoom']) {
      expect(linux?.run).toContain(fixture)
    }
    expect(steps.filter(step => step.shell === 'bash')).toEqual([linux])
  })

  it.each([
    ['ci.yml', 'node-24'],
    ['ci-master.yml', 'serial-linux-selfhosted'],
  ])('fetches the exact archive predecessor after a rewrite in %s', { timeout: 30_000 }, (file, jobName) => {
    const job = workflowJob(loadWorkflow(`.github/workflows/${file}`), jobName)
    if (!Array.isArray(job.steps)) throw new TypeError('archive job must define steps')
    const step: unknown = job.steps.find(step => isRecord(step) && step.id === 'archive-baseline')
    if (!isRecord(step) || typeof step.run !== 'string') throw new TypeError('archive baseline step is missing')
    expect(step.shell).toBe('bash')
    const directory = mkdtempSync(resolve(tmpdir(), 'hydra-archive-baseline-'))
    const upstream = resolve(directory, 'upstream')
    const checkout = resolve(directory, 'checkout')
    const output = resolve(directory, 'output')
    try {
      mkdirSync(upstream)
      mkdirSync(checkout)
      git(upstream, 'init', '-b', 'main')
      git(upstream, 'commit', '--allow-empty', '-m', 'before')
      const before = git(upstream, 'rev-parse', 'HEAD')
      git(upstream, 'commit', '--allow-empty', '--amend', '-m', 'after')
      git(checkout, 'init')
      git(checkout, 'remote', 'add', 'origin', upstream)
      git(checkout, 'fetch', 'origin', 'main')
      expect(spawnSync('git', ['cat-file', '-e', before], { cwd: checkout }).status).not.toBe(0)
      const bash = process.platform === 'win32'
        ? resolve(process.env.ProgramFiles ?? 'C:/Program Files', 'Git/bin/bash.exe') : 'bash'
      for (const [ref, status] of [[before, 0], [before, 0], ['1'.repeat(40), 128]] as const) {
        writeFileSync(output, '')
        const result = spawnSync(bash, ['--noprofile', '--norc', '-e', '-c', step.run], {
          cwd: checkout, encoding: 'utf8',
          env: { ...process.env, REQUESTED_REF: ref, GITHUB_OUTPUT: output },
        })
        expect(result.error).toBeUndefined()
        expect(result.status, result.stderr).toBe(status)
        expect(readFileSync(output, 'utf8')).toBe(status === 0 ? `ref=${before}\n` : '')
      }
    } finally {
      rmSync(directory, { recursive: true, force: true })
    }
  })

  it('deploys the Python runtime workspace selected by its manifest', { timeout: 30_000 }, () => {
    const result = spawnSync(process.execPath, [
      '--import', 'tsx/esm', 'scripts/build-exe-for-python-sdk.ts',
      '--dry-run', '--targets', 'node24-linux-x64',
    ], { cwd: root, encoding: 'utf8' })
    expect(result.status, result.stderr).toBe(0)
    const manifest = JSON.parse(readFileSync(resolve(root, 'python/sdk-runtime/package.json'), 'utf8')) as { name: string }
    expect(result.stdout).toContain(`--filter ${manifest.name} --fail-if-no-match deploy`)
  })

  it('checks out workspace submodules before pnpm setup', () => {
    for (const file of ['ci.yml', 'ci-master.yml', 'build-exe-for-python-sdk.yml', 'desktop.yml', 'browser-cef.yml']) {
      const workflow = loadWorkflow(`.github/workflows/${file}`)
      if (!isRecord(workflow.jobs)) throw new TypeError(`${file} must define jobs`)
      for (const [name, job] of Object.entries(workflow.jobs)) {
        if (!isRecord(job) || !Array.isArray(job.steps)) continue
        if (!job.steps.some(step => isRecord(step) && String(step.uses).startsWith('pnpm/action-setup@'))) continue
        const checkout: unknown = job.steps.find(step => isRecord(step) && String(step.uses).startsWith('actions/checkout@'))
        expect(checkout, `${file}: ${name}`).toMatchObject({ with: { submodules: true } })
      }
    }
  })

  it('warms shared Linux caches only from default branch pushes after a cache miss', () => {
    const consumer = workflowJob(loadWorkflow('.github/workflows/ci.yml'), 'node-24-consumers')
    if (!Array.isArray(consumer.steps)) throw new TypeError('Missing cache steps')
    const steps = consumer.steps.filter(isRecord)
    for (const id of ['store-cache', 'chromium-cache']) {
      const restore = steps.find(step => step.id === id)
      if (!isRecord(restore?.with)) throw new TypeError('Missing cache restore')
      const cachePath = restore.with.path
      const save = steps.find(step => step.uses === 'actions/cache/save@v6' && isRecord(step.with)
        && step.with.path === cachePath)
      expect(save?.if).toContain("github.event_name == 'push' && github.ref_name == github.event.repository.default_branch")
      expect(save?.if).toContain(`steps.${id}.outputs.cache-hit != 'true'`)
      expect(save?.with).toMatchObject({ key: '${{ steps.' + id + '.outputs.cache-primary-key }}' })
    }
  })

  it('builds the consumer gate graph with the workflow worker settings', () => {
    const consumer = workflowJob(loadWorkflow('.github/workflows/ci.yml'), 'node-24-consumers')
    if (!isRecord(consumer.env)) throw new TypeError('consumer job must define its worker settings')
    vi.stubEnv('HYDRA_WEB_SNAPSHOT_WORKERS', undefined)
    vi.stubEnv('npm_execpath', '/pnpm.cjs')
    try {
      for (const [key, value] of Object.entries(consumer.env)) {
        if (typeof value !== 'string') throw new TypeError(`${key} must be a literal worker setting`)
        vi.stubEnv(key, value)
      }
      expect(gatesForMode('ci-consumers').find(gate => gate.id === 'web-snapshot')?.displayCommand)
        .toBe('HYDRA_SNAPSHOT=replay pnpm run test:web:built')
    } finally {
      vi.unstubAllEnvs()
    }
  })

  it('always runs the Playwright install step and selects runner-specific dependencies', () => {
    const consumer = workflowJob(loadWorkflow('.github/workflows/ci.yml'), 'node-24-consumers')
    if (!Array.isArray(consumer.steps)) throw new TypeError('consumer job must define steps')
    const step: unknown = consumer.steps.find(step => isRecord(step) && step.name === 'Install Playwright Chromium')
    if (!isRecord(step) || typeof step.run !== 'string') throw new TypeError('Playwright install step is missing')
    expect(step.if).toBeUndefined()
    expect(step.run).toContain('playwright install chromium')
    expect(step.run).toContain('playwright install --with-deps chromium')
    expect(step.run).toContain('@hydraharness/harness-browser-runtime exec playwright-core install chromium')
  })

  it('requires the headless Browser on the built Node CLI after the artifact gates', () => {
    const consumer = workflowJob(loadWorkflow('.github/workflows/ci.yml'), 'node-24-consumers')
    if (!Array.isArray(consumer.steps)) throw new TypeError('consumer job must define steps')
    const steps = consumer.steps.filter(isRecord)
    const build = steps.findIndex(step => step.run === 'pnpm run check:ci:consumers')
    const smoke = steps.findIndex(step => step.run === 'node apps/desktop/tests/browser-native-agent-smoke.mjs headless')
    expect(build).toBeGreaterThanOrEqual(0)
    expect(smoke).toBeGreaterThan(build)
    expect(steps[smoke]?.if).toBeUndefined()
    expect(steps[smoke]?.['continue-on-error']).toBeUndefined()
  })

  it('isolates every pnpm action setup destination per runner', () => {
    const files = ['.github/workflows/ci.yml', '.github/workflows/ci-master.yml']
    const setups: Array<{ jobName: string; step: unknown }> = []
    for (const file of files) {
      const workflow: unknown = yaml.load(readFileSync(resolve(root, file), 'utf8'))
      if (!isRecord(workflow) || !isRecord(workflow.jobs)) throw new TypeError(`${file} must define jobs`)
      for (const [jobName, job] of Object.entries(workflow.jobs)) {
        if (!isRecord(job) || !Array.isArray(job.steps)) continue
        for (const step of job.steps) {
          if (!isRecord(step) || typeof step.uses !== 'string' || !step.uses.startsWith('pnpm/action-setup@')) continue
          setups.push({ jobName, step })
        }
      }
    }

    expect(setups.length).toBeGreaterThan(0)
    for (const { jobName, step } of setups) {
      expect(step, `${jobName} must not share pnpm/action-setup's default destination`).toMatchObject({
        with: {
          dest: jobName === 'windows-native'
            ? nativeWindowsPnpmDestination
            : runnerPrivatePnpmDestination,
        },
      })
      if (jobName === 'windows-native') expect(step).not.toMatchObject({ with: { standalone: true } })
    }
  })

  it('keeps a required Wine Windows job, a non-blocking native Windows job with failover, and a master-only standby', () => {
    const workflow = loadWorkflow('.github/workflows/ci.yml')
    const masterWorkflow = loadWorkflow('.github/workflows/ci-master.yml')
    if (!isRecord(workflow.jobs)
      || !isRecord(workflow.jobs.windows)
      || !isRecord(workflow.jobs['windows-native'])
      || !isRecord(workflow.jobs['node-24'])
      || !isRecord(workflow.jobs['node-24-coverage'])
      || !isRecord(workflow.jobs['node-24-consumers'])
      || !isRecord(workflow.jobs['all-checks-passed'])
      || !isRecord(masterWorkflow.jobs)
      || !isRecord(masterWorkflow.jobs['wine-apt-cache'])
      || !isRecord(masterWorkflow.jobs['serial-windows'])) {
      throw new TypeError('CI workflow must define windows, windows-native, node-24, node-24-coverage, node-24-consumers, and all-checks-passed; ci-master must define wine-apt-cache and serial-windows')
    }

    const windows = workflow.jobs.windows
    const windowsNative = workflow.jobs['windows-native']
    const wineAptCache = masterWorkflow.jobs['wine-apt-cache']
    const serialWindows = masterWorkflow.jobs['serial-windows']
    const node24 = workflow.jobs['node-24']
    const node24Coverage = workflow.jobs['node-24-coverage']
    const node24Consumers = workflow.jobs['node-24-consumers']
    const aggregate = workflow.jobs['all-checks-passed']
    if (!Array.isArray(windows.steps) || !Array.isArray(aggregate.needs)) {
      throw new TypeError('Windows job must define steps and the aggregate must define needs')
    }
    const commandSteps = windows.steps.filter((step): step is Record<string, unknown> & { run: string } => (
      isRecord(step) && typeof step.run === 'string'
    ))

    // Required PR job: Wine on ubuntu-latest, runs wine-windows-gates.sh.
    expect(windows['runs-on']).toBe('ubuntu-latest')
    expect(windows.name).toBe('windows node 24 / wine blocking')
    expect(windows.if).toBeUndefined()
    expect(commandSteps.some(step => step.run.includes('wine-windows-gates.sh'))).toBe(true)

    // windows-native: non-blocking native job with failover, runs windows-complete.
    // Its pool is resolved by the Windows-specific switch.
    expect(typeof windowsNative['runs-on']).toBe('string')
    expect(windowsNative['runs-on']).toContain('HYDRA_CI_FAILOVER_WINDOWS')
    expect(windowsNative['runs-on']).not.toContain('HYDRA_CI_FAILOVER_LINUX')
    expect(windowsNative['runs-on']).toContain('self-hosted')
    expect(windowsNative['runs-on']).toContain('hydra-win-ci')
    expect(windowsNative['runs-on']).toContain("|| 'windows-latest'")
    expect(windowsNative.name).toBe('windows node 24 / native complete')
    expect(windowsNative.if).toBeUndefined()
    expect(windowsNative.env).toMatchObject({
      HYDRA_COVERAGE_TEST_TIMEOUT_MS: '30000',
    })
    const nativeSteps = windowsNative.steps as unknown[]
    const nativeCommandSteps = nativeSteps.filter((step): step is Record<string, unknown> & { run: string } => (
      isRecord(step) && typeof step.run === 'string'
    ))
    expect(nativeCommandSteps.map(step => step.run)).toContain('pnpm run check:ci:windows-complete')

    // wine-apt-cache: master-only, seeds the Wine apt cache, lives in ci-master.
    expect(wineAptCache.if).toBe("github.event_name == 'push' && github.ref == 'refs/heads/master'")
    expect(wineAptCache['runs-on']).toBe('ubuntu-latest')

    // serial-windows: master-only standby, self-hosted, non-blocking, lives in ci-master.
    expect(serialWindows.if).toBe("github.event_name == 'push' && github.ref == 'refs/heads/master'")
    expect(serialWindows['runs-on']).toEqual(['self-hosted', 'hydra-win-ci', 'windows'])
    expect(serialWindows.name).toBe('serial / windows (self-hosted standby)')

    // Aggregate: Wine `windows` required, native `windows-native` excluded.
    expect(aggregate.needs).toContain('windows')
    expect(aggregate.needs).not.toContain('windows-native')
    expect(aggregate.needs).not.toContain('serial-windows')

    // Linux failover is a separate switch: the three required Linux workers
    // and the verdict job resolve their pool through HYDRA_CI_FAILOVER_LINUX,
    // never the Windows switch.
    for (const [jobName, job] of [['node-24', node24], ['node-24-coverage', node24Coverage], ['node-24-consumers', node24Consumers]] as const) {
      expect(typeof job['runs-on']).toBe('string')
      expect(job['runs-on'], `${jobName} runs-on must use the Linux failover switch`).toContain('HYDRA_CI_FAILOVER_LINUX')
      expect(job['runs-on'], `${jobName} runs-on must not use the Windows failover switch`).not.toContain('HYDRA_CI_FAILOVER_WINDOWS')
      expect(job['runs-on']).toContain('vm-backup')
      expect(job['runs-on']).toContain("|| 'ubuntu-latest'")
      expect(job.if).toBeUndefined()
    }
    expect(aggregate['runs-on']).toContain('HYDRA_CI_FAILOVER_LINUX')
    expect(aggregate['runs-on']).not.toContain('HYDRA_CI_FAILOVER_WINDOWS')
    expect(aggregate['runs-on']).toContain('vm-backup')
    expect(aggregate.if).toBe('always()')
  })

  it('exempts push from cancellation in ci-master, so one master merge does not cancel the running drill', () => {
    const workflow = loadWorkflow('.github/workflows/ci-master.yml')
    const prWorkflow = loadWorkflow('.github/workflows/ci.yml')
    if (!isRecord(workflow.jobs) || !isRecord(workflow.concurrency)) {
      throw new TypeError('ci-master workflow must define jobs and a workflow-level concurrency block')
    }
    if (!isRecord(prWorkflow.jobs)) {
      throw new TypeError('ci workflow must define jobs')
    }

    // Cancellation applies to the whole superseded RUN, so this has to be
    // decided at workflow level and gated on the event: a job-level group
    // cannot exempt its job from its run being cancelled. Only push is exempt —
    // a drill takes longer than the interval between master merges. The negated
    // form is load-bearing: `== 'pull_request'` would also stop cancelling
    // workflow_dispatch, and a re-dispatched runner benchmark holds up to 12
    // larger runners for 15 minutes in this same group on master.
    expect(workflow.concurrency['cancel-in-progress']).toBe("${{ github.event_name != 'push' }}")

    // Primary CI cancels stale checks on the same ref, including direct pushes.
    expect(prWorkflow.concurrency).toMatchObject({
      'cancel-in-progress': true,
    })

    // Standby drills stay separate from primary push and PR validation.
    if (!isRecord(workflow.on) || !isRecord(prWorkflow.on)) {
      throw new TypeError('both CI workflows must define on')
    }
    expect(Object.keys(workflow.on).sort()).toEqual(['push', 'workflow_dispatch'])
    expect(Object.keys(prWorkflow.on).sort()).toEqual(['pull_request', 'push', 'workflow_dispatch'])
    expect(prWorkflow.on.push).toEqual({ branches: ['main', 'master', 'chore/rebrand-hydra'] })
    for (const [name, job] of Object.entries(prWorkflow.jobs)) {
      if (!isRecord(job)) throw new TypeError(`${name} must define a job`)
      if (['desktop', 'browser-cef', 'native-cef'].includes(name)) continue
      expect(job.if, `${name} must run on push and dispatch`).toBe(name === 'all-checks-passed' ? 'always()' : undefined)
    }

    // Neither drill may carry a job-level group: it would not exempt the job
    // from run-scoped cancellation.
    for (const name of ['serial-linux-selfhosted', 'serial-windows']) {
      const job = workflow.jobs[name]
      if (!isRecord(job)) throw new TypeError(`${name} must be defined`)
      expect(job.concurrency).toBeUndefined()
      // Both stay master-push-only; that is what makes the push carve-out safe.
      expect(job.if).toBe("github.event_name == 'push' && github.ref == 'refs/heads/master'")
    }

    // What bounds the cost of exempting push: a master push may only carry the
    // cache seeder and the two drills. Any job reachable on push would start
    // accumulating uncancelled runs, so the set is pinned here.
    const NOT_PUSH_REACHABLE = new Set([
      "github.event_name == 'workflow_dispatch' && inputs.suite == 'serial-macos'",
      "github.event_name == 'workflow_dispatch' && inputs.suite == 'larger-runner-benchmark'",
      "github.event_name == 'workflow_dispatch' && inputs.suite == 'consolidated-runner-benchmark'",
    ])
    const pushReachable = Object.entries(workflow.jobs)
      .filter(([, job]) => {
        if (!isRecord(job)) return false
        if (job.if === undefined) return true // unconditional: runs on every event
        if (job.if === false) return false // `if: false` parses as a boolean
        if (typeof job.if !== 'string') return true // unrecognized shape: surface it
        return !NOT_PUSH_REACHABLE.has(job.if.trim())
      })
      .map(([name]) => name)
      .sort()
    expect(pushReachable).toEqual(['serial-linux-selfhosted', 'serial-windows', 'wine-apt-cache'])

    // Why workflow_dispatch must keep cancelling: each benchmark fans out to a
    // dozen larger runners at once, in this same group on master. If it stopped
    // cancelling, a re-dispatch would queue ahead of a drill instead of
    // replacing the stale measurement.
    for (const name of ['larger-runner-benchmark', 'consolidated-runner-benchmark']) {
      const job = workflow.jobs[name]
      if (!isRecord(job) || !isRecord(job.strategy)) {
        throw new TypeError(`${name} must define a matrix strategy`)
      }
      expect(job.strategy['max-parallel']).toBe(12)
      expect(job['timeout-minutes']).toBe(15)
    }
  })

  it('keeps supported LSP source under native Windows coverage', () => {
    const config = readFileSync(resolve(root, 'vitest.config.ts'), 'utf8')

    expect(config).not.toContain('packages/lsp/lsp-stdio/src/connection.ts')
    expect(config).not.toContain('packages/lsp/lsp-stdio/src/index.ts')
    expect(config).not.toContain('packages/lsp/lsp-stdio/src/instance.ts')
  })

  it('requires one release-shaped Python runtime target on every pull request', () => {
    const workflow = loadWorkflow('.github/workflows/ci.yml')
    const pythonRuntime = workflowJob(workflow, 'python-runtime')
    const aggregate = workflowJob(workflow, 'all-checks-passed')
    if (!Array.isArray(aggregate.needs)) {
      throw new TypeError('CI aggregate must define required job dependencies')
    }

    expect(pythonRuntime).toMatchObject({
      name: 'python runtime / release-shaped Linux x64',
      uses: './.github/workflows/build-exe-for-python-sdk.yml',
      with: {
        targets: 'node24-linux-x64',
        ci: true,
      },
    })
    expect(aggregate.needs).toContain('python-runtime')
  })

  it('keeps every Vitest project process-isolated on native Windows', () => {
    const config = readFileSync(resolve(root, 'vitest.config.ts'), 'utf8')

    expect(config).not.toContain("pool: process.platform === 'win32' ? 'threads' : 'forks'")
    expect(config.match(/pool: 'forks'/g)).toHaveLength(2)
  })
})

describe('Python release workflows', () => {
  it('keeps complete wheel validation separate from protected public publication', () => {
    const workflow = loadWorkflow('.github/workflows/python-release.yml')
    const dispatch = workflowEvent(workflow, 'workflow_dispatch')
    const pullRequest = workflowEvent(workflow, 'pull_request')
    const build = workflowJob(workflow, 'build')
    const pythonCompat = workflowJob(workflow, 'python-compat')
    const validate = workflowJob(workflow, 'validate')
    const publishRuntime = workflowJob(workflow, 'publish-runtime')
    const publishSdk = workflowJob(workflow, 'publish-sdk')
    if (!isRecord(dispatch.inputs)
      || !isRecord(dispatch.inputs.publish)
      || !Array.isArray(pythonCompat.steps)
      || !Array.isArray(validate.steps)
      || !Array.isArray(publishRuntime.steps)
      || !Array.isArray(publishSdk.steps)) {
      throw new TypeError('Python release workflow must define publish input and release steps')
    }

    expect(dispatch.inputs.publish).toMatchObject({ type: 'boolean', default: false })
    expect(pullRequest).toEqual({ types: ['labeled'] })
    expect(build).toMatchObject({
      if: "github.event_name == 'workflow_dispatch' || github.event.label.name == 'python-release-dry-run'",
      uses: './.github/workflows/build-exe-for-python-sdk.yml',
      with: {
        targets: 'node24-linux-x64,node24-linux-arm64,node24-macos-arm64,node24-macos-x64',
        release: true,
      },
    })
    expect(pythonCompat.strategy).toMatchObject({ matrix: { python: ['3.10', '3.14'] } })
    const pythonCompatSteps = JSON.stringify(pythonCompat.steps)
    expect(pythonCompatSteps).toContain('dist/hydra_harness_sdk-$VERSION-py3-none-any.whl')
    expect(pythonCompatSteps).toContain('dist/hydra_harness_runtime_bin-$VERSION-py3-none-manylinux_2_28_x86_64.whl')
    expect(pythonCompatSteps).not.toContain('--find-links')
    const validateSteps = JSON.stringify(validate.steps)
    const authorize = validate.steps.filter(isRecord).find(step => step.name === 'Authorize publication request')
    if (!isRecord(authorize) || typeof authorize.run !== 'string') {
      throw new TypeError('Python release validation must authorize publication requests')
    }
    expect(validateSteps).toContain('PUBLIC_PYPI_RELEASE_ENABLED')
    expect(authorize).toMatchObject({
      env: {
        PYPI_PUBLISHER_REPOSITORY: '${{ vars.PYPI_PUBLISHER_REPOSITORY }}',
        REPOSITORY: '${{ github.repository }}',
      },
    })
    expect(authorize.run).toContain('[ "$REPOSITORY" = "$PYPI_PUBLISHER_REPOSITORY" ]')
    expect(validateSteps).toContain('100000000')
    expect(publishRuntime).toMatchObject({
      if: "github.event_name == 'workflow_dispatch' && inputs.publish",
      needs: 'validate',
      environment: 'pypi-runtime',
      permissions: { contents: 'read', 'id-token': 'write' },
    })
    expect(publishSdk).toMatchObject({
      if: "github.event_name == 'workflow_dispatch' && inputs.publish",
      needs: ['validate', 'publish-runtime'],
      environment: 'pypi',
      permissions: { contents: 'read', 'id-token': 'write' },
    })
    const runtimeSteps = publishRuntime.steps.filter(isRecord)
    const sdkSteps = publishSdk.steps.filter(isRecord)
    const runtimePublish = runtimeSteps.find(step => step.name === 'Publish runtime wheels')
    const sdkPublish = sdkSteps.find(step => step.name === 'Publish SDK wheel')
    const runtimeHashes = runtimeSteps.find(step => step.name === 'Verify release artifact hashes')
    const sdkHashes = sdkSteps.find(step => step.name === 'Verify release artifact hashes')
    expect([...runtimeSteps, ...sdkSteps].some(
      step => typeof step.uses === 'string' && step.uses.startsWith('actions/checkout@'),
    )).toBe(false)
    expect([...runtimeSteps, ...sdkSteps].filter(
      step => step.uses === 'pypa/gh-action-pypi-publish@release/v1',
    )).toHaveLength(2)
    expect(runtimePublish).toMatchObject({
      with: { 'packages-dir': 'dist/runtime/', attestations: false },
    })
    expect(sdkPublish).toMatchObject({
      with: { 'packages-dir': 'dist/sdk/', attestations: false },
    })
    expect(runtimeHashes).toMatchObject({ run: 'cd dist && sha256sum -c SHA256SUMS' })
    expect(sdkHashes).toMatchObject({ run: 'cd dist && sha256sum -c SHA256SUMS' })
  })

  it('exposes the native wheel builder to the release caller with normalized versions', () => {
    const workflow = loadWorkflow('.github/workflows/build-exe-for-python-sdk.yml')
    const call = workflowEvent(workflow, 'workflow_call')
    const plan = workflowJob(workflow, 'plan')
    const build = workflowJob(workflow, 'build')
    if (!isRecord(call.inputs) || !Array.isArray(plan.steps) || !Array.isArray(build.steps)) {
      throw new TypeError('Python wheel builder must define workflow_call inputs and plan steps')
    }

    const buildSteps: unknown[] = build.steps
    const manylinuxAddon = buildSteps.find(step => isRecord(step) && step.name === 'Rebuild Linux node-pty against manylinux 2.28')
    const macosCheck = buildSteps.find(step => isRecord(step) && step.name === 'Check macOS deployment target')
    const manylinuxSmoke = buildSteps.find(step => isRecord(step) && step.name === 'Run wheel in a manylinux 2.28 container')
    expect(call.inputs).toHaveProperty('targets')
    expect(call.inputs).toMatchObject({
      ci: { type: 'boolean', default: false },
      release: { type: 'boolean', default: false },
    })
    expect(workflow.concurrency).toMatchObject({
      group: 'build-single-exe-${{ github.workflow }}-${{ github.ref }}',
    })
    expect(plan.if).toContain('inputs.ci')
    expect(plan.if).toContain('inputs.release')
    expect(JSON.stringify(plan.steps)).toContain('pep440_version')
    const workflowJson = JSON.stringify(workflow)
    expect(workflowJson).toContain('macosx_14_0_arm64')
    expect(workflowJson).toContain('macosx_14_0_x86_64')
    expect(workflowJson).toContain('dist-python/$SDK_WHEEL')
    expect(workflowJson).toContain('dist-python/$RUNTIME_WHEEL')
    expect(workflowJson).toContain('/work/dist-python/$SDK_WHEEL')
    expect(workflowJson).toContain('/work/dist-python/$RUNTIME_WHEEL')
    expect(workflowJson).not.toContain('--find-links dist-python')
    expect(workflowJson).not.toContain('--find-links /work/dist-python')
    expect(manylinuxAddon).toMatchObject({ if: "runner.os == 'Linux'" })
    expect(JSON.stringify(manylinuxAddon)).toContain('manylinux_2_28_x86_64')
    expect(JSON.stringify(manylinuxAddon)).toContain('manylinux_2_28_aarch64')
    expect(JSON.stringify(manylinuxAddon)).toContain('npm_config_build_from_source=true pnpm run install')
    expect(JSON.stringify(manylinuxAddon)).toContain('$HOME/setup-pnpm:$HOME/setup-pnpm:ro')
    expect(JSON.stringify(manylinuxAddon)).toContain('node-pty-glibc-versions.txt')
    expect(JSON.stringify(manylinuxAddon)).toContain('le 2.28')
    expect(macosCheck).toMatchObject({ if: "runner.os == 'macOS'" })
    expect(JSON.stringify(macosCheck)).toContain('scripts/check-macos-deployment-target.py')
    expect(JSON.stringify(macosCheck)).toContain('--platform-tag')
    expect(JSON.stringify(macosCheck)).toContain('$EXE-spawn-helper')
    expect(manylinuxSmoke).toMatchObject({ if: "runner.os == 'Linux'" })
    expect(JSON.stringify(manylinuxSmoke)).toContain('-e HYDRA_TELEMETRY_DISABLED')
  })

  it('uses the shared macOS deployment-target check in GitLab', () => {
    const workflow = loadWorkflow('.gitlab-ci.yml')
    const runtimeWheel = workflow['.runtime-wheel']
    if (!isRecord(runtimeWheel) || !Array.isArray(runtimeWheel.script)) {
      throw new TypeError('GitLab CI must define the runtime wheel script')
    }
    const runtimeScript: unknown[] = runtimeWheel.script
    const macosCheck = runtimeScript.find(
      step => typeof step === 'string' && step.includes('macos-arm64) MACOS_PLATFORM_TAG='),
    )
    if (typeof macosCheck !== 'string') {
      throw new TypeError('GitLab CI must check the macOS deployment target')
    }

    expect(macosCheck).toContain('scripts/check-macos-deployment-target.py')
    expect(macosCheck).toContain('macos-x64) MACOS_PLATFORM_TAG=macosx_14_0_x86_64')
    expect(macosCheck).toContain('--platform-tag')
    expect(macosCheck).toContain('"$EXE" "$EXE-spawn-helper"')
  })
})

describe('Issue lifecycle workflow', () => {
  it('runs the lifecycle job on every PR/review event but gates token and board steps', () => {
    const lifecycle = loadWorkflow('.github/workflows/issue-lifecycle.yml')
    const policy = loadWorkflow('.github/workflows/issue-policy.yml')
    const lifecycleJob = workflowJob(lifecycle, 'lifecycle')
    if (!Array.isArray(lifecycleJob.steps)) throw new TypeError('Issue lifecycle job must define steps')

    // The job has no job-level `if`, so it is listed on every pull_request /
    // pull_request_review event and reports success instead of a gray skip. The
    // write-capable steps are gated at step level so approved/commented reviews
    // never mint a Project/Issue App token nor touch the board.
    expect(lifecycle.on).toHaveProperty('pull_request')
    expect(lifecycle.on).toHaveProperty('pull_request_review')
    expect(lifecycleJob.if).toBeUndefined()
    // Keep the subscription-type gates: issue-lifecycle does not re-subscribe
    // ready_for_review (issue-policy owns that) and only reacts to submitted
    // review events.
    const lifecyclePullRequest = workflowEvent(lifecycle, 'pull_request')
    const lifecycleReview = workflowEvent(lifecycle, 'pull_request_review')
    expect(lifecyclePullRequest.types).not.toContain('ready_for_review')
    expect(lifecyclePullRequest.types).toContain('review_requested')
    expect(lifecycleReview.types).toEqual(['submitted'])
    // The App credentials are repository configuration this checkout does not
    // carry, so the gate also requires them: an unset variable would otherwise
    // fail `create-github-app-token` on an empty `client-id` and red the job.
    const gated = "${{ (github.event_name != 'pull_request_review' || github.event.review.state == 'changes_requested') && vars.HYDRA_ISSUE_APP_CLIENT_ID != '' }}"
    const steps = lifecycleJob.steps.filter(isRecord)
    const tokenStep = steps.find(s => s.name === 'Create project token')
    const handleStep = steps.find(s => s.name === 'Handle repository event')
    expect(tokenStep).toMatchObject({ if: gated })
    expect(handleStep).toMatchObject({ if: gated })

    // issue-policy owns PR validation; it is read-only and a real gate.
    const policyPullRequest = workflowEvent(policy, 'pull_request')
    expect(policyPullRequest.types).toContain('ready_for_review')
  })
})

describe('npm release workflows', () => {
  it('dispatches publication from the new release tag after packing succeeds', () => {
    const workflow = loadWorkflow('.github/workflows/release.yml')
    const tag = workflowJob(workflow, 'tag')
    expect(workflow.permissions).toEqual({ contents: 'read' })
    expect(tag.needs).toBe('pack')
    expect(tag.if).toBe("github.event_name == 'push' && github.ref == 'refs/heads/main'")
    expect(tag.permissions).toEqual({ contents: 'write', actions: 'write' })
    if (!Array.isArray(tag.steps)) throw new TypeError('Release tagging must define steps')
    const dispatch = tag.steps.filter(isRecord).find(step => step.run !== undefined)
    expect(dispatch?.env).toEqual({ GH_TOKEN: '${{ github.token }}' })
    expect(dispatch?.run).toContain('gh workflow run release-publish.yml --ref "$tag"')
    expect(dispatch?.run).toMatch(/git push origin "refs\/tags\/\$tag"[\s\S]*gh workflow run/)
    expect(dispatch?.run).toMatch(/if git ls-remote[\s\S]*exit 0[\s\S]*fi[\s\S]*gh workflow run/)
  })

  it('uses smoke-tested platform packages from the release commit before publishing the npm CLI', () => {
    const release = loadWorkflow('.github/workflows/release-publish.yml')
    expect(workflowJob(release, 'desktop').uses).toBe('./.github/workflows/desktop.yml')
    const pack = workflowJob(release, 'pack')
    expect(pack.needs).toBe('desktop')
    const desktop = workflowJob(loadWorkflow('.github/workflows/desktop.yml'), 'desktop')
    if (!Array.isArray(pack.steps) || !Array.isArray(desktop.steps)) throw new TypeError('Missing release steps')
    const native = desktop.steps.filter(isRecord)
    const steps = pack.steps.filter(isRecord)
    const upload = native.findIndex(step => isRecord(step.with) && step.with.name === 'hydra-npm-desktop-${{ matrix.target }}')
    const smoke = native.findIndex(step => String(step.run).includes('pack-desktop.ts "${{ env.NATIVE_STAGE }}" dist/npm-desktop'))
    expect(smoke).toBeGreaterThan(-1)
    expect(upload).toBeGreaterThan(smoke)
    expect(native[upload]).toMatchObject({ with: { path: 'dist/npm-desktop/*.tgz', 'if-no-files-found': 'error' } })
    const download = steps.findIndex(step => isRecord(step.with) && step.with.pattern === 'hydra-npm-desktop-*')
    expect(steps[download]).toMatchObject({ with: { path: 'dist/npm-desktop', 'merge-multiple': true } })
    expect(steps.findIndex(step => String(step.run).includes('--desktop dist/npm-desktop'))).toBeGreaterThan(download)
  })

  it('checks the protected npm token without publishing', () => {
    const verify = workflowJob(loadWorkflow('.github/workflows/npm-connection.yml'), 'verify')
    expect(verify.environment).toBe('NPM_TOKEN')
    if (!Array.isArray(verify.steps)) throw new TypeError('npm verification must define steps')
    expect(verify.steps.filter(isRecord).filter(step => step.run !== undefined)).toEqual([{
      name: 'Authenticate npm access token',
      env: { NODE_AUTH_TOKEN: '${{ secrets.NPM_TOKEN }}' },
      run: 'npm whoami',
    }])
  })

  it('keeps publication tag/dispatch-only and pack in the PR workflow', () => {
    // pack stays in the PR/master release workflows so a PR proves the set packs.
    // hydra's release.yml also tags and dispatches a version bump on main once
    // pack succeeds; the vendor sequence has no tag job.
    const expectedJobs: Record<string, string[]> = {
      'release.yml': ['pack', 'tag'],
      'release-vendor.yml': ['pack'],
    }
    for (const [file, jobs] of Object.entries(expectedJobs)) {
      const workflow = loadWorkflow(`.github/workflows/${file}`)
      if (!isRecord(workflow.jobs)) throw new TypeError(`${file} must define jobs`)
      expect(Object.keys(workflow.jobs).sort()).toEqual(jobs)
    }

    // publication is never a PR check and keeps the NPM_TOKEN environment plus
    // the shared dist-tag group. hydra's release-publish.yml also triggers from
    // a manually pushed hydra-v* tag; the vendor sequence stays
    // workflow_dispatch-only.
    const expectedOn: Record<string, string[]> = {
      'release-publish.yml': ['workflow_dispatch', 'push'],
      'release-vendor-publish.yml': ['workflow_dispatch'],
    }
    for (const [file, on] of Object.entries(expectedOn)) {
      const workflow = loadWorkflow(`.github/workflows/${file}`)
      if (!isRecord(workflow.on) || !isRecord(workflow.jobs)) throw new TypeError(`${file} must define on and jobs`)
      expect(Object.keys(workflow.on)).toEqual(on)
      const publish = workflow.jobs.publish
      if (!isRecord(publish)) throw new TypeError(`${file} must define a publish job`)
      expect(publish.environment).toBe('NPM_TOKEN')
      expect(publish.concurrency).toMatchObject({ group: 'Release-publish' })
    }
  })
})

describe('Documentation site publication', () => {
  it('deploys Pages from main pushes and manual dispatches', () => {
    const workflow = loadWorkflow('.github/workflows/docs-pages.yml')
    const build = workflowJob(workflow, 'build')
    const deploy = workflowJob(workflow, 'deploy')
    if (!isRecord(workflow.on) || !isRecord(workflow.env) || !Array.isArray(build.steps)) {
      throw new TypeError('Documentation deployment must define on, env, and build steps')
    }

    expect(Object.keys(workflow.on).sort()).toEqual(['push', 'workflow_dispatch'])
    expect(workflow.on.push).toMatchObject({ branches: ['main'] })

    const steps = build.steps.filter(isRecord)
    const verify = steps.find(step => step.name === 'Verify release version')
    const checkout = steps.find(
      step => typeof step.uses === 'string' && step.uses.startsWith('actions/checkout@'),
    )
    expect(verify).toBeUndefined()
    expect(checkout).toMatchObject({ with: { 'fetch-depth': 1, submodules: true } })

    // Projected source links stay on the public repository's default branch.
    expect(workflow.env.DOCS_REPOSITORY_REF).toBe('main')

    expect(deploy.environment).toMatchObject({ name: 'github-pages' })
  })
})

function git(cwd: string, ...args: string[]): string {
  const result = spawnSync('git', ['-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.test',
    '-c', 'commit.gpgsign=false', ...args], { cwd, encoding: 'utf8' })
  expect(result.status, result.stderr).toBe(0)
  return result.stdout.trim()
}

function loadWorkflow(path: string): Record<string, unknown> {
  const workflow: unknown = yaml.load(readFileSync(resolve(root, path), 'utf8'))
  if (!isRecord(workflow)) throw new TypeError(`${path} must define a workflow`)
  return workflow
}

function workflowEvent(workflow: Record<string, unknown>, event: string): Record<string, unknown> {
  if (!isRecord(workflow.on) || !isRecord(workflow.on[event])) {
    throw new TypeError(`workflow must define the ${event} event`)
  }
  return workflow.on[event]
}

function workflowJob(workflow: Record<string, unknown>, job: string): Record<string, unknown> {
  if (!isRecord(workflow.jobs) || !isRecord(workflow.jobs[job])) {
    throw new TypeError(`workflow must define the ${job} job`)
  }
  return workflow.jobs[job]
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}
