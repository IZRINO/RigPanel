#Requires -Version 5.1
[CmdletBinding()]
param(
    [Alias('SnapshotDir')]
    [string]$PluginSnapshotPath,
    [string]$OutputDirectory,
    [switch]$VerifyOnly,
    [switch]$RequireAllArtifacts,
    [Nullable[long]]$MinSnapshotSequence,
    [string[]]$RevokedSnapshotKeys,
    [string[]]$ForbidPlugins,
    [string[]]$RequirePlugins,
    [string]$SnapshotIndexUrl
)

$ErrorActionPreference = 'Stop'
$requiredIsccVersion = '7.1.1'
$repoRoot = Split-Path -Parent $PSScriptRoot
$iscc = $null
$preparedSnapshot = $null
$stageDir = $null
$targetInstallerDir = Join-Path $repoRoot 'target\installer'
$payloadBinaries = @('rigpanel-desktop.exe', 'rigpanel-cli.exe', 'rigpanel-worker.exe')
$payloadDocs = @('THIRD_PARTY_NOTICES.md', 'LICENSE')

function Assert-OfficialIndexKeysEnv {
    $raw = $env:RIGPANEL_OFFICIAL_INDEX_KEYS
    if ([string]::IsNullOrWhiteSpace($raw)) {
        throw 'RIGPANEL_OFFICIAL_INDEX_KEYS must be set when -PluginSnapshotPath is provided.'
    }
    $trimmed = $raw.Trim()
    if (-not $trimmed.StartsWith('[')) {
        throw 'RIGPANEL_OFFICIAL_INDEX_KEYS must be a JSON array of trusted Ed25519 keys.'
    }
    try {
        $parsed = $trimmed | ConvertFrom-Json -ErrorAction Stop
    } catch {
        throw 'RIGPANEL_OFFICIAL_INDEX_KEYS is not valid JSON.'
    }
    $entries = @($parsed)
    if ($entries.Count -lt 1 -or $entries.Count -gt 16) {
        throw 'RIGPANEL_OFFICIAL_INDEX_KEYS must contain between 1 and 16 key entries.'
    }
    $seenKeyIds = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::Ordinal)
    foreach ($entry in $entries) {
        if ($null -eq $entry -or $entry -isnot [pscustomobject]) {
            throw 'Each RIGPANEL_OFFICIAL_INDEX_KEYS entry must be a JSON object.'
        }
        $propNames = @($entry.PSObject.Properties | ForEach-Object { $_.Name } | Sort-Object)
        if ($propNames.Count -ne 2 -or $propNames[0] -cne 'key_id' -or $propNames[1] -cne 'public_key') {
            throw 'Each RIGPANEL_OFFICIAL_INDEX_KEYS entry must contain only key_id and public_key.'
        }
        if ($entry.key_id -isnot [string] -or [string]::IsNullOrWhiteSpace($entry.key_id) -or
            $entry.public_key -isnot [string] -or $entry.public_key -cnotmatch '\A[0-9a-f]{64}\z') {
            throw 'Each RIGPANEL_OFFICIAL_INDEX_KEYS entry must have a valid key_id and 64 lowercase hex public_key.'
        }
        if (-not $seenKeyIds.Add($entry.key_id)) {
            throw "Duplicate key_id in RIGPANEL_OFFICIAL_INDEX_KEYS: $($entry.key_id)"
        }
    }
}

function Get-SnapshotVerifyArgs {
    $extra = @()
    if ($SnapshotIndexUrl) {
        $extra += @('--index-url', $SnapshotIndexUrl)
    }
    if ($null -ne $MinSnapshotSequence) {
        if ($MinSnapshotSequence -lt 0) {
            throw 'MinSnapshotSequence must be non-negative.'
        }
        $extra += @('--min-sequence', [string]$MinSnapshotSequence)
    }
    foreach ($key in @($RevokedSnapshotKeys)) {
        if ($key) { $extra += @('--revoked-key', $key) }
    }
    foreach ($rule in @($ForbidPlugins)) {
        if ($rule) { $extra += @('--forbid-plugin', $rule) }
    }
    foreach ($rule in @($RequirePlugins)) {
        if ($rule) { $extra += @('--require-plugin', $rule) }
    }
    if ($RequireAllArtifacts) {
        $extra += '--require-all-artifacts'
    }
    return $extra
}

