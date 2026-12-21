# Builds Agent Island and installs it for the current user:
# %LOCALAPPDATA%\Agent Island\agent-island.exe, a Start menu entry and autostart.
# Removes an older installation made with the NSIS installer first.
$ErrorActionPreference = "Stop"
$root = Resolve-Path (Join-Path $PSScriptRoot "..")
Get-Process agent-island -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 500
Push-Location $root
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
Pop-Location

$dir = Join-Path $env:LOCALAPPDATA "Agent Island"
$old = Join-Path $dir "uninstall.exe"
if (Test-Path $old) {
    Start-Process $old -ArgumentList "/S" -Wait
    Start-Sleep -Seconds 2
}
New-Item -ItemType Directory -Force $dir | Out-Null
$exe = Join-Path $dir "agent-island.exe"
Copy-Item (Join-Path $root "target\release\agent-island.exe") $exe -Force

$sh = New-Object -ComObject WScript.Shell
foreach ($folder in @([Environment]::GetFolderPath("Programs"), [Environment]::GetFolderPath("Startup"))) {
    $s = $sh.CreateShortcut((Join-Path $folder "Agent Island.lnk"))
    $s.TargetPath = $exe
    $s.WorkingDirectory = $dir
    $s.Save()
}
Start-Process $exe
Write-Output "Installed: $exe (Start menu and autostart)"
