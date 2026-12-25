#Requires -Version 5.1
[CmdletBinding()]
param(
    [Alias('SnapshotDir')]
    [string]$PluginSnapshotPath,
    [string]$OutputDirectory,
    [switch]$VerifyOnly
)

$ErrorActionPreference = 'Stop'
$requiredIsccVersion = '7.1.1'
$repoRoot = Split-Path -Parent $PSScriptRoot
$iscc = $null
$preparedSnapshot = $null

if ($PluginSnapshotPath) {
    $snapshot = Get-Item -LiteralPath $PluginSnapshotPath
    if (-not $snapshot.PSIsContainer -or ($snapshot.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'PluginSnapshotPath must be a plain directory.'
    }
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
    Invoke-Python $python @('scripts/verify-installer-snapshot.py', '--iss-path', 'installer\rigpanel.iss')
    if ($LASTEXITCODE -ne 0) {
        throw "Installer script policy verification failed (exit $LASTEXITCODE)."
    }
    if ($VerifyOnly) {
        $verifyArgs = @(
            'scripts/verify-installer-snapshot.py',
            '--stage-dir', 'target\release',
            '--notices-path', 'THIRD_PARTY_NOTICES.md',
            '--skip-checksums'
        )
        if ($PluginSnapshotPath) {
            $verifyArgs += @('--snapshot-dir', $snapshot.FullName)
            $releaseCli = Join-Path $repoRoot 'target\release\rigpanel-cli.exe'
            if (Test-Path -LiteralPath $releaseCli -PathType Leaf) {
                $verifyArgs += @('--cli', $releaseCli)
            }
        }
        Invoke-Python $python $verifyArgs
        if ($LASTEXITCODE -ne 0) {
            throw "Installer verification gate failed (exit $LASTEXITCODE)."
        }
        Write-Host 'Installer preflight verification passed.'
        return
    }
    & cargo build --release --locked -p rigpanel-desktop -p rigpanel-cli -p rigpanel-worker --target-dir target
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed (exit $LASTEXITCODE)."
    }
    Invoke-Python $python @('scripts/verify-installer-snapshot.py', '--stage-dir', 'target\release', '--notices-path', 'THIRD_PARTY_NOTICES.md', '--skip-checksums')
    if ($LASTEXITCODE -ne 0) {
        throw "Staged release binary verification failed (exit $LASTEXITCODE)."
    }
    $compilerArgs = @("/DAppVersion=$version", "/O$outputDir")
    if ($PluginSnapshotPath) {
        $cli = Join-Path $repoRoot 'target\release\rigpanel-cli.exe'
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
        Invoke-Python $python @('scripts/verify-installer-snapshot.py', '--snapshot-dir', $preparedSnapshot, '--allow-owned-marker', '--cli', $cli)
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
