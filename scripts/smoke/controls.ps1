function Assert-PresetGroup([string[]]$Names, [string[]]$OtherNames, [bool]$Enabled) {
    $button = [System.Windows.Automation.ControlType]::Button
    foreach ($name in $Names) {
        if ((Wait-Node $name $button).Current.IsEnabled -ne $Enabled) {
            throw "Preset '$name' had the wrong authorization state"
        }
    }
    foreach ($name in $OtherNames) {
        if (@(Find-Node $name $button).Count -ne 0) {
            throw "Preset '$name' is still shown in the wrong group"
        }
    }
}

function Invoke-PromptButton([string]$Name, [string]$Screenshot, [string[]]$ExpectedText) {
    $item = Wait-Node $Name
    $button = [IntPtr]$item.Current.NativeWindowHandle
    $window = [RigPanelWindow]::GetAncestor($button, 2)
    if ($window -eq [IntPtr]::Zero -or $window -eq $handle -or $item.Current.ProcessId -ne $process.Id) {
        throw 'Confirmation button does not belong to the smoke prompt'
    }
    if ($ExpectedText) {
        $dialog = [System.Windows.Automation.AutomationElement]::FromHandle($window)
        $text = ($dialog.FindAll(
            [System.Windows.Automation.TreeScope]::Descendants,
            [System.Windows.Automation.Condition]::TrueCondition) |
            Where-Object { !$_.Current.IsOffscreen -and !$_.Current.BoundingRectangle.IsEmpty } |
            ForEach-Object { $_.Current.Name }) -join "`n"
        $text = $text.Replace("`r`n", "`n")
        foreach ($expected in $ExpectedText) {
            if (!$text.Contains($expected)) { throw "Consent prompt did not display '$expected'" }
        }
    }
    if ($Screenshot) {
        Save-Shot $Screenshot $window
    }
    $invoke = $null
    if ($item.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$invoke)) {
        $invoke.Invoke()
    } else {
        $r = $item.Current.BoundingRectangle
        [RigPanelWindow]::Click($button, [int]($r.X + $r.Width/2), [int]($r.Y + $r.Height/2))
    }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ([RigPanelWindow]::IsWindow($window) -and $timer.ElapsedMilliseconds -lt 5000) {
        Start-Sleep -Milliseconds 50
    }
    if ([RigPanelWindow]::IsWindow($window)) { throw "Prompt did not close after clicking '$Name'" }
}


