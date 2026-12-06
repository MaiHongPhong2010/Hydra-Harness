param(
    [switch] $Smoke,
    [ValidateSet('CEF', 'Electron')][string] $Backend
)

$ErrorActionPreference = 'Stop'
$exe = Join-Path $PSScriptRoot 'Hydra.exe'
if (!$PSBoundParameters.ContainsKey('Backend')) {
    $Backend = if ($env:HYDRA_CEF_LAB_BACKEND -eq 'electron') { 'Electron' } else { 'CEF' }
}
$params = @()
if ($Backend -eq 'Electron') { $params += '--electron' }
if ($Smoke) { $params += '--smoke-browser' }

# The pipeline makes PowerShell wait for the GUI child's exit code.
& $exe @params | Out-Host
exit $LASTEXITCODE
