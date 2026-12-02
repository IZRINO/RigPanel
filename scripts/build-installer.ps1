#Requires -Version 5.1
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$requiredIsccVersion = '7.1.1'
$repoRoot = Split-Path -Parent $PSScriptRoot
$iscc = $null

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

$outputDir = Join-Path $repoRoot 'target\installer'
$installerPath = Join-Path $outputDir "RigPanel-$version-windows-x64-setup.exe"
$previousInstaller = Get-Item -LiteralPath $installerPath -ErrorAction SilentlyContinue
$previousWriteTime = if ($previousInstaller) { $previousInstaller.LastWriteTimeUtc }

Push-Location -LiteralPath $repoRoot
try {
    & python scripts/generate-third-party-notices.py --check
    if ($LASTEXITCODE -ne 0) {
        throw "Third-party notice verification failed (exit $LASTEXITCODE)."
    }
    & cargo build --release --locked -p rigpanel-desktop -p rigpanel-cli --target-dir target
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed (exit $LASTEXITCODE)."
    }
    & $iscc "/DAppVersion=$version" 'installer\rigpanel.iss'
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC compilation failed (exit $LASTEXITCODE)."
    }
} finally {
    Pop-Location
}

$installer = Get-Item -LiteralPath $installerPath -ErrorAction SilentlyContinue
if (-not $installer -or $installer.Length -le 0 -or
    ($previousWriteTime -and $installer.LastWriteTimeUtc -eq $previousWriteTime)) {
    throw "ISCC did not create a new nonempty installer at $installerPath"
}

$hash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash.ToLowerInvariant()
$checksumsPath = Join-Path $outputDir 'SHA256SUMS.txt'
[IO.File]::WriteAllText($checksumsPath, "$hash  $($installer.Name)`n", [Text.Encoding]::ASCII)
Write-Host "Installer: $($installer.FullName)"
Write-Host "Size: $($installer.Length) bytes"
Write-Host "SHA-256: $hash"
Write-Host "Checksums: $checksumsPath"
