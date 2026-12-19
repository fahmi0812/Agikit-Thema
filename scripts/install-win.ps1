param(
    [switch]$NoStartup,
    [switch]$WatchThemes,
    [switch]$FromSource,
    [switch]$Update,
    [switch]$EnsureBinariesOnly
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir
$ReleaseDir = Join-Path $RepoRoot 'target\release'
$CliExe = Join-Path $ReleaseDir 'agy-theme.exe'
$DaemonExe = Join-Path $ReleaseDir 'agy-theme-daemon.exe'

if (-not [string]::IsNullOrEmpty($env:USERPROFILE)) {
    $CargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
    if (Test-Path -Path $CargoBin -PathType Container) {
        $PathEntries = @($env:PATH -split ';')
        if ($PathEntries -notcontains $CargoBin) {
            $env:PATH = "$CargoBin;$env:PATH"
        }
    }
}

$ReleaseBaseUrl = if ([string]::IsNullOrWhiteSpace($env:AGY_RELEASE_BASE_URL)) {
    'https://github.com/fahmi0812/Agikit-Thema/releases/latest/download'
} else {
    $env:AGY_RELEASE_BASE_URL.TrimEnd('/')
}

$BuildFromSource = $FromSource.IsPresent -or ($env:AGY_BUILD_FROM_SOURCE -eq '1')

function Stop-ExistingDaemon {
    if (Test-Path -Path $CliExe -PathType Leaf) {
        try {
            & $CliExe --root $RepoRoot stop *> $null
        } catch {
            Write-Verbose "Ignoring pre-update stop error: $($_.Exception.Message)"
        }
    }
    if (Get-Command Stop-ScheduledTask -ErrorAction SilentlyContinue) {
        Stop-ScheduledTask -TaskName 'AntigravityCustomTheme' -ErrorAction SilentlyContinue
    }
    Get-Process -Name 'agy-theme-daemon' -ErrorAction SilentlyContinue |
        Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 300
}

function Get-ManifestHash {
    param(
        [Parameter(Mandatory = $true)][string]$ManifestPath,
        [Parameter(Mandatory = $true)][string]$AssetName
    )
    $Lines = Get-Content -Path $ManifestPath -Encoding UTF8
    foreach ($RawLine in $Lines) {
        $Line = $RawLine.TrimEnd("`r").Trim()
        if ([string]::IsNullOrWhiteSpace($Line) -or $Line.StartsWith('#')) {
            continue
        }
        if ($Line -match '^(\S+)\s+(.+)$') {
            $Hash = $Matches[1]
            $FileField = $Matches[2].Trim()
            if ($FileField.StartsWith('*')) {
                $FileField = $FileField.Substring(1)
            }
            if ($FileField -ceq $AssetName) {
                if ($Hash -cmatch '^[0-9a-f]{64}$') {
                    return $Hash
                }
                return $null
            }
        }
    }
    return $null
}

function Invoke-CargoFallback {
    $CargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $CargoCmd) {
        Write-Error @"
[install-win] Error: Prebuilt binaries unavailable and 'cargo' not found in PATH.
Install Rust toolchain first:
  - winget install Rustlang.Rustup
  - Or download rustup-init.exe from https://rustup.rs
Then open a new terminal and re-run this script.
"@
        exit 1
    }
    Write-Host '[install-win] Building Rust release binaries (cargo build --release)...'
    Push-Location $RepoRoot
    try {
        & $CargoCmd.Source build --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed with exit code $LASTEXITCODE."
        }
    } finally {
        Pop-Location
    }
}

