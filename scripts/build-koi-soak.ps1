<#
.SYNOPSIS
Build the two disposable Linux test binaries on the workstation.
.DESCRIPTION
Uses a local Linux Rust image and offline registry. The Koi checkout is
read-only. Nothing is installed or transferred to a remote machine.
Run scripts/build-release.ps1 -Check for the native S² binary first.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $KoiRoot,
    [Parameter(Mandatory)][string] $Registry,
    [string] $TargetCache,
    [string] $RustImage = 'rust:latest'
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$koi = (Resolve-Path -LiteralPath $KoiRoot).Path
$build = Join-Path $repo '.build/soak'
New-Item -ItemType Directory -Path $build -Force | Out-Null
$listener = Join-Path $koi 'crates/koi/src/surfaces/protected/registry/listener.rs'
if (!(Test-Path -LiteralPath $listener -PathType Leaf)) {
    throw 'Use the Koi checkout with the shared SNI listener.'
}
$oldLinker = $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER
Push-Location $repo
try {
    $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = 'rust-lld'
    cargo build --locked --offline --release --target x86_64-unknown-linux-musl -p s2-web --example protected_fixture
    if ($LASTEXITCODE) { throw 'Fixture build failed.' }
    $mounts = @(
        '--rm', '--network', 'none', '--pull', 'never',
        '-v', "$($koi):/checkout:ro",
        '-v', "$($repo)/scripts/interop:/overlay:ro",
        '-v', "$($build):/out",
        '-v', "$($Registry):/usr/local/cargo/registry:ro",
        '-e', 'CARGO_TARGET_DIR=/tmp/target', '-w', '/src'
    )
    if ($TargetCache) { $mounts += @('-v', "$($TargetCache):/tmp/target") }
    $command = @(
        'cp -rp /checkout/Cargo.toml /checkout/Cargo.lock /checkout/crates /checkout/assets /src/',
        'mkdir -p crates/koi/examples',
        'cp /overlay/koi_soak.rs crates/koi/examples/',
        'cargo build --locked --offline --release -p koi --example koi_soak',
        'cp /tmp/target/release/examples/koi_soak /out/koi_soak'
    ) -join ' && '
    docker run @mounts $RustImage sh -ec $command
    if ($LASTEXITCODE) { throw 'Koi test driver build failed.' }
    Get-FileHash "$build/koi_soak", 'dist/s2-linux-x86_64-musl', 'target/x86_64-unknown-linux-musl/release/examples/protected_fixture'
} finally {
    $env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = $oldLinker
    Pop-Location
}
