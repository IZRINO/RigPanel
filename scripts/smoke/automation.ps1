function Invoke-ScrollIntoView([string]$Id) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.ElapsedMilliseconds -lt 6000 -and !$process.HasExited) {
        $nodes = @(Find-SmokeId $Id)
        if ($nodes.Count -gt 0) {
            $r = $nodes[0].Current.BoundingRectangle
            if (!$r.IsEmpty -and [RigPanelWindow]::VisibleInContent($handle, [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height)) {
                return $nodes[0]
            }
        }
        [RigPanelWindow]::Scroll($handle, -6)
        Start-Sleep -Milliseconds 100
    }
    throw "Could not scroll '$Id' into visible content"
}

function Test-AutomationSmoke {
    Resize-SmokeWindow 1250 860

    # 1. Profiles & Foreground Linkage
    Click-Element (Wait-SmokeId 'nav-profiles' -Enabled)
    [void](Wait-Node '配置与前景联动')
    [void](Wait-SmokeId 'profiles-debounce-pill')
    [void](Wait-SmokeId 'profiles-non-atomic-badge')
    [void](Wait-SmokeId 'profiles-diag-verified-count')
    [void](Wait-SmokeId 'profiles-diag-skipped-count')
    [void](Wait-SmokeId 'profiles-diag-unverified-count')
    [void](Wait-Node '已验证 1')
    [void](Wait-Node '未执行 1')
    [void](Wait-Node '待核实未恢复 1')
    [void](Wait-Node '前景规则联动中（game.exe）')
    Save-Shot 'automation-profiles-wide'

    # Manual pin beats automatic foreground rules
    Click-Element (Wait-SmokeId 'profiles-pin-toggle' -Enabled)
    [void](Wait-Node '已手动固定：竞技 FPS')
    [void](Wait-SmokeId 'profiles-unpin-banner' -Enabled)
    Save-Shot 'automation-profiles-pinned'
    Click-Element (Wait-SmokeId 'profiles-unpin-banner' -Enabled)
    [void](Wait-Node '前景规则联动中（game.exe）')

    # Forbidden-field JSON import rejection (scroll down to IO card first)
    $importEl = Invoke-ScrollIntoView 'profiles-import-input'
    $importBtn = Invoke-ScrollIntoView 'profiles-import-btn'
    $importBox = $importEl.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $importBox.SetValue('{"schema_version":1,"id":"bad","name":"x","targets":[],"hid_frame":[1,2]}')
    Click-Element $importBtn
    [void](Wait-SmokeId 'profiles-import-error')
    [void](Wait-Node '导入校验未通过')

    # Narrow compact rail layout (< 640px)
    [RigPanelWindow]::Scroll($handle, 40)
    Resize-SmokeWindow 540 700
    Start-Sleep -Milliseconds 180
    Save-Shot 'automation-profiles-narrow'
    Resize-SmokeWindow 1250 860
    Start-Sleep -Milliseconds 180

    # 2. Decoupled Macros & Scripts
    Click-Element (Wait-SmokeId 'nav-macros' -Enabled)
    [void](Wait-Node '宏与脚本')
    [void](Wait-SmokeId 'macros-anti-cheat-notice')
    [void](Wait-Node '主机模拟适用边界说明（无反作弊安全承诺）')
    [void](Wait-Node '板载固件')
    [void](Wait-Node '设备控制')
    [void](Wait-Node '主机模拟')
    [void](Wait-Node '主机模拟 + 设备控制')
    [void](Wait-Node '缺键降级')
    [void](Wait-Node '条件受阻')
    Save-Shot 'automation-macros-wide'

    # Global pause suspends active rules and triggers release_all safety note
    Click-Element (Wait-SmokeId 'macros-global-pause' -Enabled)
    [void](Wait-Node '策略暂停')
    [void](Wait-SmokeId 'macros-release-note-title')
    [void](Wait-Node '输入安全释放')
    Save-Shot 'automation-macros-paused'
    Click-Element (Wait-SmokeId 'macros-global-pause' -Enabled)

    # Reject Windows VK_* trigger input in the editor (scroll down to editor card)
    $flashBtn = Invoke-ScrollIntoView 'macros-flash-onboard'
    Click-Element $flashBtn
    [void](Wait-SmokeId 'macros-flash-notice')
    [void](Wait-Node '板载宏未执行')
    $triggerEl = Invoke-ScrollIntoView 'macros-trigger-input'
    $applyBtn = Invoke-ScrollIntoView 'macros-apply-trigger'
    $triggerBox = $triggerEl.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $triggerBox.SetValue('VK_F9')
    Click-Element $applyBtn
    [void](Wait-SmokeId 'macros-editor-validation')

    # Verify Luau script card below editor
    [void](Invoke-ScrollIntoView 'macros-luau-compile')
    [void](Wait-Node '已编译（1 条规则）')

    # Narrow compact rail layout (< 640px)
    [RigPanelWindow]::Scroll($handle, 40)
    Resize-SmokeWindow 540 700
    Start-Sleep -Milliseconds 180
    Save-Shot 'automation-macros-narrow'

    # Return cleanly to Devices
    Click-Element (Wait-SmokeId 'nav-devices' -Enabled)
    [void](Wait-Node '我的设备')
    Write-Output 'Automation smoke verified Profiles 3-state diagnostics, manual pin precedence, forbidden JSON rejection, foreground linkage rules, Macros all 4 backend badges, Dormant/Blocked/Suspended states, non-anti-cheat disclosure, VK_* rejection, Luau script status, and compact <640px rail.'
}