function New-SmokeCustomPackage([string]$Directory, [switch]$Mixed) {
    $package = @'
--[[rigpanel
schema_version = 3
grant_version = 1
version = "0.1.0"
plugin_id = "smoke.custom-read"
device = "合成只读设置设备"
short_name = "合成只读设置设备"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0xf102
pid = 0xaa78
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0xff01
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1

[[settings]]
id = "preset_index"
label = "设备回报的预设编号"
group = "设备信息"
type = "integer"
min = 0
max = 255
step = 1
access = "read"
readback = "exact"
]]
local function req2(cmd)
    local b = buffer.create(2)
    buffer.writeu8(b, 0, 1)
    buffer.writeu8(b, 1, cmd)
    return b
end
return {
    read = function(hid, key)
        assert(key == "setting.preset_index")
        local reply = hid.query(req2(0x01), function(c)
            return buffer.len(c) >= 3 and buffer.readu8(c, 1) == 0x01
        end)
        return buffer.readu8(reply, 2)
    end,
}
'@
    $file = 'custom-read.rgp.luau'
    if ($Mixed) {
        $file = 'custom-mixed.rgp.luau'
        $package = $package.Replace('smoke.custom-read', 'smoke.custom-mixed').
            Replace('合成只读设置设备', '合成混合设置设备').
            Replace('pid = 0xaa78', 'pid = 0xaa79')
        $package = $package.Substring(0, $package.IndexOf('[[settings]]')).Replace('[match]', @'
capabilities = [{ id = "audio.device.volume", type = "integer", unit = "percent", min = 0, max = 100, step = 1, access = "read", readback = "exact" }]

[match]
'@) + @'
[[settings]]
id = "standby"
label = "待机开关"
group = "播放选项"
type = "bool"
access = "adjust"
readback = "exact"

[[settings]]
id = "mode"
label = "滤波档位"
group = "滤波选项"
type = "choice"
values = [{ id = "normal", label = "标准模式" }, { id = "studio", label = "录音模式" }, { id = "night", label = "夜间模式" }]
access = "onboard"
readback = "exact"

[[settings]]
id = "offset"
label = "精确偏移量"
group = "播放选项"
type = "integer"
min = -2147483648
max = 2147483647
step = 3
access = "adjust"
readback = "exact"

[[settings]]
id = "unavailable"
label = "不可读开关"
group = "滤波选项"
type = "bool"
access = "adjust"
readback = "exact"
]]
local function req2(cmd)
    local b = buffer.create(2)
    buffer.writeu8(b, 0, 1)
    buffer.writeu8(b, 1, cmd)
    return b
end
local function frame3(cmd, v)
    local b = buffer.create(3)
    buffer.writeu8(b, 0, 1)
    buffer.writeu8(b, 1, cmd)
    buffer.writeu8(b, 2, v)
    return b
end
local function frame_i32(cmd, v)
    local b = buffer.create(6)
    buffer.writeu8(b, 0, 1)
    buffer.writeu8(b, 1, cmd)
    buffer.writei32(b, 2, v)
    return b
end
local modes = { [0] = "normal", [1] = "studio", [2] = "night" }
local mode_ids = { normal = 0, studio = 1, night = 2 }
return {
    read = function(hid, key)
        if key == "setting.unavailable" then
            rigpanel.err("invalid_response")
        elseif key == "audio.device.volume" then
            local r = hid.query(req2(0x10), function(c) return buffer.len(c) >= 3 and buffer.readu8(c, 1) == 0x10 end)
            return buffer.readu8(r, 2)
        elseif key == "setting.standby" then
            local r = hid.query(req2(0x11), function(c) return buffer.len(c) >= 3 and buffer.readu8(c, 1) == 0x11 end)
            return buffer.readu8(r, 2) ~= 0
        elseif key == "setting.mode" then
            local r = hid.query(req2(0x12), function(c) return buffer.len(c) >= 3 and buffer.readu8(c, 1) == 0x12 end)
            return modes[buffer.readu8(r, 2)]
        elseif key == "setting.offset" then
            local r = hid.query(req2(0x13), function(c) return buffer.len(c) >= 6 and buffer.readu8(c, 1) == 0x13 end)
            return buffer.readi32(r, 2)
        end
        rigpanel.err("unsupported_capability")
    end,
    encode = function(key, value)
        if key == "setting.standby" then
            return { { report = frame3(0x21, value and 1 or 0) } }
        elseif key == "setting.mode" then
            return { { report = frame3(0x22, mode_ids[value]) } }
        elseif key == "setting.offset" then
            return { { report = frame_i32(0x23, value) } }
        end
        rigpanel.err("unsupported_capability")
    end,
}
'@
    }
    [IO.File]::WriteAllText((Join-Path $Directory $file), $package, [Text.UTF8Encoding]::new($false))
}

