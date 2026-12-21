# Creates a shortcut in the user's Startup folder.
# Uses the installed app if there is one, else the release build.
$installed = Join-Path $env:LOCALAPPDATA "Agent Island\agent-island.exe"
$built = Join-Path $PSScriptRoot "..\src-tauri\target\release\agent-island.exe"
$exe = if (Test-Path $installed) { $installed } else { (Resolve-Path $built).Path }
$lnk = Join-Path ([Environment]::GetFolderPath("Startup")) "Agent Island.lnk"
$sh = New-Object -ComObject WScript.Shell
$s = $sh.CreateShortcut($lnk)
$s.TargetPath = $exe
$s.WorkingDirectory = Split-Path $exe
$s.Save()
Write-Output "Autostart: $lnk -> $exe"
