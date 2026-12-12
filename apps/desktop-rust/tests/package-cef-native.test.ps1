param([Parameter(Mandatory)][string] $TemporaryRoot)

$ErrorActionPreference = 'Stop'
$temporary = (Resolve-Path -LiteralPath $TemporaryRoot).ProviderPath
$fixture = Join-Path $temporary ('native-cef-package-test-' + [guid]::NewGuid().ToString('N'))
$source = Join-Path $fixture 'source/apps/desktop-rust'

function Write-NativeCefFixture([string] $Path, [string] $Value = 'fixture') {
    $null = New-Item -ItemType Directory -Path (Split-Path -Parent $Path) -Force
    [IO.File]::WriteAllText($Path, $Value)
}

function Assert-NativeCefFailure([scriptblock] $Operation, [string] $Pattern) {
    try { & $Operation } catch {
        if ($_.Exception.Message -notmatch $Pattern) { throw }
        return
    }
    throw "Expected the operation to reject with $Pattern"
}

try {
    $null = New-Item -ItemType Directory -Path $source -Force
    foreach ($name in 'package-cef-native.ps1', 'launch-cef-native.ps1', 'CEF.md') {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot "../$name") -Destination $source
    }
    $null = New-Item -ItemType Directory -Path (Join-Path $source 'tests')
    $ci = Join-Path $source 'tests/ci-cef-package.ps1'
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'ci-cef-package.ps1') -Destination $ci
    foreach ($name in 'LICENSE', 'THIRD_PARTY_NOTICES.md') { Write-NativeCefFixture (Join-Path $fixture "source/$name") }
    Write-NativeCefFixture (Join-Path $source 'package-native.mjs') @'
