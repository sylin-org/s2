# Run only in an isolated container. Koi owns the real runtime socket paths inside it.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $KoiRoot,
    [Parameter(Mandatory)][string] $Registry,
    [string] $Binary = "$PSScriptRoot/../dist/s2-linux-x86_64-musl",
    [string] $RustImage = 'rust:latest'
)
$ErrorActionPreference = 'Stop'
$koi = (Resolve-Path -LiteralPath $KoiRoot).Path
$exe = (Resolve-Path -LiteralPath $Binary).Path
$mounts = @(
    '--rm', '--network', 'none', '--pull', 'never',
    '-v', "$($koi):/src:ro",
    '-v', "$($PSScriptRoot)/interop/koi_member.rs:/src/crates/koi/src/surfaces/protected/tests.rs:ro",
    '-v', "$($PSScriptRoot)/interop/member.py:/member.py:ro",
    '-v', "$($exe):/outbound:ro",
    '-v', "$($Registry):/usr/local/cargo/registry:ro",
    '-v', 's2-auto-interop:/tmp/target',
    '-e', 'CARGO_PROFILE_TEST_DEBUG=0', '-e', 'CARGO_INCREMENTAL=0',
    '-w', '/src', '-e', 'CARGO_TARGET_DIR=/tmp/target'
)
$output = docker run @mounts $RustImage timeout 420 cargo test --locked --offline -j 6 -q -p koi --lib s2_auto_member_interop -- --nocapture
$output | Write-Output
if ($LASTEXITCODE -ne 0 -or !($output -match 'test result: ok\. 1 passed')) {
    throw 'Automatic member transport integration failed.'
}
