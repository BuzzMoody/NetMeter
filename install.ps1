# Installs (or upgrades) NetMeter into %LOCALAPPDATA%\Programs\NetMeter and starts it.
param([string]$Exe = "$PSScriptRoot\target\release\netmeter.exe")

$dest = Join-Path $env:LOCALAPPDATA 'Programs\NetMeter'
$target = Join-Path $dest 'NetMeter.exe'
if (-not (Test-Path $Exe)) { throw "Build output not found: $Exe (run cargo build --release)" }

# Ask a running instance to save its history and exit, then wait for it.
if (Test-Path $target) { & $target --exit; Start-Sleep -Milliseconds 300 }
Get-Process NetMeter -ErrorAction SilentlyContinue | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue

New-Item -ItemType Directory -Force $dest | Out-Null
Copy-Item $Exe $target -Force
# Through Explorer, so NetMeter doesn't close along with this terminal.
Start-Process explorer.exe "`"$target`""
Write-Host "NetMeter installed to $target and started."