import fs from 'node:fs';
import path from 'node:path';
const [desktop, host, frontend, output] = process.argv.slice(2);
if (!fs.existsSync(desktop) || !fs.existsSync(host) || !fs.existsSync(frontend)) process.exit(7);
fs.mkdirSync(output);
for (const file of [desktop, host]) fs.copyFileSync(file, path.join(output, path.basename(file)));
fs.writeFileSync(path.join(output, 'hydra-native.json'), '{}');
'@
    $runtime = Join-Path $fixture 'runtime'
    foreach ($name in 'hydra_cef_worker.exe', 'hydra_cef_worker.dll', 'libcef.dll', 'chrome_elf.dll',
        'chrome_100_percent.pak', 'chrome_200_percent.pak', 'resources.pak', 'icudtl.dat',
        'v8_context_snapshot.bin', 'd3dcompiler_47.dll', 'dxcompiler.dll', 'vk_swiftshader.dll',
        'vk_swiftshader_icd.json', 'vulkan-1.dll', 'CREDITS.html', 'LICENSE-CEF.txt',
        'locales/en-US.pak', 'profile-data/manifest.json', 'profile-data/clear.html', 'profile-data/devtools.html',
        'profile-data/devtools.js', 'node.exe', 'locales/node.exe', 'profile-data/node.exe') {
        Write-NativeCefFixture (Join-Path $runtime $name)
    }
    Write-NativeCefFixture (Join-Path $runtime 'archive.json') '{"name":"cef+gabcdef+chromium-test"}'
    $ciRuntime = Join-Path $fixture 'ci-runtime'
    Write-NativeCefFixture (Join-Path $ciRuntime 'archive.json') '{"name":"unknown"}'
    $ciReceipts = Join-Path $fixture 'ci-receipts'
    Assert-NativeCefFailure {
        & $ci -NativeDirectory $source -CefRuntimeDirectory $ciRuntime -TemporaryRoot $fixture -ReceiptsDirectory $ciReceipts
    } 'source revision'
    $ciResult = Get-Content -LiteralPath (Join-Path $ciReceipts 'summary.json') -Raw | ConvertFrom-Json
    if ($ciResult.status -ne 'failed' -or $ciResult.checks.Count -ne 0) {
        throw 'The CI fixture did not record a failed setup.'
    }
    $desktop = Join-Path $fixture 'hydra-desktop-rust.exe'
    $hostExecutable = Join-Path $fixture 'hydra-host-rust.exe'
    $frontend = Join-Path $fixture 'web'
    Write-NativeCefFixture $desktop
    Write-NativeCefFixture $hostExecutable
    Write-NativeCefFixture (Join-Path $frontend 'index.html')
    $output = Join-Path $fixture 'package'
    $parameters = @{ DesktopExecutable = $desktop; HostExecutable = $hostExecutable; FrontendDirectory = $frontend
        CefRuntimeDirectory = $runtime; Destination = $output }
    $pack = Join-Path $source 'package-cef-native.ps1'
    $result = & $pack @parameters
    if (!(Test-Path -LiteralPath $result.Desktop) -or !(Test-Path -LiteralPath $result.Worker)) {
        throw 'The package is missing its documented executable paths.'
    }
    if (Test-Path -LiteralPath (Join-Path $output 'cef/node.exe')) { throw 'The packer copied an unlisted runtime file.' }
    foreach ($name in 'locales/node.exe', 'profile-data/node.exe') {
        if (Test-Path -LiteralPath (Join-Path $output "cef/$name")) { throw 'The packer copied an unlisted runtime child.' }
    }
    foreach ($name in 'Launch-Hydra-CEF.ps1', 'README.md', 'LICENSE', 'THIRD_PARTY_NOTICES.md', 'cef/LICENSE-CEF.txt') {
        if (!(Test-Path -LiteralPath (Join-Path $output $name))) { throw "Missing package member $name" }
    }
    Assert-NativeCefFailure { & $pack @parameters } 'destination must be absent'
    $parameters.Destination = Join-Path $fixture 'missing-license'
    Remove-Item -LiteralPath (Join-Path $runtime 'LICENSE-CEF.txt')
    Assert-NativeCefFailure { & $pack @parameters } 'does not exist'
    if (Test-Path -LiteralPath $parameters.Destination) { throw 'The invalid package was published.' }
    Write-NativeCefFixture (Join-Path $runtime 'LICENSE-CEF.txt')
    $parameters.FrontendDirectory = Join-Path $fixture 'missing-web'
    Assert-NativeCefFailure { & $pack @parameters } 'Packaging the native Desktop and Host failed'
    if (Test-Path -LiteralPath $parameters.Destination) { throw 'A failed frontend assembly was published.' }
    if (Get-ChildItem -LiteralPath $fixture -Force | Where-Object {$_.Name -match '^\.native-cef-stage-|\.native-cef-lock$'}) {
        throw 'Packaging retained staging or a lock.'
    }
    $savedHome = $env:HYDRA_HOME
    $savedWorker = $env:HYDRA_RUST_CEF_WORKER
    try {
        $env:HYDRA_HOME = 'relative-profile'
        $launcher = Join-Path $output 'Launch-Hydra-CEF.ps1'
        Assert-NativeCefFailure { & $launcher } 'profile directory must be absolute'
        if ($env:HYDRA_HOME -ne 'relative-profile' -or $env:HYDRA_RUST_CEF_WORKER -ne $savedWorker) {
            throw 'Rejected launch changed the caller environment.'
        }
        $probe = Join-Path $output 'launch-probe.ps1'
        Write-NativeCefFixture $probe ([IO.File]::ReadAllText($launcher).Replace('hydra-desktop-rust.exe', 'probe.cmd'))
        Write-NativeCefFixture (Join-Path $output 'native/probe.cmd') @'
@echo off
if not "%~1"=="--smoke" exit /b 11
if not "%~2"=="" exit /b 12
if not exist "%HYDRA_RUST_CEF_WORKER%" exit /b 13
if "%HYDRA_HOME%"=="relative-profile" exit /b 14
exit /b 0
'@
        & $probe -Smoke -ProfileDirectory $fixture
        Assert-NativeCefFailure { & $probe -ProfileDirectory $fixture } 'code 11'
        if ($env:HYDRA_HOME -ne 'relative-profile' -or $env:HYDRA_RUST_CEF_WORKER -ne $savedWorker) {
            throw 'Launcher did not restore the caller environment.'
        }
        Remove-Item -LiteralPath (Join-Path $output 'cef/hydra_cef_worker.exe')
        Assert-NativeCefFailure { & $launcher -Smoke } 'package is incomplete'
    } finally {
        $env:HYDRA_HOME = $savedHome
        $env:HYDRA_RUST_CEF_WORKER = $savedWorker
    }
    'Native CEF package publication, notices, failure cleanup, runtime allowlist and launch rejection verified.'
} finally {
    $resolvedFixture = (Get-Item -LiteralPath $fixture -Force).FullName
    if ((Split-Path -Parent $resolvedFixture) -ne $temporary -or !(Split-Path -Leaf $resolvedFixture).StartsWith('native-cef-package-test-')) {
        throw 'The package fixture escaped its temporary root.'
    }
    Remove-Item -LiteralPath $resolvedFixture -Recurse -Force
}
