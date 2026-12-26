<#
.SYNOPSIS
Exercise the Linux S² release against Koi's real protected-viewer registry.
.DESCRIPTION
Run build-release.ps1 -Check first. Supply a Koi checkout with collection
support and an offline Cargo registry cache for that checkout. Uses the
local Docker engine with no network. Source and binaries mount read-only.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $KoiRoot,
    [Parameter(Mandatory)][string] $Registry,
    [string] $RustImage = 'rust:latest'
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$koi = (Resolve-Path -LiteralPath $KoiRoot).Path
$registryFile = Join-Path $koi 'crates/koi/src/surfaces/protected/registry.rs'
if (!(Test-Path -LiteralPath $registryFile -PathType Leaf)) {
    throw 'Supply a Koi checkout with the protected viewer registry.'
}
$binary = (Resolve-Path "$repo/dist/s2-linux-x86_64-musl").Path
$harness = (Resolve-Path "$repo/scripts/interop/koi_multi.rs").Path
$previous = $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER
Push-Location $repo
try {
    $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = 'rust-lld'
    $fixture = cargo build --locked --offline --target x86_64-unknown-linux-musl -p s2-web --example protected_fixture --message-format=json |
        ConvertFrom-Json | Where-Object { $_.executable -and $_.target.name -eq 'protected_fixture' } |
        Select-Object -ExpandProperty executable
    if ($LASTEXITCODE -ne 0 -or !$fixture) { throw 'Could not build synthetic S² consumer.' }
    $run = 'install -d -o 1234 -g 1234 -m 0700 /run/s2-0; install -d -o 1235 -g 1235 -m 0700 /run/s2-1; timeout 300 cargo test --locked --offline -j 8 -q -p koi --lib s2_multi_viewer_interop -- --nocapture'
    $mounts = @(
        '--rm', '--network', 'none', '--pull', 'never',
        '-v', "$($koi):/src:ro",
        '-v', "$($harness):/src/crates/koi/src/surfaces/protected/tests.rs:ro",
        '-v', "$($fixture):/fixture:ro",
        '-v', "$($binary):/outbound:ro",
        '-v', "$($Registry):/usr/local/cargo/registry:ro",
        '-e', 'CARGO_PROFILE_TEST_DEBUG=0', '-e', 'CARGO_INCREMENTAL=0',
        '-w', '/src', '-e', 'CARGO_TARGET_DIR=/tmp/target'
    )
    $output = docker run @mounts $RustImage sh -ec $run
    $output | Write-Output
    if ($LASTEXITCODE -ne 0 -or !($output -match 'test result: ok\. 1 passed')) {
        throw 'Koi viewer interoperability test did not pass.'
    }
} finally {
    $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = $previous
    Pop-Location
}
