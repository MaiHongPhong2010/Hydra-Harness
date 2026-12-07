param(
    [Parameter(Mandatory)][string] $CliArchive,
    [Parameter(Mandatory)][string] $Destination,
    [string] $CefTargetDir,
    [string] $DesktopTargetDir
)

$ErrorActionPreference = 'Stop'
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { throw 'Build the preview on Windows x64.' }
$checkout = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../..')).Path
$archive = (Resolve-Path -LiteralPath $CliArchive).Path
$destinationPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)
if ([IO.Path]::GetExtension($destinationPath) -ne '.zip' -or (Test-Path -LiteralPath $destinationPath)) {
    throw 'The preview destination must be a new .zip file.'
}
if (!$CefTargetDir) { $CefTargetDir = Join-Path $checkout '.hydra-build/cef-lab' }
if (!$DesktopTargetDir) { $DesktopTargetDir = Join-Path $checkout '.hydra-build/desktop-native' }
$worker = @('release/build', 'release') | ForEach-Object {
    Join-Path $CefTargetDir $_
} | Where-Object { Test-Path -LiteralPath (Join-Path $_ 'hydra_cef_worker.exe') } | Select-Object -First 1
if (!$worker) { throw 'Build the lab worker with build-cef.ps1 -Release before packing.' }
$cef = Get-Content -LiteralPath (Join-Path $worker 'archive.json') -Raw | ConvertFrom-Json
if ($cef.name -notmatch '\+g([0-9a-f]+)\+chromium-') { throw 'Expected a CEF source revision in archive.json.' }
$cefRevision = $Matches[1]

$desktopSource = Join-Path $checkout 'apps/desktop'
$desktopExecutable = Join-Path $DesktopTargetDir 'release/hydra-desktop.exe'
if (!(Test-Path -LiteralPath $desktopExecutable -PathType Leaf)) {
    throw 'Build the Windows x64 preview Desktop executable in release mode before packing.'
}
$desktopPackage = Get-Content -Raw -LiteralPath (Join-Path $desktopSource 'package.json') | ConvertFrom-Json
$terminal = Get-Content -Raw -LiteralPath (Join-Path $desktopSource 'node_modules/node-pty/package.json') | ConvertFrom-Json

$destinationDirectory = (Resolve-Path -LiteralPath (Split-Path -Parent $destinationPath)).ProviderPath
$stage = Join-Path $destinationDirectory ('.cef-stage-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    npm.cmd install --prefix $stage --no-audit --no-fund --ignore-scripts --package-lock=false $archive "node-pty@$($terminal.version)"
    if ($LASTEXITCODE -ne 0) { throw 'Installing the preview npm packages failed.' }
    $app = Join-Path $stage 'node_modules/@hydraharness/harness'
    $desktop = Join-Path $app 'node_modules/@hydraharness/harness-desktop'
    New-Item -ItemType Directory -Path $desktop | Out-Null
    foreach ($item in @('package.json') + $desktopPackage.files) {
        if ($item -eq 'bin/hydra-desktop.exe') { continue }
        $target = Join-Path $desktop $item
        $null = New-Item -ItemType Directory -Path (Split-Path -Parent $target) -Force
        Copy-Item -LiteralPath (Join-Path $desktopSource $item) -Destination $target -Recurse
    }

    $lab = Join-Path $app 'packages/experimental/browser-lab'
    $runtime = Join-Path $app '.hydra-build/cef-lab/debug/build'
    New-Item -ItemType Directory -Path (Join-Path $lab 'lib'), $runtime -Force | Out-Null
    foreach ($file in 'build-cef.ps1', 'forget-site.mjs', 'package.json', 'lib/index.js') {
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination (Join-Path $lab $file)
    }
    foreach ($file in 'hydra_cef_worker.exe', 'hydra_cef_worker.dll', 'libcef.dll', 'chrome_elf.dll',
        'chrome_100_percent.pak', 'chrome_200_percent.pak', 'resources.pak', 'icudtl.dat',
        'v8_context_snapshot.bin', 'd3dcompiler_47.dll', 'dxcompiler.dll', 'vk_swiftshader.dll',
        'vk_swiftshader_icd.json', 'vulkan-1.dll', 'locales', 'profile-data', 'CREDITS.html', 'archive.json') {
        Copy-Item -LiteralPath (Join-Path $worker $file) -Destination $runtime -Recurse
    }
    Invoke-WebRequest -Uri "https://raw.githubusercontent.com/chromiumembedded/cef/$cefRevision/LICENSE.txt" -OutFile (Join-Path $runtime 'LICENSE-CEF.txt')
    Copy-Item -LiteralPath $desktopExecutable -Destination (Join-Path $stage 'Hydra.exe')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'launch-preview.ps1') -Destination (Join-Path $stage 'Launch-Hydra.ps1')
    Copy-Item -LiteralPath (Join-Path $checkout 'LICENSE'), (Join-Path $checkout 'THIRD_PARTY_NOTICES.md') -Destination $stage
    $previewArchive = Join-Path $stage 'preview.zip'
    & tar.exe -a -cf $previewArchive -C $stage node_modules Hydra.exe Launch-Hydra.ps1 LICENSE THIRD_PARTY_NOTICES.md
    if ($LASTEXITCODE -ne 0) { throw 'Creating the Windows preview archive failed.' }
    [IO.File]::Move($previewArchive, $destinationPath)
    Get-FileHash -Algorithm SHA256 -LiteralPath $destinationPath
} finally {
    try {
        Remove-Item -LiteralPath $stage -Recurse -Force
    } catch {
        Write-Warning "Could not remove preview staging directory $stage. $($_.Exception.Message)"
    }
}
