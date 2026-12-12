[CmdletBinding()]
param([Parameter(Mandatory)] [string] $Output)
$ErrorActionPreference = 'Stop'
$target = 'x86_64-pc-windows-msvc'
$metadata = cargo metadata --locked --offline --format-version 1 --filter-platform $target | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
$tree = cargo tree --locked --offline --workspace --target $target --prefix none --edges normal --format '{p}'
if ($LASTEXITCODE -ne 0) { throw 'cargo tree failed' }
$tree = $tree -replace ' \(.*$', ''
$notices = [Text.StringBuilder]::new()
$null = $notices.AppendLine('Vasilka Windows dependencies. See also the license texts in this directory.')
foreach ($crate in $metadata.packages) {
    $id = "$($crate.name) v$($crate.version)"
    if (!$crate.source -or $id -notin $tree) { continue }
    $null = $notices.AppendLine("`n=== $id | $($crate.license) ===")
    $null = $notices.AppendLine("https://crates.io/crates/$($crate.name)/$($crate.version)")
    $dir = Split-Path -Parent $crate.manifest_path
    $files = @(Get-ChildItem -LiteralPath $dir -File | Where-Object Name -Match '^(license|licence|copying|notice|copyright)')
    if ($crate.name -eq 'epaint_default_fonts') {
        $files += Get-ChildItem -LiteralPath (Join-Path $dir 'fonts') -File -Filter '*.txt'
    }
    foreach ($file in $files) {
        $null = $notices.AppendLine($file.Name)
        $null = $notices.AppendLine([IO.File]::ReadAllText($file.FullName))
    }
}
[IO.File]::WriteAllText($Output,$notices.ToString())
