param([switch] $Release, [string] $TargetDir)

$ErrorActionPreference = 'Stop'
if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { throw 'This worker builds on Windows x64.' }
foreach ($tool in 'cargo', 'cl', 'cmake', 'ninja', 'node') {
    if (!(Get-Command $tool -ErrorAction SilentlyContinue)) { throw "Open x64 Developer PowerShell with $tool on PATH." }
}

$checkout = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$target = if ($TargetDir) { [System.IO.Path]::GetFullPath($TargetDir) } else { Join-Path $checkout '.hydra-build/cef-lab' }
$cargoProfile = if ($Release) { 'release' } else { 'dev' }
cargo build --locked --profile $cargoProfile --manifest-path (Join-Path $PSScriptRoot 'cef-worker/Cargo.toml') --target-dir $target
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$cargoOutput = Join-Path $target $(if ($Release) { 'release' } else { 'debug' })
$runtime = @($cargoOutput, (Join-Path $cargoOutput 'build')) | Where-Object {
    (Test-Path (Join-Path $_ 'bootstrap.exe')) -and (Test-Path (Join-Path $_ 'libcef.dll'))
} | Select-Object -First 1
if (!$runtime) { throw 'The locked CEF sandbox bootstrap and runtime are missing from the Cargo build.' }
$dll = Join-Path $cargoOutput 'hydra_cef_worker.dll'
$worker = Join-Path $runtime 'hydra_cef_worker.exe'
Copy-Item -LiteralPath (Join-Path $runtime 'bootstrap.exe') -Destination $worker -Force
$runtimeDll = Join-Path $runtime 'hydra_cef_worker.dll'
if ($dll -ne $runtimeDll) { Copy-Item -LiteralPath $dll -Destination $runtimeDll -Force }
$profileData = Join-Path $runtime 'profile-data'
New-Item -ItemType Directory -Path $profileData -Force | Out-Null
foreach ($asset in 'manifest.json', 'clear.html', 'devtools.html', 'devtools.js') {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot "cef-worker/profile-data/$asset") -Destination $profileData -Force
}
Write-Output $worker
