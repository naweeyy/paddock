# Build paddock-agent and paddock-tray on the PC and install them in
# %LOCALAPPDATA%\Programs\Paddock (no administrator rights needed).
#
#   powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
#
# A running paddock-tray is closed for the copy and started again; the FiveM
# servers keep running. Starting at logon, if it was on, is pointed at the new
# copy. The configuration and pairing (%APPDATA%\paddock-agent) are not touched.
param([string]$Dest = "$env:LOCALAPPDATA\Programs\Paddock")
$ErrorActionPreference = "Stop"
Set-Location (Split-Path -Parent $PSScriptRoot)

cargo build --release -p paddock-agent -p paddock-tray
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$serve = Get-Process paddock-agent -ErrorAction SilentlyContinue
if ($serve) {
    Write-Host "paddock-agent serve is running in another window: stop it (Ctrl+C), then run this again."
    exit 1
}
$tray = Get-Process paddock-tray -ErrorAction SilentlyContinue
if ($tray) {
    $tray | Stop-Process
    $tray | Wait-Process -Timeout 15 -ErrorAction SilentlyContinue
}

New-Item -ItemType Directory -Force $Dest | Out-Null
Copy-Item target\release\paddock-agent.exe, target\release\paddock-tray.exe $Dest -Force

$agent = Join-Path $Dest "paddock-agent.exe"
if ((& $agent autostart status) -like "started at logon*") {
    & $agent autostart on | Out-Null
}
if ($tray) { Start-Process (Join-Path $Dest "paddock-tray.exe") }

Write-Host ""
Write-Host "Installed in $Dest"
Write-Host "  $agent info"
Write-Host "  $(Join-Path $Dest 'paddock-tray.exe')   (icon in the notification area)"