function Test-CustomReadOnly([string]$PluginDirectory) {
    New-SmokeCustomPackage $PluginDirectory
    [RigPanelWindow]::Resize($handle, 960, 760)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    $footer = Scroll-ToPluginNode 'enable-device-smoke.custom-read' -AutomationId
    if ($footer.Current.Name -cne '打开设置' -or !$footer.Current.IsEnabled) {
        throw 'The pure custom card footer did not offer settings'
    }
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    [void](Wait-SmokeId 'plugin-external')
    Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.custom-read' -AutomationId)
    if (@(Find-SmokeId 'direct-consent-inspect').Count -ne 0 -or
        @(Find-SmokeId 'direct-consent-adjust').Count -ne 0 -or
        @(Find-SmokeId 'direct-consent-onboard').Count -ne 0) {
        throw 'A pure read-only package offered fixed inspection or writes'
    }
    Invoke-NodeKey (Wait-SmokeId 'direct-consent-read' -Enabled) 0x20
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    Wait-PluginResult '设备控制权限已更新'
    Assert-DirectIo @('read', 'read', 'apply', 'read')
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Click-Element (Scroll-ToPluginNode '打开 合成只读设置设备 的设置')
    [void](Wait-Node '插件专属设置')
    [void](Wait-Node '设备信息')
    [void](Wait-Node '设备回报的预设编号')
    Assert-CustomValue 'preset_index' '设备值 7'
    if ((Wait-SmokeId 'custom-access:preset_index').Current.Name -cne '只读' -or
        @(Find-SmokeId 'custom-edit:preset_index').Count -ne 0 -or
        @(Find-Node '· 固件' ([System.Windows.Automation.ControlType]::Text)).Count -ne 0) {
        throw 'Pure custom foreground did not show the confirmed read-only device value'
    }
    Assert-DirectIo @('read', 'read', 'apply', 'read', 'custom-read')
    Save-Shot 'settings-custom-read-only'
    [IO.File]::AppendAllText((Join-Path $PluginDirectory 'custom-read.rgp.luau'), "`n-- changed after reading", [Text.UTF8Encoding]::new($false))
    Assert-CustomValue 'preset_index' '设备值未确认'
    if (@(Find-Node '重新读取设备设置' | Where-Object { $_.Current.IsEnabled }).Count -ne 0) {
        throw 'An outdated package retained read permission'
    }
    Assert-DirectIo @('read', 'read', 'apply', 'read', 'custom-read')
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Write-Output 'Pure custom Direct HID read scope opened settings and read without fixed inspection.'
}

function Assert-CustomValue([string]$Id, [string]$Text) {
    Wait-Condition {
        $node = @(Find-SmokeId "custom-value:$Id")
        $node.Count -eq 1 -and $node[0].Current.Name -ceq $Text
    } "Unexpected confirmed value for '$Id' (expected '$Text')"
}

function Set-CustomInteger([string]$Text) {
    $editor = Wait-SmokeId 'custom-edit:offset' -Enabled
    $value = $editor.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue($Text)
    Wait-Condition { $value.Current.Value -ceq $Text } "Integer input did not accept '$Text'"
    Focus-SmokeNode $editor
}

function Select-CustomChoice([string]$Id, [string]$Label) {
    $choice = Wait-SmokeId "custom-choice:mode:$Id" -Enabled
    if ($choice.Current.Name -cne "滤波档位：$Label") {
        throw "Wrong manifest label for choice '$Id'"
    }
    Invoke-NodeKey $choice 0x0d
}

function Set-CustomConsentOption([string]$Scope, [bool]$Selected) {
    $id = "direct-consent-$Scope"
    $option = Wait-SmokeId $id -Enabled
    $patternId = [System.Windows.Automation.TogglePattern]::Pattern
    $on = [System.Windows.Automation.ToggleState]::On
    $off = [System.Windows.Automation.ToggleState]::Off
    $before = if ($Selected) { $off } else { $on }
    $after = if ($Selected) { $on } else { $off }
    if ($option.GetCurrentPattern($patternId).Current.ToggleState -ne $before) {
        throw "Consent option '$Scope' did not start in state '$before'"
    }
    Start-Sleep -Milliseconds 150
    $option = Wait-SmokeId $id -Enabled
    Invoke-NodeKey $option 0x20
    try {
        Wait-Condition {
            $current = @(Find-SmokeId $id)
            $current.Count -eq 1 -and $current[0].GetCurrentPattern($patternId).Current.ToggleState -eq $after
        } "Consent option '$Scope' did not reach state '$after'" 2500
    } catch {
        $option = Wait-SmokeId $id -Enabled
        Invoke-NodeKey $option 0x20
        Wait-Condition {
            $current = @(Find-SmokeId $id)
            $current.Count -eq 1 -and $current[0].GetCurrentPattern($patternId).Current.ToggleState -eq $after
        } "Consent option '$Scope' did not reach state '$after'"
    }
}

