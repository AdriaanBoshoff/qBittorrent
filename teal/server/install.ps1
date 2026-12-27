# Installs Teal without a window, or updates it. It starts with Windows, before anyone signs in.
# Run in PowerShell as an administrator:
#   powershell -ExecutionPolicy Bypass -File install.ps1

$ErrorActionPreference = 'Stop'
$me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this in a PowerShell that was started as an administrator.'
}
$program = "$env:ProgramFiles\Teal Server"
$exe = "$program\teal-server.exe"
$home_folder = "$env:ProgramData\Teal Server"
$data = "$home_folder\data"
$downloads = "$home_folder\Downloads"

if (Test-Path $exe) {
    & $exe --data $data stop
    if ($LASTEXITCODE -ne 0) { throw 'Teal is still running.' }
}
New-Item -ItemType Directory -Force $program, $data, $downloads | Out-Null
Copy-Item "$PSScriptRoot\teal-server.exe" $exe -Force

# Only the system, administrators and the account that runs Teal (Local Service) may look here.
icacls $home_folder /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-19:(OI)(CI)M' | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Could not protect the data folder.' }

if (-not (Test-Path "$data\settings.json")) {
    Write-Host "To save downloads in another folder, allow LOCAL SERVICE to change that folder."
    Write-Host "This one is ready: $downloads"
    & $exe --data $data setup
    if ($LASTEXITCODE -ne 0) { throw 'The setup was not finished.' }
}

$action = New-ScheduledTaskAction -Execute $exe -Argument "--data `"$data`" run"
$when = New-ScheduledTaskTrigger -AtStartup
$who = New-ScheduledTaskPrincipal -UserId 'S-1-5-19' -LogonType ServiceAccount
$how = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 5 `
    -RestartInterval (New-TimeSpan -Minutes 1) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
Register-ScheduledTask 'Teal Server' -Action $action -Trigger $when -Principal $who -Settings $how -Force | Out-Null
Start-ScheduledTask 'Teal Server'
Write-Host 'Teal runs now, and starts with Windows.'
