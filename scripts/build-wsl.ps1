<#
.SYNOPSIS
    Builds the Windows exe by cross-compiling in WSL, then optionally runs it.

.DESCRIPTION
    Runs `cargo build --target x86_64-pc-windows-gnu` inside a WSL distro that has
    rustup (with that target) and mingw-w64 installed, then copies the exe to
    target\wsl\<release|debug>\sweepspot.exe on the Windows side (its own folder,
    so it never overwrites an exe built natively by build.ps1).
    Cargo's own build directory lives on the Linux filesystem ($HOME/sph-target)
    because building onto /mnt/c is very slow.

    A fallback for machines without MinGW-w64; build.ps1 (native) is the normal way and what
    the Rider run configurations use.

.EXAMPLE
    .\scripts\build-wsl.ps1              # release build
    .\scripts\build-wsl.ps1 -Run         # build, then start the app
    .\scripts\build-wsl.ps1 -Run -Demo   # build, then start in demo mode
    .\scripts\build-wsl.ps1 -DebugBuild  # unoptimized dev profile
#>
param(
    [switch]$Run,
    [switch]$Demo,
    [switch]$DebugBuild,
    [string]$Distro = 'Ubuntu'
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$target = 'x86_64-pc-windows-gnu'
$exeName = 'sweepspot.exe'
if ($DebugBuild) { $profileDir = 'debug'; $cargoFlags = '' } else { $profileDir = 'release'; $cargoFlags = '--release' }

if (-not (Get-Command wsl.exe -ErrorAction SilentlyContinue)) {
    Write-Error 'wsl.exe not found. Install WSL (wsl --install) or build natively with the MSVC toolchain.'
}

Write-Host "==> Building $profileDir exe in WSL ($Distro, target $target)"

# Note: keep double quotes out of these bash strings; Windows PowerShell 5.1 mangles
# embedded double quotes when passing arguments to native programs.
$check = 'command -v cargo >/dev/null || { echo cargo not found in WSL: install rustup; exit 3; }; ' +
         'command -v x86_64-w64-mingw32-gcc >/dev/null || { echo mingw-w64 missing: sudo apt install mingw-w64; exit 3; }; ' +
         "rustup target list --installed | grep -qx $target || rustup target add $target"
& wsl.exe -d $Distro --cd $root -- bash -lc $check
if ($LASTEXITCODE -ne 0) { Write-Error "WSL toolchain check failed (exit $LASTEXITCODE)." }

& wsl.exe -d $Distro --cd $root -- bash -lc "CARGO_TARGET_DIR=`$HOME/sph-target cargo build $cargoFlags --target $target"
if ($LASTEXITCODE -ne 0) {
    Write-Host "cargo build failed (exit $LASTEXITCODE)" -ForegroundColor Red
    exit $LASTEXITCODE
}

# Copy the exe from the WSL filesystem to the project's target folder.
$wslTargetDir = (& wsl.exe -d $Distro -- bash -lc 'wslpath -w $HOME/sph-target').Trim()
$src = Join-Path $wslTargetDir "$target\$profileDir\$exeName"
$destDir = Join-Path $root "target\wsl\$profileDir"
$dest = Join-Path $destDir $exeName
New-Item -ItemType Directory -Force $destDir | Out-Null
try {
    Copy-Item $src $dest -Force
} catch {
    Write-Host "Could not overwrite $dest. Is the app still running? Close it and build again." -ForegroundColor Red
    exit 1
}
Write-Host "==> Built $dest"

if ($Run) {
    $appArgs = @()
    if ($Demo) { $appArgs += '--demo' }
    Write-Host "==> Running $exeName $appArgs"
    & $dest @appArgs
    exit $LASTEXITCODE
}