function Assert-PlainFile([string]$Path, [string]$Label) {
    $item = Get-Item -LiteralPath $Path -ErrorAction Stop
    if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "$Label must be a plain file (not a directory or reparse point): $Path"
    }
    if ($item.Length -le 0) {
        throw "$Label must not be empty: $Path"
    }
    return $item
}

function Assert-NoReparseChain([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) {
        return
    }
    $item = Get-Item -LiteralPath $Path -ErrorAction Stop
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw "Refusing to use symlink or reparse point: $Path"
    }
}

function Test-PathSameOrInside([string]$Candidate, [string]$Container) {
    $c = [IO.Path]::GetFullPath($Candidate).TrimEnd('\')
    $root = [IO.Path]::GetFullPath($Container).TrimEnd('\')
    return $c.Equals($root, [StringComparison]::OrdinalIgnoreCase) -or
        $c.StartsWith("$root\", [StringComparison]::OrdinalIgnoreCase)
}

function New-VerifiedStageDir([string]$ReleaseDir, [string]$RootDir, [string]$DesiredStageDir, [string]$OutDir, [pscustomobject]$Python) {
    Assert-NoReparseChain (Join-Path $RootDir 'target')
    Assert-NoReparseChain $targetInstallerDir
    Assert-NoReparseChain $ReleaseDir
    $releaseItem = Get-Item -LiteralPath $ReleaseDir -ErrorAction Stop
    if (-not $releaseItem.PSIsContainer) {
        throw "Release directory does not exist: $ReleaseDir"
    }
    if (Test-PathSameOrInside $OutDir $DesiredStageDir) {
        throw "OutputDirectory must not be inside staging directory: $DesiredStageDir"
    }
    if (Test-Path -LiteralPath $DesiredStageDir) {
        $existing = Get-Item -LiteralPath $DesiredStageDir -ErrorAction Stop
        if ($existing.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Refusing to clear reparse point at staging directory: $DesiredStageDir"
        }
        if (-not $existing.PSIsContainer) {
            throw "Staging path exists and is not a directory: $DesiredStageDir"
        }
        [IO.Directory]::Delete($existing.FullName, $true)
    }
    [IO.Directory]::CreateDirectory($DesiredStageDir) | Out-Null
    $resolvedStage = (Get-Item -LiteralPath $DesiredStageDir).FullName.TrimEnd('\')
    try {
        $stagedNames = New-Object System.Collections.Generic.List[string]
        foreach ($binary in $payloadBinaries) {
            $src = Assert-PlainFile (Join-Path $ReleaseDir $binary) $binary
            $dst = Join-Path $resolvedStage $binary
            [IO.File]::Copy($src.FullName, $dst, $false)
            (Get-Item -LiteralPath $dst).IsReadOnly = $false
            $stagedNames.Add($binary)
        }
        foreach ($doc in $payloadDocs) {
            $src = Assert-PlainFile (Join-Path $RootDir $doc) $doc
            $dst = Join-Path $resolvedStage $doc
            [IO.File]::Copy($src.FullName, $dst, $false)
            (Get-Item -LiteralPath $dst).IsReadOnly = $false
            $stagedNames.Add($doc)
        }

        $sortedNames = @($stagedNames.ToArray())
        [Array]::Sort($sortedNames, [System.StringComparer]::Ordinal)
        $checksumLines = foreach ($name in $sortedNames) {
            $digest = (Get-FileHash -LiteralPath (Join-Path $resolvedStage $name) -Algorithm SHA256).Hash.ToLowerInvariant()
            "$digest  $name"
        }
        $stageChecksumsPath = Join-Path $resolvedStage 'SHA256SUMS.txt'
        [IO.File]::WriteAllText($stageChecksumsPath, ($checksumLines -join "`n") + "`n", [Text.Encoding]::ASCII)

        Invoke-Python $Python @('scripts/verify-installer-snapshot.py', '--stage-dir', $resolvedStage) | Out-Host
        if ($LASTEXITCODE -ne 0) {
            throw "Staged installer payload verification failed (exit $LASTEXITCODE)."
        }
        return $resolvedStage
    } catch {
        if ([IO.Directory]::Exists($resolvedStage)) {
            $cleanup = Get-Item -LiteralPath $resolvedStage -ErrorAction SilentlyContinue
            if ($cleanup -and
                $cleanup.Parent.FullName.TrimEnd('\') -eq $targetInstallerDir.TrimEnd('\') -and
                $cleanup.Name -ceq 'stage' -and
                -not ($cleanup.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                [IO.Directory]::Delete($cleanup.FullName, $true)
            }
        }
        throw
    }
}

if ($PluginSnapshotPath) {
    $snapshot = Get-Item -LiteralPath $PluginSnapshotPath
    if (-not $snapshot.PSIsContainer -or ($snapshot.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'PluginSnapshotPath must be a plain directory.'
    }
    Assert-OfficialIndexKeysEnv
}

function Get-VerifiedPluginSnapshotFiles([string]$Cli, [string]$Root) {
    $verified = & $Cli plugin source verify-snapshot $Root
    if ($LASTEXITCODE -ne 0) { throw 'Official plugin snapshot verification failed.' }
    @($verified | ConvertFrom-Json)
}

function Get-SuppliedPluginSnapshotFiles([string]$Root, [string]$Relative = '') {
    $directory = if ($Relative) { Join-Path $Root $Relative } else { $Root }
    foreach ($item in Get-ChildItem -LiteralPath $directory -Force) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Plugin snapshot input must not contain links or junctions.'
        }
        $relativeName = if ($Relative) { Join-Path $Relative $item.Name } else { $item.Name }
        if ($item.PSIsContainer) {
            if ($relativeName -cnotmatch '^artifacts(?:\\(?:[0-9a-fA-F]{40}|by-sha256)(?:\\[0-9a-f]{64})?)?$') {
                throw 'Unexpected directory layout in plugin snapshot input.'
            }
            Get-SuppliedPluginSnapshotFiles $Root $relativeName
        } else {
            $relativeName
        }
    }
}

function Test-PythonCandidate([string]$Executable, [string[]]$PrefixArgs = @()) {
    if ($Executable -match '(?i)\\Microsoft\\WindowsApps\\python(?:3(?:\.\d+)?)?\.exe$') {
        return $false
    }
    $prevErrorAction = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $probeArgs = @($PrefixArgs) + @('-c', 'import sys; raise SystemExit(0 if sys.version_info >= (3, 9) else 1)')
        & $Executable @probeArgs 2>$null | Out-Null
        return ($LASTEXITCODE -eq 0)
    } catch {
        return $false
    } finally {
        $ErrorActionPreference = $prevErrorAction
    }
}

function Resolve-Python {
    if ($env:PYTHON) {
        $explicit = $null
        if (Test-Path -LiteralPath $env:PYTHON -PathType Leaf) {
            $explicit = (Get-Item -LiteralPath $env:PYTHON).FullName
        } else {
            $command = Get-Command $env:PYTHON -CommandType Application -ErrorAction SilentlyContinue |
                Select-Object -First 1
            if ($command) {
                $explicit = $command.Source
            }
        }
        if (-not $explicit -or -not (Test-PythonCandidate $explicit)) {
            throw "PYTHON does not point to a working Python 3.9+ executable: $env:PYTHON"
        }
        return [pscustomobject]@{ Executable = $explicit; PrefixArgs = @() }
    }

    foreach ($name in @('python', 'python3')) {
        foreach ($command in @(Get-Command $name -CommandType Application -All -ErrorAction SilentlyContinue)) {
            if (Test-PythonCandidate $command.Source) {
                return [pscustomobject]@{ Executable = $command.Source; PrefixArgs = @() }
            }
        }
    }

    $py = Get-Command py -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($py -and (Test-PythonCandidate $py.Source @('-3'))) {
        return [pscustomobject]@{ Executable = $py.Source; PrefixArgs = @('-3') }
    }

    $uv = Get-Command uv -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($uv -and (Test-PythonCandidate $uv.Source @('run', '--no-project', 'python'))) {
        return [pscustomobject]@{ Executable = $uv.Source; PrefixArgs = @('run', '--no-project', 'python') }
    }

    throw 'Python 3.9+ is required. Install Python 3, py -3, or uv, or set PYTHON to its executable.'
}

function Invoke-Python([pscustomobject]$Python, [string[]]$Arguments) {
    $allArgs = @($Python.PrefixArgs) + @($Arguments)
    & $Python.Executable @allArgs
}

$python = Resolve-Python
$pythonDisplay = if ($python.PrefixArgs.Count -gt 0) {
    "$($python.Executable) $($python.PrefixArgs -join ' ')"
} else {
    $python.Executable
}
Write-Host "Using Python ($pythonDisplay)"

if (-not $VerifyOnly) {
    if ($env:ISCC_PATH) {
        if (-not (Test-Path -LiteralPath $env:ISCC_PATH -PathType Leaf)) {
            throw "ISCC_PATH does not point to a file: $env:ISCC_PATH"
        }
        $iscc = (Get-Item -LiteralPath $env:ISCC_PATH).FullName
    } else {
        $programFiles64 = $env:ProgramW6432
        if (-not $programFiles64) {
            $programFiles64 = $env:ProgramFiles
        }
        foreach ($directory in @($programFiles64, ${env:ProgramFiles(x86)})) {
            if ($directory) {
                $candidate = Join-Path $directory 'Inno Setup 7\ISCC.exe'
                if (Test-Path -LiteralPath $candidate -PathType Leaf) {
                    $iscc = $candidate
                    break
                }
            }
        }
        if (-not $iscc) {
            $command = Get-Command iscc -CommandType Application -ErrorAction SilentlyContinue |
                Select-Object -First 1
            if ($command) {
                $iscc = $command.Source
            }
        }
        if (-not $iscc) {
            throw "Inno Setup $requiredIsccVersion is required. Install it or set ISCC_PATH to its ISCC.exe."
        }
    }

    # Ask the compiler itself so PATH shims, such as Scoop's, work too.
    $compilerVersion = (& $iscc --version 2>$null | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $compilerVersion -ne $requiredIsccVersion) {
        throw "Inno Setup $requiredIsccVersion is required; '$iscc' reported '$compilerVersion' (exit $LASTEXITCODE)."
    }
    Write-Host "Using Inno Setup $compilerVersion ($iscc)"
}

$inWorkspacePackage = $false
$version = $null
foreach ($line in Get-Content -LiteralPath (Join-Path $repoRoot 'Cargo.toml') -Encoding UTF8) {
    if ($line -match '^\s*\[') {
        $inWorkspacePackage = $line -cmatch '^\s*\[\s*workspace\s*\.\s*package\s*\]\s*(?:#.*)?$'
        continue
    }
    if ($inWorkspacePackage -and $line -cmatch '^\s*version\s*=\s*(?<quote>["''])(?<version>[^"'']+)\k<quote>\s*(?:#.*)?$') {
        $version = $Matches.version
        break
    }
}
if ($version -cnotmatch '^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$') {
    throw 'Cargo.toml must define a semantic version in [workspace.package].version.'
}

$outputDir = if ($OutputDirectory) {
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
} else {
    Join-Path $repoRoot 'target\installer'
}
$installerPath = Join-Path $outputDir "RigPanel-$version-windows-x64-setup.exe"
$previousInstaller = Get-Item -LiteralPath $installerPath -ErrorAction SilentlyContinue
$previousWriteTime = if ($previousInstaller) { $previousInstaller.LastWriteTimeUtc }

Push-Location -LiteralPath $repoRoot
try {
    Invoke-Python $python @('scripts/generate-third-party-notices.py', '--check')
    if ($LASTEXITCODE -ne 0) {
        throw "Third-party notice verification failed (exit $LASTEXITCODE)."
    }
    Assert-PlainFile (Join-Path $repoRoot 'LICENSE') 'LICENSE' | Out-Null
    Invoke-Python $python @('scripts/verify-installer-snapshot.py', '--iss-path', 'installer\rigpanel.iss')
    if ($LASTEXITCODE -ne 0) {
        throw "Installer script policy verification failed (exit $LASTEXITCODE)."
    }
    $desiredStageDir = Join-Path $targetInstallerDir 'stage'
    $snapshotVerifyArgs = @(Get-SnapshotVerifyArgs)
    if ($VerifyOnly) {
        $stageDir = New-VerifiedStageDir (Join-Path $repoRoot 'target\release') $repoRoot $desiredStageDir $outputDir $python
        if ($PluginSnapshotPath) {
            $verifyArgs = @('scripts/verify-installer-snapshot.py', '--snapshot-dir', $snapshot.FullName) + $snapshotVerifyArgs
            $stagedCli = Join-Path $stageDir 'rigpanel-cli.exe'
            if (Test-Path -LiteralPath $stagedCli -PathType Leaf) {
                $verifyArgs += @('--cli', $stagedCli)
            }
            Invoke-Python $python $verifyArgs
            if ($LASTEXITCODE -ne 0) {
                throw "Installer snapshot verification gate failed (exit $LASTEXITCODE)."
            }
        }
        Write-Host 'Installer preflight verification passed.'
        return
    }
    & cargo build --release --locked -p rigpanel-worker --bin rigpanel-worker --target-dir target
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build (rigpanel-worker) failed (exit $LASTEXITCODE)."
    }
    & cargo build --release --locked -p rigpanel-desktop -p rigpanel-cli --target-dir target
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build (desktop/cli) failed (exit $LASTEXITCODE)."
    }
    $stageDir = New-VerifiedStageDir (Join-Path $repoRoot 'target\release') $repoRoot $desiredStageDir $outputDir $python
    $compilerArgs = @("/DAppVersion=$version", "/DStageDir=$stageDir", "/O$outputDir")
    if ($PluginSnapshotPath) {
        $cli = Join-Path $stageDir 'rigpanel-cli.exe'
        $root = $snapshot.FullName
        $allowed = @(Get-VerifiedPluginSnapshotFiles $cli $root)
        $allowed = @($allowed | ForEach-Object { $_.Replace('/', '\') } | Sort-Object -Unique)
        $supplied = @(Get-SuppliedPluginSnapshotFiles $root)
        if ((Compare-Object -CaseSensitive $allowed $supplied)) {
            throw 'Plugin snapshot input contains missing, unverified or unrelated files.'
        }
        $tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\')
        $preparedSnapshot = Join-Path $tempRoot "rigpanel-verified-snapshot-$([guid]::NewGuid().ToString('N'))"
        [IO.Directory]::CreateDirectory($preparedSnapshot) | Out-Null
        foreach ($file in $allowed) {
            if ($file -cne 'index.json' -and
                $file -cnotmatch '^artifacts\\(?:[0-9a-fA-F]{40}|by-sha256)\\[0-9a-f]{64}\\[^\\/:]+\.rgp(?:\.luau)?$') {
                throw 'Snapshot verification returned an unexpected relative file path.'
            }
            $destination = Join-Path $preparedSnapshot $file
            [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($destination)) | Out-Null
            [IO.File]::Copy((Join-Path $root $file), $destination)
            (Get-Item -LiteralPath $destination).IsReadOnly = $false
        }
        $reverified = @(Get-VerifiedPluginSnapshotFiles $cli $preparedSnapshot)
        $reverified = @($reverified | ForEach-Object { $_.Replace('/', '\') } | Sort-Object -Unique)
        if ((Compare-Object -CaseSensitive $allowed $reverified)) {
            throw 'Staged snapshot does not match the verified snapshot.'
        }
        [IO.File]::WriteAllText((Join-Path $preparedSnapshot 'rigpanel-owned.txt'), 'RigPanel plugin snapshot v1')
        $verifySnapshotArgs = @(
            'scripts/verify-installer-snapshot.py',
            '--snapshot-dir', $preparedSnapshot,
            '--allow-owned-marker',
            '--cli', $cli
        ) + $snapshotVerifyArgs
        Invoke-Python $python $verifySnapshotArgs
        if ($LASTEXITCODE -ne 0) {
            throw "Signed snapshot verification gate failed (exit $LASTEXITCODE)."
        }
        Write-Host "Embedding verified offline snapshot ($($allowed.Count - 1) artifacts)"
        $compilerArgs += "/DPluginSnapshotPath=$preparedSnapshot"
    }
    & $iscc @compilerArgs 'installer\rigpanel.iss'
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC compilation failed (exit $LASTEXITCODE)."
    }
} finally {
    Pop-Location
    if ($stageDir -and [IO.Directory]::Exists($stageDir)) {
        $resolvedStage = Get-Item -LiteralPath $stageDir
        if ($resolvedStage.Parent.FullName.TrimEnd('\') -ne $targetInstallerDir.TrimEnd('\') -or
            $resolvedStage.Name -cne 'stage' -or
            ($resolvedStage.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Refusing to clean an unexpected payload staging directory.'
        }
        [IO.Directory]::Delete($resolvedStage.FullName, $true)
    }
    if ($preparedSnapshot -and [IO.Directory]::Exists($preparedSnapshot)) {
        $resolved = Get-Item -LiteralPath $preparedSnapshot
        if ($resolved.Parent.FullName.TrimEnd('\') -ne $tempRoot -or
            $resolved.Name -cnotmatch '^rigpanel-verified-snapshot-[0-9a-f]{32}$' -or
            ($resolved.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Refusing to clean an unexpected snapshot staging directory.'
        }
        [IO.Directory]::Delete($resolved.FullName, $true)
    }
}

$installer = Get-Item -LiteralPath $installerPath -ErrorAction SilentlyContinue
if (-not $installer -or $installer.Length -le 0 -or
    ($previousWriteTime -and $installer.LastWriteTimeUtc -eq $previousWriteTime)) {
    throw "ISCC did not create a new nonempty installer at $installerPath"
}

$hash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash.ToLowerInvariant()
$checksumsPath = Join-Path $outputDir 'SHA256SUMS.txt'
[IO.File]::WriteAllText($checksumsPath, "$hash  $($installer.Name)`n", [Text.Encoding]::ASCII)
Invoke-Python $python @((Join-Path $repoRoot 'scripts\verify-installer-snapshot.py'), '--checksums', $checksumsPath, '--checksum-root', $outputDir)
if ($LASTEXITCODE -ne 0) {
    throw "Installer SHA256SUMS.txt verification failed (exit $LASTEXITCODE)."
}
Write-Host "Installer: $($installer.FullName)"
Write-Host "Size: $($installer.Length) bytes"
Write-Host "SHA-256: $hash"
Write-Host "Checksums: $checksumsPath"
