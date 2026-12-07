$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$svcExe = Join-Path $root "host\sunlight-host-svc.exe"
if (!(Test-Path $svcExe)) {
    throw "Missing $svcExe"
}
& $svcExe --uninstall
if ($LASTEXITCODE -ne 0) {
    throw "Failed to uninstall SunlightHostService (run this script as Administrator)"
}
Write-Host "SunlightHostService uninstalled." -ForegroundColor Yellow
