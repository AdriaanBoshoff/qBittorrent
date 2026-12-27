# Builds Teal and its installer, dist\Teal-Setup-<version>.exe. The same files are also
# in dist\Teal-<version>.zip, for use without installing, and Teal without a window for
# Windows servers in dist\Teal-Server-<version>-windows-x86_64.zip.
# Run with: powershell -ExecutionPolicy Bypass -File package.ps1

$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$env:Path += ";$env:USERPROFILE\.cargo\bin"

if (-not (Test-Path player\vlc\libvlc.dll)) { throw 'Run player\get-vlc.ps1 first.' }

# The interface for browsers, which becomes a part of Teal. Git comes with this shell.
$shell = Join-Path (git --exec-path) '..\..\..\bin\sh.exe'
& $shell web/build.sh
if ($LASTEXITCODE -ne 0) { throw 'The interface for browsers was not built.' }

# A separate folder, so this also works while Teal is running from target\release.
cargo build --release --locked --target-dir target\package -p teal -p teal-player -p teal-setup --bin teal --bin teal-player --bin teal-setup
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
cargo build --release --locked --target-dir target\package-server -p teal --no-default-features --features engine --bin teal-server
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
cargo build --release --locked --target-dir target\package -p teal-setup --example pack
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }

$metadata = cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc | Out-String | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'Could not list the libraries.' }
$version = ($metadata.packages | Where-Object name -eq 'teal').version
$out = "dist\Teal-$version"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $out | Out-Null
Copy-Item target\package\release\teal.exe "$out\Teal.exe"
Copy-Item -Recurse player\vlc "$out\player"
Copy-Item target\package\release\teal-player.exe "$out\player"
Copy-Item player\LGPL-2.1.txt "$out\player\VLC licence.txt"
@'
The files in this folder, except teal-player.exe, are an unchanged part of VLC media
player 3.0.24 by VideoLAN and the VLC authors. Their licence is in "VLC licence.txt".
You may replace them with your own version.

Source code: https://download.videolan.org/pub/videolan/vlc/3.0.24/
Package they come from: https://www.nuget.org/packages/VideoLAN.LibVLC.Windows/3.0.24
'@ | Set-Content -Encoding UTF8 "$out\player\About VLC.txt"

# The licences of the libraries ask for their text to travel with the program.
$text = New-Object System.Text.StringBuilder
[void]$text.AppendLine('Teal is built with these open source libraries.')
[void]$text.AppendLine('')
[void]$text.AppendLine('Font: Hanken Grotesk')
[void]$text.AppendLine([IO.File]::ReadAllText("$PSScriptRoot\assets\OFL.txt"))
foreach ($package in ($metadata.packages | Where-Object name -notin 'teal', 'teal-player', 'teal-setup', 'teal-web' | Sort-Object name, version)) {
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

Play opens films and music, also while they are still downloading. Keep the player
folder next to Teal.exe for that.

Closing the window keeps Teal running next to the clock. Right-click its icon to quit.

Good to know
* Everyone you share a torrent with can see your IP address.
* Settings has a choice to stop sharing after a download, or to never share.
* Teal does not update itself. Ask for a new copy now and then.
* Settings and the torrent list are kept in %LOCALAPPDATA%\Teal.
'@ | Set-Content -Encoding UTF8 "$out\Read me.txt"

Compress-Archive -Path $out -DestinationPath "$out.zip" -Force

# The installer carries its files at its own end. Without them it is the uninstaller.
$files = 'target\package\files'
if (Test-Path $files) { Remove-Item -Recurse -Force $files }
Copy-Item -Recurse $out $files
Remove-Item "$files\Read me.txt"
Copy-Item target\package\release\teal-setup.exe "$files\Uninstall.exe"
$setup = "dist\Teal-Setup-$version.exe"
target\package\release\examples\pack.exe target\package\release\teal-setup.exe $files $version $setup
if ($LASTEXITCODE -ne 0) { throw 'Could not make the installer.' }
# Teal without a window. package-server.sh makes the same for Linux.
$server = "dist\Teal-Server-$version"
if (Test-Path $server) { Remove-Item -Recurse -Force $server }
New-Item -ItemType Directory -Force $server | Out-Null
Copy-Item target\package-server\release\teal-server.exe, server\install.ps1, "$out\Licences.txt" $server
Copy-Item server\readme.txt "$server\Read me.txt"
$server_zip = "$server-windows-x86_64.zip"
Compress-Archive -Path $server -DestinationPath $server_zip -Force

Get-FileHash $setup, "$out.zip", $server_zip -Algorithm SHA256 | Format-List Hash, Path
