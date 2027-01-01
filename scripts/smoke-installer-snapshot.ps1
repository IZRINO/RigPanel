#Requires -Version 5.1
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or
    [Environment]::OSVersion.Version -lt [version]'10.0.19041') {
    throw 'The installer upgrade smoke requires a disposable Windows 10 2004+ / Windows 11-compatible GitHub-hosted runner.'
}
if (-not $env:ISCC_PATH) { throw 'Set ISCC_PATH to Inno Setup 7.1.1.' }
$originalLocalData = $env:LOCALAPPDATA
$realData = Join-Path $originalLocalData 'RigPanel'
$regPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{EAF39CBD-C49B-484C-BA4F-386D3A21F88F}_is1'
if ((Test-Path -LiteralPath $realData) -or (Test-Path -LiteralPath $regPath)) {
    throw 'Refusing to use an existing RigPanel install or data directory.'
}
$repoRoot = Split-Path -Parent $PSScriptRoot
$tempRoot = (Get-Item -LiteralPath $env:RUNNER_TEMP).FullName.TrimEnd('\')
$work = Join-Path $tempRoot "rigpanel-snapshot-smoke-$([guid]::NewGuid().ToString('N'))"
if ((Test-Path -LiteralPath $work) -or [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($work)) -ne $tempRoot) {
    throw 'Unsafe snapshot smoke directory.'
}
[IO.Directory]::CreateDirectory($work) | Out-Null
# Keep the app path short enough for shortcuts but exercise long artifact paths.
$app = Join-Path $work ('application-' + ('long-path-' * 8))
$installedSnapshot = Join-Path $app 'plugin-snapshot'
$env:LOCALAPPDATA = Join-Path $work 'isolated-localappdata'
$currentData = Join-Path $env:LOCALAPPDATA 'RigPanel'
$cli = Join-Path $repoRoot 'target\release\rigpanel-cli.exe'
# RFC 8032 TEST 1, provided only to this test build and never to uploaded installers.
$env:RIGPANEL_OFFICIAL_INDEX_KEYS = '[{"key_id":"publication-test","public_key":"d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"}]'
$env:RIGPANEL_TEST_CLI = $cli

function Invoke-Setup([string]$Executable, [string]$Phase, [string[]]$Additional = @()) {
    $args = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART',
        "/LOG=`"$(Join-Path $work "$Phase.log")`"") + $Additional
    $process = Start-Process -FilePath $Executable -ArgumentList $args -WorkingDirectory $work `
        -WindowStyle Hidden -PassThru -Wait
    if ($process.ExitCode -ne 0) { throw "$Phase failed (exit $($process.ExitCode))." }
}

function Get-SoleInstaller([string]$Directory) {
    $found = @(Get-ChildItem -LiteralPath $Directory -Filter 'RigPanel-*-setup.exe' -File)
    if ($found.Count -ne 1) { throw 'Expected exactly one setup executable.' }
    return $found[0].FullName
}

function Assert-InstalledPayload() {
    foreach ($exe in @('rigpanel-desktop.exe', 'rigpanel-worker.exe', 'rigpanel-cli.exe')) {
        $installed = Get-Item -LiteralPath (Join-Path $app $exe)
        $expected = Get-FileHash -LiteralPath (Join-Path $repoRoot "target\release\$exe") -Algorithm SHA256
        $actual = Get-FileHash -LiteralPath $installed.FullName -Algorithm SHA256
        if ($installed.Length -le 0 -or $actual.Hash -cne $expected.Hash) {
            throw "Installed binary missing or mismatched: $exe"
        }
    }
    foreach ($doc in @('THIRD_PARTY_NOTICES.md', 'LICENSE')) {
        $installedDoc = Get-Item -LiteralPath (Join-Path $app $doc)
        $expectedDoc = Get-FileHash -LiteralPath (Join-Path $repoRoot $doc) -Algorithm SHA256
        if ($installedDoc.Length -le 0 -or (Get-FileHash -LiteralPath $installedDoc.FullName -Algorithm SHA256).Hash -cne $expectedDoc.Hash) {
            throw "Installed $doc missing or mismatched."
        }
    }
    if (Test-Path -LiteralPath (Join-Path $app 'rigpanel-worker-fixture.exe')) {
        throw 'Forbidden rigpanel-worker-fixture.exe was installed.'
    }
    if (@(Get-ChildItem -LiteralPath $app -Filter '*.pdb' -File).Count -gt 0) {
        throw 'Forbidden PDB symbol file was installed.'
    }
}

function Assert-Snapshot([string]$Original, [string]$Artifact) {
    $snapshotCli = Join-Path $app 'rigpanel-cli.exe'
    $result = & $snapshotCli plugin source verify-snapshot
    if ($LASTEXITCODE -ne 0 -or @($result | ConvertFrom-Json).Count -ne 2) {
        throw 'Installed snapshot did not pass host verification.'
    }
    foreach ($name in @('index.json', $Artifact)) {
        $actual = Get-Item -LiteralPath (Join-Path $installedSnapshot $name)
        $expected = Get-FileHash -LiteralPath (Join-Path $Original $name) -Algorithm SHA256
        $hash = Get-FileHash -LiteralPath $actual.FullName -Algorithm SHA256
        if (-not $actual.IsReadOnly -or $hash.Hash -cne $expected.Hash) {
            throw 'The installed snapshot is not the exact read-only input.'
        }
    }
}

Push-Location -LiteralPath $repoRoot
try {
    & cargo build --release --locked -p rigpanel-cli --target-dir target
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the synthetic-key CLI.' }
    & python scripts/test-plugin-source.py --prepare-installer-fixtures $work
    if ($LASTEXITCODE -ne 0) { throw 'Could not prepare signed synthetic snapshots.' }
    $v1 = Join-Path $work 'snapshot-v1'
    $v2 = Join-Path $work 'snapshot-v2'
    $out1 = Join-Path $work 'setup-v1'
    $out2 = Join-Path $work 'setup-v2'
    & .\scripts\build-installer.ps1 -PluginSnapshotPath $v1 -OutputDirectory $out1
    & .\scripts\build-installer.ps1 -PluginSnapshotPath $v2 -OutputDirectory $out2
    foreach ($outDir in @($out1, $out2)) {
        & python scripts/verify-installer-snapshot.py --checksums (Join-Path $outDir 'SHA256SUMS.txt') --checksum-root $outDir
        if ($LASTEXITCODE -ne 0) { throw "SHA256SUMS.txt verification failed in $outDir." }
    }
    $first = (Get-Content -LiteralPath (Join-Path $v1 'index.json') -Raw -Encoding UTF8 | ConvertFrom-Json).payload.plugins[0]
    $second = (Get-Content -LiteralPath (Join-Path $v2 'index.json') -Raw -Encoding UTF8 | ConvertFrom-Json).payload.plugins[1]

    $installFlags = @('/LANG=english', "/DIR=`"$app`"", '/TASKS=')
    Invoke-Setup (Get-SoleInstaller $out1) 'clean-install' $installFlags
    Assert-InstalledPayload
    Assert-Snapshot $v1 $first.download_url
    if ((Test-Path -LiteralPath $currentData) -or (Test-Path -LiteralPath $realData)) {
        throw 'A clean installer created or selected user data instead of just app resources.'
    }

    $localPlugin = Join-Path $currentData "plugins\$($first.plugin_id).rgp"
    $localGrant = Join-Path $currentData "grants\$($first.plugin_id).external.inspect.grant"
    $localPreset = Join-Path $currentData "presets\$($first.plugin_id)\custom.json"
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($localPlugin)) | Out-Null
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($localGrant)) | Out-Null
    [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($localPreset)) | Out-Null
    [IO.File]::Copy((Join-Path $v1 $first.download_url), $localPlugin)
    [IO.File]::WriteAllText($localGrant, "RigPanel-Luau-Grant-1`n$($first.plugin_id)`n1`n$($first.content_sha256)`ninspect`n")
    [IO.File]::WriteAllText($localPreset, '{"version":1,"presets":[{"name":"Smoke Retained"}]}')
    $before = @(Get-FileHash -LiteralPath @($localPlugin, $localGrant, $localPreset) -Algorithm SHA256)

    Invoke-Setup (Get-SoleInstaller $out2) 'upgrade' $installFlags
    Assert-InstalledPayload
    Assert-Snapshot $v2 $second.download_url
    if (Test-Path -LiteralPath (Join-Path $installedSnapshot $first.download_url)) {
        throw 'In-place upgrade retained an artifact not carried by the new snapshot.'
    }
    $after = @(Get-FileHash -LiteralPath @($localPlugin, $localGrant, $localPreset) -Algorithm SHA256)
    if ((Compare-Object -CaseSensitive -Property Path, Hash $before $after)) {
        throw 'In-place upgrade modified previously installed package, consent, or preset bytes.'
    }
    $installedCli = Join-Path $app 'rigpanel-cli.exe'
    # Discovery uses the local registry and permission record, without
    # initializing the plugin's Luau VM or opening HID handles.
    $previousEncoding = [Console]::OutputEncoding
    try {
        [Console]::OutputEncoding = New-Object Text.UTF8Encoding($false)
        $inventory = & $installedCli scan
        $scanExit = $LASTEXITCODE
    } finally { [Console]::OutputEncoding = $previousEncoding }
    $installedLabel = -join @([char]0x5df2, [char]0x5b89, [char]0x88c5)
    if ($scanExit -ne 0 -or
        @($inventory -cmatch ("^" + [regex]::Escape($first.plugin_id) + " \|.* \| $installedLabel$")).Count -ne 1 -or
        @($inventory -cmatch ("^  content_sha256: " + $first.content_sha256 + " \|")).Count -ne 1) {
        throw 'The upgraded CLI did not load the exact package with its previous consent.'
    }
    & $installedCli plugin check $localPlugin
    if ($LASTEXITCODE -ne 0) { throw 'The previously selected offline package could not be checked after upgrade.' }
    Write-Host 'Verified: exact signed read-only snapshots, resource replacement, retained installed package and consent.'
} finally {
    Pop-Location
    $env:LOCALAPPDATA = $originalLocalData
    $uninstallers = @(Get-ChildItem -LiteralPath $app -Filter 'unins*.exe' -File -ErrorAction SilentlyContinue)
    if ($uninstallers.Count -eq 1) {
        Invoke-Setup $uninstallers[0].FullName 'uninstall'
        if (Test-Path -LiteralPath $app) { throw 'Uninstall left the installation directory behind.' }
    }
    # Temporary evidence is left in RUNNER_TEMP for diagnostics and discarded with the hosted VM.
}
