# Installs Face Guard for the current user: no administrator rights needed.
#   install.ps1              install or update, then start
#   install.ps1 -Uninstall   remove it, with its settings and statistics
param([switch]$Uninstall, [string]$To = "$env:LOCALAPPDATA\Programs\Face Guard", [string]$Menu = [Environment]::GetFolderPath('Programs'))
$ErrorActionPreference = 'Stop'
$exe = Join-Path $To 'face-guard.exe'
$link = Join-Path $Menu 'Face Guard.lnk'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

if (Get-Process face-guard -ErrorAction SilentlyContinue) {
    Write-Host 'Face Guard is running. Quit it first: right-click its tray icon, then Quit.'
    exit 1
}
$auto = (Get-ItemProperty $run -ErrorAction SilentlyContinue).FaceGuard

if ($Uninstall) {
    if ($auto -eq "`"$exe`"") { Remove-ItemProperty $run FaceGuard }
    Remove-Item $link -ErrorAction SilentlyContinue
    # Only its own files, in case the folder holds anything else.
    'face-guard.exe', 'face-guard.toml', 'face-guard-stats.csv', 'face-guard-stats.unreadable.csv', 'LICENSES.txt' |
        ForEach-Object { Remove-Item (Join-Path $To $_) -ErrorAction SilentlyContinue }
    if ((Test-Path $To) -and -not (Get-ChildItem $To -Force)) { Remove-Item $To }
    Write-Host 'Face Guard is removed.'
    exit 0
}

New-Item -ItemType Directory -Force $To | Out-Null
Copy-Item "$PSScriptRoot\face-guard.exe", "$PSScriptRoot\LICENSES.txt" $To -Force
$shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
$shortcut.TargetPath = $exe
$shortcut.WorkingDirectory = $To
$shortcut.Description = 'Alerts you when you touch your face'
$shortcut.Save()
# "Start with Windows" may still point at an earlier place.
if ($auto) { Set-ItemProperty $run FaceGuard "`"$exe`"" }
Start-Process $exe
Write-Host "Face Guard is installed in $To and running: look for its icon next to the clock."
