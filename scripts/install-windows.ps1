# Install or update the Paddock agent on this PC from the latest GitHub release,
# in PowerShell, without administrator rights:
#
#   irm https://github.com/{{REPO}}/releases/latest/download/install-windows.ps1 | iex
#
# The first time, it asks for the folders holding the FiveM servers, installs
# paddock-bridge in each server and adds its block at the end of each server.cfg
# (a copy is kept as server.cfg.bak). Later runs keep the configuration.
& {
    $ErrorActionPreference = "Stop"
    $Base = "https://github.com/{{REPO}}/releases/latest/download"
    $Dest = "$env:LOCALAPPDATA\Programs\Paddock"
    $Agent = Join-Path $Dest "paddock-agent.exe"
    $Tray = Join-Path $Dest "paddock-tray.exe"
    $Configured = Test-Path "$env:APPDATA\paddock-agent\agent.toml"

    function Select-Folder {
        # The folder dialog needs a single-threaded apartment, which PowerShell 7 does not use.
        $script = @'
Add-Type -AssemblyName System.Windows.Forms
$owner = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true }
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = "Folder of your FiveM servers"
$dialog.ShowNewFolderButton = $false
if ($dialog.ShowDialog($owner) -eq "OK") { $dialog.SelectedPath }
'@
        $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))
        $path = powershell.exe -NoProfile -STA -EncodedCommand $encoded
        if ($path) { "$path".Trim() }
    }

    $running = Get-Process paddock-tray -ErrorAction SilentlyContinue
    if ($running) {
        $running | Stop-Process
        $running | Wait-Process -Timeout 15 -ErrorAction SilentlyContinue
    }
    New-Item -ItemType Directory -Force $Dest | Out-Null
    foreach ($f in "paddock-agent.exe", "paddock-tray.exe") {
        Write-Host "Downloading $f"
        Invoke-WebRequest "$Base/$f" -OutFile (Join-Path $Dest $f) -UseBasicParsing
    }

    if ($Configured) {
        & $Agent autostart on | Out-Null
    } else {
        $folders = @()
        do {
            $folder = Select-Folder
            if (-not $folder) { break }
            $folders += $folder
            Write-Host "Folder: $folder"
            $more = Read-Host "Add another folder? (y/N)"
        } while ($more -match "^[yYoO]")
        if ($folders.Count -gt 0) {
            & $Agent setup @folders
            if ($LASTEXITCODE -ne 0) { throw "paddock-agent setup failed" }
        } else {
            & $Agent autostart on | Out-Null
            Write-Host "No folder chosen: use 'Ajouter un dossier de serveurs' in the Paddock icon menu."
        }
    }

    Start-Process $Tray
    Write-Host ""
    Write-Host "Paddock is installed in $Dest and starts when you log on."
    Write-Host "The PIN to pair the Mac is in the Paddock icon menu (notification area)."
}
