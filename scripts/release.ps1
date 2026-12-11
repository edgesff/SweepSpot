<#
.SYNOPSIS
    Publishes a new version: GitHub builds the Windows, Linux and macOS executables and the
    README's download links switch to them. This is what the Rider run configuration "Release"
    calls.

.DESCRIPTION
    1. Picks the new version: the next patch version by default (0.1.0 -> 0.1.1), -Bump minor
       or -Bump major, or exactly -Version.
    2. Changes nothing unless this checkout is on main, main is not behind GitHub, the tag is
       new, and git commits with a GitHub no-reply address (so your email is never published).
    3. Sets the version in Cargo.toml and Cargo.lock, formats the code, and runs clippy and the
       tests like CI does (-SkipChecks skips clippy and the tests). If anything fails, the
       version is set back, so running the script again picks the same version.
    4. Commits everything that changed, uncommitted work included, as "Release vX.Y.Z", but
       first checks that none of it contains your email address, your user folder or your
       computer's name. Tags that commit vX.Y.Z and pushes both.
    5. The Release workflow on GitHub (.github/workflows/release.yml) builds the executables,
       about 15 minutes, and publishes them. With the GitHub CLI (gh) installed and signed in,
       the script waits for it and prints the links; -NoWait returns right after the push.

    -DryRun does the checks of step 2 and shows what would happen, changing nothing.

.EXAMPLE
    .\scripts\release.ps1                        # 0.1.0 -> 0.1.1
    .\scripts\release.ps1 -Bump minor            # 0.1.1 -> 0.2.0
    .\scripts\release.ps1 -Version 1.0.0-beta.1  # a pre-release: the download links skip it
    .\scripts\release.ps1 -Message 'Snap speakers to walls'   # adds a line to the commit
    .\scripts\release.ps1 -DryRun
