function Read-SourceRequests([string]$Path) {
    # The synthetic HTTP transport appends on a background thread. A default
    # ReadAllText/ReadAllLines handle can deny that append on Windows.
    $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
    $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share)
    $reader = [IO.StreamReader]::new($stream)
    try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
}

function Test-PluginSources {
    $sources = Join-Path $data 'plugin-source-smoke'
    $requests = Join-Path $sources 'requests.log'
    $plugins = Join-Path $data 'RigPanel\plugins'
    $package = Join-Path $plugins 'smoke.sources.rgp.luau'
    $device = Join-Path $sources 'connected'
    $slow = Join-Path $sources 'slow-artifact'
    $withdrawn = Join-Path $sources 'withdrawn'
    $mirrorOffline = Join-Path $sources 'mirror-offline'
    $ioBefore = if ([IO.File]::Exists($directIoFile)) { [IO.File]::ReadAllText($directIoFile) } else { '' }
    [RigPanelWindow]::Resize($handle, 1100, 830)
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
    $toggle = Wait-SmokeId 'plugin-source-toggle:official' -Enabled
    if ($toggle.Current.Name -cne '停用官方源') { throw 'Official source was not enabled by default' }
    Wait-Condition {
        $status = @(Find-SmokeId 'plugin-source-status:official')
        $status.Count -eq 1 -and $status[0].Current.Name.Contains('刷新失败')
    } 'Offline traffic did not surface a source error'
    Click-Element $toggle
    Wait-Condition {
        $toggle = @(Find-SmokeId 'plugin-source-toggle:official')
        $toggle.Count -eq 1 -and $toggle[0].Current.Name -ceq '启用官方源'
    } 'Official source did not stop participating after enabling offline mode'
    if (@(Find-SmokeId 'plugin-source-toggle:snapshot').Count -ne 0) {
        throw 'The read-only installation snapshot has an enable toggle'
    }
    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    $snapshot = 'snapshot:smoke.sources:1.0.0'
    $before = Read-SourceRequests $requests
    [IO.File]::WriteAllText($device, '')
    Click-Element (Wait-SmokeId 'plugin-refresh-devices' -Enabled)
    $matchTag = Wait-SmokeId "plugin-candidate-match:$snapshot"
    if ($matchTag.Current.ControlType -ne [System.Windows.Automation.ControlType]::Text -or
        $matchTag.Current.Name -cne '匹配已连接设备') {
        throw "Match status was not rendered as a non-interactive tag: '$($matchTag.Current.Name)'"
    }
    [IO.File]::Delete($device)
    Click-Element (Wait-SmokeId 'plugin-refresh-devices' -Enabled)
    Wait-Condition {
        @(Find-SmokeId "plugin-candidate-match:$snapshot").Count -eq 0
    } 'Removing a synthetic connection did not update the local recommendation'
    if ((Read-SourceRequests $requests) -cne $before) {
        throw 'Local device matching sent a plugin source request'
    }
    $sourceLabel = (Wait-SmokeId "plugin-candidate-source:$snapshot").Current.Name
    if ($sourceLabel -cne '来源：安装包离线快照' -or $sourceLabel.Contains('https://') -or $sourceLabel.Contains('index.json')) {
        throw "Candidate source label was not readable without exposing a raw URL: '$sourceLabel'"
    }
    if ((Wait-SmokeId "plugin-candidate-compat:$snapshot").Current.Name -cne '兼容当前版本' -or
        (Wait-SmokeId "plugin-candidate-signature:$snapshot").Current.Name -cne '官方已验签' -or
        (Wait-SmokeId "plugin-candidate-hardware:$snapshot").Current.Name -cne '实物已验（来源声明）' -or
        (Wait-SmokeId "plugin-candidate-permission:$snapshot").Current.Name -cne '本机权限：导入后单独授权') {
        throw 'Snapshot candidate did not present distinct compatibility, signature, hardware, and permission states'
    }
    $hash = Copy-AndVerifyAbbreviatedSha256 "plugin-candidate-sha256:$snapshot" "plugin-candidate-copy:$snapshot"
    Save-Shot 'plugin-sources-snapshot'
    $snapshotDark = [RigPanelWindow]::ReadCanvasPixel($handle, (Join-Path $OutputDir 'plugin-sources-snapshot.png')).GetBrightness() -lt 0.5
    $primaryRgb = if ($snapshotDark) { @(212, 243, 59) } else { @(197, 60, 14) }
    Assert-ButtonColor (Wait-SmokeId "plugin-candidate-preview:$snapshot" -Enabled) 'plugin-sources-snapshot' $primaryRgb 'primary candidate CTA'
    [RigPanelWindow]::Resize($handle, 540, 700)
    [void](Wait-SmokeId "plugin-candidate-preview:$snapshot" -Enabled)
    Save-Shot 'plugin-sources-snapshot-narrow'
    [RigPanelWindow]::Resize($handle, 1100, 830)
    $copyBtn = Scroll-ToPluginNode "plugin-candidate-copy:$snapshot" -AutomationId
    $copyBtn.SetFocus()
    Wait-FocusedId "plugin-candidate-copy:$snapshot"
    [RigPanelWindow]::Key($handle, 0x09)
    Wait-FocusedId "plugin-candidate-evidence:$snapshot"
    $evidenceLink = Wait-SmokeId "plugin-candidate-evidence:$snapshot" -Enabled
    if ($evidenceLink.Current.ControlType -ne [System.Windows.Automation.ControlType]::Hyperlink) {
        throw 'Hardware evidence action was not exposed as a native Link'
    }
    if ([IO.File]::Exists($openUrlFile)) { [IO.File]::Delete($openUrlFile) }
    [RigPanelWindow]::Key($handle, 0x0d)
    Wait-Condition {
        (Read-ProbeFile $openUrlFile) -ceq 'https://github.com/IZRINO/RigPanel/blob/main/docs/pureaural-development.md'
    } 'Enter on the focused evidence link did not open its record URL'
    Click-Element (Wait-SmokeId "plugin-candidate-preview:$snapshot" -Enabled)
    if (((Wait-SmokeId 'plugin-preview-sha256').Current.Name -replace '\s', '') -cne $hash -or
        !(Wait-SmokeId 'plugin-preview-source').Current.Name.Contains('离线快照')) {
        throw 'Offline preview did not match the selected source and complete 64-char fingerprint'
    }
    [RigPanelWindow]::Resize($handle, 540, 620)
    Save-Shot 'plugin-sources-offline-preview-narrow'
    [RigPanelWindow]::Resize($handle, 1100, 830)
    Click-Element (Wait-SmokeId 'plugin-import-cancel' -Enabled)
    if ([IO.File]::Exists($package)) { throw 'Cancelling the offline preview published a package' }
    Click-Element (Wait-SmokeId "plugin-candidate-preview:$snapshot" -Enabled)
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已导入'
    $original = (Get-FileHash -LiteralPath $package).Hash
    if ((Read-SourceRequests $requests) -cne $before) { throw 'Offline install consulted a network source' }
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    [void](Wait-SmokeId 'plugin-external')
    Assert-SmokeInstalledSource '安装包离线快照'
    [RigPanelWindow]::Resize($handle, 540, 620)
    Move-LocalPluginListToStart
    Assert-SmokeInstalledSource '安装包离线快照'
    Save-Shot 'plugin-sources-installed-narrow'
    [RigPanelWindow]::Resize($handle, 1100, 830)
    Move-LocalPluginListToStart
    if (!(Scroll-ToPluginNode 'plugin-permissions:smoke.sources' -AutomationId).Current.Name.Contains('待授权')) {
        throw 'Offline installation granted operations'
    }
    Grant-SmokeSourceRead
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
    Add-SmokeSource 'https://community.example/index.json?scope=public'
    Add-SmokeSource 'https://mirror.example/index.json' -Official
    Wait-Condition {
        $status = @(Find-SmokeId 'plugin-source-status:3')
        $status.Count -eq 1 -and $status[0].Current.Name.Contains('已验签')
    } 'Official mirror was not refreshed and verified'
    $beforeRefresh = Read-SourceRequests $requests
    $refresh = Scroll-ToPluginNode 'plugin-source-refresh:3' -AutomationId
    $bounds = $refresh.Current.BoundingRectangle
    Invoke-NodeKey (Wait-SmokeId 'plugin-source-refresh:3' -Enabled) 0x20
    Wait-Condition {
        (Read-SourceRequests $requests).Length -gt $beforeRefresh.Length
    } "Manual source refresh did not send a request (button $bounds, previous journal length $($beforeRefresh.Length))"
    if ((Wait-SmokeId 'plugin-source-address:2').Current.Name.Contains('scope=public')) {
        throw 'Source presentation exposed static query parameters'
    }
    Save-Shot 'plugin-sources-settings'
    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    $official = '3:smoke.sources:2.0.0'
    $community = '2:smoke.sources:1.0.0'
    [void](Wait-SmokeId "plugin-candidate-update:$official")
    [void](Scroll-ToPluginNode "plugin-candidate-conflict:$snapshot" -AutomationId)
    $officialSource = (Scroll-ToPluginNode "plugin-candidate-source:$official" -AutomationId).Current.Name
    $communitySource = (Scroll-ToPluginNode "plugin-candidate-source:$community" -AutomationId).Current.Name
    if ($officialSource -cne '来源：官方镜像 · mirror.example' -or
        $communitySource -cne '来源：第三方源 · community.example' -or
        $officialSource.Contains('https://') -or $officialSource.Contains('index.json') -or
        $communitySource.Contains('https://') -or $communitySource.Contains('index.json')) {
        throw "Candidate source labels leaked raw URLs or did not format host: '$officialSource' / '$communitySource'"
    }
    if ((Scroll-ToPluginNode "plugin-candidate-signature:$official" -AutomationId).Current.Name -cne '官方已验签' -or
        (Scroll-ToPluginNode "plugin-candidate-hardware:$official" -AutomationId).Current.Name -cne '离线检查通过' -or
        (Scroll-ToPluginNode "plugin-candidate-signature:$community" -AutomationId).Current.Name -cne '第三方未验签' -or
        (Scroll-ToPluginNode "plugin-candidate-hardware:$community" -AutomationId).Current.Name -cne '无实物记录（来源声明）' -or
        (Scroll-ToPluginNode "plugin-candidate-compat:3:smoke.sources:3.0.0" -AutomationId).Current.Name -cne '需 RigPanel 99.0.0+') {
        throw 'Candidate badges did not reflect mirror, third-party, or incompatible entry states'
    }
    if (@(Find-SmokeId "plugin-candidate-update:$community").Count) {
        throw 'A different distribution source was treated as an update'
    }
    $incompatible = Scroll-ToPluginNode 'plugin-candidate-preview:3:smoke.sources:3.0.0' -AutomationId
    if ($incompatible.Current.IsEnabled) { throw 'An incompatible package could be downloaded' }
    if (!(Scroll-ToPluginNode 'plugin-candidate-unavailable:3:smoke.sources:3.0.0' -AutomationId).Current.Name.Contains('99.0.0')) {
        throw 'An incompatible candidate did not explain the exact required app version'
    }
    [RigPanelWindow]::Scroll($handle, 20)
    Start-Sleep -Milliseconds 180
    $beforeDownload = Read-SourceRequests $requests
    [IO.File]::WriteAllText($slow, '')
    Click-Element (Scroll-ToPluginNode "plugin-candidate-preview:$official" -AutomationId)
    Wait-Condition {
        (Read-SourceRequests $requests).Length -gt $beforeDownload.Length
    } 'Cancellation test did not start a download'
    Click-Element (Wait-SmokeId 'plugin-source-download-cancel' -Enabled)
    Wait-Condition {
        $status = @(Find-SmokeId 'plugin-source-download-status')
        $previewButton = @(Find-SmokeId "plugin-candidate-preview:$official")
        $status.Count -eq 1 -and $status[0].Current.Name.Contains('正在结束') -and
            $previewButton.Count -eq 1 -and !$previewButton[0].Current.IsEnabled
    } 'Cancelled work did not retain the download slot until cleanup'
    [IO.File]::Delete($slow)
    Start-Sleep -Milliseconds 900
    if (@(Find-SmokeId 'plugin-import-preview').Count -or (Get-FileHash -LiteralPath $package).Hash -cne $original) {
        throw 'A cancelled network download changed the installed plugin or displayed a late preview'
    }
    Click-Element (Wait-SmokeId "plugin-candidate-preview:$official" -Enabled)
    [void](Wait-SmokeId 'plugin-replacement-warning')
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已替换'
    if ((Get-FileHash -LiteralPath $package).Hash -ceq $original) { throw 'Confirmed mirror update did not replace bytes' }
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    Assert-SmokeInstalledSource '官方镜像'
    if (!(Scroll-ToPluginNode 'plugin-permissions:smoke.sources' -AutomationId).Current.Name.Contains('待授权')) {
        throw 'A mirror replacement inherited an old grant'
    }
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    Click-Element (Wait-SmokeId "plugin-candidate-preview:$official" -Enabled)
    [void](Wait-SmokeId 'plugin-already-imported')
    [IO.File]::WriteAllText($withdrawn, '')
    Wait-PluginResult '所选插件包已不可用'
    if (@(Find-SmokeId 'plugin-import-confirm').Count) { throw 'Withdrawn official content left a confirm button' }
    Click-Element (Scroll-ToPluginNode "plugin-candidate-preview:$snapshot" -AutomationId)
    [void](Wait-SmokeId 'plugin-replacement-warning')
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已替换'
    if ((Get-FileHash -LiteralPath $package).Hash -cne $original) { throw 'Explicit offline rollback did not restore the selected bytes' }
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    Assert-SmokeInstalledSource '安装包离线快照'
    if (!(Scroll-ToPluginNode 'plugin-permissions:smoke.sources' -AutomationId).Current.Name.Contains('待授权')) {
        throw 'An explicit rollback resurrected the old grant'
    }
    Grant-SmokeSourceRead
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    if ((Scroll-ToPluginNode "plugin-candidate-permission:$snapshot" -AutomationId).Current.Name -cne '本机权限：已安装 · 已授权') {
        throw 'Candidate permission badge did not reflect the active read grant'
    }

    [RigPanelWindow]::Scroll($handle, 30)
    Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-source-edit:2' -Enabled)
    Set-SmokeSourceUrl 'https://community.example/a-new-index.json'
    Click-Element (Wait-SmokeId 'plugin-source-form-save' -Enabled)
    Wait-PluginResult '插件源已保存'
    Wait-Condition {
        $url = @(Find-SmokeId 'plugin-source-address:2')
        $url.Count -eq 1 -and $url[0].Current.Name.EndsWith('/a-new-index.json')
    } 'Source did not change URL'
    Click-Element (Wait-SmokeId 'plugin-source-remove:2' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-source-remove-confirm' -Enabled)
    Wait-PluginResult '插件源已移除'
    Wait-Condition { @(Find-SmokeId 'plugin-source-name:2').Count -eq 0 } 'Source was not removed'

    # Exercise catalog filter empty state, signature verification failure banner, and offline-with-cache banner.
    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-local-device-filter' -Enabled)
    Wait-Condition {
        $e = @(Find-SmokeId 'plugin-candidates-empty')
        $e.Count -eq 1 -and $e[0].Current.Name -ceq '当前目录没有匹配已连接设备的插件'
    } 'Connected-device filter did not show the no-matches empty state'
    Click-Element (Wait-SmokeId 'plugin-catalog-show-all' -Enabled)
    Wait-Condition { @(Find-SmokeId 'plugin-candidates-empty').Count -eq 0 } 'Show-all action did not restore candidates'

    Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
    Add-SmokeSource 'https://bad-signature.example/index.json' -Official
    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    Wait-Condition {
        $title = @(Find-SmokeId 'plugin-catalog-status-title')
        $title.Count -eq 1 -and $title[0].Current.Name -ceq '插件源签名校验失败'
    } 'Tampered official mirror did not trigger signature-failure banner'
    [void](Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled)
    [void](Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
    Save-Shot 'plugin-sources-signature-fail'
    Click-Element (Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
    Click-Element (Scroll-ToPluginNode 'plugin-source-remove:4' -AutomationId)
    Wait-FocusedId 'plugin-source-remove-cancel'
    Click-Element (Wait-SmokeId 'plugin-source-remove-confirm' -Enabled)
    Wait-PluginResult '插件源已移除'
    Wait-Condition { @(Find-SmokeId 'plugin-source-name:4').Count -eq 0 } 'Bad-signature source was not removed'

    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    [IO.File]::WriteAllText($mirrorOffline, '')
    Click-Element (Wait-SmokeId 'plugin-refresh-sources' -Enabled)
    Wait-Condition {
        $title = @(Find-SmokeId 'plugin-catalog-status-title')
        $title.Count -eq 1 -and $title[0].Current.Name -ceq '部分插件源刷新失败，正在显示可用目录'
    } 'Network error with usable cache did not surface the offline-with-cache banner'
    if ((Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled).Current.Name -cne '重试刷新') {
        throw 'Offline-with-cache banner omitted retry refresh action'
    }
    [void](Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
    Save-Shot 'plugin-sources-offline-cache'

    if ((Get-FileHash -LiteralPath $package).Hash -cne $original) { throw 'Source changes touched installed bytes' }
    $ioAfter = if ([IO.File]::Exists($directIoFile)) { [IO.File]::ReadAllText($directIoFile) } else { '' }
    if ($ioAfter -cne $ioBefore) { throw 'Source workflows opened a synthetic device' }
    Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
    Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
    [void](Wait-Node '我的设备')
    Write-Output 'Plugin Sources verified local-only device matching, official mirror, cross-source conflict, incompatible entries, offline import, cancellation, update, rollback, catalog states and separate authorization.'
}

function Grant-SmokeSourceRead {
    Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.sources' -AutomationId)
    Invoke-NodeKey (Wait-SmokeId 'direct-consent-read' -Enabled) 0x20
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    Wait-PluginResult '设备控制权限已更新'
    [void](Scroll-ToPluginNode 'plugin-direct-granted:smoke.sources' -AutomationId)
}

function Move-LocalPluginListToStart {
    Wait-Condition {
        $headings = @(Find-SmokeId 'plugin-external')
        foreach ($heading in $headings) {
            $bounds = $heading.Current.BoundingRectangle
            if ([RigPanelWindow]::VisibleInContent(
                $handle, [int]$bounds.X, [int]$bounds.Y, [int]$bounds.Width, [int]$bounds.Height)) {
                return $true
            }
        }
        # A resize can change the scroll offset before the first wheel event.
        [RigPanelWindow]::Scroll($handle, 30)
        return $false
    } 'Could not scroll back to the local plugin list heading'
}

function Assert-SmokeInstalledSource([string]$Expected) {
    $label = Scroll-ToPluginNode 'plugin-installed-source:smoke.sources' -AutomationId
    if ($label.Current.Name -cne "分发来源：$Expected") {
        throw "Installed source did not match '$Expected'"
    }
}

function Test-PluginSourceRestart {
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    Assert-SmokeInstalledSource '安装包离线快照'
    if (!(Scroll-ToPluginNode 'plugin-direct-granted:smoke.sources' -AutomationId).Current.Name.Contains('读取')) {
        throw 'Restart did not preserve the independent read grant'
    }
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    Wait-Condition {
        $title = @(Find-SmokeId 'plugin-catalog-status-title')
        $title.Count -eq 1 -and $title[0].Current.Name -ceq '插件目录缓存已过期'
    } 'Restart with recent failed mirror did not show the stale catalog banner'
    if ((Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled).Current.Name -cne '立即刷新') {
        throw 'Stale catalog banner did not show 立即刷新 action'
    }
    Save-Shot 'plugin-sources-stale'
    $mirrorOffline = Join-Path $data 'plugin-source-smoke\mirror-offline'
    if ([IO.File]::Exists($mirrorOffline)) { [IO.File]::Delete($mirrorOffline) }
    Click-Element (Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled)
    Wait-Condition { @(Find-SmokeId 'plugin-catalog-status').Count -eq 0 } 'Stale banner did not clear after refreshing restored mirror'

    Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
    if ((Wait-SmokeId 'plugin-source-toggle:official' -Enabled).Current.Name -cne '启用官方源') {
        throw 'Restart enabled a disabled official source'
    }
    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-candidate-preview:snapshot:smoke.sources:1.0.0' -Enabled)
    [void](Wait-SmokeId 'plugin-already-imported')
    if (@(Find-SmokeId 'plugin-import-confirm').Count) {
        throw 'Restart offered to replace identical snapshot bytes'
    }
    Click-Element (Wait-SmokeId 'plugin-import-cancel' -Enabled)
    Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
    Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
    [void](Wait-Node '我的设备')
    Write-Output 'Plugin Sources restart preserved disabled network settings, stale-cache recovery, package identity and separate local consent.'
}

function Test-PluginSourcesNoSnapshotStates {
    $utf8 = [Text.UTF8Encoding]::new($false)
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
        $script:handle = Wait-VisibleSmokeWindow $subProcess 'sources no-snapshot states sub-launch'
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
        Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
        Wait-Condition {
            $title = @(Find-SmokeId 'plugin-catalog-status-title')
            $title.Count -eq 1 -and $title[0].Current.Name -ceq '无法获取插件目录，且没有可用缓存'
        } 'Offline without snapshot did not enter OfflineNoCache state'
        if ((Wait-SmokeId 'plugin-candidates-empty').Current.Name -cne '当前无可用缓存或离线快照') {
            throw 'OfflineNoCache state did not show empty message'
        }
        [void](Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled)
        [void](Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
        [void](Wait-SmokeId 'plugin-catalog-import-local' -Enabled)
        Save-Shot 'plugin-sources-no-cache'

        Click-Element (Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
        Click-Element (Wait-SmokeId 'plugin-source-toggle:official' -Enabled)
        Wait-Condition {
            $toggle = @(Find-SmokeId 'plugin-source-toggle:official')
            $toggle.Count -eq 1 -and $toggle[0].Current.Name -ceq '启用官方源'
        } 'Official source was not disabled before testing empty catalog'
        Add-SmokeSource 'https://empty.example/index.json'
        Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
        Wait-Condition {
            @(Find-SmokeId 'plugin-catalog-status').Count -eq 0 -and
                @(Find-SmokeId 'plugin-candidates-empty').Count -eq 1 -and
                (Find-SmokeId 'plugin-candidates-empty')[0].Current.Name -ceq '当前没有可浏览的插件目录'
        } 'Valid empty source index did not render EmptyCatalog state'
        [void](Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled)
        [void](Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
        [void](Wait-SmokeId 'plugin-catalog-import-local' -Enabled)
        Save-Shot 'plugin-sources-empty'

        [RigPanelWindow]::CloseOwnedWindow($script:handle, $subProcess.Id)
        Assert-SmokeExit $subProcess 'sources no-snapshot states sub-launch exit'
        Write-Output 'Plugin Sources verified offline-no-cache and empty-catalog directory states.'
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
}

function Set-SmokeSourceUrl([string]$Url) {
    $field = Wait-SmokeId 'plugin-source-url' -Enabled
    $value = $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue($Url)
    Wait-Condition { $value.Current.Value -ceq $Url } 'Source URL input did not accept the requested address'
}

function Add-SmokeSource([string]$Url, [switch]$Official) {
    Click-Element (Wait-SmokeId 'plugin-source-add' -Enabled)
    Set-SmokeSourceUrl $Url
    if ($Official) { Click-Element (Wait-SmokeId 'plugin-source-official-mirror' -Enabled) }
    Click-Element (Wait-SmokeId 'plugin-source-form-save' -Enabled)
    Wait-PluginResult '插件源已保存'
}


