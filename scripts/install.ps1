#!/usr/bin/env pwsh
<#
.SYNOPSIS
    Installs the S² (`s2.exe`) binary into `$HOME\.s2\bin` and adds it to the persistent User PATH.
.DESCRIPTION
    Builds `s2-cli` in release mode (unless `-SkipBuild` or `-BinaryPath` is provided),
    copies `s2.exe` into `$HOME\.s2\bin\s2.exe` (following the Sylin local-bin convention),
    and idempotently adds that directory to the current user's persistent PATH so `s2` and
    `s2 launch` work from any terminal or Run dialog.
.EXAMPLE
    .\scripts\install.ps1
.EXAMPLE
    .\scripts\install.ps1 -SkipBuild
#>
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $HOME ".s2\bin"),
    [string]$BinaryPath = "",
    [switch]$SkipBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

if ([string]::IsNullOrWhiteSpace($BinaryPath)) {
    if (-not $SkipBuild) {
        $LinQRPath = Join-Path (Split-Path -Parent $RepoRoot) "LinqR\core\linqr"
        if (-not (Test-Path -LiteralPath $LinQRPath)) {
            throw "Sibling '../LinqR' workspace not found next to '$RepoRoot'. Clone it first: git clone https://github.com/sylin-org/LinqR.git `"$(Join-Path (Split-Path -Parent $RepoRoot) 'LinqR')`""
        }
        Write-Host "Building S² release binary..." -ForegroundColor Cyan
        Push-Location $RepoRoot
        try {
            & cargo build --release -p s2-cli
            if ($LASTEXITCODE -ne 0) {
                throw "cargo build --release -p s2-cli failed with exit code $LASTEXITCODE"
            }
        } finally {
            Pop-Location
        }
    }
    $BinaryPath = Join-Path $RepoRoot "target\release\s2.exe"
}

if (-not (Test-Path -LiteralPath $BinaryPath)) {
    throw "Binary not found at '$BinaryPath'. Run without -SkipBuild or pass -BinaryPath."
}

New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
$DestPath = Join-Path $InstallDir "s2.exe"

# Stop any running s2.exe loaded from the exact destination path so replacement succeeds cleanly
$RunningDest = Get-Process -Name "s2" -ErrorAction SilentlyContinue | Where-Object {
    try { $_.Path -eq $DestPath } catch { $false }
}
if ($RunningDest) {
    Write-Host "Stopping running s2.exe at $DestPath before upgrading..." -ForegroundColor Yellow
    $RunningDest | Stop-Process -Force
    Start-Sleep -Milliseconds 300
}

Copy-Item -LiteralPath $BinaryPath -Destination $DestPath -Force
Write-Host "Installed: $DestPath" -ForegroundColor Green

# Idempotently add InstallDir to persistent User PATH
$NormalizedInstall = $InstallDir.TrimEnd('\', '/')
$UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
$Entries = @()
if (-not [string]::IsNullOrWhiteSpace($UserPath)) {
    $Entries = $UserPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
}

$AlreadyInUserPath = $Entries | Where-Object {
    $_.TrimEnd('\', '/') -ieq $NormalizedInstall
}

if (-not $AlreadyInUserPath) {
    $NewUserPath = (@($Entries) + @($NormalizedInstall)) -join ';'
    [Environment]::SetEnvironmentVariable("Path", $NewUserPath, "User")
    Write-Host "Added to persistent User PATH: $NormalizedInstall" -ForegroundColor Green
} else {
    Write-Host "Already on persistent User PATH: $NormalizedInstall" -ForegroundColor DarkGray
}

# Also update current process PATH so `s2` works immediately in this shell
$ProcessEntries = ($env:PATH -split ';') | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
if (-not ($ProcessEntries | Where-Object { $_.TrimEnd('\', '/') -ieq $NormalizedInstall })) {
    $env:PATH = "$NormalizedInstall;$env:PATH"
}

Write-Host ""
Write-Host "Ready! Run from any terminal (open a new shell if needed):" -ForegroundColor Cyan
Write-Host "  s2 launch       # start S² console & open in browser"
Write-Host "  s2 doctor       # instant host health audit"
Write-Host "  s2 lan cards    # zero-TCP LAN fleet discovery"
