<#
.SYNOPSIS
    Builds the Windows exe natively (GNU toolchain + MinGW-w64) and optionally runs it.
    This is what the shared Rider run configurations in .run\ call.

.DESCRIPTION
    Always runs cargo, which decides what is out of date: a build with nothing to do takes
    under a second, so there is no cache of our own that could go stale.

    Profiles (each has its own folder, so they never overwrite each other):
      (default)    fast     optimized, no LTO, incremental: seconds per rebuild   target\fast\
      -Release     release  thin LTO, what CI ships: minutes per rebuild          target\release\
      -DebugBuild  dev      same flags as a plain `cargo build`                   target\debug\

    -Run first closes any running copy of that exe (a running exe cannot be replaced, so the
    link would fail and the old window would stay open), builds, then starts it. Without -Run
    a running copy stops the build with a message before anything is compiled.

    At the end it prints whether the exe was rebuilt or already up to date, its timestamp and the
    git commit (the app itself shows only its version).

    fast and release link with rust-lld (shipped with Rust; faster than MinGW's ld.bfd and free
    of the binutils 2.47 strip bug noted in Cargo.toml). dev keeps the default linker so it
    shares its build cache with plain `cargo build` / `cargo test` instead of rebuilding
    everything whenever the flags differ. -SystemLinker uses ld.bfd for every profile.

    The toolchain needs MinGW-w64's as.exe and dlltool.exe. They are looked for in
    $env:MINGW_HOME\bin, next to gcc.exe on PATH, %USERPROFILE%\mingw64\bin, C:\mingw64\bin,
    C:\msys64\ucrt64\bin and C:\msys64\mingw64\bin, and put first on PATH for the build, so it
    works from an IDE started before PATH changed.

.EXAMPLE
    .\scripts\build.ps1                # fast build
    .\scripts\build.ps1 -Run           # (re)build, then start the app
    .\scripts\build.ps1 -Run -Demo     # same, in demo mode
    .\scripts\build.ps1 -Release       # shipping build
    .\scripts\build.ps1 -Clean -Run    # rebuild the app crates from scratch, then run
#>
param(
    [switch]$Run,
    [switch]$Demo,
    [switch]$Release,
    [switch]$DebugBuild,
    # Throw away the compiled app crates of this profile first (dependencies are kept).
    [switch]$Clean,
    [switch]$SystemLinker
)

$ErrorActionPreference = 'Stop'

function Stop-Build([string]$message) {
    Write-Host "ERROR: $message" -ForegroundColor Red
    exit 1
}

$root = Split-Path -Parent $PSScriptRoot
$exeName = 'sweepspot.exe'
if ($DebugBuild) {
    $cargoProfile = 'dev'; $profileDir = 'debug'
} elseif ($Release) {
    $cargoProfile = 'release'; $profileDir = 'release'
} else {
    $cargoProfile = 'fast'; $profileDir = 'fast'
}
$targetDir = Join-Path $root 'target'
$exe = Join-Path $targetDir "$profileDir\$exeName"

# --- Toolchain ---------------------------------------------------------------------------------

function Find-CargoBin {
    $cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue
    if ($cargo) { return (Split-Path -Parent $cargo.Source) }
    $candidates = @()
    if ($env:CARGO_HOME) { $candidates += (Join-Path $env:CARGO_HOME 'bin') }
    $candidates += (Join-Path $env:USERPROFILE '.cargo\bin')
    foreach ($dir in $candidates) {
        if (Test-Path (Join-Path $dir 'cargo.exe')) { return $dir }
    }
    return $null
}

function Find-MinGWBin {
    $candidates = @()
    if ($env:MINGW_HOME) { $candidates += (Join-Path $env:MINGW_HOME 'bin') }
    $gcc = Get-Command gcc.exe -ErrorAction SilentlyContinue
    if ($gcc) { $candidates += (Split-Path -Parent $gcc.Source) }
    $candidates += @(
        (Join-Path $env:USERPROFILE 'mingw64\bin'),
        'C:\mingw64\bin',
        'C:\msys64\ucrt64\bin',
        'C:\msys64\mingw64\bin'
    )
    foreach ($dir in $candidates) {
        if ((Test-Path (Join-Path $dir 'as.exe')) -and (Test-Path (Join-Path $dir 'dlltool.exe'))) {
            return $dir
        }
    }
    return $null
}

$cargoBin = Find-CargoBin
if (-not $cargoBin) {
    Stop-Build 'cargo not found on PATH, in %CARGO_HOME%\bin or in %USERPROFILE%\.cargo\bin. Install Rust with rustup (https://rustup.rs).'
}
$mingwBin = Find-MinGWBin
if (-not $mingwBin) {
    Stop-Build ('MinGW-w64 not found (need as.exe and dlltool.exe). Unpack a WinLibs UCRT build to ' +
                '%USERPROFILE%\mingw64 or set MINGW_HOME, or use build-wsl.ps1.')
}
$env:Path = "$mingwBin;$cargoBin;$env:Path"

