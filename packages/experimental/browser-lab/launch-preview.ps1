param([switch] $Smoke)

$ErrorActionPreference = 'Stop'
$entry = Join-Path $PSScriptRoot 'node_modules/@hydraharness/harness/lib/bin.js'
$app = Split-Path (Split-Path $entry -Parent) -Parent
$desktop = Join-Path $app 'node_modules/@hydraharness/harness-desktop'
$exe = Join-Path $desktop 'bin/hydra-desktop.exe'
$params = @('--cef-lab', '--entry', $entry, '--host', (Join-Path $desktop 'native-host.cjs'))
if ($Smoke) { $params += '--smoke-browser' }

Push-Location -LiteralPath $app
try {
    & $exe @params
    exit $LASTEXITCODE
} finally {
    Pop-Location
}
