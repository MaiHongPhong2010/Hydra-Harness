param(
    [Parameter(Mandatory)][string] $DesktopExecutable,
    [Parameter(Mandatory)][string] $HostExecutable,
    [Parameter(Mandatory)][string] $FrontendDirectory,
    [Parameter(Mandatory)][string] $CefRuntimeDirectory,
    [Parameter(Mandatory)][string] $Destination
)

$ErrorActionPreference = 'Stop'
if (![OperatingSystem]::IsWindows() -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'Package native CEF on Windows x64.'
}
$nodeExecutable = (Get-Command node -CommandType Application | Select-Object -First 1).Source
$checkout = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).ProviderPath
$runtime = (Resolve-Path -LiteralPath $CefRuntimeDirectory).ProviderPath
$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)
$parent = (Resolve-Path -LiteralPath (Split-Path -Parent $output)).ProviderPath
$output = Join-Path $parent (Split-Path -Leaf $output)
if (Test-Path -LiteralPath $output) { throw 'The native CEF package destination must be absent.' }

function Get-NativeCefInput([string] $Path, [bool] $Directory = $false) {
    $entry = Get-Item -LiteralPath $Path -Force
    if (($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0 -or $entry.PSIsContainer -ne $Directory) {
        throw "Expected an unlinked native CEF input at $Path"
    }
    if (!$Directory -and $entry.Length -eq 0) { throw "The native CEF input is empty at $Path" }
    return $entry
}

$files = @('hydra_cef_worker.exe', 'hydra_cef_worker.dll', 'libcef.dll', 'chrome_elf.dll',
    'chrome_100_percent.pak', 'chrome_200_percent.pak', 'resources.pak', 'icudtl.dat',
    'v8_context_snapshot.bin', 'd3dcompiler_47.dll', 'dxcompiler.dll', 'vk_swiftshader.dll',
    'vk_swiftshader_icd.json', 'vulkan-1.dll', 'CREDITS.html', 'archive.json', 'LICENSE-CEF.txt')
$directories = @('locales', 'profile-data')
$null = Get-NativeCefInput $runtime $true
foreach ($name in $files) { $null = Get-NativeCefInput (Join-Path $runtime $name) }
foreach ($name in $directories) {
    $directory = Join-Path $runtime $name
    $null = Get-NativeCefInput $directory $true
    foreach ($entry in Get-ChildItem -LiteralPath $directory -Recurse -Force) {
        $null = Get-NativeCefInput $entry.FullName $entry.PSIsContainer
    }
}
$runtimeFiles = @($files) + @('profile-data/manifest.json', 'profile-data/clear.html', 'profile-data/devtools.html', 'profile-data/devtools.js')
$locales = @(Get-ChildItem -LiteralPath (Join-Path $runtime 'locales') -File -Filter '*.pak')
if ($locales.Count -eq 0) { throw 'The CEF runtime requires locale PAK files.' }
$runtimeFiles += @($locales | ForEach-Object { 'locales/' + $_.Name })
foreach ($name in $runtimeFiles) { $null = Get-NativeCefInput (Join-Path $runtime $name) }
$archive = Get-Content -LiteralPath (Join-Path $runtime 'archive.json') -Raw | ConvertFrom-Json
if ($archive.name -notmatch '\+g[0-9a-f]+\+chromium-') { throw 'Expected a CEF revision in archive.json.' }
foreach ($name in 'LICENSE', 'THIRD_PARTY_NOTICES.md') { $null = Get-NativeCefInput (Join-Path $checkout $name) }
$lockPath = Join-Path $parent ('.' + (Split-Path -Leaf $output) + '.native-cef-lock')
$lock = [IO.File]::Open($lockPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
$stage = Join-Path $parent ('.native-cef-stage-' + [guid]::NewGuid().ToString('N'))
try {
    if (Test-Path -LiteralPath $output) { throw 'The native CEF package destination must be absent.' }
    $null = New-Item -ItemType Directory -Path $stage
    $native = Join-Path $stage 'native'
    & $nodeExecutable (Join-Path $PSScriptRoot 'package-native.mjs') $DesktopExecutable $HostExecutable $FrontendDirectory $native | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Packaging the native Desktop and Host failed.' }
    $cef = Join-Path $stage 'cef'
    $null = New-Item -ItemType Directory -Path $cef
    foreach ($name in $runtimeFiles) {
        $target = Join-Path $cef $name
        $null = New-Item -ItemType Directory -Path (Split-Path -Parent $target) -Force
        Copy-Item -LiteralPath (Join-Path $runtime $name) -Destination $target
    }
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'launch-cef-native.ps1') -Destination (Join-Path $stage 'Launch-Hydra-CEF.ps1')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'CEF.md') -Destination (Join-Path $stage 'README.md')
    foreach ($name in 'LICENSE', 'THIRD_PARTY_NOTICES.md') {
        Copy-Item -LiteralPath (Join-Path $checkout $name) -Destination $stage
    }
    if (Test-Path -LiteralPath $output) { throw 'The native CEF package destination appeared during packaging.' }
    [IO.Directory]::Move($stage, $output)
    [PSCustomObject]@{ Output = $output; Desktop = Join-Path $output 'native/hydra-desktop-rust.exe'; Worker = Join-Path $output 'cef/hydra_cef_worker.exe' }
} finally {
    try {
        if (Test-Path -LiteralPath $stage) {
            $resolvedStage = (Get-Item -LiteralPath $stage -Force).FullName
            if (![string]::Equals((Split-Path -Parent $resolvedStage), $parent, [StringComparison]::OrdinalIgnoreCase) -or
                !(Split-Path -Leaf $resolvedStage).StartsWith('.native-cef-stage-', [StringComparison]::Ordinal)) {
                throw 'The native CEF staging directory escaped its parent.'
            }
            Remove-Item -LiteralPath $resolvedStage -Recurse -Force
        }
    } finally {
        $lock.Dispose()
        Remove-Item -LiteralPath $lockPath -Force
    }
}
