param(
    [string]$QtBinDir = "D:\Qt\6.9.3\msvc2022_64\bin",
    [string]$SunshineDistDir = "",
    [switch]$SkipRust,
    [switch]$SkipDeps,
    [switch]$EnablePyrowave
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot

if (-not $SkipRust) {
    Write-Host "[1/5] Building Rust sunlight-net workspace (release)..." -ForegroundColor Cyan
    cargo test --manifest-path (Join-Path $Root "net\Cargo.toml") --workspace
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    cargo build --manifest-path (Join-Path $Root "net\Cargo.toml") --workspace --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Write-Host "[2/5] Applying moonlight-common-c UDP tunnel port patch..." -ForegroundColor Cyan
python (Join-Path $Root "scripts\patch-moonlight-common-c.py")
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

if (-not $SkipDeps -and -not (Test-Path (Join-Path $Root "client\libs\windows\lib\x64"))) {
    Write-Host "[3/5] Fetching Moonlight Windows prebuilt dependencies..." -ForegroundColor Cyan
    & (Join-Path $Root "client\setup-deps.ps1") -Architecture x64 -SkipPyrowave:(!$EnablePyrowave)
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Write-Host "[4/5] Building Sunlight Qt6 client..." -ForegroundColor Cyan
$BuildDir = Join-Path $Root "client\build-win-x64-release"
New-Item -ItemType Directory -Force -Path $BuildDir | Out-Null

$Vcvars = "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat"
$PyroFlag = if ($EnablePyrowave) { "" } else { "CONFIG+=disable-pyrowave" }

$Cmd = @"
call "$Vcvars"
if errorlevel 1 exit /b 1
set "PATH=$QtBinDir;%PATH%"
cd /d "$BuildDir"
qmake.exe CONFIG+=release $PyroFlag ..\Sunlight.pro
if errorlevel 1 exit /b 1
nmake.exe release
"@
cmd.exe /c $Cmd
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "[5/5] Staging dist\Sunlight-Windows-x64..." -ForegroundColor Cyan
$Dist = Join-Path $Root "dist\Sunlight-Windows-x64"
New-Item -ItemType Directory -Force -Path $Dist | Out-Null

Copy-Item (Join-Path $BuildDir "app\release\Sunlight.exe") $Dist -Force
Copy-Item (Join-Path $BuildDir "AntiHooking\release\AntiHooking.dll") $Dist -Force
Copy-Item (Join-Path $BuildDir "clipboard-helper\release\moonlight-clipboard-helper.exe") $Dist -Force
Copy-Item (Join-Path $Root "client\app\SDL_GameControllerDB\gamecontrollerdb.txt") $Dist -Force
Copy-Item (Join-Path $Root "client\libs\windows\lib\x64\*.dll") $Dist -Force
Copy-Item (Join-Path $Root "net\target\release\sunlight_net_ffi.dll") $Dist -Force
Copy-Item (Join-Path $Root "net\target\release\sunlight-server.exe") $Dist -Force
Copy-Item (Join-Path $Root "net\target\release\sunlight-net-cli.exe") $Dist -Force

if ($SunshineDistDir -and (Test-Path $SunshineDistDir)) {
    $HostDist = Join-Path $Dist "host"
    New-Item -ItemType Directory -Force -Path $HostDist | Out-Null
    Copy-Item -Recurse -Force (Join-Path $SunshineDistDir "*") $HostDist
}

& (Join-Path $QtBinDir "windeployqt.exe") --qmldir (Join-Path $Root "client\app\gui") --no-translations --release (Join-Path $Dist "Sunlight.exe")
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "Build staged successfully at $Dist" -ForegroundColor Green
