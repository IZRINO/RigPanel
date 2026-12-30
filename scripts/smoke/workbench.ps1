function New-NoImageMousePackage([string]$Directory) {
    $package = @'
--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "smoke.no-image-mouse"
device = "无图回退鼠标示例"
short_name = "无图鼠标"
category = "mouse"
power_source = "wired_only"

[[matches]]
vid = 0x373B
pid = 0x1999
connection = "usb"

[[hid_collections]]
alias = "control"
role = "control"
interface = 0
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[input_surface]
views = []
triggers = [
    { input = "mouse_left", label = "左键", remappable = true, source = "standard_hid" },
    { input = "mouse_right", label = "右键", remappable = true, source = "standard_hid" },
]

[[capabilities]]
id = "mouse.motion_sync"
type = "bool"
access = ["read", "onboard"]
readback = "exact"

[[capabilities]]
id = "mouse.remap"
type = "trigger_binding"
selector = "trigger"
access = ["read", "onboard"]
readback = "exact"
]]
return {
    read = function() rigpanel.err("unsupported_capability") end,
    encode = function() rigpanel.err("unsupported_capability") end,
}
'@
    [IO.File]::WriteAllText((Join-Path $Directory 'no-image-mouse.rgp.luau'), $package, [Text.UTF8Encoding]::new($false))
}

function Grant-WorkbenchReadAndOnboard {
    Start-Sleep -Milliseconds 250
    if (@(Find-SmokeId 'direct-consent-title').Count -eq 0) {
        Wait-Condition {
            @(Find-SmokeId 'direct-consent-title').Count -gt 0 -or
                @(Find-SmokeId 'settings-direct').Count -gt 0
        } 'Neither consent dialog nor settings-direct appeared'
    }
    if (@(Find-SmokeId 'direct-consent-title').Count -eq 0) {
        Click-Element (Wait-SmokeId 'settings-direct' -Enabled)
        [void](Wait-SmokeId 'direct-consent-title')
    }
    Set-ConsentCheckbox 'direct-consent-read' $true
    if (@(Find-SmokeId 'direct-consent-onboard').Count -gt 0) {
        Set-ConsentCheckbox 'direct-consent-onboard' $true
    }
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Workbench consent dialog did not close'
    [void](Wait-Node '设备控制权限已更新')
    Click-Node '重新读取设备设置'
}