function Test-MicrophoneGain {
    $plugins = Join-Path $data 'RigPanel\plugins'
    [void][IO.Directory]::CreateDirectory($plugins)
    $package = [IO.File]::ReadAllText((Join-Path $root 'crates\cli\tests\fixtures\mic-gain-legacy.rgp.luau')).
        Replace('example.mic-gain-fixture', 'smoke.microphone-gain').
        Replace('device = "Synthetic Microphone Gain"', 'device = "合成麦克风增益设备"').
        Replace('short_name = "Synthetic"', 'short_name = "合成麦克风增益设备"').
        Replace('unit = "decibel", min = -12, max = 12', 'unit = "half_decibel", min = -24, max = 24')
    [IO.File]::WriteAllText((Join-Path $plugins 'microphone-gain.rgp.luau'), $package, [Text.UTF8Encoding]::new($false))
    $state = Join-Path $data 'microphone-gain-ticks.txt'
    [IO.File]::WriteAllText($state, '-1')
    $text = [System.Windows.Automation.ControlType]::Text
    $slider = [System.Windows.Automation.ControlType]::Slider

    [RigPanelWindow]::Resize($handle, 1100, 800)
    Click-Node '刷新'
    Click-Element (Scroll-ToPluginNode '打开 合成麦克风增益设备 的设置')
    Set-CustomConsentOption 'read' $true
    Set-CustomConsentOption 'adjust' $true
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    [void](Wait-Node '设备控制权限已更新')
    Click-Node '重新读取设备设置'
    [void](Wait-Node '-0.5 dB' $text)
    $blocked = Wait-Node '麦克风增益' $slider
    if ($blocked.Current.IsEnabled) {
        throw 'An off-grid microphone gain enabled a device write'
    }
    [void](Wait-Node '当前项仅支持查看' $text)
    Click-Element $blocked
    Assert-DirectIo @('mic-read')

    [IO.File]::WriteAllText($state, '0')
    Click-Node '重新读取设备设置'
    [void](Wait-Node '0 dB' $text)
    $r = (Wait-Node '麦克风增益' $slider -Enabled).Current.BoundingRectangle
    [RigPanelWindow]::Click($handle, [int]($r.X + $r.Width * 0.4375), [int]($r.Y + $r.Height/2))
    [void](Wait-Node '-1.5 dB' $text)
    Wait-Condition { try { Assert-DirectIo @('mic-read', 'mic-read', 'mic-apply:-3'); $true } catch { $false } } 'Microphone gain -1.5 dB write did not dispatch'
    Wait-Condition { @(Find-Node '0 dB' $text).Count -eq 0 } 'Microphone gain -1.5 dB readback did not replace 0 dB'
    $r = (Wait-Node '麦克风增益' $slider -Enabled).Current.BoundingRectangle
    [RigPanelWindow]::Click($handle, [int]($r.X + $r.Width/2), [int]($r.Y + $r.Height/2))
    [void](Wait-Node '0 dB' $text)
    Wait-Condition { try { Assert-DirectIo @('mic-read', 'mic-read', 'mic-apply:-3', 'mic-apply:0'); $true } catch { $false } } 'Microphone gain 0 dB write did not dispatch'
    Wait-Condition { @(Find-Node '-1.5 dB' $text).Count -eq 0 } 'Microphone gain 0 dB readback did not replace -1.5 dB'
    Click-Node '重新读取设备设置'
    Assert-DirectIo @('mic-read', 'mic-read', 'mic-apply:-3', 'mic-apply:0', 'mic-read')
    [void](Wait-Node '0 dB' $text)
    [void](Wait-Node '麦克风增益' $slider -Enabled)
    Save-Shot 'settings-microphone-gain'
    Write-Output 'Microphone gain verified off-grid read-only display, signed half decibels, zero, and recovery.'
}

