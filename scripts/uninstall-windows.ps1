# Remove the Paddock agent from this PC, in PowerShell:
#
#   irm https://github.com/{{REPO}}/releases/latest/download/uninstall-windows.ps1 | iex
#
# Takes paddock-bridge and its server.cfg block out of each server, stops the
# start at logon and deletes the programs. The FiveM servers keep running.
& {
    $ErrorActionPreference = "Stop"
    $Dest = "$env:LOCALAPPDATA\Programs\Paddock"
    $Agent = Join-Path $Dest "paddock-agent.exe"
    $ConfigDir = "$env:APPDATA\paddock-agent"
    $DataDir = "$env:LOCALAPPDATA\paddock-agent"

    $toml = Join-Path $ConfigDir "agent.toml"
    if (Test-Path $toml) {
        $line = Select-String -Path $toml -Pattern '^data_dir\s*=\s*(["''])(.+)\1\s*$' | Select-Object -First 1
        if ($line) {
            $value = $line.Matches[0].Groups[2].Value
            if ($line.Matches[0].Groups[1].Value -eq '"') { $value = $value -replace '\\\\', '\' }
            $DataDir = $value
        }
    }

    $running = Get-Process paddock-tray, paddock-agent -ErrorAction SilentlyContinue
    if ($running) {
        $running | Stop-Process
        $running | Wait-Process -Timeout 15 -ErrorAction SilentlyContinue
    }
    if (Test-Path $Agent) {
        & $Agent uninstall
        if ($LASTEXITCODE -ne 0) { throw "paddock-agent uninstall failed" }
    }
    Remove-Item -LiteralPath $Dest -Recurse -Force -ErrorAction SilentlyContinue

    $all = Read-Host "Also delete the configuration (pairing, deployed versions)? (y/N)"
    if ($all -match "^[yYoO]") {
        Remove-Item -LiteralPath $ConfigDir, $DataDir -Recurse -Force -ErrorAction SilentlyContinue
        Write-Host "Paddock and its configuration are removed."
    } else {
        Write-Host "Paddock is removed. Configuration kept in $ConfigDir."
    }
}
