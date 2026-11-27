# Builds dist\PedalStick (and dist\PedalStick.zip) from the release exe, the guide,
# the sample config and Install.ps1.
# Run from the project root after `cargo build --release`.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$out  = Join-Path $root 'dist\PedalStick'
$exe  = Join-Path $root 'target\release\pedalstick.exe'
if (-not (Test-Path $exe)) { throw 'Run cargo build --release first.' }

if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory -Force -Path $out | Out-Null

Copy-Item $exe $out
Copy-Item (Join-Path $PSScriptRoot 'Install.ps1') $out
# The sample is a cleaned-up config kept in the repo (no serial numbers), not the user's own file.
Copy-Item (Join-Path $PSScriptRoot 'pedalstick.sample.json') $out
Copy-Item (Join-Path $root 'LICENSE') $out

# docs\how-to.html is written as an artifact body (no <html>/<head>); wrap it into a full page.
$body = [IO.File]::ReadAllText((Join-Path $root 'docs\how-to.html'))
$page = "<!doctype html>`n<html lang=`"en`">`n<head>`n<meta charset=`"utf-8`">`n<meta name=`"viewport`" content=`"width=device-width, initial-scale=1`">`n</head>`n<body>`n$body`n</body>`n</html>`n"
[IO.File]::WriteAllText((Join-Path $out 'How-to.html'), $page, (New-Object Text.UTF8Encoding $false))

$zip = Join-Path $root 'dist\PedalStick.zip'
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path $out -DestinationPath $zip
Get-ChildItem $out | Format-Table Name, Length -AutoSize
Write-Host "Package: $zip"
