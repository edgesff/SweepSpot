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
    3. Sets the version in Cargo.toml, Cargo.lock and the README release badge, formats the code, and runs clippy and the
       tests like CI does (-SkipChecks skips clippy and the tests). If anything fails, the
       version is set back, so running the script again picks the same version.
    4. Commits everything that changed, uncommitted work included, as "Release vX.Y.Z", but
       first checks that none of it contains your email address, your user folder or your
       computer's name. Tags that commit vX.Y.Z and pushes both.
    5. Starts the Release workflow on GitHub (.github/workflows/release.yml), which builds the
       executables and publishes them, waits for it and prints the links (-NoWait returns
       once it has started). This needs the GitHub CLI (gh), signed in; without it the script
       says how to start the workflow by hand.

    -DryRun does the checks of step 2 and shows what would happen, changing nothing.
    -Republish vX.Y.Z builds an already pushed tag again and replaces its release's executables,
    for when its build failed for reasons outside the code (nothing is committed).

.EXAMPLE
    .\scripts\release.ps1                        # 0.1.0 -> 0.1.1
    .\scripts\release.ps1 -Bump minor            # 0.1.1 -> 0.2.0
    .\scripts\release.ps1 -Version 1.0.0-beta.1  # a pre-release: the download links skip it
    .\scripts\release.ps1 -Message 'Snap speakers to walls'   # adds a line to the commit
    .\scripts\release.ps1 -DryRun
    .\scripts\release.ps1 -Republish v0.1.1
#>
param(
    [ValidateSet('patch', 'minor', 'major')]
    [string]$Bump = 'patch',
    [string]$Version,
    [string]$Message,
    [switch]$SkipChecks,
    [switch]$NoWait,
    [switch]$DryRun,
    [string]$Republish
)

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$cargoToml = Join-Path $root 'Cargo.toml'
$cargoLock = Join-Path $root 'Cargo.lock'
$readmePath = Join-Path $root 'README.md'
$utf8 = New-Object Text.UTF8Encoding $false

# Cargo.toml, Cargo.lock and README.md as they were, to put back if the release stops after changing them.
$originalToml = [IO.File]::ReadAllText($cargoToml)
$originalLock = [IO.File]::ReadAllText($cargoLock)
$originalReadme = if (Test-Path $readmePath) { [IO.File]::ReadAllText($readmePath) } else { $null }
$script:versionChanged = $false
$script:readmeChanged = $false

