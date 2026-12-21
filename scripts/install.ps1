# Builds Agent Pill and installs it for the current user:
# %LOCALAPPDATA%\Agent Pill\agent-pill.exe, a Start menu entry and autostart (HKCU Run, same as the setting).
# Removes an older installation under the former name "Agent Island" first.
$ErrorActionPreference = "Stop"
$root = Resolve-Path (Join-Path $PSScriptRoot "..")
Get-Process agent-pill, agent-island -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
Push-Location $root
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
Pop-Location

# the app was called "Agent Island" before
Remove-Item (Join-Path $env:LOCALAPPDATA "Agent Island"), (Join-Path $env:LOCALAPPDATA "agent-island") -Recurse -Force -ErrorAction SilentlyContinue
foreach ($folder in @([Environment]::GetFolderPath("Programs"), [Environment]::GetFolderPath("Startup"))) {
    Remove-Item (Join-Path $folder "Agent Island.lnk") -ErrorAction SilentlyContinue
}
Remove-Item "HKCU:\Software\Classes\AppUserModelId\ch.mongimotz.agent-island" -Recurse -ErrorAction SilentlyContinue

$dir = Join-Path $env:LOCALAPPDATA "Agent Pill"
New-Item -ItemType Directory -Force $dir | Out-Null
$exe = Join-Path $dir "agent-pill.exe"
Copy-Item (Join-Path $root "target\release\agent-pill.exe") $exe -Force

$sh = New-Object -ComObject WScript.Shell
$s = $sh.CreateShortcut((Join-Path ([Environment]::GetFolderPath("Programs")) "Agent Pill.lnk"))
$s.TargetPath = $exe
$s.WorkingDirectory = $dir
$s.Save()
# autostart was a Startup shortcut before; now the Run value that Settings switches
Remove-Item (Join-Path ([Environment]::GetFolderPath("Startup")) "Agent Pill.lnk") -ErrorAction SilentlyContinue
Set-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "Agent Pill" -Value "`"$exe`""
Start-Process $exe
Write-Output "Installed: $exe (Start menu and autostart)"
