<#
.SYNOPSIS
    Installs PedalStick for the current user.

.DESCRIPTION
    Copies pedalstick.exe and How-to.html to %LOCALAPPDATA%\Programs\PedalStick, copies
    pedalstick.sample.json to %APPDATA%\PedalStick\pedalstick.json (where the app looks for its
    config), and adds a Start menu shortcut. An existing config is backed up first.
    No administrator rights are needed.

    Upgrading from "Linemaster Footswitch" (the old name): the old copy is stopped and removed,
    and your old settings are carried over unless you pass -UseSample.

.PARAMETER KeepConfig
    Leave an existing config alone instead of replacing it with the sample.

.PARAMETER UseSample
    When upgrading from Linemaster Footswitch, start from the sample config instead of your old settings.

.PARAMETER Autostart
    Start the app with Windows, minimized to the tray.

.PARAMETER NoStart
    Don't start the app when the install is done.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\Install.ps1
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\Install.ps1 -KeepConfig -Autostart
#>
[CmdletBinding()]
param(
    [switch]$KeepConfig,
    [switch]$UseSample,
    [switch]$Autostart,
    [switch]$NoStart
)
$ErrorActionPreference = 'Stop'
# "Run with PowerShell" closes the window at once; keep it open so messages can be read.
function Wait-Close { if ($Host.Name -eq 'ConsoleHost' -and [Environment]::UserInteractive) { Read-Host 'Press Enter to close' | Out-Null } }
trap { Write-Host "Install failed: $_" -ForegroundColor Red; Wait-Close; exit 1 }

$src        = $PSScriptRoot
$appDir     = Join-Path $env:LOCALAPPDATA 'Programs\PedalStick'
$configDir  = Join-Path $env:APPDATA 'PedalStick'
$configFile = Join-Path $configDir 'pedalstick.json'
$exe        = Join-Path $appDir 'pedalstick.exe'
$startMenu  = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
$shortcut   = Join-Path $startMenu 'PedalStick.lnk'
$runKey     = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

# The app's name before it became PedalStick.
$oldAppDir   = Join-Path $env:LOCALAPPDATA 'Programs\LinemasterFootswitch'
$oldConfig   = Join-Path $env:APPDATA 'LinemasterFootswitch\footswitch.json'
$oldShortcut = Join-Path $startMenu 'Linemaster Footswitch.lnk'

foreach ($f in 'pedalstick.exe', 'How-to.html', 'pedalstick.sample.json') {
    if (-not (Test-Path (Join-Path $src $f))) { throw "Missing $f next to Install.ps1. Run the script from the unpacked package folder." }
}

# 1. Stop a running copy (new or old name) so files can be replaced.
$running = Get-Process -Name pedalstick, footswitch -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -like "$appDir\*" -or $_.Path -like "$oldAppDir\*" -or $_.ProcessName -eq 'pedalstick' }
if ($running) {
    Write-Host 'Stopping the running app...'
    $running | Stop-Process -Force
    $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
}

# 2. Program files.
New-Item -ItemType Directory -Force -Path $appDir | Out-Null
# Windows can keep the exe locked for a moment after the process ends, so retry briefly.
for ($i = 1; ; $i++) {
    try { Copy-Item (Join-Path $src 'pedalstick.exe') $appDir -Force; break }
    catch { if ($i -ge 40) { throw } ; Start-Sleep -Milliseconds 250 }
}
Copy-Item (Join-Path $src 'How-to.html') $appDir -Force
Write-Host "Installed the app and guide in $appDir"

# 3. Config.
New-Item -ItemType Directory -Force -Path $configDir | Out-Null
$sample = Join-Path $src 'pedalstick.sample.json'
if (Test-Path $configFile) {
    if ($KeepConfig) {
        Write-Host "Kept your existing config: $configFile"
    } else {
        $backup = Join-Path $configDir ("pedalstick.backup-{0}.json" -f (Get-Date -Format 'yyyyMMdd-HHmmss'))
        Copy-Item $configFile $backup
        Copy-Item $sample $configFile -Force
        Write-Host "Backed up your previous config to $backup"
        Write-Host "Installed the sample config as $configFile"
    }
} elseif ((Test-Path $oldConfig) -and -not $UseSample) {
    Copy-Item $oldConfig $configFile
    Write-Host "Carried over your Linemaster Footswitch settings to $configFile (the old file is kept)."
} else {
    # Copy bytes as-is (no re-encoding), so the JSON stays plain UTF-8.
    Copy-Item $sample $configFile
    Write-Host "Installed the sample config as $configFile"
}

# 4. Start menu shortcut.
$shell = New-Object -ComObject WScript.Shell
$lnk = $shell.CreateShortcut($shortcut)
$lnk.TargetPath       = $exe
$lnk.WorkingDirectory = $appDir
$lnk.IconLocation     = "$exe,0"
$lnk.Description      = 'USB footswitches and joysticks as keyboard and mouse'
$lnk.Save()
Write-Host 'Added a Start menu shortcut: PedalStick'

# 5. Autostart (same registry value the app's own Settings tab writes).
$hadOld = [bool](Get-ItemProperty -Path $runKey -Name 'LinemasterFootswitch' -ErrorAction SilentlyContinue)
$hasNew = [bool](Get-ItemProperty -Path $runKey -Name 'PedalStick' -ErrorAction SilentlyContinue)
if ($Autostart -or $hadOld -or $hasNew) {
    Set-ItemProperty -Path $runKey -Name 'PedalStick' -Value "`"$exe`" --minimized"
    Write-Host 'PedalStick will start with Windows, minimized to the tray.'
}

# 6. Remove the old Linemaster Footswitch install (its settings folder is left as a backup).
if ($hadOld) { Remove-ItemProperty -Path $runKey -Name 'LinemasterFootswitch' }
if (Test-Path $oldShortcut) { Remove-Item $oldShortcut -Force }
if (Test-Path $oldAppDir) {
    try { Remove-Item $oldAppDir -Recurse -Force; Write-Host "Removed the old Linemaster Footswitch copy from $oldAppDir" }
    catch { Write-Host "Could not remove $oldAppDir ($_). You can delete it by hand." }
}

if (-not $NoStart) {
    Start-Process -FilePath $exe -WorkingDirectory $appDir
    Write-Host 'Started PedalStick.'
}
Write-Host ''
Write-Host "Done. The guide is at $(Join-Path $appDir 'How-to.html')"
Wait-Close