# Only this script's flags apply: stale ones from the environment would change cargo's
# fingerprints and force full rebuilds.
Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
$linker = 'ld.bfd'
if (-not $SystemLinker -and $cargoProfile -ne 'dev') {
    # gcc picks ld.lld from the -B folder when given -fuse-ld=lld. CARGO_ENCODED_RUSTFLAGS
    # (flags separated by 0x1F) keeps paths with spaces intact; it replaces RUSTFLAGS, so
    # carry those over.
    $sysroot = (& rustc --print sysroot).Trim()
    $gccLd = Join-Path $sysroot 'lib\rustlib\x86_64-pc-windows-gnu\bin\gcc-ld'
    if (Test-Path (Join-Path $gccLd 'ld.lld.exe')) {
        $flags = @('-Clink-arg=-fuse-ld=lld', "-Clink-arg=-B$gccLd")
        if ($env:RUSTFLAGS) { $flags += ($env:RUSTFLAGS -split '\s+' | Where-Object { $_ }) }
        $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1F
        $linker = 'rust-lld'
    } else {
        $linker = 'ld.bfd (rust-lld not found in the toolchain)'
    }
}

# --- A running copy locks the exe ---------------------------------------------------------------

function Get-RunningApp {
    @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($exeName)) -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -and ($_.Path -eq $exe) })
}

$running = Get-RunningApp
if ($running.Count -gt 0) {
    if (-not $Run) {
        Stop-Build "$exe is running (pid $($running.Id -join ', ')), so it cannot be replaced. Close it, or use -Run, which restarts it."
    }
    Write-Host "==> Closing the running app (pid $($running.Id -join ', '))"
    # Ask nicely first (lets it finish an autosave), then force.
    foreach ($p in $running) { [void]$p.CloseMainWindow() }
    foreach ($p in $running) {
        if (-not $p.WaitForExit(3000)) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    }
    foreach ($p in $running) {
        if (-not $p.WaitForExit(5000)) { Stop-Build "Could not stop pid $($p.Id). Close the app and build again." }
    }
}

# --- Build -------------------------------------------------------------------------------------

$before = if (Test-Path -LiteralPath $exe) { (Get-Item -LiteralPath $exe).LastWriteTimeUtc } else { $null }

Push-Location $root
try {
    if ($Clean) {
        Write-Host "==> Cleaning the app crates of the $cargoProfile profile"
        & cargo clean --profile $cargoProfile --target-dir $targetDir -p sph-app -p sph-core -p sph-audio
        if ($LASTEXITCODE -ne 0) { Stop-Build "cargo clean failed (exit $LASTEXITCODE)." }
    }
    Write-Host "==> cargo build --profile $cargoProfile   (MinGW: $mingwBin, linker: $linker)"
    $sw = [Diagnostics.Stopwatch]::StartNew()
    & cargo build --profile $cargoProfile --target-dir $targetDir
    $code = $LASTEXITCODE
    $sw.Stop()
} finally {
    Pop-Location
}
if ($code -ne 0) {
    Write-Host ''
    Write-Host "BUILD FAILED (cargo exit $code). Nothing was started; $exeName is unchanged." -ForegroundColor Red
    exit $code
}
if (-not (Test-Path -LiteralPath $exe)) { Stop-Build "cargo succeeded but $exe does not exist." }

# --- Report ------------------------------------------------------------------------------------

$item = Get-Item -LiteralPath $exe
$state = if ($null -ne $before -and $item.LastWriteTimeUtc -eq $before) { 'UP TO DATE (nothing changed)' } else { 'REBUILT' }

# Belt and braces: an input newer than the exe means it was saved during the build (or cargo
# missed it). Say so instead of running something that may not contain it.
$inputs = @(Get-ChildItem -LiteralPath (Join-Path $root 'crates') -Recurse -File -Include *.rs, *.slint, Cargo.toml |
    Where-Object { $_.FullName -notmatch '\\(tests|examples|benches)\\' })
$inputs += Get-Item -LiteralPath (Join-Path $root 'Cargo.toml'), (Join-Path $root 'Cargo.lock')
$newer = @($inputs | Where-Object { $_.LastWriteTimeUtc -gt $item.LastWriteTimeUtc })

$commit = (& git -C $root rev-parse --short=9 HEAD 2>$null)
if (-not $commit) { $commit = 'unknown' }
$dirty = (& git -C $root status --porcelain --untracked-files=no 2>$null)
$commitText = if ($dirty) { "$commit + uncommitted changes" } else { $commit }

Write-Host ''
Write-Host "==> $state in $([math]::Round($sw.Elapsed.TotalSeconds, 1)) s" -ForegroundColor Green
Write-Host "    exe     $exe"
Write-Host "    built   $($item.LastWriteTime.ToString('yyyy-MM-dd HH:mm:ss'))  ($cargoProfile profile)"
Write-Host "    commit  $commitText"
if ($newer.Count -gt 0) {
    Write-Host "WARNING: changed after the exe was linked, so possibly not included:" -ForegroundColor Yellow
    $newer | ForEach-Object { Write-Host "    $($_.FullName.Substring($root.Length + 1))" -ForegroundColor Yellow }
    Write-Host '    Build again to include them.' -ForegroundColor Yellow
}

if ($Run) {
    $appArgs = @()
    if ($Demo) { $appArgs += '--demo' }
    Write-Host "==> Starting $exeName $appArgs"
    # Start-Process -Wait also waits for the GUI-subsystem (non-console) builds, so the IDE's
    # stop button and exit code refer to the app.
    $p = if ($appArgs.Count -gt 0) {
        Start-Process -FilePath $exe -ArgumentList $appArgs -WorkingDirectory $root -NoNewWindow -PassThru
    } else {
        Start-Process -FilePath $exe -WorkingDirectory $root -NoNewWindow -PassThru
    }
    [void]$p.Handle # keeps the exit code readable in Windows PowerShell 5.1
    $p.WaitForExit()
    exit $p.ExitCode
}
