# Build the release manifest only after the final Windows bytes are available.
param([Parameter(Mandatory)][string]$Directory, [switch]$RequireAll)
$ErrorActionPreference = 'Stop'
$DistDir = (Resolve-Path -LiteralPath $Directory).Path
if ($RequireAll) {
    $expected = @('s2-windows-x86_64.exe','s2-linux-x86_64-musl','s2-linux-i686-musl','s2-freebsd-x86_64')
    $actual = @(Get-ChildItem -LiteralPath $DistDir -File -Force)
    if ($actual.Count -ne 4 -or (Compare-Object $expected $actual.Name -CaseSensitive)) {
        throw 'Expected all four release binaries'
    }
}
# Refresh dist/SHA256SUMS.txt across all present artifacts in dist/
$sumLines = Get-ChildItem -Path $DistDir -File |
    Where-Object { $_.Name -ne 'SHA256SUMS.txt' } |
    Sort-Object Name |
    ForEach-Object {
        $h = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        "$h  $($_.Name)"
    }
Set-Content -Path (Join-Path $DistDir 'SHA256SUMS.txt') -Value ($sumLines -join "`n") -NoNewline