#>
param(
    [ValidateSet('patch', 'minor', 'major')]
    [string]$Bump = 'patch',
    [string]$Version,
    [string]$Message,
    [switch]$SkipChecks,
    [switch]$NoWait,
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$cargoToml = Join-Path $root 'Cargo.toml'
$cargoLock = Join-Path $root 'Cargo.lock'
$utf8 = New-Object Text.UTF8Encoding $false

# Cargo.toml and Cargo.lock as they were, to put back if the release stops after changing them.
$originalToml = [IO.File]::ReadAllText($cargoToml)
$originalLock = [IO.File]::ReadAllText($cargoLock)
$script:versionChanged = $false

function Stop-Release([string]$message) {
    if ($script:versionChanged) {
        [IO.File]::WriteAllText($cargoToml, $originalToml, $utf8)
        [IO.File]::WriteAllText($cargoLock, $originalLock, $utf8)
        Write-Host 'The version in Cargo.toml and Cargo.lock was set back.' -ForegroundColor Yellow
    }
    Write-Host "ERROR: $message" -ForegroundColor Red
    exit 1
}

# Runs a program with its output shown, and stops the release if it fails.
function Invoke-Step([string]$title, [string]$exe, [string[]]$argv) {
    Write-Host "==> $title" -ForegroundColor Cyan
    & $exe @argv
    if ($LASTEXITCODE -ne 0) { Stop-Release "$title failed (exit $LASTEXITCODE)." }
}

# Runs a program quietly and returns what it printed (its errors are dropped; check
# $LASTEXITCODE). Windows PowerShell turns a redirected error stream into exceptions, hence
# the local 'Continue'.
function Get-Output([string]$exe, [string[]]$argv) {
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { $out = & $exe @argv 2>$null } finally { $ErrorActionPreference = $saved }
    $out
}

# --- Toolchain (same search as build.ps1) ---------------------------------------------------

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
if (-not $cargoBin) { Stop-Release 'cargo not found. Install Rust with rustup (https://rustup.rs).' }
$env:Path = "$cargoBin;$env:Path"
# The GNU toolchain needs MinGW-w64 to compile; the MSVC one does not.
$mingwBin = Find-MinGWBin
if ($mingwBin) { $env:Path = "$mingwBin;$env:Path" }
# Plain cargo flags, so the checks share their build cache with `cargo test`.
Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue

# --- Where we are ------------------------------------------------------------------------------

$branch = Get-Output git @('rev-parse', '--abbrev-ref', 'HEAD')
if ($LASTEXITCODE -ne 0) { Stop-Release 'This is not a git checkout, or git is not installed.' }
if ($branch -ne 'main') { Stop-Release "Releases are made from main, but this checkout is on '$branch'." }

$remoteUrl = Get-Output git @('remote', 'get-url', 'origin')
if (-not $remoteUrl -or $remoteUrl -notmatch 'github\.com[:/]([^/]+)/([^/]+?)(\.git)?/?$') {
    Stop-Release 'The remote "origin" is not a GitHub repository.'
}
$repo = "$($Matches[1])/$($Matches[2])"

$email = Get-Output git @('config', 'user.email')
if ($email -notmatch '@users\.noreply\.github\.com$') {
    Stop-Release ('git would publish your email address with the commit. Use your GitHub no-reply ' +
        'address for this repository (GitHub shows it under Settings > Emails): ' +
        'git config user.email <id>+<login>@users.noreply.github.com')
}

Write-Host "==> Fetching from GitHub ($repo)" -ForegroundColor Cyan
& git fetch --quiet --tags origin
if ($LASTEXITCODE -ne 0) { Stop-Release 'git fetch failed: no network, or not signed in to GitHub?' }
$behind = [int](Get-Output git @('rev-list', '--count', 'HEAD..origin/main'))
if ($behind -gt 0) { Stop-Release "main is $behind commit(s) behind GitHub. Pull first: git pull --rebase" }

# --- The new version ---------------------------------------------------------------------------

$versionMatch = [regex]::Match($originalToml, '(?m)^version\s*=\s*"([^"]+)"')
if (-not $versionMatch.Success) { Stop-Release 'Cargo.toml has no version = "..." line.' }
$current = $versionMatch.Groups[1].Value
$semver = '^(\d+)\.(\d+)\.(\d+)(-[0-9A-Za-z.-]+)?$'
if ($current -notmatch $semver) { Stop-Release "The version in Cargo.toml ($current) is not like 1.2.3." }
$major = [int]$Matches[1]; $minor = [int]$Matches[2]; $patch = [int]$Matches[3]; $pre = $Matches[4]

if ($Version) {
    $new = $Version.TrimStart('v')
    if ($new -notmatch $semver) { Stop-Release "-Version $Version is not like 1.2.3 or 1.2.3-beta.1." }
} elseif ($Bump -eq 'major') {
    $new = "$($major + 1).0.0"
} elseif ($Bump -eq 'minor') {
    $new = "$major.$($minor + 1).0"
} elseif ($pre) {
    $new = "$major.$minor.$patch"    # 0.2.0-beta.1 -> 0.2.0
} else {
    $new = "$major.$minor.$($patch + 1)"
}
$tag = "v$new"

if (Get-Output git @('tag', '--list', $tag)) { Stop-Release "Tag $tag already exists. Pick another version." }
if (Get-Output git @('ls-remote', '--tags', 'origin', "refs/tags/$tag")) {
    Stop-Release "Tag $tag already exists on GitHub. Pick another version."
}

$pending = @(Get-Output git @('status', '--porcelain'))
$ahead = [int](Get-Output git @('rev-list', '--count', 'origin/main..HEAD'))

Write-Host ''
Write-Host "    version   $current -> $new" -ForegroundColor Green
Write-Host "    tag       $tag"
Write-Host "    repo      https://github.com/$repo"
if ($pending.Count -gt 0) {
    Write-Host "    includes  $($pending.Count) uncommitted change(s):"
    $pending | ForEach-Object { Write-Host "                $_" }
}
if ($ahead -gt 0) { Write-Host "    pushes    $ahead local commit(s) not on GitHub yet" }
Write-Host ''

if ($DryRun) {
    Write-Host 'Dry run: nothing was changed. Run without -DryRun to release.' -ForegroundColor Yellow
    exit 0
}

# --- Version, format, checks --------------------------------------------------------------------

if ($new -ne $current) {
    $group = $versionMatch.Groups[1]
    $toml = $originalToml.Substring(0, $group.Index) + $new + $originalToml.Substring($group.Index + $group.Length)
    $script:versionChanged = $true
    [IO.File]::WriteAllText($cargoToml, $toml, $utf8)
    Invoke-Step "Setting version $new in Cargo.lock" cargo @('update', '--workspace', '--offline')
}

Invoke-Step 'cargo fmt' cargo @('fmt', '--all')
if ($SkipChecks) {
    Write-Host '==> Skipping clippy and the tests (-SkipChecks)' -ForegroundColor Yellow
    $null = Get-Output cargo @('metadata', '--locked', '--offline', '--format-version', '1')
    if ($LASTEXITCODE -ne 0) { Stop-Release 'Cargo.lock is out of date (cargo metadata --locked failed).' }
} else {
    # --locked: the Release workflow builds with it, so a stale Cargo.lock must fail here.
    Invoke-Step 'cargo clippy' cargo @('clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')
    Invoke-Step 'cargo test' cargo @('test', '--workspace', '--locked')
}

# --- Commit, with a last look for personal details ----------------------------------------------

Invoke-Step 'Staging all changes' git @('add', '--all')
$staged = @(Get-Output git @('diff', '--cached', '--name-only'))

# Read from this machine, never written down: the email address git would otherwise use, the
# user folder and the computer's name. None of them belongs in a published file.
$personal = @{}
$globalEmail = Get-Output git @('config', '--global', 'user.email')
if ($globalEmail -and $globalEmail -notmatch '@users\.noreply\.github\.com$') { $personal[$globalEmail] = 'your email address' }
if ($env:USERPROFILE) {
    $personal[$env:USERPROFILE] = 'your user folder'
    $personal[$env:USERPROFILE.Replace('\', '/')] = 'your user folder'
}
if ($env:COMPUTERNAME) { $personal[$env:COMPUTERNAME] = "your computer's name" }

$found = @()
$file = ''
foreach ($line in @(Get-Output git @('diff', '--cached', '--unified=0', '--no-color', '--no-ext-diff'))) {
    if ($line.StartsWith('+++ ')) { $file = $line.Substring(4) -replace '^b/', ''; continue }
    if (-not $line.StartsWith('+')) { continue }
    foreach ($needle in $personal.Keys) {
        if ($line.IndexOf($needle, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
            $found += "    $file contains $($personal[$needle])"
        }
    }
}
foreach ($name in $staged) {
    foreach ($needle in $personal.Keys) {
        if ($name.IndexOf($needle, [StringComparison]::OrdinalIgnoreCase) -ge 0) { $found += "    the name $name contains $($personal[$needle])" }
    }
}
if ($found.Count -gt 0) {
    & git reset --quiet
    $found | Sort-Object -Unique | ForEach-Object { Write-Host $_ -ForegroundColor Red }
    Stop-Release 'Personal details in the files above. Nothing was committed or published.'
}

if ($staged.Count -gt 0) {
    Write-Host "==> Committing $($staged.Count) file(s) as Release $tag" -ForegroundColor Cyan
    $staged | ForEach-Object { Write-Host "    $_" }
    $commitArgs = @('commit', '--quiet', '-m', "Release $tag")
    if ($Message) { $commitArgs += @('-m', $Message) }
    & git @commitArgs
    if ($LASTEXITCODE -ne 0) { Stop-Release "git commit failed (exit $LASTEXITCODE)." }
} else {
    Write-Host "==> Nothing to commit: releasing the current commit as $tag" -ForegroundColor Cyan
}
$script:versionChanged = $false    # committed: keep it from here on

# A lightweight tag: an annotated one would carry the tagger's name and email address.
Invoke-Step "Tagging $tag" git @('tag', $tag)
Invoke-Step 'Pushing to GitHub' git @('push', '--atomic', 'origin', 'main', $tag)

$actionsUrl = "https://github.com/$repo/actions/workflows/release.yml"
$releaseUrl = "https://github.com/$repo/releases/tag/$tag"
Write-Host ''
Write-Host "Pushed $tag. GitHub now builds the executables (about 15 minutes): $actionsUrl" -ForegroundColor Green

# --- Wait for the Release workflow ---------------------------------------------------------------

$gh = Get-Command gh -ErrorAction SilentlyContinue
if ($NoWait -or -not $gh) {
    if (-not $gh) { Write-Host 'Install the GitHub CLI (gh) to have this script wait for the build.' }
    Write-Host "The release will appear at $releaseUrl"
    exit 0
}

Write-Host '==> Waiting for the Release workflow' -ForegroundColor Cyan
$runId = $null
for ($i = 0; $i -lt 24 -and -not $runId; $i++) {
    Start-Sleep -Seconds 5
    $runs = (Get-Output gh @('run', 'list', '-R', $repo, '--workflow', 'release.yml', '--limit', '10', '--json', 'databaseId,headBranch')) -join "`n"
    if ($runs) {
        # Assigned first: Windows PowerShell passes a JSON array down the pipeline as one item.
        $list = $runs | ConvertFrom-Json
        foreach ($r in $list) { if ($r.headBranch -eq $tag) { $runId = $r.databaseId; break } }
    }
}
if (-not $runId) {
    Write-Host "Could not find the workflow run. Follow it at $actionsUrl" -ForegroundColor Yellow
    exit 0
}

$runUrl = "https://github.com/$repo/actions/runs/$runId"
Write-Host "    $runUrl"
$seen = @{}
$clock = [Diagnostics.Stopwatch]::StartNew()
while ($true) {
    $json = (Get-Output gh @('run', 'view', $runId, '-R', $repo, '--json', 'status,conclusion,jobs')) -join "`n"
    if ($json) {
        $run = $json | ConvertFrom-Json
        foreach ($job in $run.jobs) {
            $state = if ($job.status -eq 'completed') { $job.conclusion } else { $job.status -replace '_', ' ' }
            if ($seen[$job.name] -ne $state) {
                $seen[$job.name] = $state
                Write-Host ('    {0,5}  {1,-30} {2}' -f $clock.Elapsed.ToString('mm\:ss'), $job.name, $state)
            }
        }
        if ($run.status -eq 'completed') { break }
    }
    if ($clock.Elapsed.TotalMinutes -gt 60) {
        Write-Host "Still running after an hour. Follow it at $runUrl" -ForegroundColor Yellow
        exit 0
    }
    Start-Sleep -Seconds 30
}

if ($run.conclusion -ne 'success') {
    Write-Host ''
    Write-Host "BUILD FAILED ($($run.conclusion)): $runUrl" -ForegroundColor Red
    Write-Host "The tag $tag is on GitHub, but no release was published. Fix the problem, then release a new version."
    exit 1
}

Write-Host ''
Write-Host "==> Released $tag in $([math]::Round($clock.Elapsed.TotalMinutes)) min: $releaseUrl" -ForegroundColor Green
$latest = $new -notmatch '-'
foreach ($asset in @(Get-Output gh @('release', 'view', $tag, '-R', $repo, '--json', 'assets', '--jq', '.assets[].name'))) {
    if ($latest) { Write-Host "    https://github.com/$repo/releases/latest/download/$asset" }
    else { Write-Host "    https://github.com/$repo/releases/download/$tag/$asset" }
}
if ($latest) {
    Write-Host '    The README download links point at these now.'
} else {
    Write-Host '    A pre-release: the README download links keep pointing at the last full release.'
}