function Stop-Release([string]$message) {
    if ($script:versionChanged) {
        [IO.File]::WriteAllText($cargoToml, $originalToml, $utf8)
        [IO.File]::WriteAllText($cargoLock, $originalLock, $utf8)
        if ($script:readmeChanged -and $null -ne $originalReadme) {
            [IO.File]::WriteAllText($readmePath, $originalReadme, $utf8)
        }
        Write-Host 'The version in Cargo.toml, Cargo.lock and README.md was set back.' -ForegroundColor Yellow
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

function Get-JobAnnotations([long]$jobId) {
    $raw = (Get-Output gh @('api', "repos/$repo/check-runs/$jobId/annotations")) -join "`n"
    if (-not $raw) { return @() }
    try { return @($raw | ConvertFrom-Json) } catch { return @() }
}

function Find-LatestReleaseRun([string]$tag) {
    $raw = (Get-Output gh @('run', 'list', '-R', $repo, '--workflow', 'release.yml', '--event', 'workflow_dispatch',
            '--limit', '10', '--json', 'databaseId,displayTitle,status,conclusion,headSha,createdAt')) -join "`n"
    if (-not $raw) { return $null }
    $list = $raw | ConvertFrom-Json
    foreach ($r in $list) {
        if ($r.displayTitle -eq "Release $tag") { return $r }
    }
    return $null
}

# Waits briefly after `gh run rerun --failed` until GitHub moves the run out of 'completed',
# so the status poller does not immediately read the previous attempt's completion state.
function Wait-RunRestarted([long]$runId) {
    for ($i = 0; $i -lt 12; $i++) {
        Start-Sleep -Seconds 5
        $raw = (Get-Output gh @('run', 'view', $runId, '-R', $repo, '--json', 'status')) -join "`n"
        if ($raw) {
            $state = ($raw | ConvertFrom-Json).status
            if ($state -and $state -ne 'completed') { return $true }
        }
    }
    return $false
}

# Starts (or retries) the Release workflow for a pushed tag, waits for it unless -NoWait, and
# prints the download links. The workflow runs on main (it checks out the tag), so it reuses the
# build cache of the previous release instead of compiling everything again.
function Start-ReleaseBuild([string]$tag, [switch]$ReuseFailed) {
    $actionsUrl = "https://github.com/$repo/actions/workflows/release.yml"
    $releaseUrl = "https://github.com/$repo/releases/tag/$tag"
    if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
        Write-Host ("The GitHub CLI (gh) is not installed, so start the build yourself: $actionsUrl, " +
            "Run workflow, branch main, tag $tag. Or install gh and run: scripts\release.ps1 -Republish $tag") -ForegroundColor Yellow
        exit 0
    }

    $runId = $null
    if ($ReuseFailed) {
        $existing = Find-LatestReleaseRun $tag
        if ($existing) {
            $existingUrl = "https://github.com/$repo/actions/runs/$($existing.databaseId)"
            if ($existing.status -ne 'completed') {
                Write-Host "==> Release workflow for $tag is already $($existing.status -replace '_', ' '): $existingUrl" -ForegroundColor Cyan
                $runId = $existing.databaseId
            } elseif ($existing.conclusion -ne 'success') {
                $remoteMainLine = @(Get-Output git @('ls-remote', 'origin', 'refs/heads/main')) | Select-Object -First 1
                $remoteMainSha = if ($remoteMainLine) { ($remoteMainLine -split '\s+')[0] } else { $null }
                $sameWorkflowCommit = $remoteMainSha -and ($existing.headSha -eq $remoteMainSha)
                $detailRaw = (Get-Output gh @('run', 'view', $existing.databaseId, '-R', $repo, '--json', 'jobs')) -join "`n"
                $succeededJobs = if ($detailRaw) {
                    @(($detailRaw | ConvertFrom-Json).jobs | Where-Object { $_.conclusion -eq 'success' })
                } else { @() }
                if ($sameWorkflowCommit -and $succeededJobs.Count -gt 0) {
                    Write-Host "==> Rerunning only the failed job(s) of $existingUrl (reusing $($succeededJobs.Count) succeeded job(s))" -ForegroundColor Cyan
                    & gh run rerun $existing.databaseId -R $repo --failed
                    if ($LASTEXITCODE -eq 0) {
                        $null = Wait-RunRestarted $existing.databaseId
                        $runId = $existing.databaseId
                    } else {
                        Write-Host 'Could not rerun failed jobs; starting a fresh workflow run instead.' -ForegroundColor Yellow
                    }
                }
            }
        }
    }

    if (-not $runId) {
        Write-Host "==> Starting the Release workflow for $tag" -ForegroundColor Cyan
        $started = [DateTime]::UtcNow
        & gh workflow run release.yml -R $repo --ref main -f "tag=$tag"
        if ($LASTEXITCODE -ne 0) {
            Stop-Release ("Could not start the Release workflow (is gh signed in? gh auth login). " +
                "Start it with: scripts\release.ps1 -Republish $tag")
        }

        # The run is named "Release <tag>" (run-name in release.yml). Older runs for the same tag
        # can exist (-Republish), so only one created after the request counts.
        for ($i = 0; $i -lt 24 -and -not $runId; $i++) {
            Start-Sleep -Seconds 5
            $runs = (Get-Output gh @('run', 'list', '-R', $repo, '--workflow', 'release.yml', '--event', 'workflow_dispatch',
                    '--limit', '10', '--json', 'databaseId,displayTitle,createdAt')) -join "`n"
            if ($runs) {
                # Assigned first: Windows PowerShell passes a JSON array down the pipeline as one item.
                $list = $runs | ConvertFrom-Json
                foreach ($r in $list) {
                    $created = [DateTime]::Parse($r.createdAt).ToUniversalTime()
                    if ($r.displayTitle -eq "Release $tag" -and $created -ge $started.AddMinutes(-2)) { $runId = $r.databaseId; break }
                }
            }
        }
        if (-not $runId) {
            Write-Host "Started, but the run did not show up yet. Follow it at $actionsUrl" -ForegroundColor Yellow
            exit 0
        }
    }

    $runUrl = "https://github.com/$repo/actions/runs/$runId"
    if ($NoWait) {
        Write-Host "Started: $runUrl"
        Write-Host "The release will appear at $releaseUrl"
        exit 0
    }

    $maxRunnerRetries = 2
    $runnerRetries = 0
    $totalClock = [Diagnostics.Stopwatch]::StartNew()
    $run = $null

    while ($true) {
        Write-Host "==> Waiting for the build: $runUrl" -ForegroundColor Cyan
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

        if ($run.conclusion -eq 'success') { break }

        $failedJobs = @($run.jobs | Where-Object { $_.status -eq 'completed' -and $_.conclusion -notin @('success', 'skipped') })
        $allRunnerFlakes = $failedJobs.Count -gt 0
        foreach ($fj in $failedJobs) {
            $annotations = Get-JobAnnotations $fj.databaseId
            foreach ($a in $annotations) {
                if ($a.message) {
                    $color = if ($a.annotation_level -eq 'failure') { 'Red' } else { 'Yellow' }
                    Write-Host "    [$($fj.name)] $($a.message)" -ForegroundColor $color
                }
            }
            $failedSteps = @($fj.steps | Where-Object { $_.conclusion -eq 'failure' })
            $runnerNotAcquired = @($annotations | Where-Object { $_.message -match 'was not acquired by Runner' }).Count -gt 0
            if ($failedSteps.Count -gt 0 -or -not $runnerNotAcquired) {
                $allRunnerFlakes = $false
            }
        }

        if ($allRunnerFlakes -and $runnerRetries -lt $maxRunnerRetries) {
            $runnerRetries++
            Write-Host ''
            Write-Host "==> GitHub could not provision a hosted runner. Retrying failed job(s) in 60s (retry $runnerRetries of $maxRunnerRetries)..." -ForegroundColor Yellow
            Start-Sleep -Seconds 60
            & gh run rerun $runId -R $repo --failed
            if ($LASTEXITCODE -eq 0) {
                $null = Wait-RunRestarted $runId
                continue
            }
        }
        break
    }

    if ($run.conclusion -ne 'success') {
        Write-Host ''
        Write-Host "BUILD FAILED ($($run.conclusion)): $runUrl" -ForegroundColor Red
        Write-Host "The tag $tag is on GitHub, but its executables were not published. If the code is at fault,"
        Write-Host "fix it and release a new version. Otherwise retry it: scripts\release.ps1 -Republish $tag"
        exit 1
    }

    Write-Host ''
    Write-Host "==> Released $tag in $([math]::Round($totalClock.Elapsed.TotalMinutes)) min: $releaseUrl" -ForegroundColor Green
    # "latest" is the newest full release: not a pre-release, nor an older tag built again.
    $latest = (Get-Output gh @('release', 'view', '-R', $repo, '--json', 'tagName', '--jq', '.tagName')) -eq $tag
    foreach ($asset in @(Get-Output gh @('release', 'view', $tag, '-R', $repo, '--json', 'assets', '--jq', '.assets[].name'))) {
        if ($latest) { Write-Host "    https://github.com/$repo/releases/latest/download/$asset" }
        else { Write-Host "    https://github.com/$repo/releases/download/$tag/$asset" }
    }
    if ($latest) {
        Write-Host '    The README download links point at these now.'
    } else {
        Write-Host '    Not the newest full release: the README download links point at that one.'
    }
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

$remoteUrl = Get-Output git @('remote', 'get-url', 'origin')
if (-not $remoteUrl -or $remoteUrl -notmatch 'github\.com[:/]([^/]+)/([^/]+?)(\.git)?/?$') {
    Stop-Release 'The remote "origin" is not a GitHub repository.'
}
$repo = "$($Matches[1])/$($Matches[2])"

if ($Republish) {
    if ($Republish -notmatch '^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') { Stop-Release "-Republish $Republish is not a version tag like v1.2.3." }
    if (-not (Get-Output git @('ls-remote', '--tags', 'origin', "refs/tags/$Republish"))) {
        Stop-Release "Tag $Republish is not on GitHub."
    }
    if ($DryRun) {
        Write-Host "Dry run: would build $Republish again and publish its executables." -ForegroundColor Yellow
        exit 0
    }
    Start-ReleaseBuild $Republish -ReuseFailed
    exit 0
}

if ($branch -ne 'main') { Stop-Release "Releases are made from main, but this checkout is on '$branch'." }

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
    if ($null -ne $originalReadme -and $new -notmatch '-') {
        $updatedReadme = [regex]::Replace(
            $originalReadme,
            'https://img\.shields\.io/badge/release-v[^-]+-2563eb',
            "https://img.shields.io/badge/release-v$new-2563eb"
        )
        if ($updatedReadme -ne $originalReadme) {
            [IO.File]::WriteAllText($readmePath, $updatedReadme, $utf8)
            $script:readmeChanged = $true
        }
    }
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

Write-Host ""
Write-Host "Pushed $tag." -ForegroundColor Green
Start-ReleaseBuild $tag