function Test-CustomMixed([string]$PluginDirectory) {
    New-SmokeCustomPackage $PluginDirectory -Mixed
    $journal = @('read', 'read', 'apply', 'read', 'custom-read')
    [RigPanelWindow]::Resize($handle, 1150, 960)
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    [void](Wait-SmokeId 'plugin-external')
    Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.custom-mixed' -AutomationId)
    Click-Element (Wait-SmokeId 'direct-consent-tech-details' -Enabled)
    if (!(Wait-SmokeId 'direct-consent-tech-capabilities').Current.Name.Contains('setting.offset')) {
        throw 'The consent omitted a custom setting key'
    }
    Set-CustomConsentOption 'read' $true
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    Wait-PluginResult '设备控制权限已更新'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    $card = '打开 合成混合设置设备 的设置'
    Click-Element (Scroll-ToPluginNode $card)
    $journal += 'custom-mixed-read'
    Assert-CustomValue 'standby' '设备值 关闭'
    Assert-CustomValue 'offset' '设备值 -2147483645'
    Assert-CustomValue 'mode' '设备值 标准模式'
    if ((Wait-SmokeId 'custom-access:standby').Current.Name -cne '未授权调节' -or
        (Wait-SmokeId 'custom-access:mode').Current.Name -cne '未授权板载保存' -or
        @(Find-SmokeId 'custom-edit:offset' | Where-Object { $_.Current.IsEnabled }).Count -ne 0) {
        throw 'Read-only scope enabled a custom edit'
    }
    $lastTop = -1
    foreach ($name in @('设备设置', '设备音量', '插件专属设置', '播放选项', '待机开关', '精确偏移量', '滤波选项', '滤波档位', '不可读开关')) {
        $label = Wait-Node $name ([System.Windows.Automation.ControlType]::Text)
        if ($label.Current.BoundingRectangle.Top -le $lastTop) { throw "Unexpected position for '$name'" }
        $lastTop = $label.Current.BoundingRectangle.Top
    }
    Assert-DirectIo $journal

    Click-Element (Wait-SmokeId 'settings-direct' -Enabled)
    Set-CustomConsentOption 'adjust' $true
    Set-CustomConsentOption 'onboard' $true
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    [void](Wait-Node '设备控制权限已更新')
    Wait-Condition {
        $adjust = @(Find-SmokeId 'custom-access:standby')
        $onboard = @(Find-SmokeId 'custom-access:mode')
        $adjust.Count -eq 1 -and $adjust[0].Current.Name -ceq '可调节' -and
            $onboard.Count -eq 1 -and $onboard[0].Current.Name -ceq '可保存到设备'
    } 'The settings panel did not confirm both saved write scopes'
    # The read grant still proves these values; writes need a fresh binding.
    Assert-CustomValue 'standby' '设备值 关闭'
    if ((Wait-Node '待机开关' ([System.Windows.Automation.ControlType]::Button)).Current.IsEnabled -or
        (Wait-SmokeId 'custom-choice:mode:studio').Current.IsEnabled -or
        @(Find-SmokeId 'custom-edit:offset' | Where-Object { $_.Current.IsEnabled }).Count -ne 0) {
        throw 'Expanded write scopes enabled custom edits before a fresh read'
    }
    Assert-DirectIo $journal
    Click-Node '重新读取设备设置'
    $journal += 'custom-mixed-read'
    Assert-CustomValue 'standby' '设备值 关闭'
    if (@(Find-Node '不可读开关' ([System.Windows.Automation.ControlType]::Button)).Count -ne 0) {
        throw 'An unreadable custom setting offered an edit'
    }
    Save-Shot 'settings-custom-edit'

    $toggle = Wait-Node '待机开关' ([System.Windows.Automation.ControlType]::Button) -Enabled
    Invoke-NodeKey $toggle 0x20
    [void](Wait-Node '正在同步设备…')
    Assert-CustomValue 'standby' '设备值 关闭'
    if (@(Find-SmokeId 'custom-edit:offset').Count -ne 0 -or
        (Wait-SmokeId 'custom-choice:mode:studio').Current.IsEnabled) {
        throw 'A second custom edit remained available during the first write'
    }
    Assert-CustomValue 'standby' '设备值 开启'
    $journal += 'custom-apply:standby:true'
    Assert-DirectIo $journal

    foreach ($invalid in @('2.5', '2147483646')) {
        Set-CustomInteger $invalid
        [RigPanelWindow]::Key($handle, 0x0d)
        if ((Wait-SmokeId 'custom-apply:offset').Current.IsEnabled) {
            throw "Invalid custom integer '$invalid' could be applied"
        }
        Assert-CustomValue 'offset' '设备值 -2147483645'
        Assert-DirectIo $journal
    }
    Set-CustomInteger '2147483647'
    [void](Wait-SmokeId 'custom-apply:offset' -Enabled)
    Assert-CustomValue 'offset' '设备值 -2147483645'
    Assert-DirectIo $journal
    [RigPanelWindow]::Key($handle, 0x0d)
    Assert-CustomValue 'offset' '设备值 2147483647'
    $journal += 'custom-apply:offset:2147483647'
    Set-CustomInteger '-2147483648'
    Click-Element (Wait-SmokeId 'custom-apply:offset' -Enabled)
    Assert-CustomValue 'offset' '设备值 -2147483648'
    $journal += 'custom-apply:offset:-2147483648'
    Assert-DirectIo $journal

    Invoke-NodeKey (Wait-SmokeId 'custom-choice:mode:normal' -Enabled) 0x27
    Start-Sleep -Milliseconds 250
    Assert-CustomValue 'mode' '设备值 标准模式'
    Assert-SelectedItem 'custom-choice:mode:normal' ([System.Windows.Automation.ControlType]::RadioButton) $true
    Assert-DirectIo $journal
    [RigPanelWindow]::Key($handle, 0x20)
    Assert-CustomValue 'mode' '设备值 录音模式'
    $journal += 'custom-apply:mode:studio'
    Select-CustomChoice 'studio' '录音模式'
    Start-Sleep -Milliseconds 250
    Assert-DirectIo $journal
    Set-CustomInteger '2147483647'
    [void](Wait-SmokeId 'custom-apply:offset' -Enabled)
    Select-CustomChoice 'night' '夜间模式'
    [void](Wait-Node '无法确认是否已写入')
    Assert-CustomValue 'mode' '设备值未确认'
    Assert-CustomValue 'offset' '设备值未确认'
    $journal += 'custom-apply:mode:night'
    Assert-DirectIo $journal
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Click-Element (Scroll-ToPluginNode $card)
    [void](Wait-Node '设备状态待确认')
    Assert-CustomValue 'offset' '设备值未确认'
    Assert-DirectIo $journal
    Click-Node '重新读取设备设置'
    Assert-CustomValue 'offset' '设备值 -2147483645'
    $journal += 'custom-mixed-read'
    if ((Wait-SmokeId 'custom-apply:offset').Current.IsEnabled) {
        throw 'The pre-failure integer draft returned after a manual read'
    }
    Assert-DirectIo $journal

    Set-CustomInteger '2147483647'
    Click-Element (Wait-SmokeId 'settings-direct' -Enabled)
    Set-CustomConsentOption 'read' $false
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    [void](Wait-Node '设备控制权限已更新')
    Assert-CustomValue 'offset' '设备值未确认'
    if (@(Find-SmokeId 'custom-edit:offset').Count -ne 0 -or
        (Wait-SmokeId 'custom-access:offset').Current.Name -cne '未授权读取') {
        throw 'A custom draft survived revocation of read authority'
    }
    Assert-DirectIo $journal
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Write-Output 'Mixed custom settings verified group order, keyboard switch, exact i32 input, stable choice IDs, scopes, serialization and explicit recovery.'
}


