param(
    [string] $ProfileDirectory,
    [switch] $Smoke
)

$ErrorActionPreference = 'Stop'
$desktop = Join-Path $PSScriptRoot 'native/hydra-desktop-rust.exe'
$worker = Join-Path $PSScriptRoot 'cef/hydra_cef_worker.exe'
foreach ($path in $desktop, $worker) {
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "The native CEF package is incomplete at $path" }
}
if (!$ProfileDirectory) {
    $ProfileDirectory = if ($env:HYDRA_HOME) { $env:HYDRA_HOME } else { Join-Path $env:USERPROFILE '.hydra/native-cef' }
}
if (![IO.Path]::IsPathFullyQualified($ProfileDirectory)) { throw 'The native CEF profile directory must be absolute.' }
$previousHome = $env:HYDRA_HOME
$previousWorker = $env:HYDRA_RUST_CEF_WORKER
try {
    $env:HYDRA_HOME = [IO.Path]::GetFullPath($ProfileDirectory)
    $env:HYDRA_RUST_CEF_WORKER = (Resolve-Path -LiteralPath $worker).ProviderPath
    if ($Smoke) {
        & $desktop --smoke | Out-Host
    } else {
        & $desktop | Out-Host
    }
    if ($LASTEXITCODE -ne 0) { throw "Native CEF Desktop exited with code $LASTEXITCODE." }
} finally {
    $env:HYDRA_HOME = $previousHome
    $env:HYDRA_RUST_CEF_WORKER = $previousWorker
}
