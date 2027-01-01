#Requires -Version 5.1
[CmdletBinding()]
param(
    [string]$BaseRef = 'origin/main',
    [switch]$IncludeWorkingTree,
    [string[]]$Files,
    [switch]$RunSmoke,
    [switch]$DryRun,
    [switch]$ForceFull
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot

$AllPythonSuites = @(
    'plugins/nicehck-pureaural/candidate/test-package.py',
    'scripts/test-plugin-source.py',
    'scripts/test-verify-installer-snapshot.py',
    'scripts/test-export-device-model.py',
    'scripts/test-collect-hardware-evidence.py',
    'scripts/test-affected-router.py'
)

$AllSmokeSuites = @(
    'home',
    'shared-ui',
    'app-settings',
    'about',
    'controls',
    'preset-groups',
    'microphone-gain',
    'plugins',
    'plugin-sources',
    'lifecycle',
    'zero-plugins',
    'workbench',
    'automation'
)

function New-StringSet([bool]$IgnoreCase = $false) {
    $comparer = if ($IgnoreCase) {
        [System.StringComparer]::OrdinalIgnoreCase
    } else {
        [System.StringComparer]::Ordinal
    }
    $set = [System.Collections.Generic.HashSet[string]]::new($comparer)
    return ,$set
}

function Get-SortedArray($Set) {
    $items = [string[]](@($Set))
    [Array]::Sort($items, [System.StringComparer]::Ordinal)
    return $items
}

function ConvertTo-RepoPath([string]$RawPath) {
    if ([string]::IsNullOrWhiteSpace($RawPath)) {
        return $null
    }
    $normalized = $RawPath.Trim().Trim('"').Replace('\', '/')
    while ($normalized.StartsWith('./')) {
        $normalized = $normalized.Substring(2)
    }
    if ([string]::IsNullOrWhiteSpace($normalized)) {
        return $null
    }
    return $normalized
}

function Get-ChangedFiles([string]$Root, [string]$Ref, [bool]$WithWorkingTree, [string[]]$ExplicitFiles) {
    $seen = New-StringSet -IgnoreCase $true
    $result = [System.Collections.Generic.List[string]]::new()

    if ($ExplicitFiles -and $ExplicitFiles.Count -gt 0) {
        foreach ($entry in $ExplicitFiles) {
            foreach ($part in ($entry -split ',')) {
                $path = ConvertTo-RepoPath $part
                if ($path -and $seen.Add($path)) {
                    $result.Add($path)
                }
            }
        }
        $arr = $result.ToArray()
        [Array]::Sort($arr, [System.StringComparer]::OrdinalIgnoreCase)
        return $arr
    }

    Push-Location $Root
    try {
        $lines = [System.Collections.Generic.List[string]]::new()

        $baseExists = $false
        $mergeBase = $null
        if (-not [string]::IsNullOrWhiteSpace($Ref)) {
            $null = & git rev-parse --verify --quiet "$Ref^{commit}" 2>$null
            if ($LASTEXITCODE -eq 0) {
                $baseExists = $true
                $mbOut = @(& git merge-base $Ref HEAD 2>$null)
                if ($LASTEXITCODE -eq 0 -and $mbOut.Count -gt 0) {
                    $mergeBase = ($mbOut[0]).Trim()
                }
            }
        }

        if ($mergeBase) {
            foreach ($line in @(& git -c core.quotepath=false diff --name-only $mergeBase HEAD)) {
                if ($line) { $lines.Add($line) }
            }
        } elseif (-not $baseExists) {
            $null = & git rev-parse --verify --quiet 'HEAD~1^{commit}' 2>$null
            if ($LASTEXITCODE -eq 0) {
                foreach ($line in @(& git -c core.quotepath=false diff --name-only 'HEAD~1' HEAD)) {
                    if ($line) { $lines.Add($line) }
                }
            } else {
                foreach ($line in @(& git -c core.quotepath=false show --pretty='' --name-only HEAD 2>$null)) {
                    if ($line) { $lines.Add($line) }
                }
            }
        }

        if ($WithWorkingTree) {
            foreach ($line in @(& git -c core.quotepath=false diff --name-only)) {
                if ($line) { $lines.Add($line) }
            }
            foreach ($line in @(& git -c core.quotepath=false diff --cached --name-only)) {
                if ($line) { $lines.Add($line) }
            }
            foreach ($line in @(& git -c core.quotepath=false ls-files --others --exclude-standard)) {
                if ($line) { $lines.Add($line) }
            }
        }

        foreach ($line in $lines) {
            $path = ConvertTo-RepoPath $line
            if ($path -and $seen.Add($path)) {
                $result.Add($path)
            }
        }
    } finally {
        Pop-Location
    }

    $arr = $result.ToArray()
    [Array]::Sort($arr, [System.StringComparer]::OrdinalIgnoreCase)
    return $arr
}

function Test-IsPureDoc([string]$Path) {
    if ($Path -imatch '^THIRD_PARTY_NOTICES\.md$') { return $false }
    if ($Path -imatch '^third-party/') { return $false }
    if ($Path -imatch '^docs/') { return $true }
    if ($Path -imatch '^crates/(.+/)?README\.md$') { return $true }
    if ($Path -imatch '\.md$') { return $true }
    return $false
}

function Add-Filter($FilterMap, [string]$Package, [string]$Bin, [string]$Filter) {
    $key = "$Package|$Bin|$Filter"
    if (-not $FilterMap.Contains($key)) {
        $FilterMap[$key] = [ordered]@{
            package = $Package
            bin     = $Bin
            filter  = $Filter
        }
    }
}

function Enable-FullFallback($State, [bool]$FullSmoke) {
    $State.runDiffCheck = $true
    $State.runNoticesCheck = $true
    $State.runFmt = $true
    $State.runClippy = $true
    $State.clippyWorkspace = $true
    $State.runWorkspaceTest = $true
    $State.runScopedWorker = $true
    $State.runTransportsOptionalFeatures = $true
    $State.runP6cMacroE2e = $true
    $State.runMacroCompileIsolation = $true
    foreach ($pkg in @('rigpanel-desktop', 'rigpanel-cli', 'rigpanel-worker')) {
        [void]$State.cargoBuildPackages.Add($pkg)
    }
    foreach ($suite in $AllPythonSuites) {
        [void]$State.pythonSuites.Add($suite)
    }
    if ($FullSmoke) {
        $State.runFullSmoke = $true
        foreach ($s in $AllSmokeSuites) {
            [void]$State.smokeSuites.Add($s)
        }
    } else {
        foreach ($s in @('shared-ui', 'controls', 'plugins')) {
            [void]$State.smokeSuites.Add($s)
        }
    }
}

function Add-FileRoute($State, [string]$Path) {
    # 1. Pure docs (never triggers Cargo, Python, or UI smoke)
    if (Test-IsPureDoc $Path) {
        [void]$State.matchedRules.Add('docs')
        $State.runDiffCheck = $true
        return
    }

    # 2. Workspace manifests, lockfile, and third-party license evidence
    if ($Path -imatch '^(Cargo\.toml|Cargo\.lock|THIRD_PARTY_NOTICES\.md|THIRD_PARTY_SUMMARY\.tsv)$' -or
        $Path -imatch '^third-party/') {
        [void]$State.matchedRules.Add('workspace-notices')
        $State.runDiffCheck = $true
        $State.runNoticesCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        $State.clippyWorkspace = $true
        $State.runWorkspaceTest = $true
        $State.runScopedWorker = $true
        $State.runTransportsOptionalFeatures = $true
        $State.runP6cMacroE2e = $true
        $State.runMacroCompileIsolation = $true
        [void]$State.cargoBuildPackages.Add('rigpanel-worker')
        return
    }

    # 3. Notices generator script
    if ($Path -imatch '^scripts/generate-third-party-notices\.py$') {
        [void]$State.matchedRules.Add('notices-script')
        $State.runDiffCheck = $true
        $State.runNoticesCheck = $true
        return
    }

    # 4. crates/devices/**
    if ($Path -imatch '^crates/devices/') {
        [void]$State.matchedRules.Add('crate-devices')
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        [void]$State.cargoClippyPackages.Add('rigpanel-devices')
        [void]$State.cargoTestPackages.Add('rigpanel-devices')
        if ($Path -imatch 'hid_metadata' -or
            $Path -imatch '^crates/devices/src/lib\.rs$' -or
            $Path -imatch '^crates/devices/Cargo\.toml$') {
            [void]$State.cargoClippyPackages.Add('rigpanel-cli')
            [void]$State.cargoTestPackages.Add('rigpanel-cli')
        }
        if ($Path -imatch '^crates/devices/src/lib\.rs$' -or
            $Path -imatch '^crates/devices/Cargo\.toml$') {
            $State.runTransportsOptionalFeatures = $true
        }
        if ($Path -imatch '^crates/devices/Cargo\.toml$') {
            $State.runNoticesCheck = $true
        }
        return
    }

    # 4b. crates/transports/** (isolated optional core-audio/ble-gatt crate)
    if ($Path -imatch '^crates/transports/') {
        [void]$State.matchedRules.Add('crate-transports')
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        $State.runTransportsOptionalFeatures = $true
        if ($Path -imatch '^crates/transports/Cargo\.toml$') {
            $State.runNoticesCheck = $true
        }
        return
    }

    # 5. crates/cli/**
    if ($Path -imatch '^crates/cli/') {
        [void]$State.matchedRules.Add('crate-cli')
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        [void]$State.cargoClippyPackages.Add('rigpanel-cli')
        [void]$State.cargoTestPackages.Add('rigpanel-cli')
        if ($Path -imatch 'source') {
            [void]$State.pythonSuites.Add('scripts/test-plugin-source.py')
            [void]$State.cargoBuildPackages.Add('rigpanel-cli')
        }
        if ($Path -imatch '^crates/cli/Cargo\.toml$') {
            $State.runNoticesCheck = $true
        }
        return
    }

    # 6. crates/plugin-api/** (shared contract -> full workspace Rust tests)
    if ($Path -imatch '^crates/plugin-api/') {
        [void]$State.matchedRules.Add('crate-plugin-api')
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        $State.clippyWorkspace = $true
        $State.runWorkspaceTest = $true
        $State.runScopedWorker = $true
        $State.runTransportsOptionalFeatures = $true
        $State.runP6cMacroE2e = $true
        $State.runMacroCompileIsolation = $true
        [void]$State.cargoBuildPackages.Add('rigpanel-worker')
        if ($Path -imatch '^crates/plugin-api/Cargo\.toml$') {
            $State.runNoticesCheck = $true
        }
        return
    }

    # 7. Plugin runtime and worker crates (skip desktop UI smoke)
    if ($Path -imatch '^crates/worker/tests/macro_compile_isolation\.rs$') {
        [void]$State.matchedRules.Add('macro-compile-isolation')
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        [void]$State.cargoClippyPackages.Add('rigpanel-worker')
        [void]$State.cargoBuildPackages.Add('rigpanel-worker')
        $State.runMacroCompileIsolation = $true
        $State.runP6cMacroE2e = $true
        return
    }
    if ($Path -imatch '^crates/(plugin-package|plugin-luau|plugin-host|worker)/') {
        $crateShort = $Matches[1].ToLowerInvariant()
        $cratePkg = "rigpanel-$crateShort"
        [void]$State.matchedRules.Add("crate-$crateShort")
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        [void]$State.cargoClippyPackages.Add($cratePkg)
        [void]$State.cargoTestPackages.Add($cratePkg)
        $State.runScopedWorker = $true
        [void]$State.cargoBuildPackages.Add('rigpanel-worker')
        if ($Path -imatch '^crates/worker/src/macro_compile\.rs$' -or
            $Path -imatch '^crates/plugin-luau/src/macro_compiler\.rs$' -or
            $Path -imatch '^crates/plugin-host/') {
            $State.runMacroCompileIsolation = $true
            $State.runP6cMacroE2e = $true
        }
        if ($Path -imatch "^crates/$crateShort/Cargo\.toml$") {
            $State.runNoticesCheck = $true
        }
        return
    }

    # 8. crates/platform/**
    if ($Path -imatch '^crates/platform/tests/p6c_macro_e2e\.rs$') {
        [void]$State.matchedRules.Add('p6c-macro-e2e')
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        [void]$State.cargoClippyPackages.Add('rigpanel-platform')
        [void]$State.cargoBuildPackages.Add('rigpanel-worker')
        $State.runP6cMacroE2e = $true
        return
    }
    if ($Path -imatch '^crates/platform/') {
        [void]$State.matchedRules.Add('crate-platform')
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        foreach ($pkg in @('rigpanel-platform', 'rigpanel-cli', 'rigpanel-desktop')) {
            [void]$State.cargoClippyPackages.Add($pkg)
            [void]$State.cargoTestPackages.Add($pkg)
        }
        $State.runScopedWorker = $true
        $State.runP6cMacroE2e = $true
        [void]$State.cargoBuildPackages.Add('rigpanel-worker')
        if ($Path -imatch '^crates/platform/Cargo\.toml$') {
            $State.runNoticesCheck = $true
        }
        return
    }

    # 9. crates/presentation/**
    if ($Path -imatch '^crates/presentation/') {
        [void]$State.matchedRules.Add('crate-presentation')
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        foreach ($pkg in @('rigpanel-presentation', 'rigpanel-desktop', 'rigpanel-cli')) {
            [void]$State.cargoClippyPackages.Add($pkg)
            [void]$State.cargoTestPackages.Add($pkg)
        }
        if ($Path -imatch '^crates/presentation/Cargo\.toml$') {
            $State.runNoticesCheck = $true
        }
        return
    }

    # 10. Desktop 3D viewport (unit tests only, zero UI smoke)
    if ($Path -imatch '^crates/desktop/src/viewport3d/' -or
        $Path -imatch '^crates/desktop/src/panel/controls/viewport\.rs$') {
        [void]$State.matchedRules.Add('viewport3d')
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        [void]$State.cargoClippyPackages.Add('rigpanel-desktop')
        Add-Filter $State.cargoTestFilters 'rigpanel-desktop' 'rigpanel-desktop' 'viewport3d'
        return
    }

    # 11. Desktop UI areas (unit tests + exact matching smoke suites)
    if ($Path -imatch '^crates/desktop/') {
        $State.runDiffCheck = $true
        $State.runFmt = $true
        $State.runClippy = $true
        [void]$State.cargoClippyPackages.Add('rigpanel-desktop')
        [void]$State.cargoTestPackages.Add('rigpanel-desktop')
        if ($Path -imatch '^crates/desktop/Cargo\.toml$') {
            $State.runNoticesCheck = $true
        }

        if ($Path -imatch '^crates/desktop/src/panel/home(/|\.rs$)') {
            [void]$State.matchedRules.Add('desktop-home')
            foreach ($s in @('home', 'shared-ui')) { [void]$State.smokeSuites.Add($s) }
        } elseif ($Path -imatch '^crates/desktop/src/(app_settings(/|\.rs$)|panel/app_(preferences|settings)(/|\.rs$))') {
            [void]$State.matchedRules.Add('desktop-app-settings')
            foreach ($s in @('app-settings', 'about')) { [void]$State.smokeSuites.Add($s) }
        } elseif ($Path -imatch '^crates/desktop/src/panel/controls(/|\.rs$)') {
            [void]$State.matchedRules.Add('desktop-controls')
            foreach ($s in @('controls', 'preset-groups', 'microphone-gain')) { [void]$State.smokeSuites.Add($s) }
        } elseif ($Path -imatch '^crates/desktop/src/panel/(profiles|macros)(/|\.rs$)') {
            [void]$State.matchedRules.Add('desktop-automation')
            [void]$State.smokeSuites.Add('automation')
        } elseif ($Path -imatch '^crates/desktop/src/panel/(plugin_management(/|\.rs$)|plugin_sources\.rs$)') {
            [void]$State.matchedRules.Add('desktop-plugin-management')
            foreach ($s in @('plugins', 'plugin-sources')) { [void]$State.smokeSuites.Add($s) }
        } elseif ($Path -imatch '^crates/desktop/src/(panel/)?lifecycle(/|\.rs$)') {
            [void]$State.matchedRules.Add('desktop-lifecycle')
            [void]$State.smokeSuites.Add('lifecycle')
        } elseif ($Path -imatch '^crates/desktop/src/(panel/)?theme(/|\.rs$)') {
            [void]$State.matchedRules.Add('desktop-theme')
            [void]$State.smokeSuites.Add('shared-ui')
        } elseif ($Path -imatch '^crates/desktop/src/panel/(cards(/|\.rs$)|battery\.rs$|checkbox\.rs$|slider\.rs$|rail\.rs$|shell\.rs$|titlebar\.rs$|selection(/|\.rs$)|illustrations\.rs$)') {
            [void]$State.matchedRules.Add('desktop-shared-ui')
            [void]$State.smokeSuites.Add('shared-ui')
        } elseif ($Path -imatch '^crates/desktop/src/panel/(direct_consent\.rs$|debug_output(/|\.rs$)|readbacks(/|\.rs$))') {
            [void]$State.matchedRules.Add('desktop-panel-core')
            foreach ($s in @('controls', 'plugins')) { [void]$State.smokeSuites.Add($s) }
        } else {
            [void]$State.matchedRules.Add('desktop-general')
            foreach ($s in @('shared-ui', 'controls', 'plugins')) { [void]$State.smokeSuites.Add($s) }
        }
        return
    }

    # 12. Smoke scripts (PowerShell parse check + exact matching suite)
    if ($Path -imatch '^scripts/smoke-desktop\.ps1$' -or $Path -imatch '^scripts/smoke/[^/]+\.ps1$') {
        [void]$State.matchedRules.Add('smoke-script')
        $State.runDiffCheck = $true
        [void]$State.psParseFiles.Add($Path)
        $leaf = [System.IO.Path]::GetFileName($Path).ToLowerInvariant()
        switch ($leaf) {
            'app-settings.ps1' {
                [void]$State.smokeSuites.Add('app-settings')
            }
            'controls.ps1' {
                foreach ($s in @('controls', 'preset-groups', 'microphone-gain')) { [void]$State.smokeSuites.Add($s) }
            }
            'plugins.ps1' {
                [void]$State.smokeSuites.Add('plugins')
            }
            'sources.ps1' {
                [void]$State.smokeSuites.Add('plugin-sources')
            }
            'shared-ui.ps1' {
                [void]$State.smokeSuites.Add('shared-ui')
            }
            'zero-plugins.ps1' {
                [void]$State.smokeSuites.Add('zero-plugins')
            }
            'workbench.ps1' {
                [void]$State.smokeSuites.Add('workbench')
            }
            'automation.ps1' {
                [void]$State.smokeSuites.Add('automation')
            }
            default {
                foreach ($s in @('shared-ui', 'controls', 'plugins')) { [void]$State.smokeSuites.Add($s) }
            }
        }
        return
    }

    # 13. PureAural candidate package
    if ($Path -imatch '^plugins/nicehck-pureaural/') {
        [void]$State.matchedRules.Add('pureaural-package')
        $State.runDiffCheck = $true
        [void]$State.pythonSuites.Add('plugins/nicehck-pureaural/candidate/test-package.py')
        return
    }

    # 14. Blender device model exporter
    if ($Path -imatch '^scripts/(test-)?export-device-model\.py$') {
        [void]$State.matchedRules.Add('export-device-model')
        $State.runDiffCheck = $true
        [void]$State.pythonSuites.Add('scripts/test-export-device-model.py')
        return
    }

    # 15. Hardware evidence collector
    if ($Path -imatch '^scripts/(test-)?collect-hardware-evidence\.py$') {
        [void]$State.matchedRules.Add('collect-hardware-evidence')
        $State.runDiffCheck = $true
        [void]$State.pythonSuites.Add('scripts/test-collect-hardware-evidence.py')
        return
    }

    # 16. Plugin source publisher
    if ($Path -imatch '^scripts/(test-)?plugin-source\.py$') {
        [void]$State.matchedRules.Add('plugin-source')
        $State.runDiffCheck = $true
        [void]$State.pythonSuites.Add('scripts/test-plugin-source.py')
        [void]$State.cargoBuildPackages.Add('rigpanel-cli')
        return
    }

    # 17. Installer and signed snapshot gate
    if ($Path -imatch '^installer/' -or
        $Path -imatch '^scripts/(build-installer\.ps1|verify-installer-snapshot\.py|test-verify-installer-snapshot\.py|smoke-installer-snapshot\.ps1)$') {
        [void]$State.matchedRules.Add('installer-gate')
        $State.runDiffCheck = $true
        [void]$State.pythonSuites.Add('scripts/test-verify-installer-snapshot.py')
        if ($Path -imatch '\.ps1$') {
            [void]$State.psParseFiles.Add($Path)
        }
        return
    }

    # 18. Change-aware router itself
    if ($Path -imatch '^scripts/(test-affected\.ps1|test-affected-router\.py)$') {
        [void]$State.matchedRules.Add('test-router')
        $State.runDiffCheck = $true
        [void]$State.pythonSuites.Add('scripts/test-affected-router.py')
        if ($Path -imatch '\.ps1$') {
            [void]$State.psParseFiles.Add($Path)
        }
        return
    }

    # 19. Unknown code/config file -> safe full fallback
    [void]$State.matchedRules.Add('fallback-full')
    $State.unknownFiles.Add($Path)
    Enable-FullFallback $State -FullSmoke $false
}

function Build-Plan([string[]]$ChangedFiles, [bool]$WithWorkingTree) {
    $state = [ordered]@{
        runDiffCheck       = $false
        runNoticesCheck    = $false
        runFmt             = $false
        runClippy          = $false
        clippyWorkspace    = $false
        cargoClippyPackages = (New-StringSet)
        runWorkspaceTest           = $false
        cargoTestPackages          = (New-StringSet)
        cargoTestFilters           = [ordered]@{}
        runScopedWorker            = $false
        runTransportsOptionalFeatures = $false
        runP6cMacroE2e             = $false
        runMacroCompileIsolation   = $false
        cargoBuildPackages         = (New-StringSet)
        pythonSuites       = (New-StringSet)
        psParseFiles       = (New-StringSet -IgnoreCase $true)
        smokeSuites        = (New-StringSet)
        runFullSmoke       = $false
        matchedRules       = (New-StringSet)
        unknownFiles       = [System.Collections.Generic.List[string]]::new()
    }

    if ($ForceFull) {
        [void]$state.matchedRules.Add('force-full')
        Enable-FullFallback $state -FullSmoke $true
    } else {
        foreach ($path in $ChangedFiles) {
            Add-FileRoute $state $path
        }
    }

    if ($state.runWorkspaceTest) {
        $state.cargoTestPackages.Clear()
        $state.cargoTestFilters.Clear()
    } else {
        $removeKeys = @()
        foreach ($key in $state.cargoTestFilters.Keys) {
            if ($state.cargoTestPackages.Contains($state.cargoTestFilters[$key].package)) {
                $removeKeys += $key
            }
        }
        foreach ($key in $removeKeys) {
            $state.cargoTestFilters.Remove($key)
        }
    }

    if ($state.clippyWorkspace) {
        $state.cargoClippyPackages.Clear()
    }

    if ($state.pythonSuites.Contains('scripts/test-plugin-source.py')) {
        [void]$state.cargoBuildPackages.Add('rigpanel-cli')
    }

    $sortedFilters = [System.Collections.Generic.List[object]]::new()
    $filterKeys = [string[]](@($state.cargoTestFilters.Keys))
    [Array]::Sort($filterKeys, [System.StringComparer]::Ordinal)
    foreach ($key in $filterKeys) {
        $sortedFilters.Add($state.cargoTestFilters[$key])
    }

    $docsOnly = $false
    if ($ForceFull) {
        $mode = 'full'
    } elseif ($ChangedFiles.Count -eq 0) {
        $mode = 'none'
    } elseif ($state.matchedRules.Count -eq 1 -and $state.matchedRules.Contains('docs')) {
        $mode = 'docs-only'
        $docsOnly = $true
    } elseif ($state.unknownFiles.Count -gt 0 -or $state.runWorkspaceTest) {
        $mode = 'full'
    } else {
        $mode = 'targeted'
    }

    $unknownArr = $state.unknownFiles.ToArray()
    [Array]::Sort($unknownArr, [System.StringComparer]::OrdinalIgnoreCase)

    return [ordered]@{
        mode                     = $mode
        base_ref                 = $BaseRef
        include_working_tree     = $WithWorkingTree
        changed_files            = @($ChangedFiles)
        matched_rules            = @(Get-SortedArray $state.matchedRules)
        unknown_files            = @($unknownArr)
        docs_only                = $docsOnly
        run_diff_check           = [bool]$state.runDiffCheck
        run_notices_check        = [bool]$state.runNoticesCheck
        run_fmt                  = [bool]$state.runFmt
        run_clippy               = [bool]$state.runClippy
        clippy_workspace         = [bool]$state.clippyWorkspace
        cargo_clippy_packages    = @(Get-SortedArray $state.cargoClippyPackages)
        run_workspace_test       = [bool]$state.runWorkspaceTest
        cargo_test_packages      = @(Get-SortedArray $state.cargoTestPackages)
        cargo_test_filters       = @($sortedFilters.ToArray())
        run_scoped_worker             = [bool]$state.runScopedWorker
        run_worker_fixture_build      = ([bool]$state.runScopedWorker -or [bool]$state.runP6cMacroE2e)
        run_transports_optional_features = [bool]$state.runTransportsOptionalFeatures
        run_p6c_macro_e2e             = [bool]$state.runP6cMacroE2e
        run_macro_compile_isolation   = [bool]$state.runMacroCompileIsolation
        cargo_build_packages          = @(Get-SortedArray $state.cargoBuildPackages)
        python_suites            = @(Get-SortedArray $state.pythonSuites)
        ps_parse_files           = @(Get-SortedArray $state.psParseFiles)
        smoke_suites             = @(Get-SortedArray $state.smokeSuites)
        run_full_smoke           = [bool]$state.runFullSmoke
        run_smoke_requested      = [bool]$RunSmoke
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

function Invoke-Step([string]$Label, [scriptblock]$Action) {
    Write-Host "==> $Label"
    & $Action
    if ($LASTEXITCODE -ne 0) {
        throw "Step failed ($LASTEXITCODE): $Label"
    }
}

$useWorkingTree = $false
if (-not ($Files -and $Files.Count -gt 0)) {
    if ($PSBoundParameters.ContainsKey('IncludeWorkingTree')) {
        $useWorkingTree = [bool]$IncludeWorkingTree
    } else {
        $useWorkingTree = $true
    }
}

$changedFiles = @(Get-ChangedFiles -Root $repoRoot -Ref $BaseRef -WithWorkingTree $useWorkingTree -ExplicitFiles $Files)
$plan = Build-Plan -ChangedFiles $changedFiles -WithWorkingTree $useWorkingTree

if ($DryRun) {
    $plan | ConvertTo-Json -Depth 6
    exit 0
}

Write-Host "test-affected mode=$($plan.mode) files=$($plan.changed_files.Count) rules=$($plan.matched_rules -join ',')"
if ($plan.mode -eq 'none') {
    Write-Host 'No changed files detected.'
    exit 0
}

Push-Location $repoRoot
try {
    $python = $null

    if ($plan.run_diff_check) {
        Invoke-Step 'git diff --check' {
            if (-not ($Files -and $Files.Count -gt 0) -and -not [string]::IsNullOrWhiteSpace($BaseRef)) {
                $null = & git rev-parse --verify --quiet "$BaseRef^{commit}" 2>$null
                if ($LASTEXITCODE -eq 0) {
                    $mbOut = @(& git merge-base $BaseRef HEAD 2>$null)
                    if ($LASTEXITCODE -eq 0 -and $mbOut.Count -gt 0) {
                        & git diff --check ($mbOut[0]).Trim() HEAD
                        if ($LASTEXITCODE -ne 0) { return }
                    }
                }
            }
            & git diff --check
            if ($LASTEXITCODE -ne 0) { return }
            & git diff --cached --check
        }
    }

    foreach ($psFile in $plan.ps_parse_files) {
        $fullPath = Join-Path $repoRoot $psFile
        if (Test-Path -LiteralPath $fullPath -PathType Leaf) {
            Write-Host "==> PowerShell parse check: $psFile"
            $tokens = $null
            $errors = $null
            [void][System.Management.Automation.Language.Parser]::ParseFile($fullPath, [ref]$tokens, [ref]$errors)
            if ($errors -and $errors.Count -gt 0) {
                $details = ($errors | ForEach-Object { "$($_.Extent.StartLineNumber):$($_.Extent.StartColumnNumber) $($_.Message)" }) -join '; '
                throw "PowerShell parse errors in ${psFile}: $details"
            }
        }
    }

    if ($plan.run_notices_check) {
        if (-not $python) { $python = Resolve-Python }
        Invoke-Step 'Verify third-party notices' {
            $argsList = @($python.PrefixArgs) + @('scripts/generate-third-party-notices.py', '--check')
            & $python.Executable @argsList
        }
    }

    if ($plan.run_fmt) {
        Invoke-Step 'cargo fmt --all --check' {
            & cargo fmt --all --check
        }
    }

    if ($plan.run_clippy) {
        if ($plan.clippy_workspace) {
            Invoke-Step 'cargo clippy --workspace --all-targets --locked -- -D warnings' {
                & cargo clippy --workspace --all-targets --locked -- -D warnings
            }
        } else {
            foreach ($pkg in $plan.cargo_clippy_packages) {
                Invoke-Step "cargo clippy --locked -p $pkg --all-targets -- -D warnings" {
                    & cargo clippy --locked -p $pkg --all-targets -- -D warnings
                }
            }
        }
        if ($plan.run_transports_optional_features) {
            Invoke-Step 'cargo clippy --locked -p rigpanel-transports --features core-audio,ble-gatt --all-targets -- -D warnings' {
                & cargo clippy --locked -p rigpanel-transports --features core-audio,ble-gatt --all-targets -- -D warnings
            }
        }
    }

    foreach ($pkg in $plan.cargo_build_packages) {
        Invoke-Step "cargo build --locked -p $pkg" {
            & cargo build --locked -p $pkg
        }
    }

    if ($plan.run_worker_fixture_build) {
        Invoke-Step 'cargo build --locked -p rigpanel-worker --features test-fixtures --bin rigpanel-worker-fixture' {
            & cargo build --locked -p rigpanel-worker --features test-fixtures --bin rigpanel-worker-fixture
        }
    }

    if ($plan.run_workspace_test) {
        Invoke-Step 'cargo test --workspace --locked' {
            & cargo test --workspace --locked
        }
    }

    foreach ($pkg in $plan.cargo_test_packages) {
        Invoke-Step "cargo test --locked -p $pkg" {
            & cargo test --locked -p $pkg
        }
    }

    foreach ($flt in $plan.cargo_test_filters) {
        $cmdArgs = @('test', '--locked', '-p', $flt.package)
        if ($flt.bin) { $cmdArgs += @('--bin', $flt.bin) }
        if ($flt.filter) { $cmdArgs += @($flt.filter) }
        Invoke-Step ("cargo " + ($cmdArgs -join ' ')) {
            & cargo @cmdArgs
        }
    }

    if ($plan.run_scoped_worker) {
        Invoke-Step 'cargo test --locked -p rigpanel-platform --features test-fixtures --test scoped_worker' {
            & cargo test --locked -p rigpanel-platform --features test-fixtures --test scoped_worker
        }
    }

    if ($plan.run_transports_optional_features) {
        Invoke-Step 'cargo test --locked -p rigpanel-transports --features core-audio,ble-gatt' {
            & cargo test --locked -p rigpanel-transports --features core-audio,ble-gatt
        }
    }

    if ($plan.run_p6c_macro_e2e) {
        Invoke-Step 'cargo test --locked -p rigpanel-platform --features test-fixtures --test p6c_macro_e2e' {
            & cargo test --locked -p rigpanel-platform --features test-fixtures --test p6c_macro_e2e
        }
    }

    if ($plan.run_macro_compile_isolation -and -not $plan.run_workspace_test -and -not ($plan.cargo_test_packages -contains 'rigpanel-worker')) {
        Invoke-Step 'cargo test --locked -p rigpanel-worker --test macro_compile_isolation' {
            & cargo test --locked -p rigpanel-worker --test macro_compile_isolation
        }
    }

    if ($plan.python_suites.Count -gt 0) {
        if (-not $python) { $python = Resolve-Python }
        foreach ($suite in $plan.python_suites) {
            Invoke-Step "python $suite" {
                $argsList = @($python.PrefixArgs) + @($suite)
                if ($suite -eq 'scripts/test-verify-installer-snapshot.py' -or $suite -eq 'scripts/test-affected-router.py') {
                    $argsList += @('-v')
                }
                & $python.Executable @argsList
            }
        }
    }

    if ($plan.smoke_suites.Count -gt 0) {
        if ($RunSmoke) {
            $smokeScript = Join-Path $PSScriptRoot 'smoke-desktop.ps1'
            if ($plan.run_full_smoke) {
                Invoke-Step 'smoke-desktop.ps1 (full)' {
                    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $smokeScript
                }
            } else {
                $suiteArg = ($plan.smoke_suites -join ',')
                Invoke-Step "smoke-desktop.ps1 -Suite $suiteArg" {
                    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $smokeScript -Suite $suiteArg
                }
            }
        } else {
            Write-Host "Smoke suites suggested (pass -RunSmoke to run): $($plan.smoke_suites -join ',')"
        }
    }

    Write-Host 'test-affected passed.'
} finally {
    Pop-Location
}
