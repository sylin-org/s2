<#
.SYNOPSIS
    Builds release binaries for Windows, Linux (static musl), and FreeBSD locally on Windows.

.DESCRIPTION
    Single reproducible local build pipeline for S² (`s2-cli`). Never compiles on
    remote `test-*` or `stone-*` fleet hosts — all targets are cross-compiled locally
    using `rustup` + `rust-lld` with zero Docker or C compiler dependencies:

      - windows : x86_64-pc-windows-msvc     -> dist/s2-windows-x86_64.exe
      - linux   : x86_64-unknown-linux-musl  -> dist/s2-linux-x86_64-musl
      - freebsd : x86_64-unknown-freebsd     -> dist/s2-freebsd-x86_64
      - linux-i686 (optional) : i686-unknown-linux-musl -> dist/s2-linux-i686-musl

    For FreeBSD, the script automatically downloads and caches the minimal official
    FreeBSD base sysroot under `.build/freebsd-sysroot/` (gitignored), materializes
    `.so` copies for non-elevated Windows filesystems, and strips ELFCOMPRESS_ZLIB
    `.debug_*` sections from the CRT objects in pure PowerShell so `rust-lld` links
    cleanly without zlib.

.PARAMETER Targets
    Defaults to 'windows', 'linux', 'freebsd'. Select 'linux-i686' explicitly
    for 32-bit x86 Linux, alone or alongside the other targets.

.PARAMETER Check
    Run strict Clippy (`-D warnings`) across the host workspace and each requested
    cross target before building.

.PARAMETER FreeBsdRelease
    Official FreeBSD amd64 release used for the minimal sysroot. Default: '15.1-RELEASE'.

.PARAMETER RefreshSysroot
    Force re-downloading and preparing `.build/freebsd-sysroot/`.

.EXAMPLE
    .\scripts\build-release.ps1

.EXAMPLE
    .\scripts\build-release.ps1 -Check -Targets linux,freebsd

.EXAMPLE
    .\scripts\build-release.ps1 -Check -Targets linux-i686

.EXAMPLE
    .\scripts\build-release.ps1 -Check -Targets windows,linux,freebsd,linux-i686
#>
[CmdletBinding()]
param(
    [ValidateSet('windows', 'linux', 'freebsd', 'linux-i686')]
    [string[]]$Targets = @('windows', 'linux', 'freebsd'),

    [switch]$Check,

    [string]$FreeBsdRelease = '15.1-RELEASE',

    [switch]$RefreshSysroot
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$BuildDir = Join-Path $RepoRoot '.build'
$DistDir = Join-Path $RepoRoot 'dist'
$SysrootDir = Join-Path $BuildDir 'freebsd-sysroot'
$SysrootMarker = Join-Path $SysrootDir ".ready-$FreeBsdRelease"

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Invoke-Checked([string]$Exe, [string[]]$Arguments) {
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "Command failed with exit code ${LASTEXITCODE}: $Exe $($Arguments -join ' ')"
    }
}

function Ensure-RustTarget([string]$Triple) {
    $installed = & rustup target list --installed
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to query installed rustup targets."
    }
    if ($installed -notcontains $Triple) {
        Write-Step "Installing rustup target $Triple"
        Invoke-Checked 'rustup' @('target', 'add', $Triple)
    }
}

function Clear-ElfDebugSections([string]$Path) {
    # FreeBSD 15.x CRT objects contain ELFCOMPRESS_ZLIB .debug_* sections while
    # Windows' bundled rust-lld is built without zlib. Clearing non-alloc
    # .debug*/.rela.debug* flags and sizes in-place preserves all section indices
    # and lets rust-lld link cleanly with zero external tools.
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 64 -or $bytes[0] -ne 0x7f -or $bytes[1] -ne 0x45 -or $bytes[2] -ne 0x4c -or $bytes[3] -ne 0x46 -or $bytes[4] -ne 2) {
        return $false
    }
    $e_shoff = [BitConverter]::ToUInt64($bytes, 40)
    $e_shentsize = [BitConverter]::ToUInt16($bytes, 58)
    $e_shnum = [BitConverter]::ToUInt16($bytes, 60)
    $e_shstrndx = [BitConverter]::ToUInt16($bytes, 62)
    $shstr_hdr = [int]$e_shoff + $e_shstrndx * $e_shentsize
    $shstr_off = [int][BitConverter]::ToUInt64($bytes, $shstr_hdr + 24)
    $changed = $false
    for ($i = 0; $i -lt $e_shnum; $i++) {
        $off = [int]$e_shoff + $i * $e_shentsize
        $sh_name = [BitConverter]::ToUInt32($bytes, $off)
        $sh_flags = [BitConverter]::ToUInt64($bytes, $off + 8)
        $end = $shstr_off + [int]$sh_name
        while ($end -lt $bytes.Length -and $bytes[$end] -ne 0) { $end++ }
        $name = [System.Text.Encoding]::ASCII.GetString($bytes, $shstr_off + [int]$sh_name, $end - ($shstr_off + [int]$sh_name))
        if (($sh_flags -band 2) -eq 0 -and ($name.StartsWith('.debug') -or $name.StartsWith('.rela.debug'))) {
            [Array]::Copy([BitConverter]::GetBytes([uint64]0), 0, $bytes, $off + 8, 8)
            [Array]::Copy([BitConverter]::GetBytes([uint64]0), 0, $bytes, $off + 32, 8)
            $changed = $true
        }
    }
    if ($changed) {
        [System.IO.File]::WriteAllBytes($Path, $bytes)
    }
    return $changed
}

