# Checks the Windows scripts parse, and runs the installer's fxsync clean-up on a
# copy of a server folder. Run by the CI on Windows.
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Lang = [System.Management.Automation.Language.Parser]

foreach ($script in "install-windows.ps1", "uninstall-windows.ps1") {
    $tokens = $null
    $errors = $null
    $Lang::ParseFile((Join-Path $PSScriptRoot $script), [ref] $tokens, [ref] $errors) | Out-Null
    if ($errors) { throw "$script does not parse: $($errors -join '; ')" }
}

$ast = $Lang::ParseFile((Join-Path $PSScriptRoot "install-windows.ps1"), [ref] $null, [ref] $null)
$clear = $ast.Find({
    param($n)
    $n -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq "Clear-FxsyncLines"
}, $true)
if (-not $clear) { throw "Clear-FxsyncLines not found in install-windows.ps1" }
Invoke-Expression $clear.Extent.Text

function Assert($ok, $what) { if (-not $ok) { throw "failed: $what" } }

$root = Join-Path ([IO.Path]::GetTempPath()) ("paddock-test-" + [Guid]::NewGuid())
$data = Join-Path $root "server-data"
New-Item -ItemType Directory -Force (Join-Path $data "resources\[fxsync]\fxsync-bridge") | Out-Null
New-Item -ItemType Directory -Force (Join-Path $data "resources\[local]\hello") | Out-Null
$original = "sv_hostname `"Sandbox`"`r`nensure hello`r`n  ensure fxsync-bridge  `r`n" +
    "add_ace resource.fxsync-bridge command.ensure allow`r`n# ensure fxsync-bridge (comment)`r`n" +
    "sets tags `"é`"`r`nensure fxsync-bridge-extra"
$utf8 = New-Object Text.UTF8Encoding($false)
[IO.File]::WriteAllBytes((Join-Path $data "server.cfg"), [byte[]]((0xEF, 0xBB, 0xBF) + $utf8.GetBytes($original)))

Clear-FxsyncLines $data

$bytes = [IO.File]::ReadAllBytes((Join-Path $data "server.cfg"))
Assert ($bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) "the BOM is kept"
$after = $utf8.GetString($bytes, 3, $bytes.Length - 3)
$expected = "sv_hostname `"Sandbox`"`r`nensure hello`r`n# ensure fxsync-bridge (comment)`r`n" +
    "sets tags `"é`"`r`nensure fxsync-bridge-extra"
Assert ($after -ceq $expected) "only the fxsync-bridge lines are removed, got: $after"
$bak = $utf8.GetString([IO.File]::ReadAllBytes((Join-Path $data "server.cfg.fxsync.bak")))
Assert ($bak.Contains("add_ace resource.fxsync-bridge")) "the copy has the old lines"
Assert (-not (Test-Path -LiteralPath (Join-Path $data "resources\[fxsync]"))) "the bridge folder is removed"
Assert (Test-Path -LiteralPath (Join-Path $data "resources\[local]\hello")) "other resources stay"

Remove-Item -LiteralPath (Join-Path $data "server.cfg.fxsync.bak")
Clear-FxsyncLines $data
Assert (-not (Test-Path -LiteralPath (Join-Path $data "server.cfg.fxsync.bak"))) "a clean server.cfg is left alone"

Remove-Item -LiteralPath $root -Recurse -Force
Write-Host "install-windows.ps1: fxsync clean-up OK"