function Ensure-Binaries {
    if ((-not $BuildFromSource) -and (-not $Update) -and (Test-Path -Path $CliExe -PathType Leaf) -and (Test-Path -Path $DaemonExe -PathType Leaf)) {
        return
    }

    if ((Test-Path -Path $CliExe -PathType Leaf) -or (Test-Path -Path $DaemonExe -PathType Leaf)) {
        Stop-ExistingDaemon
    }

    if ((-not $BuildFromSource) -and ($env:PROCESSOR_ARCHITECTURE -eq 'AMD64')) {
        $CliAsset = 'agy-theme-windows-x86_64.exe'
        $DaemonAsset = 'agy-theme-daemon-windows-x86_64.exe'
        $TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ('agy-install-' + [System.Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $TmpDir -Force | Out-Null
        $ManifestPath = Join-Path $TmpDir 'SHA256SUMS.txt'
        $TmpCli = Join-Path $TmpDir 'agy-theme.exe'
        $TmpDaemon = Join-Path $TmpDir 'agy-theme-daemon.exe'

        try {
            Write-Host '[install-win] Checking prebuilt release binaries (windows-x86_64)...'
            $ManifestDownloaded = $false
            try {
                Invoke-WebRequest -Uri "$ReleaseBaseUrl/SHA256SUMS.txt" -OutFile $ManifestPath -UseBasicParsing
                $ManifestDownloaded = $true
            } catch {
                Write-Host "[install-win] Prebuilt SHA256SUMS.txt unavailable ($($_.Exception.Message)); falling back to cargo build --release."
            }

            if ($ManifestDownloaded) {
                $ExpectedCli = Get-ManifestHash -ManifestPath $ManifestPath -AssetName $CliAsset
                if ([string]::IsNullOrEmpty($ExpectedCli)) {
                    throw "[install-win] SECURITY ERROR: missing checksum entry for $CliAsset in SHA256SUMS.txt."
                }
                $ExpectedDaemon = Get-ManifestHash -ManifestPath $ManifestPath -AssetName $DaemonAsset
                if ([string]::IsNullOrEmpty($ExpectedDaemon)) {
                    throw "[install-win] SECURITY ERROR: missing checksum entry for $DaemonAsset in SHA256SUMS.txt."
                }

                $BinsDownloaded = $false
                try {
                    Invoke-WebRequest -Uri "$ReleaseBaseUrl/$CliAsset" -OutFile $TmpCli -UseBasicParsing
                    Invoke-WebRequest -Uri "$ReleaseBaseUrl/$DaemonAsset" -OutFile $TmpDaemon -UseBasicParsing
                    $BinsDownloaded = $true
                } catch {
                    Write-Host "[install-win] Prebuilt binary download failed ($($_.Exception.Message)); falling back to cargo build --release."
                }

                if ($BinsDownloaded) {
                    $ActualCli = (Get-FileHash -Algorithm SHA256 -Path $TmpCli).Hash.ToLowerInvariant()
                    if ($ActualCli -cne $ExpectedCli) {
                        throw "[install-win] SECURITY ERROR: SHA256 mismatch for $CliAsset (expected $ExpectedCli, got $ActualCli)."
                    }
                    $ActualDaemon = (Get-FileHash -Algorithm SHA256 -Path $TmpDaemon).Hash.ToLowerInvariant()
                    if ($ActualDaemon -cne $ExpectedDaemon) {
                        throw "[install-win] SECURITY ERROR: SHA256 mismatch for $DaemonAsset (expected $ExpectedDaemon, got $ActualDaemon)."
                    }

                    New-Item -ItemType Directory -Path $ReleaseDir -Force | Out-Null
                    Move-Item -Path $TmpCli -Destination $CliExe -Force
                    Move-Item -Path $TmpDaemon -Destination $DaemonExe -Force
                    Unblock-File -Path $CliExe -ErrorAction SilentlyContinue
                    Unblock-File -Path $DaemonExe -ErrorAction SilentlyContinue
                    Write-Host '[install-win] Verified and installed prebuilt binaries (windows-x86_64).'
                    return
                }
            }
        } finally {
            if (Test-Path -Path $TmpDir) {
                Remove-Item -Path $TmpDir -Recurse -Force -ErrorAction SilentlyContinue
            }
        }
    }

    Invoke-CargoFallback
}

Ensure-Binaries

if ($EnsureBinariesOnly) {
    exit 0
}

$ArgsList = @('--root', $RepoRoot, 'install')
if ($NoStartup) { $ArgsList += '--no-startup' }
if ($WatchThemes) { $ArgsList += '--watch-themes' }

& $CliExe @ArgsList
exit $LASTEXITCODE