function Test-WorkbenchSmoke {
    $plugins = Join-Path $data 'RigPanel\plugins'
    [void][IO.Directory]::CreateDirectory($plugins)
    Copy-Item -LiteralPath (Join-Path $root 'plugins\examples\atk-f1-extreme-demo.rgp') -Destination (Join-Path $plugins 'atk-f1-extreme-demo.rgp') -Force
    Copy-Item -LiteralPath (Join-Path $root 'plugins\examples\asus-tx75-analog-demo.rgp') -Destination (Join-Path $plugins 'asus-tx75-analog-demo.rgp') -Force
    New-NoImageMousePackage $plugins

    Resize-SmokeWindow 1250 860
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)

    # 1. ATK F1 Extreme Demo (dual-view 2D hotspots + DPI matrix + remap + onboard macro)
    Click-Element (Scroll-ToPluginNode '打开 ATK F1 EXTREME 2.0 的设置')
    Grant-WorkbenchReadAndOnboard
    [void](Wait-SmokeId 'wb-domain-tabs')
    if (@(Find-SmokeId 'wb-tab-keyboard').Count -ne 0 -or
        @(Find-SmokeId 'wb-tab-audio').Count -ne 0 -or
        @(Find-SmokeId 'wb-tab-lighting').Count -ne 0) {
        throw 'ATK mouse workbench exposed undeclared domain tabs'
    }
    [void](Wait-SmokeId 'wb-surface-stage')
    [void](Wait-SmokeId 'wb-trigger-item:mouse_back')
    # Selecting side-view trigger via accessible list switches view to side automatically.
    Click-Element (Wait-SmokeId 'wb-trigger-item:mouse_back' -Enabled)
    [void](Wait-Node '当前选中：后退 (mouse_back)')
    Save-Shot 'workbench-atk-overview-wide'

    # Mouse domain: load all 8 stages, nudge, split axes, commit & verify status bar.
    Click-Element (Wait-SmokeId 'wb-tab-mouse' -Enabled)
    [void](Wait-SmokeId 'wb-dpi-matrix-card')
    Click-Element (Wait-SmokeId 'wb-dpi-load-all' -Enabled)
    [void](Wait-SmokeId 'wb-dpi-stage-card:7')
    [void](Wait-Node '当前 DPI 2')
    [void](Wait-Node '激活')
    [void](Wait-SmokeId 'wb-dpi-del:1')
    Save-Shot 'workbench-atk-dpi-wide'
    Resize-SmokeWindow 540 700
    Start-Sleep -Milliseconds 180
    Save-Shot 'workbench-atk-dpi-narrow'
    Resize-SmokeWindow 1250 860
    Start-Sleep -Milliseconds 180
    Click-Element (Wait-SmokeId 'wb-dpi-inc:1:x' -Enabled)
    Click-Element (Wait-SmokeId 'wb-dpi-apply:1' -Enabled)
    Wait-Condition {
        @(Find-SmokeId 'wb-selector-status').Count -eq 1 -and
            (Wait-SmokeId 'wb-selector-status').Current.Name.Contains('已写入并读回确认')
    } 'DPI stage commit did not show read-after-write confirmation'

    # Macro domain: normalized readback badge and slot load.
    Click-Element (Wait-SmokeId 'wb-tab-macro' -Enabled)
    [void](Wait-SmokeId 'wb-macro-domain')
    [void](Wait-Node '规范化读回核验')
    Click-Element (Wait-SmokeId 'wb-macro-load' -Enabled)
    [void](Wait-SmokeId 'wb-macro-rm:0')
    Save-Shot 'workbench-atk-macro'
    Click-Element (Wait-SmokeId 'settings-back' -Enabled)
    [void](Wait-Node '我的设备')

    # 2. ASUS TX75 Analog Demo (no macro tab, magnetic travel ruler + RT + encoder trigger)
    Click-Element (Scroll-ToPluginNode '打开 ASUS TX75 Analog Gaming Keyboard 的设置')
    Grant-WorkbenchReadAndOnboard
    [void](Wait-SmokeId 'wb-domain-tabs')
    if (@(Find-SmokeId 'wb-tab-macro').Count -ne 0 -or
        @(Find-SmokeId 'wb-tab-mouse').Count -ne 0 -or
        @(Find-SmokeId 'wb-tab-audio').Count -ne 0) {
        throw 'ASUS TX75 workbench exposed undeclared domain tabs'
    }
    Click-Element (Wait-SmokeId 'wb-trigger-item:encoder_press:0' -Enabled)
    [void](Wait-Node '当前选中：Knob Press (encoder_press:0)')
    Save-Shot 'workbench-asus-overview'
    Click-Element (Wait-SmokeId 'wb-tab-keyboard' -Enabled)
    [void](Wait-SmokeId 'wb-kb-travel-card')
    Click-Element (Wait-SmokeId 'wb-rt-load' -Enabled)
    Save-Shot 'workbench-asus-keyboard'
    Click-Element (Wait-SmokeId 'settings-back' -Enabled)
    [void](Wait-Node '我的设备')

    # 3. No-image line-art fallback
    Click-Element (Scroll-ToPluginNode '打开 无图回退鼠标示例 的设置')
    Grant-WorkbenchReadAndOnboard
    [void](Wait-Node '无预览图，已回退为设备线稿')
    [void](Wait-SmokeId 'wb-trigger-item:mouse_left')
    Save-Shot 'workbench-no-image-fallback'
    Click-Element (Wait-SmokeId 'settings-back' -Enabled)
    [void](Wait-Node '我的设备')

    Write-Output 'Workbench smoke verified ATK dual-view 2D hotspots, 8-stage DPI matrix, normalized onboard macro, ASUS TX75 magnetic keyboard + RT, and no-image line-art fallback.'
}
