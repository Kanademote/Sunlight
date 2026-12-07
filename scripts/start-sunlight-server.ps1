param(
    [string]$Bind = "0.0.0.0",
    [int]$Port = 21116,
    [int]$NatPort = 21115,
    [int]$RelayPort = 21117,
    [string]$RelayAddr = "",
    [string]$AccessToken = "",
    [string]$MetricsBind = "127.0.0.1:21118"
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$serverExe = Join-Path $root "sunlight-server.exe"
$keyDir = Join-Path $root "server-keys"
New-Item -ItemType Directory -Force -Path $keyDir | Out-Null

$argsList = @(
    "--bind", $Bind,
    "--port", "$Port",
    "--nat-port", "$NatPort",
    "--relay-port", "$RelayPort",
    "--key-dir", $keyDir,
    "--metrics-bind", $MetricsBind
)
if ($RelayAddr) { $argsList += @("--relay-addr", $RelayAddr) }
if ($AccessToken) { $argsList += @("--access-token", $AccessToken) }

Write-Host "Starting sunlight-server..." -ForegroundColor Cyan
& $serverExe @argsList
