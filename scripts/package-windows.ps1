[CmdletBinding()]
param(
    [string] $Build = "target\release",
    [string] $Output = "target\vasilka-windows-x64.zip",
    [string] $FfmpegDirectory,
    [string] $OnnxRuntime
)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$buildPath = (Resolve-Path -LiteralPath $Build).Path
$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if (Test-Path -LiteralPath $outputPath) {
    throw "Archive already exists: $outputPath"
}
$outputFolder = Split-Path -Parent $outputPath
$null = New-Item -ItemType Directory -Path $outputFolder -Force
$package = Join-Path $outputFolder ("vasilka-package-" + [Guid]::NewGuid().ToString("N"))
$null = New-Item -ItemType Directory -Path $package
foreach ($file in @('vasilka.exe', 'vasilka-desktop.exe', 'sample-atlas.exe')) {
    Copy-Item -LiteralPath (Join-Path $buildPath $file) -Destination $package
}
Copy-Item -LiteralPath 'README.md', 'crates/vasilka-desktop/assets/OFL-LiberationSans.txt' -Destination $package
Set-Content -LiteralPath (Join-Path $package 'portable.ini') -Value '[Vasilka]' -Encoding Ascii
if ($FfmpegDirectory -or $OnnxRuntime) {
    $runtime = Join-Path $package 'runtime'
    $null = New-Item -ItemType Directory -Path $runtime
    if ($FfmpegDirectory) {
        foreach ($file in @('ffmpeg.exe', 'ffprobe.exe')) {
            Copy-Item -LiteralPath (Join-Path $FfmpegDirectory $file) -Destination $runtime
        }
    }
    if ($OnnxRuntime) {
        $runtimeSource = (Resolve-Path -LiteralPath $OnnxRuntime).Path
        Copy-Item -LiteralPath $runtimeSource -Destination (Join-Path $runtime 'onnxruntime.dll')
        $providers = Join-Path (Split-Path -Parent $runtimeSource) 'onnxruntime_providers_shared.dll'
        if (Test-Path -LiteralPath $providers) {
            Copy-Item -LiteralPath $providers -Destination $runtime
        }
    }
}
@'
@echo off
setlocal
cd /d "%~dp0"
if not defined VASILKA_RUST_HOME set "VASILKA_RUST_HOME=%~dp0data"
if not defined VASILKA_FFMPEG if exist "%~dp0runtime\ffmpeg.exe" set "VASILKA_FFMPEG=%~dp0runtime\ffmpeg.exe"
if not defined VASILKA_FFPROBE if exist "%~dp0runtime\ffprobe.exe" set "VASILKA_FFPROBE=%~dp0runtime\ffprobe.exe"
if not defined ORT_DYLIB_PATH if exist "%~dp0runtime\onnxruntime.dll" set "ORT_DYLIB_PATH=%~dp0runtime\onnxruntime.dll"
start "" "%~dp0vasilka-desktop.exe" %*
'@ | Set-Content -LiteralPath (Join-Path $package 'Vasilka.cmd') -Encoding Ascii
$files = Get-ChildItem -LiteralPath $package | ForEach-Object FullName
Compress-Archive -LiteralPath $files -DestinationPath $outputPath
Get-Item -LiteralPath $outputPath | Select-Object FullName, Length
