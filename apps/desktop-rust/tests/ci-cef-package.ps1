param(
    [Parameter(Mandatory)][string] $NativeDirectory,
    [Parameter(Mandatory)][string] $CefRuntimeDirectory,
    [Parameter(Mandatory)][string] $TemporaryRoot,
    [Parameter(Mandatory)][string] $ReceiptsDirectory
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$null = New-Item -ItemType Directory -Path $ReceiptsDirectory -Force
$receipts = (Resolve-Path -LiteralPath $ReceiptsDirectory).ProviderPath
$checks = [Collections.Generic.List[object]]::new()
$summary = [ordered]@{ status = 'failed'; checks = $checks }

function Invoke-NativeCefCheck([string] $Name, [string] $Executable, [string[]] $Arguments) {
    $output = Join-Path $receipts $(if ($Name -eq 'launcher') { "$Name.stdout.txt" } else { "$Name.json" })
    $errors = Join-Path $receipts "$Name.stderr.txt"
    $code = -1
    try {
        & $Executable @Arguments 1> $output 2> $errors
        $code = $LASTEXITCODE
        if ($code -eq 0 -and $Name -ne 'launcher') {
            $receipt = Get-Content -LiteralPath $output -Raw | ConvertFrom-Json
            if ($receipt.status -ne 'passed') { throw "Fixture $Name did not report success." }
        }
    } catch {
        $_.Exception.Message | Add-Content -LiteralPath $errors
        $code = -1
    }
    $checks.Add([ordered]@{ name = $Name; exitCode = $code })
    Write-Host "Native CEF $Name exited with $code"
}

try {
    if (![OperatingSystem]::IsWindows() -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
        throw 'The native CEF CI fixture requires Windows x64.'
    }
    $native = (Resolve-Path -LiteralPath $NativeDirectory).ProviderPath
    $runtime = (Resolve-Path -LiteralPath $CefRuntimeDirectory).ProviderPath
    $temporary = (Resolve-Path -LiteralPath $TemporaryRoot).ProviderPath
    $repository = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../..')).ProviderPath
    $archive = Get-Content -LiteralPath (Join-Path $runtime 'archive.json') -Raw | ConvertFrom-Json
    if ($archive.name -notmatch '\+g([0-9a-f]+)\+chromium-') {
        throw 'The CEF runtime must include its source revision in archive.json.'
    }
    $revision = $Matches[1]
    $license = Join-Path $runtime 'LICENSE-CEF.txt'
    if (!(Test-Path -LiteralPath $license -PathType Leaf)) {
        $licenseText = (Invoke-WebRequest -Uri "https://raw.githubusercontent.com/chromiumembedded/cef/$revision/LICENSE.txt").Content
        if ($licenseText -is [byte[]]) { $licenseText = [Text.Encoding]::UTF8.GetString($licenseText) }
        if (!$licenseText.Contains('Marshall A. Greenblatt') -or !$licenseText.Contains('Redistribution')) {
            throw 'The source revision did not return the CEF license.'
        }
        [IO.File]::WriteAllText($license, $licenseText)
    }
    $package = Join-Path $temporary 'native-cef'
    $pack = Join-Path $PSScriptRoot '../package-cef-native.ps1'
    $result = & $pack -DesktopExecutable (Join-Path $native 'hydra-desktop-rust.exe') `
        -HostExecutable (Join-Path $native 'hydra-host-rust.exe') -FrontendDirectory (Join-Path $native 'web-dist') `
        -CefRuntimeDirectory $runtime -Destination $package
    if ($result.Output -ne $package) { throw 'The native CEF package was not published at the expected path.' }
    $checks.Add([ordered]@{ name = 'package'; exitCode = 0 })
    $profiles = Join-Path $temporary 'profiles'
    $null = New-Item -ItemType Directory -Path $profiles -Force
    $python = (Get-Command python -CommandType Application | Select-Object -First 1).Source
    $pwsh = Join-Path $PSHOME 'pwsh.exe'
    Invoke-NativeCefCheck 'launcher' $pwsh @('-NoProfile', '-File', (Join-Path $package 'Launch-Hydra-CEF.ps1'),
        '-Smoke', '-ProfileDirectory', (Join-Path $profiles 'launcher'))
    $worker = Join-Path $package 'cef/hydra_cef_worker.exe'
    Invoke-NativeCefCheck 'host-isolation' $python @('-B',
        (Join-Path $repository 'packages/experimental/browser-lab/tests/cef-host-isolation.py'),
        '--worker', $worker, '--temporary-root', $profiles)
    foreach ($scenario in 'core', 'extended', 'advanced', 'connected', 'lab', 'debug') {
        Invoke-NativeCefCheck $scenario $python @('-B', (Join-Path $PSScriptRoot 'browser-cef-native-smoke.py'),
            '--desktop', (Join-Path $package 'native/hydra-desktop-rust.exe'), '--packaged',
            '--worker', $worker, '--temporary-root', $profiles, "--$scenario")
    }
    if ($checks.Count -ne 9 -or @($checks | Where-Object { $_.exitCode -ne 0 }).Count -ne 0) {
        throw 'Native CEF package verification failed. See the individual fixture receipts.'
    }
    $summary.status = 'passed'
} catch {
    $summary.error = $_.Exception.Message
} finally {
    $summary | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $receipts 'summary.json') -Encoding utf8
}
if ($summary.status -ne 'passed') { throw $summary.error }
Write-Output $package
