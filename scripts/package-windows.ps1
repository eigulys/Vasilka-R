[CmdletBinding()]
param(
    [string] $Build = "target\release",
    [string] $Output = "target\vasilka-windows-x64.zip",
    [Parameter(Mandatory)] [string] $Model,
    [Parameter(Mandatory)] [string] $OnnxRuntime,
    [Parameter(Mandatory)] [string] $FfmpegDirectory,
    [string] $CrtDirectory
)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$buildPath = (Resolve-Path -LiteralPath $Build).Path
$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if (Test-Path -LiteralPath $outputPath) { throw "Archive already exists: $outputPath" }
$outputFolder = Split-Path -Parent $outputPath
$package = Join-Path $outputFolder ("vasilka-package-" + [Guid]::NewGuid().ToString("N"))
$runtime = Join-Path $package 'runtime'
$licenses = Join-Path $package 'licenses'
$destination = Join-Path $package 'models\clap-htsat-unfused'
$null = New-Item -ItemType Directory -Force -Path $runtime,$licenses,(Join-Path $destination 'onnx')
$manifest = Get-Content -Raw -LiteralPath 'crates/vasilka-catalog/src/clap-assets.json' | ConvertFrom-Json
function Copy-VerifiedAsset($source, $folder, $asset) {
    $target = Join-Path $folder $asset.name
    Copy-Item -LiteralPath $source -Destination $target
    if ((Get-Item -LiteralPath $target).Length -ne $asset.size -or
        (Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash -ne $asset.sha256) {
        throw "Unexpected asset: $target"
    }
}
foreach ($asset in $manifest.files) {
    Copy-VerifiedAsset (Join-Path $Model $asset.name) $destination $asset
}
Copy-VerifiedAsset $OnnxRuntime $runtime $manifest.runtime
$ort = Split-Path -Parent (Split-Path -Parent (Resolve-Path -LiteralPath $OnnxRuntime).Path)
foreach ($file in 'LICENSE','Privacy.md','ThirdPartyNotices.txt') {
    Copy-Item -LiteralPath (Join-Path $ort $file) -Destination (Join-Path $licenses "ONNX-$file")
}
foreach ($file in 'ffmpeg.exe','ffprobe.exe') {
    $source = Join-Path $FfmpegDirectory $file
    $info = & $source -version
    if ($LASTEXITCODE -ne 0 -or $info[0] -notmatch 'version 9\.1 ' -or
        $info[2] -match '--enable-(gpl|nonfree|version3)' -or $info[2] -notmatch '--disable-network') {
        throw "Use the documented offline FFmpeg 9.1 build"
    }
    Copy-Item -LiteralPath $source -Destination $runtime
}
Copy-Item -LiteralPath (Join-Path $FfmpegDirectory 'COPYING.LGPLv2.1') -Destination $licenses
Copy-Item -LiteralPath (Join-Path $FfmpegDirectory 'LICENSE.md') -Destination (Join-Path $licenses 'FFmpeg-LICENSE.md')
if (!$CrtDirectory) {
    $vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products '*' -property installationPath
    $CrtDirectory = Get-ChildItem "$vs\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT" -Directory |
        Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
}
foreach ($file in 'msvcp140.dll','msvcp140_1.dll','vcruntime140.dll','vcruntime140_1.dll') {
    Copy-Item -LiteralPath (Join-Path $CrtDirectory $file) -Destination $package
}
foreach ($file in 'vasilka.exe','vasilka-desktop.exe','sample-atlas.exe') {
    Copy-Item -LiteralPath (Join-Path $buildPath $file) -Destination $package
}
Copy-Item -LiteralPath 'LICENSE','docs/THIRD-PARTY.md','docs/START.md' -Destination $package
Copy-Item -LiteralPath 'crates/vasilka-desktop/assets/OFL-LiberationSans.txt' -Destination $licenses
foreach ($file in 'Apache-2.0.txt','BSL-1.0.txt','MPL-2.0.txt','fairseq.txt','GPT-2.txt') {
    Copy-Item -LiteralPath (Join-Path 'docs/licenses' $file) -Destination $licenses
}
& "$PSScriptRoot\rust-notices.ps1" -Output (Join-Path $licenses 'Rust-dependencies.txt')
Set-Content -LiteralPath (Join-Path $package 'portable.ini') -Value '[Vasilka]' -Encoding Ascii
@'
@echo off
setlocal
cd /d "%~dp0"
start "" "%~dp0vasilka-desktop.exe" %*
'@ | Set-Content -LiteralPath (Join-Path $package 'Vasilka.cmd') -Encoding Ascii
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::CreateFromDirectory($package,$outputPath,[IO.Compression.CompressionLevel]::Fastest,$false)
$archive = [IO.Compression.ZipFile]::OpenRead($outputPath)
try {
    [PSCustomObject]@{
        Path = $outputPath
        Folder = $package
        Bytes = (Get-Item -LiteralPath $outputPath).Length
        Unpacked = ($archive.Entries | Measure-Object Length -Sum).Sum
        SHA256 = (Get-FileHash -LiteralPath $outputPath).Hash
    }
} finally { $archive.Dispose() }