function Assert-PresetOrder([string[]]$Names, [System.Windows.Automation.ControlType]$Type) {
    $previous = $null
    foreach ($name in $Names) {
        $button = Wait-Node $name $Type -Enabled
        $bounds = $button.Current.BoundingRectangle
        if ($previous -and ($bounds.Top -lt ($previous.Top - 2) -or
            ([Math]::Abs($bounds.Top - $previous.Top) -le 2 -and $bounds.Left -le $previous.Left))) {
            throw "Preset buttons were not shown in order: $($Names -join ', ')"
        }
        $previous = $bounds
    }
}

function Open-SmokePresetPackage([string]$Id, [string]$Name, [switch]$GroupedPresets) {
    $package = Join-Path $data "$Id.rgp"
    New-SmokePackage $package $Id $Name 'png' (Get-SmokeDevicePng) -GroupedPresets:$GroupedPresets
    [IO.File]::WriteAllText($importPathFile, $package, [Text.UTF8Encoding]::new($false))
    [RigPanelWindow]::Resize($handle, 1250, 830)
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已导入'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    [RigPanelWindow]::Scroll($handle, 30)
    Click-Element (Scroll-ToPluginNode "打开 $Name 的设置")
    [void](Wait-Node '离线')
}

function Assert-OfflinePresetPreview([string]$Name) {
    Click-Node $Name
    [void](Wait-Node '预设预览')
    if ((Wait-SmokeId 'apply-plugin-preset').Current.IsEnabled) {
        throw "The offline preset '$Name' enabled device EQ writes"
    }
}


