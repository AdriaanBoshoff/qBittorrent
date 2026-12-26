# Puts the parts of VLC that the player uses into player\vlc.
# Run with: powershell -ExecutionPolicy Bypass -File player\get-vlc.ps1 [-Package <file>]
# Without -Package it downloads the package (145 MB) from nuget.org.

param([string]$Package = '')

$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
Add-Type -AssemblyName System.IO.Compression.FileSystem

$version = '3.0.24'
$sha256 = '3DA3F37EE2B2B10E5C788D830A3B513658C36521EA1B0F966ED86EB69F41EF3C'

$download = ''
if (-not $Package) {
    $download = [IO.Path]::GetTempFileName()
    $Package = $download
    [Net.ServicePointManager]::SecurityProtocol = 'Tls12'
    $ProgressPreference = 'SilentlyContinue'
    Invoke-WebRequest -UseBasicParsing -OutFile $download `
        "https://api.nuget.org/v3-flatcontainer/videolan.libvlc.windows/$version/videolan.libvlc.windows.$version.nupkg"
}
try {
    # Only this exact package is used, whoever delivers it.
    if ((Get-FileHash $Package -Algorithm SHA256).Hash -ne $sha256) {
        throw 'The VLC package is not the expected one.'
    }
    $out = Join-Path $PSScriptRoot 'vlc'
    if (Test-Path $out) { Remove-Item -Recurse -Force $out }
    $zip = [IO.Compression.ZipFile]::OpenRead((Resolve-Path $Package))
    try {
        foreach ($name in Get-Content vlc-files.txt) {
            $entry = $zip.GetEntry("build/x64/$name")
            if (-not $entry) { throw "$name is missing from the package." }
            $target = Join-Path $out $name
            New-Item -ItemType Directory -Force (Split-Path $target) | Out-Null
            [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $target)
        }
    }
    finally { $zip.Dispose() }
}
finally { if ($download) { Remove-Item $download } }
"VLC $version is ready in $out"