function Ensure-FreeBsdSysroot {
    if (-not $RefreshSysroot -and (Test-Path $SysrootMarker)) {
        return
    }

    Write-Step "Preparing FreeBSD $FreeBsdRelease sysroot in .build/freebsd-sysroot/"
    New-Item -ItemType Directory -Force -Path $BuildDir | Out-Null
    $baseTxz = Join-Path $BuildDir "freebsd-$FreeBsdRelease-base.txz"
    $urls = @(
        "https://download.freebsd.org/releases/amd64/$FreeBsdRelease/base.txz",
        "https://download.freebsd.org/ftp/releases/amd64/$FreeBsdRelease/base.txz",
        "https://download.freebsd.org/pub/FreeBSD-Archive/old-releases/amd64/$FreeBsdRelease/base.txz"
    )

    if ($RefreshSysroot -or -not (Test-Path $baseTxz)) {
        $downloaded = $false
        foreach ($url in $urls) {
            Write-Host "  Downloading $url ..."
            & curl.exe -fL --progress-bar -o $baseTxz $url
            if ($LASTEXITCODE -eq 0 -and (Test-Path $baseTxz)) {
                $downloaded = $true
                break
            }
            if (Test-Path $baseTxz) { Remove-Item -Force $baseTxz }
        }
        if (-not $downloaded) {
            throw "Failed to download FreeBSD $FreeBsdRelease base.txz from any configured mirror."
        }
    }

    if (Test-Path $SysrootDir) {
        Remove-Item -Recurse -Force $SysrootDir
    }
    New-Item -ItemType Directory -Force -Path $SysrootDir | Out-Null

    # Non-elevated Windows bsdtar emits warnings when skipping POSIX symlinks in
    # base.txz; ignore its symlink-only exit status and validate extracted files below.
    Write-Host "  Extracting minimal base libraries and CRT objects ..."
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    & tar.exe --no-same-owner -xf $baseTxz -C $SysrootDir `
        './lib/lib*.so.*' `
        './usr/lib/lib*.so*' `
        './usr/lib/libc_nonshared.a' `
        './usr/lib/*crt*.o' `
        './usr/lib/Scrt1.o' 2>$null
    $ErrorActionPreference = $prevPref

    $usrLib = Join-Path $SysrootDir 'usr\lib'
    $rootLib = Join-Path $SysrootDir 'lib'
    foreach ($req in @(
        (Join-Path $rootLib 'libc.so.7'),
        (Join-Path $usrLib 'libc.so'),
        (Join-Path $usrLib 'libc_nonshared.a'),
        (Join-Path $usrLib 'Scrt1.o'),
        (Join-Path $usrLib 'crti.o'),
        (Join-Path $usrLib 'crtn.o'),
        (Join-Path $usrLib 'crtbeginS.o'),
        (Join-Path $usrLib 'crtendS.o')
    )) {
        if (-not (Test-Path $req)) {
            throw "FreeBSD sysroot extraction incomplete: missing $req"
        }
    }

    # Materialize libfoo.so copies for linker -lfoo lookup (skipping libc.so, which is a
    # real GNU linker script GROUP ( /lib/libc.so.7 /usr/lib/libc_nonshared.a )).
    foreach ($dir in @($rootLib, $usrLib)) {
        if (-not (Test-Path $dir)) { continue }
        Get-ChildItem -Path $dir -File -Filter 'lib*.so.*' | ForEach-Object {
            if ($_.Name -match '^(lib[^.]+\.so)\.') {
                $baseSo = $Matches[1]
                if ($baseSo -eq 'libc.so') { return }
                $dst = Join-Path $usrLib $baseSo
                if (($_.FullName -ne $dst) -and (-not (Test-Path $dst))) {
                    Copy-Item -LiteralPath $_.FullName -Destination $dst
                }
            }
        }
    }

    # On FreeBSD, libpthread.so is a symlink to libthr.so (skipped by non-elevated Windows tar).
    $libThr = Join-Path $usrLib 'libthr.so'
    $libPthread = Join-Path $usrLib 'libpthread.so'
    if ((Test-Path $libThr) -and (-not (Test-Path $libPthread))) {
        Copy-Item -LiteralPath $libThr -Destination $libPthread
    }

    # Strip ELFCOMPRESS_ZLIB debug sections from FreeBSD CRT objects.
    $stripped = 0
    Get-ChildItem -Path $usrLib -File -Filter '*.o' | ForEach-Object {
        if (Clear-ElfDebugSections $_.FullName) { $stripped++ }
    }
    Write-Host "  Prepared sysroot ($stripped CRT objects stripped of compressed debug sections)."

    Set-Content -Path $SysrootMarker -Value "ready $(Get-Date -Format o)" -NoNewline
}

function Get-FreeBsdRustFlags {
    $ulib = Join-Path $SysrootDir 'usr\lib'
    $rlib = Join-Path $SysrootDir 'lib'
    return @(
        "-C link-arg=--sysroot=$SysrootDir"
        "-C link-arg=-L$ulib"
        "-C link-arg=-L$rlib"
        "-C link-arg=--dynamic-linker=/libexec/ld-elf.so.1"
        "-C link-arg=--allow-shlib-undefined"
        "-C link-arg=$ulib\Scrt1.o"
        "-C link-arg=$ulib\crti.o"
        "-C link-arg=$ulib\crtbeginS.o"
        "-C link-arg=$ulib\crtendS.o"
        "-C link-arg=$ulib\crtn.o"
    ) -join ' '
}

Push-Location $RepoRoot
try {
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

    if ($Check) {
        Write-Step "Running strict Clippy on host workspace"
        Invoke-Checked 'cargo' @('clippy', '--workspace', '--all-targets', '--no-deps', '--', '-D', 'warnings')
    }

    $results = @()

    foreach ($target in $Targets) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        switch ($target) {
            'windows' {
                Write-Step "Building windows (x86_64-pc-windows-msvc)"
                Invoke-Checked 'cargo' @('build', '--release', '-p', 's2-cli')
                $src = Join-Path $RepoRoot 'target\release\s2.exe'
                $dst = Join-Path $DistDir 's2-windows-x86_64.exe'
                Copy-Item -LiteralPath $src -Destination $dst -Force
            }
            { $_ -in 'linux', 'linux-i686' } {
                $arch = if ($target -eq 'linux-i686') { 'i686' } else { 'x86_64' }
                $triple = "$arch-unknown-linux-musl"
                Ensure-RustTarget $triple
                $linkerVar = "CARGO_TARGET_$($arch.ToUpperInvariant())_UNKNOWN_LINUX_MUSL_LINKER"
                $prevLinker = [Environment]::GetEnvironmentVariable($linkerVar)
                try {
                    Set-Item -LiteralPath "Env:$linkerVar" -Value 'rust-lld'
                    if ($Check) {
                        Write-Step "Running strict Clippy on $triple"
                        Invoke-Checked 'cargo' @('clippy', '--target', $triple, '-p', 's2-cli', '-p', 's2-adapter-linux', '--no-deps', '--', '-D', 'warnings')
                    }
                    Write-Step "Building $target ($triple via rust-lld)"
                    Invoke-Checked 'cargo' @('build', '--release', '--target', $triple, '-p', 's2-cli')
                } finally {
                    Set-Item -LiteralPath "Env:$linkerVar" -Value $prevLinker
                }
                $src = Join-Path $RepoRoot "target\$triple\release\s2"
                $dst = Join-Path $DistDir "s2-linux-$arch-musl"
                Copy-Item -LiteralPath $src -Destination $dst -Force
            }
            'freebsd' {
                $triple = 'x86_64-unknown-freebsd'
                Ensure-RustTarget $triple
                Ensure-FreeBsdSysroot
                $prevLinker = $env:CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_LINKER
                $prevFlags = $env:CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_RUSTFLAGS
                try {
                    $env:CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_LINKER = 'rust-lld'
                    $env:CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_RUSTFLAGS = Get-FreeBsdRustFlags
                    if ($Check) {
                        Write-Step "Running strict Clippy on $triple"
                        Invoke-Checked 'cargo' @('clippy', '--target', $triple, '-p', 's2-cli', '-p', 's2-adapter-freebsd', '--no-deps', '--', '-D', 'warnings')
                    }
                    Write-Step "Building freebsd ($triple via rust-lld + FreeBSD $FreeBsdRelease sysroot)"
                    Invoke-Checked 'cargo' @('build', '--release', '--target', $triple, '-p', 's2-cli')
                } finally {
                    $env:CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_LINKER = $prevLinker
                    $env:CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_RUSTFLAGS = $prevFlags
                }
                $src = Join-Path $RepoRoot "target\$triple\release\s2"
                $dst = Join-Path $DistDir 's2-freebsd-x86_64'
                Copy-Item -LiteralPath $src -Destination $dst -Force
            }
        }
        $sw.Stop()
        $item = Get-Item -LiteralPath $dst
        $hash = (Get-FileHash -LiteralPath $dst -Algorithm SHA256).Hash.ToLowerInvariant()
        $results += [pscustomobject]@{
            Target   = $target
            Artifact = "dist/$($item.Name)"
            SizeMiB  = [math]::Round($item.Length / 1MB, 2)
            Seconds  = [math]::Round($sw.Elapsed.TotalSeconds, 1)
            Sha256   = $hash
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

    Write-Host ""
    Write-Host "Release artifacts ready in dist/:" -ForegroundColor Green
    $results | Format-Table Target, Artifact, SizeMiB, Seconds, @{Label = 'SHA-256 (prefix)'; Expression = { $_.Sha256.Substring(0, 16) } } -AutoSize
} finally {
    Pop-Location
}
