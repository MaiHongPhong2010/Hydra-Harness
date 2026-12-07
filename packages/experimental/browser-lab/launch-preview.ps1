[CmdletBinding()]
param([switch] $Smoke)

$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'Hydra.exe'
$params = @()
if ($Smoke) { $params += '--smoke-browser' }

# The pipeline makes PowerShell wait for the GUI child's exit code.
& $exe @params | Out-Host
exit $LASTEXITCODE
