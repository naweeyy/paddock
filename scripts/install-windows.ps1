# Install or update the Paddock agent on this PC from the latest GitHub release,
# in PowerShell, without administrator rights:
#
#   irm https://github.com/{{REPO}}/releases/latest/download/install-windows.ps1 | iex
#
# The first time, it asks for the folders holding the FiveM servers, installs
# paddock-bridge in each server and adds its block at the end of each server.cfg
# (a copy is kept as server.cfg.bak). Later runs keep the configuration.
#
# fxsync, which Paddock replaces, is stopped and removed first: its program, its
# start at logon, its bridge and its lines in server.cfg (a copy is kept as
# server.cfg.fxsync.bak). Its settings and history stay where they are.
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

    function Clear-FxsyncLines([string] $Data) {
        $cfg = Join-Path $Data "server.cfg"
        if (Test-Path -LiteralPath $cfg) {
            $bytes = [IO.File]::ReadAllBytes($cfg)
            $bom = $bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF
            $skip = if ($bom) { 3 } else { 0 }
            $utf8 = New-Object Text.UTF8Encoding($false, $true)
            $text = $null
            try { $text = $utf8.GetString($bytes, $skip, $bytes.Length - $skip) } catch {
                Write-Host "  $cfg is not UTF-8 text: remove its fxsync-bridge lines by hand"
            }
            if ($null -ne $text) {
                $lines = [regex]::Split($text, "(?<=\n)")
                $kept = @($lines | Where-Object {
                    $_ -notmatch "^\s*(ensure|start)\s+fxsync-bridge\s*$" -and
                    $_ -notmatch "^\s*add_ace\s+resource\.fxsync-bridge\s"
                })
                if ($kept.Count -ne $lines.Count) {
                    Copy-Item -LiteralPath $cfg -Destination "$cfg.fxsync.bak" -Force
                    $out = $utf8.GetBytes(-join $kept)
                    if ($bom) { $out = [byte[]]((0xEF, 0xBB, 0xBF) + $out) }
                    [IO.File]::WriteAllBytes($cfg, $out)
                    Write-Host "  removed the fxsync-bridge lines of $cfg (copy in server.cfg.fxsync.bak)"
                }
            }
        }
        $bridge = Join-Path (Join-Path $Data "resources") "[fxsync]"
        if (Test-Path -LiteralPath $bridge) {
            Remove-Item -LiteralPath $bridge -Recurse -Force
            Write-Host "  removed $bridge"
        }
    }

    function Remove-Fxsync {
        $settings = "$env:APPDATA\fxsync-agent\agent.toml"
        $programs = "$env:LOCALAPPDATA\Programs\fxsync"
        $processes = @(Get-Process fxsync-tray, fxsync-agent -ErrorAction SilentlyContinue)
        if (-not ((Test-Path $settings) -or (Test-Path $programs) -or $processes)) { return }
        Write-Host "Removing fxsync, which Paddock replaces"
        if ($processes) {
            $processes | Stop-Process
            $processes | Wait-Process -Timeout 15 -ErrorAction SilentlyContinue
        }
        Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name fxsync -ErrorAction SilentlyContinue
        if (Test-Path $programs) {
            Remove-Item -LiteralPath $programs -Recurse -Force
            Write-Host "  removed $programs"
        }
        if (Test-Path $settings) {
            foreach ($line in [IO.File]::ReadAllLines($settings)) {
                if ($line -match "^\s*data\s*=\s*'(.*)'\s*$") {
                    Clear-FxsyncLines $Matches[1]
                } elseif ($line -match '^\s*data\s*=\s*"(.*)"\s*$') {
                    Clear-FxsyncLines ($Matches[1] -replace '\\\\', '\')
                }
            }
        }
        Write-Host "  fxsync's settings and history stay in $env:APPDATA\fxsync-agent and $env:LOCALAPPDATA\fxsync-agent"
    }

    Remove-Fxsync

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
