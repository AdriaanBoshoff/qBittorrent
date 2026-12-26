# Builds Teal and puts everything a friend needs into dist\Teal.zip.
# Run with: powershell -ExecutionPolicy Bypass -File package.ps1

$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$env:Path += ";$env:USERPROFILE\.cargo\bin"

# A separate folder, so this also works while Teal is running from target\release.
cargo build --release --locked --target-dir target\package
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }

$out = 'dist\Teal'
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item target\package\release\teal.exe "$out\Teal.exe"

# The licences of the libraries ask for their text to travel with the program.
$metadata = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc | Out-String | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'Could not list the libraries.' }
$text = New-Object System.Text.StringBuilder
[void]$text.AppendLine('Teal is built with these open source libraries.')
[void]$text.AppendLine('')
[void]$text.AppendLine('Font: Hanken Grotesk')
[void]$text.AppendLine([IO.File]::ReadAllText("$PSScriptRoot\assets\OFL.txt"))
foreach ($package in ($metadata.packages | Where-Object name -ne 'teal' | Sort-Object name, version)) {
    [void]$text.AppendLine(('=' * 78))
    [void]$text.AppendLine("$($package.name) $($package.version), licence: $($package.license)")
    [void]$text.AppendLine("$($package.repository)")
    $folder = Split-Path $package.manifest_path
    Get-ChildItem $folder -File | Where-Object Name -match '^(LICEN[SC]E|COPYING|NOTICE|UNLICENSE)' | ForEach-Object {
        [void]$text.AppendLine('')
        [void]$text.AppendLine([IO.File]::ReadAllText($_.FullName))
    }
}
[IO.File]::WriteAllText("$PSScriptRoot\$out\Licences.txt", $text.ToString())

@'
Teal, a small BitTorrent client

1. Unpack this folder somewhere, for example in Documents.
2. Start Teal.exe. Windows may say it protected your PC, because the program is not
   signed. Only continue (More info, Run anyway) if you got this from someone you trust.
3. If the Windows firewall asks, you can choose Cancel. Downloads still work, but fewer
   people can connect to you.

Closing the window keeps Teal running next to the clock. Right-click its icon to quit.

Good to know
* Everyone you share a torrent with can see your IP address.
* Settings has a choice to stop sharing after a download, or to never share.
* Teal does not update itself. Ask for a new copy now and then.
* Settings and the torrent list are kept in %LOCALAPPDATA%\Teal.
'@ | Set-Content -Encoding UTF8 "$out\Read me.txt"

Compress-Archive -Path $out -DestinationPath dist\Teal.zip -Force
Get-FileHash dist\Teal.zip -Algorithm SHA256 | Format-List Hash, Path