function Test-GroupedPluginPresets {
    $source = '来源：插件附带 · 选择预设开始预览'
    $music = @('烟测音乐乙示例', '烟测音乐甲示例')
    $ioBefore = if ([IO.File]::Exists($directIoFile)) { @(Get-Content -LiteralPath $directIoFile) }
    $legacyDir = Join-Path $data 'RigPanel\presets\smoke.grouped'
    [void][IO.Directory]::CreateDirectory($legacyDir)
    $legacyOfficial = Join-Path $legacyDir 'official.json'
    $legacyBands = @(31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000 | ForEach-Object {
        @{ frequency_hz = $_; gain_cdb = 0; q_centi = 100 }
    })
    $legacyJson = (@{
        version = 1
        source_revision = 1
        presets = @(@{
            name = '旧厂商缓存曲线'
            description = '遗留厂商缓存'
            group = 'music'
            curve = @{ bands = $legacyBands; preamp_db = 0 }
            source_index = 1
        })
    } | ConvertTo-Json -Compress -Depth 8) + "`r`n"
    $legacyBytes = [Text.Encoding]::UTF8.GetBytes($legacyJson)
    [IO.File]::WriteAllBytes($legacyOfficial, $legacyBytes)

    Open-SmokePresetPackage 'smoke.grouped' '合成分组耳放' -GroupedPresets
    if (@(Find-SmokeId 'retry-official-presets').Count -ne 0 -or
        @(Find-Node '重试加载').Count -ne 0 -or
        @(Find-Node '旧厂商缓存曲线').Count -ne 0) {
        throw 'Retired official preset UI or legacy official cache appeared'
    }
    Assert-PresetOrder @('游戏', '烟测影院', '音乐', '烟测夜间', '自定义') ([System.Windows.Automation.ControlType]::TabItem)
    Assert-PresetGroup @('烟测游戏示例') ($music + @('烟测影院示例', '烟测夜间示例')) $true
    [void](Wait-Node $source)
    Click-Node '烟测影院'
    Assert-PresetGroup @('烟测影院示例') ($music + @('烟测游戏示例', '烟测夜间示例')) $true
    [void](Wait-Node $source)
    Click-Node '音乐'
    Assert-PresetGroup $music @('烟测游戏示例', '烟测影院示例', '烟测夜间示例') $true
    if (@(Find-Node '旧厂商缓存曲线').Count -ne 0) {
        throw 'Legacy official cache curve surfaced in music group'
    }
    Assert-PresetOrder $music ([System.Windows.Automation.ControlType]::Button)
    [void](Wait-Node $source)
    Click-Node '烟测夜间'
    Assert-PresetGroup @('烟测夜间示例') ($music + @('烟测影院示例', '烟测游戏示例')) $true
    [void](Wait-Node $source)
    Click-Node '自定义'
    [void](Wait-Node '本机自定义')
    [void](Wait-Node '尚无自定义预设')
    if (@(Find-Node '旧厂商缓存曲线').Count -ne 0) {
        throw 'Legacy official cache curve surfaced in custom group'
    }
    Click-Node '音乐'
    [void](Wait-Node $music[0] -Enabled)
    if (@(Find-Node '预设预览').Count -or @(Find-SmokeId 'apply-plugin-preset').Count) {
        throw 'Switching preset groups unexpectedly started a preset preview'
    }
    Assert-OfflinePresetPreview $music[0]
    Click-Element (Scroll-ToPluginNode '另存为')
    [void](Wait-Node '另存为自定义预设')
    Click-Node '保存到本机'
    [void](Wait-Node '自定义预设已保存到本机')

    [RigPanelWindow]::Scroll($handle, 12)
    Click-Element (Scroll-ToPluginNode '烟测音乐乙示例 副本 的更多操作')
    Click-Element (Wait-Node '重命名预设' ([System.Windows.Automation.ControlType]::MenuItem) -Enabled)
    [void](Wait-Node '重命名预设')
    $nameInput = Wait-Node '预设名称' ([System.Windows.Automation.ControlType]::Edit) -Enabled
    $nameValue = $nameInput.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $nameValue.SetValue('smoke-renamed')
    Wait-Condition { $nameValue.Current.Value -ceq 'smoke-renamed' } 'Rename form did not accept the new preset name'
    Click-Node '保存到本机'
    [void](Wait-Node '自定义预设已保存到本机')

    [RigPanelWindow]::Scroll($handle, 12)
    Assert-OfflinePresetPreview 'smoke-renamed'
    [RigPanelWindow]::Scroll($handle, 12)
    Click-Element (Scroll-ToPluginNode 'smoke-renamed 的更多操作')
    Click-Element (Wait-Node '删除预设' ([System.Windows.Automation.ControlType]::MenuItem) -Enabled)
    Wait-FocusedId 'settings-confirm-cancel'
    Click-Element (Wait-SmokeId 'settings-confirm-accept' -Enabled)
    Wait-Condition { @(Find-SmokeId 'settings-confirm-title').Count -eq 0 } 'Delete preset dialog did not close'
    [void](Wait-Node '自定义预设已删除')
    [void](Wait-Node '尚无自定义预设')

    Assert-DirectIo $ioBefore
    if (![IO.File]::Exists($legacyOfficial) -or
        ![System.Linq.Enumerable]::SequenceEqual([IO.File]::ReadAllBytes($legacyOfficial), $legacyBytes)) {
        throw 'Offline preset operations modified or removed legacy official.json'
    }
    Click-Element (Wait-SmokeId 'settings-back' -Enabled)
    [void](Wait-Node '我的设备')
    Write-Output 'Grouped package presets verified declaration order, within-group order, separate source, offline CRUD with zero HID I/O, and byte-exact official.json preservation.'
}
