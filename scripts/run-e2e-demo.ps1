<#
.SYNOPSIS
    Starts a local sunlight-server (hbbs + hbbr) and prints the commands to test
    sunlight-net-cli host and dial end-to-end.
#>
param(
    [string]$Bind = "127.0.0.1",
    [int]$RendezvousPort = 21116,
    [int]$NatPort = 21115,
    [int]$RelayPort = 21117
)

$Root = Split-Path -Parent $PSScriptRoot
$ServerExe = Join-Path $Root "net\target\release\sunlight-server.exe"
if (-not (Test-Path $ServerExe)) {
    Write-Host "sunlight-server.exe not found at $ServerExe. Run via GitHub Actions artifact or cargo build --release." -ForegroundColor Yellow
    exit 1
}

& $ServerExe --bind $Bind --port $RendezvousPort --nat-port $NatPort --relay-port $RelayPort --relay-addr "${Bind}:${RelayPort}"
