param(
    [int]$BasePort = 47989,
    [switch]$AutoStart,
    [switch]$NoStart
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$svcExe = Join-Path $root "host\sunlight-host-svc.exe"
$sunshineExe = Join-Path $root "host\sunshine.exe"
if (!(Test-Path $svcExe) -or !(Test-Path $sunshineExe)) {
    throw "Missing host binaries under $root\host"
}

$dataDir = Join-Path $env:LOCALAPPDATA "Sunlight\Sunlight\host"
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
$confPath = Join-Path $dataDir "sunshine.conf"
$svcLog = Join-Path $dataDir "sunlight-host-svc.log"

$argsList = @("--install", "--binary", $sunshineExe, "--config", $confPath, "--log", $svcLog)
if ($AutoStart) { $argsList += "--auto-start" }
if (-not $NoStart) { $argsList += "--start" }

& $svcExe @argsList
if ($LASTEXITCODE -ne 0) {
    throw "Failed to install SunlightHostService (run this script as Administrator)"
}
Write-Host "SunlightHostService installed successfully." -ForegroundColor Green
& $svcExe --status
