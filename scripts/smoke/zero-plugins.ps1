function Write-ZeroSmokePackage([string]$Path, [string]$Id, [string]$Name, [string]$PidHex) {
    $utf8 = [Text.UTF8Encoding]::new($false)
    $source = @"
--[[rigpanel
schema_version = 3
grant_version = 1
version = "1.0.0"
plugin_id = "$Id"
device = "$Name"
short_name = "$Name"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0xfa62
pid = $PidHex
connection = "usb"

[hid]
interface = 0
usage_page = 0xff01
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1

[[settings]]
id = "status"
label = "状态"
group = "常规"
type = "integer"
min = 0
max = 100
step = 1
access = "read"
readback = "exact"
]]
return { read = function() return 0 end }
"@
    if ($Id -eq 'smoke.third') {
        $source = $source.Replace('vid = 0xfa62', 'vid = 0xfa63')
    }
    [IO.File]::WriteAllText($Path, $source, $utf8)
}


function Test-ZeroPluginsHome([string]$SourcesDir, [string]$PluginsDir, [string]$InitialScanHoldFile) {
    $utf8 = [Text.UTF8Encoding]::new($false)
    $sourceConnectFile = Join-Path $SourcesDir 'connected'
    $refreshFailedFile = Join-Path $SourcesDir 'refresh-failed'
    $connectedCountsFile = Join-Path $SourcesDir 'connected-counts'

    # 1. Initial scan state (#17)
    [void](Wait-SmokeId 'home-scanning-title')
    if ((Wait-SmokeId 'home-scanning-title').Current.Name -cne '正在查找设备与插件…' -or
        (Wait-SmokeId 'home-inventory-status').Current.Name -cne '正在查找设备…') {
        throw 'Initial zero-plugin scan did not surface expected scanning title or inventory status'
    }
    Save-Shot 'zero-initial-scan'
    if ([IO.File]::Exists($InitialScanHoldFile)) { [IO.File]::Delete($InitialScanHoldFile) }
    [RigPanelWindow]::Resize($handle, 1100, 800)

    # 2. Zero-plugin empty guide without matching candidates (#17 + #24)
    Wait-Condition {
        @(Find-SmokeId 'home-empty-title').Count -eq 1 -and
            (Find-SmokeId 'home-browse-plugin-sources').Count -eq 1 -and
            @(Find-SmokeId 'home-catalog-status').Count -eq 0
    } 'Zero-plugin empty guide did not finish loading with Ready snapshot catalog'
    if ((Wait-SmokeId 'home-empty-title').Current.Name -cne '还没有设备插件' -or
        (Wait-SmokeId 'home-empty-description').Current.Name -cne '浏览插件源为设备选装插件，或导入你已有的插件包。') {
        throw 'Zero-plugin empty guide copy did not match specification'
    }
    [void](Wait-SmokeId 'home-browse-plugin-sources' -Enabled)
    [void](Wait-SmokeId 'home-import-plugin' -Enabled)
    if (@(Find-SmokeId 'home-connected-count').Count -ne 0 -or
        @(Find-SmokeId 'device-card-inzone.h6_air').Count -ne 0) {
        throw 'Zero-plugin home showed a connected count or retired bundled device'
    }
    Assert-NoHomeExternalCapsule
    Save-Shot 'zero-empty-no-match'

    # Primary empty CTA opens 插件源, and 本地插件 shows 已导入插件 without 随附插件
    Click-Element (Wait-SmokeId 'home-browse-plugin-sources' -Enabled)
    Assert-SelectedItem 'plugin-sources-tab' ([System.Windows.Automation.ControlType]::TabItem) $true
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    [void](Wait-SmokeId 'plugin-external')
    [void](Wait-Node '已导入插件')
    [void](Wait-Node '还没有已导入的插件')
    Assert-NoBundledPluginUi
    Save-Shot 'zero-plugins-local-empty'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'home-empty-title')

    # Secondary empty CTA opens local import preview safely without importing when cancelled
    $exampleImport = Join-Path $data 'zero-import-sample.rgp.luau'
    Write-ZeroSmokePackage $exampleImport 'smoke.import-sample' '合成导入示例' '0x0010'
    [IO.File]::WriteAllText($importPathFile, $exampleImport, $utf8)
    Click-Element (Wait-SmokeId 'home-import-plugin' -Enabled)
    [void](Wait-SmokeId 'plugin-import-preview')
    Click-Element (Wait-SmokeId 'plugin-import-cancel' -Enabled)
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'home-empty-title')

    # 3. Rejected local package state + navigation (#17)
    $brokenPath = Join-Path $PluginsDir 'broken.rgp.luau'
    [IO.File]::WriteAllText($brokenPath, '-- missing manifest', $utf8)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'home-rejected-plugins-hint')
    [void](Wait-SmokeId 'home-view-rejected-plugins' -Enabled)
    Save-Shot 'zero-rejected-hint'
    Click-Element (Wait-SmokeId 'home-view-rejected-plugins' -Enabled)
    [void](Scroll-ToPluginNode 'plugin-rejection:broken.rgp.luau' -AutomationId)
    Assert-NoBundledPluginUi
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'home-empty-title')
    [IO.File]::Delete($brokenPath)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    Wait-Condition { @(Find-SmokeId 'home-rejected-plugins-hint').Count -eq 0 } 'Rejected hint did not clear'

    # 4. Refresh failure state and retry recovery (#17)
    [IO.File]::WriteAllText($refreshFailedFile, '')
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'home-scan-error-title')
    if ((Wait-SmokeId 'home-inventory-status').Current.Name -cne '设备数量待确认') {
        throw 'Refresh failure did not replace top-bar count with 设备数量待确认'
    }
    [void](Wait-SmokeId 'home-retry-refresh' -Enabled)
    Save-Shot 'zero-refresh-failed'
    [IO.File]::Delete($refreshFailedFile)
    Click-Element (Wait-SmokeId 'home-retry-refresh' -Enabled)
    [void](Wait-SmokeId 'home-empty-title')
    if (@(Find-Node '关闭设备列表提示').Count -gt 0) {
        Click-Node '关闭设备列表提示'
        Wait-NodeGone '关闭设备列表提示'
    }

    # 5. Offline snapshot match -> matching filter -> preview -> import -> separate authorization (#17 + #24)
    [IO.File]::WriteAllText($sourceConnectFile, '')
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'home-empty-match-hint')
    $viewMatching = Wait-SmokeId 'home-view-matching-plugins' -Enabled
    if ($viewMatching.Current.Name -cne '查看匹配插件') {
        throw "Unexpected matching CTA label: $($viewMatching.Current.Name)"
    }
    Save-Shot 'zero-empty-match'
    Click-Element $viewMatching
    Assert-SelectedItem 'plugin-sources-tab' ([System.Windows.Automation.ControlType]::TabItem) $true
    $filterToggle = (Wait-SmokeId 'plugin-local-device-filter').GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState.ToString()
    if ($filterToggle -cne 'On') {
        throw '查看匹配插件 did not pre-enable the matching device filter'
    }
    $snapshotId = 'snapshot:smoke.sources:1.0.0'
    $installedSource = Join-Path $PluginsDir 'smoke.sources.rgp.luau'
    Click-Element (Scroll-ToPluginNode "plugin-candidate-preview:$snapshotId" -AutomationId)
    if (((Wait-SmokeId 'plugin-preview-sha256').Current.Name -replace '\s', '') -cnotmatch '^[a-f0-9]{64}$') {
        throw 'Offline snapshot preview omitted full 64-char SHA-256'
    }
    if ([IO.File]::Exists($installedSource)) {
        throw 'Preview wrote the plugin package before confirmation'
    }
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已导入'
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    if (!(Scroll-ToPluginNode 'plugin-permissions:smoke.sources' -AutomationId).Current.Name.Contains('待授权')) {
        throw 'Importing from offline snapshot granted device operations prematurely'
    }
    Assert-NoBundledPluginUi
    Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.sources' -AutomationId)
    Set-ConsentCheckbox 'direct-consent-read' $true
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    Wait-PluginResult '设备控制权限已更新'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'device-card-smoke.sources')
    if ((Wait-SmokeId 'home-connected-count').Current.Name -cne '已连接 1 台') {
        throw 'Connected count did not update to 已连接 1 台 after importing & connecting smoke.sources'
    }
    Assert-NoHomeExternalCapsule
    Save-Shot 'zero-first-card-authorized'

    # 6. Match banner with existing cards, physical device dedup, breakpoints (1/2/3 cols @ 16 DIP), and all-offline
    if ([IO.File]::Exists($installedSource)) { [IO.File]::Delete($installedSource) }
    $dedupA = Join-Path $PluginsDir 'smoke.dedup-a.rgp.luau'
    $dedupB = Join-Path $PluginsDir 'smoke.dedup-b.rgp.luau'
    $third = Join-Path $PluginsDir 'smoke.third.rgp.luau'
    Write-ZeroSmokePackage $dedupA 'smoke.dedup-a' '物理去重甲' '0x0001'
    Write-ZeroSmokePackage $dedupB 'smoke.dedup-b' '物理去重乙' '0x0001'
    Write-ZeroSmokePackage $third 'smoke.third' '第三设备丙' '0x0002'

    # 6a. Two valid packages match same physical USB (1 unit) + 1 uninstalled matching snapshot candidate -> count 1 + match banner
    [IO.File]::WriteAllText($connectedCountsFile, "smoke.dedup-a=1`nsmoke.dedup-b=1`nsmoke.third=0", $utf8)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'device-card-smoke.dedup-a')
    if ((Wait-SmokeId 'home-connected-count').Current.Name -cne '已连接 1 台') {
        throw 'Physical dedup across two matching packages plus uninstalled candidate did not count 1'
    }
    $bannerRect = (Wait-SmokeId 'home-match-banner-title').Current.BoundingRectangle
    $firstCardRect = (Wait-SmokeId 'device-card-smoke.dedup-a').Current.BoundingRectangle
    if ($bannerRect.Bottom -gt $firstCardRect.Top + 2) {
        throw 'Compact match banner was not placed above the device card grid'
    }
    Assert-NoHomeExternalCapsule
    Save-Shot 'zero-match-banner-dedup-1'
    Click-Element (Wait-SmokeId 'open-plugin-recommendations' -Enabled)
    if ((Wait-SmokeId 'plugin-local-device-filter').GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState.ToString() -cne 'On') {
        throw 'Compact match banner button did not open Sources with matching filter enabled'
    }
    [void](Wait-SmokeId 'back-from-plugin-management' -Enabled)
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'plugin-external')
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'device-card-smoke.dedup-a')

    # 6b. Two physical units of same shared model -> count 2; remove uninstalled match -> banner disappears
    [IO.File]::WriteAllText($connectedCountsFile, "smoke.dedup-a=2`nsmoke.dedup-b=2`nsmoke.third=0", $utf8)
    if ([IO.File]::Exists($sourceConnectFile)) { [IO.File]::Delete($sourceConnectFile) }
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    Wait-Condition {
        $cnt = @(Find-SmokeId 'home-connected-count')
        $cnt.Count -eq 1 -and $cnt[0].Current.Name -ceq '已连接 2 台' -and
            @(Find-SmokeId 'home-match-banner-title').Count -eq 0
    } 'Expected count 2 and no match banner after removing uninstalled connected device'

    # 6c. 3 cards across breakpoints (<640 1 col, 640..1039 2 cols, >=1040 3 cols) with 16 logical px spacing
    [IO.File]::WriteAllText($connectedCountsFile, "smoke.dedup-a=1`nsmoke.dedup-b=1`nsmoke.third=1", $utf8)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'device-card-smoke.dedup-a')
    [void](Wait-SmokeId 'device-card-smoke.dedup-b')
    [void](Wait-SmokeId 'device-card-smoke.third')
    $threeIds = @('smoke.dedup-a', 'smoke.dedup-b', 'smoke.third')

    [void](Set-SharedViewport 520 400)
    Start-Sleep -Milliseconds 180
    $r1Top = Get-CardBoundsSorted @('smoke.dedup-a', 'smoke.dedup-b')
    if ([Math]::Abs($r1Top[1].Left - $r1Top[0].Left) -gt 2) {
        throw '520x400 did not render a single card column'
    }
    Assert-GridGap ($r1Top[1].Top - $r1Top[0].Bottom) '520x400 row 0->1'
    Save-Shot 'zero-grid-520x400'
    [void](Set-SharedViewport 520 760)
    Start-Sleep -Milliseconds 180
    $r1 = Get-CardBoundsSorted $threeIds
    if ([Math]::Abs($r1[1].Left - $r1[0].Left) -gt 2 -or [Math]::Abs($r1[2].Left - $r1[0].Left) -gt 2) {
        throw '520x760 did not render a single card column'
    }
    Assert-GridGap ($r1[1].Top - $r1[0].Bottom) '520x760 row 0->1'
    Assert-GridGap ($r1[2].Top - $r1[1].Bottom) '520x760 row 1->2'

    [void](Set-SharedViewport 960 700)
    Start-Sleep -Milliseconds 180
    $r2 = Get-CardBoundsSorted $threeIds
    if ([Math]::Abs($r2[1].Top - $r2[0].Top) -gt 2 -or $r2[2].Top -le $r2[0].Bottom) {
        throw '960x700 did not render a 2-column grid (2 cards top row, 1 bottom row)'
    }
    Assert-GridGap ($r2[1].Left - $r2[0].Right) '960x700 col gap'
    Assert-GridGap ($r2[2].Top - $r2[0].Bottom) '960x700 row gap'
    Save-Shot 'zero-grid-960x700'

    [void](Set-SharedViewport 1280 700)
    Start-Sleep -Milliseconds 180
    $r3 = Get-CardBoundsSorted $threeIds
    if ([Math]::Abs($r3[1].Top - $r3[0].Top) -gt 2 -or [Math]::Abs($r3[2].Top - $r3[0].Top) -gt 2) {
        throw '1280x700 did not render all 3 cards on one 3-column row'
    }
    Assert-GridGap ($r3[1].Left - $r3[0].Right) '1280x700 col 0->1'
    Assert-GridGap ($r3[2].Left - $r3[1].Right) '1280x700 col 1->2'
    Save-Shot 'zero-grid-1280x700'

    # 6d. All imported plugins offline + refresh recovery
    [void](Set-SharedViewport 960 700)
    [IO.File]::WriteAllText($connectedCountsFile, "smoke.dedup-a=0`nsmoke.dedup-b=0`nsmoke.third=0", $utf8)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'home-all-offline-text')
    if ((Wait-SmokeId 'home-connected-count').Current.Name -cne '已连接 0 台') {
        throw 'All-offline state did not report 已连接 0 台'
    }
    Save-Shot 'zero-all-offline'
    [IO.File]::WriteAllText($connectedCountsFile, "smoke.dedup-a=1`nsmoke.dedup-b=0`nsmoke.third=0", $utf8)
    Click-Element (Wait-SmokeId 'home-offline-refresh' -Enabled)
    Wait-Condition {
        @(Find-SmokeId 'home-all-offline-text').Count -eq 0 -and
            @(Find-SmokeId 'home-connected-count').Count -eq 1 -and
            (Find-SmokeId 'home-connected-count')[0].Current.Name -ceq '已连接 1 台'
    } 'All-offline refresh action did not recover when a device reconnected'

    [RigPanelWindow]::CloseOwnedWindow($script:handle, $script:process.Id)
    Assert-SmokeExit $script:process 'zero-plugins primary exit'

    # 7. Uncached/unavailable and valid empty catalog home states in an isolated -ZeroPlugins -NoSnapshot launch
    $subRunId = [guid]::NewGuid().ToString('N')
    $subData = Join-Path $OutputDir "data-$subRunId"
    $subRunKey = "Software\RigPanel\NativeSmoke\$subRunId"
    $savedProcess = $script:process
    $savedHandle = $script:handle
    $subProcess = $null
    [void][IO.Directory]::CreateDirectory($subData)
    try {
        [IO.File]::WriteAllText((Join-Path $subData $isolationMarker), $subRunId, $utf8)
        $registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($subRunKey)
        try {
            $registry.SetValue('KeepForSmoke', 'unchanged')
        } finally {
            $registry.Dispose()
        }
        $subProcess = Start-Smoke -DataDir $subData -RunIdValue $subRunId -ZeroPlugins -NoSnapshot -AppearanceFile ''
        $script:process = $subProcess
        $script:handle = Wait-VisibleSmokeWindow $subProcess 'zero-plugins no-snapshot catalog sub-launch'
        [void](Wait-Node '我的设备')
        Wait-Condition {
            $status = @(Find-SmokeId 'home-catalog-status')
            $status.Count -eq 1 -and $status[0].Current.Name.Contains('暂时不可用') -and
                @(Find-SmokeId 'home-retry-catalog').Count -eq 1
        } 'Home empty guide did not show unavailable catalog status and retry button'
        Save-Shot 'zero-catalog-unavailable'

        Click-Element (Wait-SmokeId 'home-browse-plugin-sources' -Enabled)
        Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
        Click-Element (Wait-SmokeId 'plugin-source-toggle:official' -Enabled)
        Wait-Condition {
            $toggle = @(Find-SmokeId 'plugin-source-toggle:official')
            $toggle.Count -eq 1 -and $toggle[0].Current.Name -ceq '启用官方源'
        } 'Official source was not disabled before checking home empty-catalog copy'
        Add-SmokeSource 'https://empty.example/index.json'
        Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
        [void](Wait-SmokeId 'plugin-external')
        Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
        Wait-Condition {
            $status = @(Find-SmokeId 'home-catalog-status')
            $status.Count -eq 1 -and $status[0].Current.Name.Contains('暂无可用候选插件') -and
                @(Find-SmokeId 'home-retry-catalog').Count -eq 0
        } 'Home empty guide did not transition to EmptyDirectory catalog state'
        Save-Shot 'zero-catalog-empty'

        [RigPanelWindow]::CloseOwnedWindow($script:handle, $subProcess.Id)
        Assert-SmokeExit $subProcess 'zero-plugins no-snapshot catalog exit'
    } catch {
        if ($script:handle -and [RigPanelWindow]::IsWindow($script:handle)) {
            try { Save-Shot 'failure' } catch { Write-Warning $_ }
        }
        throw
    } finally {
        if ($subProcess -and !$subProcess.HasExited) {
            $ownedHost = Find-TrayHost $subProcess
            if ([RigPanelWindow]::IsOwned($ownedHost, $subProcess.Id)) {
                [RigPanelWindow]::CloseOwnedWindow($ownedHost, $subProcess.Id)
            } else {
                [void]$subProcess.CloseMainWindow()
            }
            if (!$subProcess.WaitForExit(3000)) {
                Stop-Process -Id $subProcess.Id
                $subProcess.WaitForExit()
            }
        }
        $script:handle = $savedHandle
        $script:process = $savedProcess
        [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKey($subRunKey, $false)
        Remove-SmokeDataDirectory $subData $subRunId
    }
    Write-Output "Zero-plugins native smoke verified #17 and #24 home states across breakpoints ($Theme): $OutputDir"
}


