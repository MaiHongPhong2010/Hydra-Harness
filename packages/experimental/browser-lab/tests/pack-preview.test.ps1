$ErrorActionPreference = 'Stop'
$packScript = Join-Path $PSScriptRoot '../pack-preview.ps1'
$fixture = [IO.Directory]::CreateTempSubdirectory('hydra-pack-').FullName
$realTar = (Get-Command tar.exe -CommandType Application | Select-Object -First 1).Source
$failArchive = $false

function npm.cmd {
    if (@($args | Where-Object { $_ -match '^electron(@|$)' }).Count -ne 0) { throw 'Preview must not install Electron.' }
    $stage = $args[2]
    if ((Split-Path -Parent $stage) -ne (Split-Path -Parent $destination)) { throw 'Staging escaped the destination directory.' }
    $app = Join-Path $stage 'node_modules/@hydraharness/harness'
    New-Item -ItemType Directory -Path $app -Force | Out-Null
    $global:LASTEXITCODE = 0
}

function Invoke-WebRequest {
    param([string] $Uri, [string] $OutFile)
    Set-Content -LiteralPath $OutFile -Value 'fixture license'
}

function tar.exe {
    if ($failArchive) {
        Set-Content -LiteralPath $args[2] -Value 'partial archive'
        $global:LASTEXITCODE = 9
        return
    }
    & $realTar @args
}

function Write-FixtureFile($Path, $Value = 'fixture') {
    New-Item -ItemType Directory -Path (Split-Path -Parent $Path) -Force | Out-Null
    Set-Content -LiteralPath $Path -Value $Value
}

try {
    $checkout = Join-Path $fixture 'source'
    $lab = Join-Path $checkout 'packages/experimental/browser-lab'
    foreach ($file in 'build-cef.ps1', 'forget-site.mjs', 'package.json', 'lib/index.js', 'launch-preview.ps1') {
        Write-FixtureFile (Join-Path $lab $file)
    }
    Copy-Item -LiteralPath $packScript -Destination $lab
    Write-FixtureFile "$checkout/LICENSE"
    Write-FixtureFile "$checkout/THIRD_PARTY_NOTICES.md"
    Write-FixtureFile "$checkout/apps/desktop/package.json" '{"files":["native-launcher.cjs"]}'
    Write-FixtureFile "$checkout/apps/desktop/native-launcher.cjs"
    Write-FixtureFile "$checkout/apps/desktop/node_modules/node-pty/package.json" '{"version":"1.0.0"}'
    $cefTarget = Join-Path $fixture 'cache/worker'
    $desktopTarget = Join-Path $fixture 'cache/desktop'
    $worker = Join-Path $cefTarget 'release/build'
    foreach ($file in 'hydra_cef_worker.exe', 'hydra_cef_worker.dll', 'libcef.dll', 'chrome_elf.dll',
        'chrome_100_percent.pak', 'chrome_200_percent.pak', 'resources.pak', 'icudtl.dat',
        'v8_context_snapshot.bin', 'd3dcompiler_47.dll', 'dxcompiler.dll', 'vk_swiftshader.dll',
        'vk_swiftshader_icd.json', 'vulkan-1.dll', 'locales/en-US.pak', 'profile-data/manifest.json', 'CREDITS.html') {
        Write-FixtureFile (Join-Path $worker $file)
    }
    Write-FixtureFile "$worker/archive.json" '{"name":"cef+gabcdef+chromium-test"}'
    Write-FixtureFile "$desktopTarget/release/hydra-desktop.exe"
    Write-FixtureFile "$fixture/hydra.tgz"
    Write-FixtureFile "$fixture/out/keep.txt"
    $destination = Join-Path $fixture 'out/preview.zip'
    $packArguments = @{
        CliArchive = "$fixture/hydra.tgz"
        Destination = $destination
        CefTargetDir = $cefTarget
        DesktopTargetDir = $desktopTarget
    }

    $failArchive = $true
    try {
        & "$lab/pack-preview.ps1" @packArguments
        throw 'Packing succeeded with a failing archiver.'
    } catch {
        if ($_.Exception.Message -ne 'Creating the Windows preview archive failed.') { throw }
    }
    if (Test-Path -LiteralPath $destination) { throw 'A failed pack published an incomplete ZIP.' }
    if (Get-ChildItem -LiteralPath "$fixture/out" -Force -Filter '.cef-stage-*') { throw 'A failed pack retained staging.' }

    $failArchive = $false
    $hash = & "$lab/pack-preview.ps1" @packArguments
    $entries = & $realTar -tf $destination
    if ($LASTEXITCODE -ne 0 -or $entries -notcontains 'Hydra.exe' -or !($entries -match '/libcef\.dll$')) {
        throw 'The published ZIP is missing required preview files.'
    }
    if ($hash.Hash -ne (Get-FileHash -LiteralPath $destination).Hash) { throw 'The preview hash differs.' }
    if (Get-ChildItem -LiteralPath "$fixture/out" -Force -Filter '.cef-stage-*') { throw 'A successful pack retained staging.' }
    if (!(Test-Path -LiteralPath "$fixture/out/keep.txt")) { throw 'Packing removed an unrelated file.' }
    try {
        & "$lab/pack-preview.ps1" @packArguments
        throw 'Packing accepted an existing destination.'
    } catch {
        if ($_.Exception.Message -ne 'The preview destination must be a new .zip file.') { throw }
    }
    if ($hash.Hash -ne (Get-FileHash -LiteralPath $destination).Hash) { throw 'Packing altered an existing ZIP.' }
    'Preview staging and retry verified.'
} finally {
    Remove-Item -LiteralPath $fixture -Recurse -Force
}
