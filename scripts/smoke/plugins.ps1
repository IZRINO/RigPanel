function Get-SmokeDevicePng {
    return 'iVBORw0KGgoAAAANSUhEUgAAADwAAAAgCAYAAABO6BuSAAAAw0lEQVR4nO2YwQ0DIQwE1yuKILpXarhG0koqoZU0kjKQrookul9yCgmID8aeH8gIr9ZGFoDjOI4ipOfwsl2fGJwck3QL1iC0JJwwBi24+563Ozw7Acp5rLePNe+Xn/FBa08ehR73S8KJicTWxBDGkNNyri7pf/0xirulnHNMYs5hwhiEMcIIfdnCnm9tH/OLNnMOEwqpqcpSjLReNtpk1jJa5phE/Szd+gYRxiCMwd5PMS1kq39a0nN4tBd7pop0HNTxAuamOOXYvid3AAAAAElFTkSuQmCC'
}

function New-SmokePackage(
    [string]$Path, [string]$Id, [string]$Name, [string]$Extension, [string]$Image,
    [switch]$GroupedPresets
) {
    $manifest = @"
schema_version = 2
grant_version = 1
version = "0.1.0"
plugin_id = "$Id"
device = "$Name"
short_name = "$Name"
category = "dac_amp"
power_source = "wired_only"
eq_sample_rate_hz = 96000
device_image = "assets/device.$Extension"
eq_presets = "presets/curves.json"
capabilities = [{ id = "audio.eq.peq", type = "peq", access = ["read", "onboard"], readback = "exact" }]

[match]
vid = 0xf102
pid = 0xaa77
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0xff01
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1
"@
    $bands = @(31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000 | ForEach-Object {
        @{ frequency_hz = $_; gain_cdb = $(if ($_ -eq 1000) { 175 } else { 0 }); q_centi = 100 }
    })
    $presetData = if ($GroupedPresets) {
        @{
            version = 2
            sample_rate_hz = 96000
            groups = @(
                @{ id = 'game' }
                @{ id = 'cinema'; label = '烟测影院' }
                @{ id = 'music' }
                @{ id = 'night'; label = '烟测夜间' }
            )
            # The two music presets stay in this order even though their names and groups interleave.
            presets = @(
                @('music', '烟测音乐乙示例', -2),
                @('game', '烟测游戏示例', -3),
                @('night', '烟测夜间示例', -4),
                @('music', '烟测音乐甲示例', -1),
                @('cinema', '烟测影院示例', 0)
            ) | ForEach-Object {
                @{ group = $_[0]; name = $_[1]; curve = @{ bands = $bands; preamp_db = $_[2] } }
            }
        }
    } else {
        @{
            version = 1
            sample_rate_hz = 96000
            presets = @(@{ name = '合成插件曲线'; description = '烟测专用 · 1 kHz 提升 1.75 dB'
                           curve = @{ bands = $bands; preamp_db = -2 } })
        }
    }
    $presets = $presetData | ConvertTo-Json -Compress -Depth 8
    $peqAdapter = @'
local function encode_curve(cmd, curve)
    local buf = buffer.create(63)
    buffer.writeu8(buf, 0, 1)
    buffer.writeu8(buf, 1, cmd)
    buffer.writei8(buf, 2, curve.preamp_db)
    for i = 1, 10 do
        local band = curve.bands[i]
        local off = 3 + (i - 1) * 6
        buffer.writeu16(buf, off, band.frequency_hz)
        buffer.writei16(buf, off + 2, band.gain_cdb)
        buffer.writeu16(buf, off + 4, band.q_centi)
    end
    return buf
end

local function decode_curve(reply)
    local bands = {}
    for i = 1, 10 do
        local off = 3 + (i - 1) * 6
        bands[i] = {
            frequency_hz = buffer.readu16(reply, off),
            gain_cdb = buffer.readi16(reply, off + 2),
            q_centi = buffer.readu16(reply, off + 4),
        }
    end
    return {
        bands = bands,
        preamp_db = buffer.readi8(reply, 2),
    }
end

return {
    read = function(hid, key)
        assert(key == "audio.eq.peq")
        local req = buffer.create(2)
        buffer.writeu8(req, 0, 1)
        buffer.writeu8(req, 1, 0x30)
        local reply = hid.query(req, function(candidate)
            return buffer.len(candidate) >= 63 and buffer.readu8(candidate, 1) == 0x30
        end)
        return decode_curve(reply)
    end,
    encode = function(key, value)
        assert(key == "audio.eq.peq")
        return { encode_curve(0x31, value) }
    end,
}
'@
    $entries = [ordered]@{
        'manifest.toml' = [Text.Encoding]::UTF8.GetBytes($manifest)
        'plugin.luau' = [Text.Encoding]::UTF8.GetBytes($peqAdapter)
        "assets/device.$Extension" = [Convert]::FromBase64String($Image)
        'presets/curves.json' = [Text.Encoding]::UTF8.GetBytes($presets)
    }
    $archive = [IO.Compression.ZipFile]::Open($Path, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($entry in $entries.GetEnumerator()) {
            $stream = $archive.CreateEntry($entry.Key).Open()
            try {
                $stream.Write($entry.Value, 0, $entry.Value.Length)
            } finally {
                $stream.Dispose()
            }
        }
    } finally {
        $archive.Dispose()
    }
}

function Assert-PackageFigure(
    [System.Windows.Automation.AutomationElement]$Figure, [string]$Screenshot, [bool]$Green, [bool]$Expected
) {
    $rect = $Figure.Current.BoundingRectangle
    $count = [RigPanelWindow]::CountFixturePixels(
        $handle, (Join-Path $OutputDir "$Screenshot.png"),
        [int]$rect.X, [int]$rect.Y, [int]$rect.Width, [int]$rect.Height, $Green)
    if (($count -gt 80) -ne $Expected) {
        throw "Unexpected fixture raster in '$Screenshot' ($count pixels for $($Figure.Current.Name))"
    }
}

function Scroll-ToPluginNode([string]$Target, [switch]$AutomationId) {
    for ($i = 0; $i -lt 30; $i++) {
        $nodes = if ($AutomationId) { Find-SmokeId $Target } else { Find-Node $Target }
        foreach ($node in $nodes) {
            $r = $node.Current.BoundingRectangle
            if ([RigPanelWindow]::VisibleInContent($handle, [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height)) {
                return $node
            }
        }
        [RigPanelWindow]::Scroll($handle, -1)
        Start-Sleep -Milliseconds 180
    }
    throw "Could not scroll '$Target' into the window content"
}

function Assert-PluginDebugText([string]$Id, [string]$Expected, [switch]$Absent) {
    Wait-Condition {
        $element = @(Find-SmokeId $Id)
        $element.Count -eq 1 -and ($element[0].Current.Name.Contains($Expected) -ne $Absent.IsPresent)
    } "Debug output '$Id' had unexpected content for '$Expected'"
}

function Assert-PluginLogBudget([string]$Step, [bool]$CountLimit) {
    $id = "plugin-debug-raw-$Step"
    Assert-PluginDebugText $id '日志已截断'
    $logs = @((Wait-SmokeId $id).Current.Name -split "`r?`n" | ForEach-Object {
        if ($_ -cmatch '^\[(trace|debug|info|warn|error)\] (.*)$') {
            [ordered]@{ level = $Matches[1]; message = $Matches[2] }
        }
    })
    $json = ConvertTo-Json -Compress -Depth 3 -InputObject ([ordered]@{ entries = $logs; truncated = $true })
    $size = [Text.Encoding]::UTF8.GetByteCount($json)
    if ($logs.Count -gt 32 -or $size -gt 4096 -or
        ($CountLimit -and $logs.Count -ne 32) -or
        (!$CountLimit -and ($logs.Count -ge 32 -or $size -lt 3500))) {
        throw "$Step log slot reported $($logs.Count) entries and $size JSON bytes"
    }
}

function Set-PluginDebugExpanded([bool]$Expanded) {
    $expected = if ($Expanded) { '收起调试输出' } else { '展开调试输出' }
    $toggle = $null
    for ($i = 0; $i -lt 25; $i++) {
        $nodes = @(Find-SmokeId 'plugin-debug-toggle')
        foreach ($node in $nodes) {
            $r = $node.Current.BoundingRectangle
            if ([RigPanelWindow]::VisibleInContent($handle, [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height)) {
                $toggle = $node
                break
            }
        }
        if ($toggle) { break }
        [RigPanelWindow]::Scroll($handle, -1)
        Start-Sleep -Milliseconds 140
    }
    if (!$toggle) {
        [RigPanelWindow]::Scroll($handle, 30)
        Start-Sleep -Milliseconds 140
        $toggle = Scroll-ToPluginNode 'plugin-debug-toggle' -AutomationId
    }
    if ($toggle.Current.Name -cne $expected) {
        Click-Element $toggle
        Assert-PluginDebugText 'plugin-debug-toggle' $expected
    }
    if ($Expanded) {
        [void](Scroll-ToPluginNode 'plugin-debug-copy-summary' -AutomationId)
    }
}

function Read-DebugClipboard {
    $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
    try {
        $stream = [IO.File]::Open($debugClipboardFile, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share)
    } catch [IO.FileNotFoundException] { return '' }
    $reader = [IO.StreamReader]::new($stream)
    try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
}

function Assert-LivePluginDebug([string]$Operation, [string]$ErrorCode = '无') {
    [RigPanelWindow]::Scroll($handle, 20)
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    # Wait for the list load and confirm the bottom drawer starts collapsed.
    [void](Wait-SmokeId 'plugin-list-refresh' -Enabled)
    Assert-NoBundledPluginUi
    $toggle = Scroll-ToPluginNode 'plugin-debug-toggle' -AutomationId
    if ($toggle.Current.Name -cne '展开调试输出') {
        throw 'Debug output did not start collapsed at the bottom of the local plugin list'
    }
    Set-PluginDebugExpanded $true
    Assert-PluginDebugText 'plugin-debug-summary' "来源：实机"
    Assert-PluginDebugText 'plugin-debug-summary' "操作：$Operation"
    Assert-PluginDebugText 'plugin-debug-summary' "错误码：$ErrorCode"
    $summary = (Wait-SmokeId 'plugin-debug-summary').Current.Name
    if (@($summary -split "`r?`n").Count -ne 6 -or
        (Wait-SmokeId 'plugin-debug-copy-raw').Current.IsEnabled -or
        @(Find-SmokeId 'plugin-debug-capture').Count -ne 0) {
        throw 'Live diagnostics exposed fields or copy actions outside the whitelist'
    }
    Click-Element (Scroll-ToPluginNode 'plugin-debug-copy-summary' -AutomationId)
    Wait-Condition {
        (Read-DebugClipboard).Replace("`r`n", "`n") -ceq $summary.Replace("`r`n", "`n")
    } 'Live clipboard summary differs from its whitelist'
    Save-Shot 'plugins-debug-live'
    Set-PluginDebugExpanded $false
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
}

function Assert-DirectConsentPreview([string]$ExpectedHash) {
    [void](Wait-SmokeId 'direct-consent-title')
    if (@(Find-SmokeId 'direct-consent-sha256').Count -eq 0) {
        $toggleType = [System.Windows.Automation.ControlType]::Button
        $previous = $null
        $settled = $null
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while ($timer.ElapsedMilliseconds -lt 2000 -and !$process.HasExited) {
            try {
                $node = @(Find-Node '技术端点与完整指纹' $toggleType | Where-Object { $_.Current.IsEnabled }) | Select-Object -First 1
                if ($node) {
                    $rect = $node.Current.BoundingRectangle
                    if (!$rect.IsEmpty -and $rect.Width -gt 0 -and $rect.Height -gt 0) {
                        if ($previous -and
                            [Math]::Abs($rect.Left - $previous.Left) -le 1 -and
                            [Math]::Abs($rect.Top - $previous.Top) -le 1 -and
                            [Math]::Abs($rect.Width - $previous.Width) -le 1 -and
                            [Math]::Abs($rect.Height - $previous.Height) -le 1) {
                            $settled = $node
                            break
                        }
                        $previous = $rect
                    } else {
                        $previous = $null
                    }
                } else {
                    $previous = $null
                }
            } catch [System.Windows.Automation.ElementNotAvailableException] {
                $previous = $null
            }
            Start-Sleep -Milliseconds 150
        }
        if (!$settled) {
            throw "UI Automation button '技术端点与完整指纹' did not settle before click"
        }
        Click-Element $settled
        [void](Wait-SmokeId 'direct-consent-sha256')
    }
    $fields = @{
        'direct-consent-plugin' = 'smoke.webp'
        'direct-consent-model' = '合成 WebP 耳放'
        'direct-consent-target' = 'F102:AA77'
        'direct-consent-usage' = '0xFF01 / 0x0001'
        'direct-consent-input' = '0x01 · 64 字节'
        'direct-consent-output' = '0x01 · 64 字节'
        'direct-consent-settings' = '均衡器 · 读取、板载保存'
        'direct-consent-tech-capabilities' = 'audio.eq.peq'
        'direct-consent-risk' = '查询指令仍可能改变设备当前状态'
    }
    foreach ($id in $fields.Keys) {
        $name = (Wait-SmokeId $id).Current.Name
        if (!$name.Contains($fields[$id])) {
            throw "Direct consent omitted '$($fields[$id])' from '$id': '$name'"
        }
    }
    if (!((Wait-SmokeId 'direct-consent-target').Current.Name.Contains('MI_00'))) {
        throw 'Direct consent omitted the HID interface'
    }
    if (((Wait-SmokeId 'direct-consent-sha256').Current.Name -replace '\s', '') -cne $ExpectedHash) {
        throw 'Direct consent did not display the complete plugin fingerprint'
    }
}

function Assert-NoLegacyVerifiedPluginUi([string]$Id) {
    $tree = [System.Windows.Automation.AutomationElement]::FromHandle($handle)
    $all = $tree.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($node in $all) {
        try {
            $name = $node.Current.Name
            if (!$node.Current.IsOffscreen -and $name -and $name.Contains('已核验协议')) {
                throw "Legacy verified protocol text remained visible: $name"
            }
        } catch [System.Windows.Automation.ElementNotAvailableException] {
            continue
        }
    }
    if (@(Find-SmokeId "plugin-authorize:$Id").Count -ne 0 -or
        @(Find-SmokeId "plugin-revoke-settings:$Id").Count -ne 0) {
        throw "Legacy verified permission button remained for '$Id'"
    }
}

function Copy-AndVerifyAbbreviatedSha256([string]$DisplayId, [string]$CopyId) {
    $rowHash = Scroll-ToPluginNode $DisplayId -AutomationId
    $short = $rowHash.Current.Name
    if ($short -cnotmatch '^([a-f0-9]{8})…([a-f0-9]{8})$') {
        throw "Digest '$DisplayId' was not displayed in abbreviated form: '$short'"
    }
    $prefix = $Matches[1]
    $suffix = $Matches[2]
    if ([IO.File]::Exists($fingerprintClipboardFile)) { [IO.File]::Delete($fingerprintClipboardFile) }
    Click-Element (Scroll-ToPluginNode $CopyId -AutomationId)
    Wait-PluginResult '已复制完整 SHA-256 指纹'
    Wait-Condition { (Read-ProbeFile $fingerprintClipboardFile) -cmatch '^[a-f0-9]{64}$' } 'Copy did not write 64-char SHA-256'
    $full = Read-ProbeFile $fingerprintClipboardFile
    if (!$full.StartsWith($prefix) -or !$full.EndsWith($suffix)) {
        throw "Copied full digest '$full' does not match abbreviated '$short'"
    }
    return $full
}

function Test-DirectConsentCancellation {
    Move-LocalPluginListToStart
    $scope = Scroll-ToPluginNode 'plugin-direct-scope:smoke.webp' -AutomationId
    if ($scope.Current.Name -cne '可授权操作：读取设备设置、保存设置到设备') {
        throw "Unexpected direct scope summary: $($scope.Current.Name)"
    }
    $items = Scroll-ToPluginNode 'plugin-direct-items:smoke.webp' -AutomationId
    if ($items.Current.Name -cne '适用范围：均衡器 · 读取、板载保存') {
        throw "Unexpected direct scope items: $($items.Current.Name)"
    }
    $hash = Copy-AndVerifyAbbreviatedSha256 'plugin-sha256:smoke.webp' 'plugin-copy-sha256:smoke.webp'
    Assert-NoLegacyVerifiedPluginUi 'smoke.webp'
    $directButton = Scroll-ToPluginNode 'plugin-direct:smoke.webp' -AutomationId
    Save-Shot 'plugins-local-direct-scope'
    Click-Element $directButton
    Assert-DirectConsentPreview $hash
    Save-Shot 'plugins-direct-consent'
    Click-Element (Wait-SmokeId 'direct-consent-read' -Enabled)
    Click-Element (Wait-SmokeId 'direct-consent-cancel' -Enabled)
    Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on cancel'
    if (@(Find-SmokeId 'plugin-direct-granted:smoke.webp').Count -ne 0) {
        throw 'Cancelling Direct HID consent changed permissions'
    }
}

function Test-DirectForeground {
    [RigPanelWindow]::Scroll($handle, 30)
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    [void](Wait-SmokeId 'plugin-external')
    $hash = Copy-AndVerifyAbbreviatedSha256 'plugin-sha256:smoke.webp' 'plugin-copy-sha256:smoke.webp'
    Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.webp' -AutomationId)
    Assert-DirectConsentPreview $hash
    if (@(Find-SmokeId 'direct-consent-inspect').Count -ne 0 -or
        (Wait-SmokeId 'direct-consent-onboard').Current.IsEnabled -or
        (Wait-SmokeId 'direct-consent-confirm').Current.IsEnabled) {
        throw 'An undeclared or unselected operation was offered'
    }
    Invoke-NodeKey (Wait-SmokeId 'direct-consent-read' -Enabled) 0x20
    [void](Wait-SmokeId 'direct-consent-onboard' -Enabled)
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    Wait-PluginResult '设备控制权限已更新'
    $grant = Scroll-ToPluginNode 'plugin-direct-granted:smoke.webp' -AutomationId
    if ($grant.Current.Name -cne '已允许：读取设备设置') {
        throw "Read-only authorization had unexpected scope: $($grant.Current.Name)"
    }
    Assert-NoLegacyVerifiedPluginUi 'smoke.webp'
    Assert-DirectIo @()
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Assert-DirectIo @()

    $card = '打开 合成 WebP 耳放 的设置'
    Click-Element (Scroll-ToPluginNode $card)
    [void](Wait-Node '设备当前：已确认曲线')
    Assert-DirectIo @('read')
    Click-Node '合成插件曲线'
    [void](Wait-Node '预设预览')
    if ((Wait-SmokeId 'apply-plugin-preset').Current.IsEnabled) {
        throw 'Read-only Direct HID enabled board writes'
    }
    Assert-DirectIo @('read')
    Click-Element (Wait-SmokeId 'settings-direct' -Enabled)
    Assert-DirectConsentPreview $hash
    Click-Element (Wait-SmokeId 'direct-consent-onboard' -Enabled)
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    [void](Wait-Node '设备控制权限已更新')
    Assert-DirectIo @('read')
    Click-Node '重新读取设备设置'
    [void](Wait-Node '设备当前：已确认曲线')
    Click-Node '合成插件曲线'
    Click-Element (Wait-SmokeId 'apply-plugin-preset' -Enabled)
    [void](Wait-Node '无法确认是否已写入')
    Assert-DirectIo @('read', 'read', 'apply')
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Assert-LivePluginDebug '提交设置' 'Unconfirmed'
    Click-Element (Scroll-ToPluginNode $card)
    [void](Wait-Node '设备状态待确认')
    Click-Node '合成插件曲线'
    [void](Wait-Node '预设预览')
    if ((Wait-SmokeId 'apply-plugin-preset').Current.IsEnabled) {
        throw 'Device settings returned to a writable state without an explicit read'
    }
    Assert-DirectIo @('read', 'read', 'apply')
    Click-Node '重新读取设备设置'
    [void](Wait-Node '设备当前：已确认曲线')
    Assert-DirectIo @('read', 'read', 'apply', 'read')

    Click-Element (Wait-SmokeId 'settings-direct' -Enabled)
    [void](Wait-SmokeId 'direct-consent-title')
    Start-Sleep -Milliseconds 120
    Set-ConsentCheckbox 'direct-consent-read' $false
    Wait-Condition {
        $onboard = @(Find-SmokeId 'direct-consent-onboard')
        $onboard.Count -eq 1 -and !$onboard[0].Current.IsEnabled
    } 'Board writes remained available after read was withdrawn'
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    [void](Wait-Node '设备控制权限已更新')
    if ((Wait-Node '重新读取设备设置').Current.IsEnabled) {
        throw 'Read remained enabled after revocation'
    }
    Assert-DirectIo @('read', 'read', 'apply', 'read')
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Click-Element (Scroll-ToPluginNode $card)
    Assert-DirectConsentPreview $hash
    Save-Shot 'settings-direct-consent'
    [RigPanelWindow]::Resize($handle, 540, 620)
    Save-Shot 'settings-direct-consent-narrow'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'settings-direct' -Enabled)
    Assert-DirectIo @('read', 'read', 'apply', 'read')
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Write-Output 'Direct HID verified routed settings, optional scopes, staged consent, no background I/O, stopped writes and explicit recovery.'
}


function Set-ConsentCheckbox([string]$Id, [bool]$Checked) {
    $expected = if ($Checked) { 'On' } else { 'Off' }
    $box = Wait-SmokeId $Id -Enabled
    $pattern = $box.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
    if ($pattern.Current.ToggleState.ToString() -cne $expected) {
        $confirm = Wait-SmokeId 'direct-consent-confirm'
        $attempts = 0
        while ($attempts -lt 8 -and $box.Current.BoundingRectangle.Bottom -gt $confirm.Current.BoundingRectangle.Top - 8) {
            [RigPanelWindow]::Scroll($handle, -4)
            Start-Sleep -Milliseconds 120
            $box = Wait-SmokeId $Id -Enabled
            $confirm = Wait-SmokeId 'direct-consent-confirm'
            $attempts += 1
        }
        Start-Sleep -Milliseconds 100
        $box = Wait-SmokeId $Id -Enabled
        Click-Element $box
        Wait-Condition {
            $nodes = @(Find-SmokeId $Id)
            $nodes.Count -eq 1 -and
                $nodes[0].GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState.ToString() -ceq $expected
        } "Checkbox '$Id' did not change to '$expected'"
    }
}


function Test-PluginManagement {
    $plugins = Join-Path $data 'RigPanel\plugins'
    [void][IO.Directory]::CreateDirectory($plugins)
    $utf8 = [Text.UTF8Encoding]::new($false)
    $example = Join-Path $data 'diagnostic-example.rgp.luau'
    $fixture = Join-Path $data 'diagnostic-fixture.json'
    $replacement = Join-Path $data 'pureaural-replacement.rgp.luau'
    $exampleText = [IO.File]::ReadAllText((Join-Path $root 'plugins\examples\pureaural-demo.rgp.luau'), $utf8)
    $exampleText = $exampleText.Replace('--!strict', @'
--!strict
rigpanel.log("info", "smoke-info")
rigpanel.log("debug", "smoke-debug")
rigpanel.log("trace", "smoke-trace" .. string.char(27) .. "[0m")
for i = 1, 40 do rigpanel.log("debug", "budget-" .. i) end
'@)
    [IO.File]::WriteAllText($example, $exampleText, $utf8)
    [IO.File]::Copy((Join-Path $root 'plugins\examples\pureaural-demo.fixture.json'), $fixture)
    $nextText = $exampleText.Replace('schema_version = 1', "schema_version = 2`nversion = `"2.0.0`"")
    $nextText = $nextText.Replace('smoke-info', 'smoke-replacement').Replace('"budget-" .. i',
        '"budget-" .. i .. string.rep(string.char(92), 65)')
    [IO.File]::WriteAllText($replacement, $nextText, $utf8)
    [IO.File]::WriteAllText((Join-Path $plugins 'broken.rgp.luau'), '-- missing manifest', $utf8)
    $conflict = $exampleText.Replace('example.pureaural-demo', 'smoke.duplicate')
    [IO.File]::WriteAllText((Join-Path $plugins 'conflict-a.rgp.luau'), $conflict, $utf8)
    [IO.File]::WriteAllText((Join-Path $plugins 'conflict-b.rgp.luau'), "$conflict`n-- duplicate ID", $utf8)

    # Tiny synthetic transparent shapes. The damaged PNG has intact dimensions and a bad IDAT.
    $png = Get-SmokeDevicePng
    $brokenPng = $png.Replace('08ehR73S8KJ', '08ehR73W8KJ')
    $webp = 'UklGRmwAAABXRUJQVlA4TF8AAAAvO8AHEBcwGwKBJI39jSYSCCSpDLn//AesH1hFktXofSPl+UmgBhNIuLQ2r8gIiOj/BNBhMxp/b0sYgVZeScBoTXK1qZQ+kVITkdXQqlKmJLmYiGoQdGCJtyWMyC20OAA='
    $packed = Join-Path $data 'smoke-device.rgp'
    New-SmokePackage $packed 'smoke.png' '合成 PNG 耳放' 'png' $png
    New-SmokePackage (Join-Path $plugins 'smoke.webp.rgp') 'smoke.webp' '合成 WebP 耳放' 'webp' $webp
    New-SmokePackage (Join-Path $plugins 'smoke.fallback.rgp') 'smoke.fallback' '回退测试耳放' 'png' $brokenPng
    [IO.File]::WriteAllText($importPathFile, $example, $utf8)
    [IO.File]::WriteAllText($fixturePathFile, $fixture, $utf8)

    [RigPanelWindow]::Resize($handle, 1100, 830)
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    [void](Wait-Node '插件管理')
    [void](Wait-SmokeId 'plugin-external')
    Test-SharedPluginPages
    [RigPanelWindow]::Resize($handle, 1100, 830)
    Test-DirectConsentCancellation
    [RigPanelWindow]::Scroll($handle, 30)
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    $firstHash = (Wait-SmokeId 'plugin-preview-sha256').Current.Name
    if (($firstHash -replace '\s', '') -cnotmatch '^[a-f0-9]{64}$') { throw 'Preview lacks the complete digest' }
    [void](Wait-SmokeId 'plugin-preview-copy-sha256' -Enabled)
    Save-Shot 'plugins-import-preview'
    [RigPanelWindow]::Resize($handle, 540, 620)
    Save-Shot 'plugins-import-narrow'
    [RigPanelWindow]::Resize($handle, 1100, 830)
    Click-Element (Wait-SmokeId 'plugin-import-cancel' -Enabled)
    if (Get-ChildItem -LiteralPath $plugins -Filter '*.rgp.luau' -File | Where-Object {
        (Get-FileHash -LiteralPath $_.FullName).Hash -eq (Get-FileHash -LiteralPath $example).Hash
    }) { throw 'Cancel imported a plugin' }
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已导入'
    $rawHash = (Get-FileHash -LiteralPath $example).Hash
    Wait-Condition {
        $null -ne (Get-ChildItem -LiteralPath $plugins -Filter '*.rgp.luau' -File | Where-Object {
            (Get-FileHash -LiteralPath $_.FullName).Hash -eq $rawHash
        } | Select-Object -First 1)
    } 'Confirmed import did not preserve the previewed bytes'
    $importedHash = Copy-AndVerifyAbbreviatedSha256 'plugin-sha256:example.pureaural-demo' 'plugin-copy-sha256:example.pureaural-demo'
    if ($importedHash -cne ($firstHash -replace '\s', '')) {
        throw 'Installed abbreviated SHA-256 copy did not match import preview digest'
    }
    Move-LocalPluginListToStart
    Assert-NoBundledPluginUi
    $extRect = (Wait-SmokeId 'plugin-external').Current.BoundingRectangle
    $debugRect = (Scroll-ToPluginNode 'plugin-debug-toggle' -AutomationId).Current.BoundingRectangle
    if ($debugRect.Top -le $extRect.Top) {
        throw 'Local plugin list did not order imported plugins above bottom debug output'
    }
    Move-LocalPluginListToStart
    $deleteLoaded = Wait-SmokeId 'plugin-delete:example.pureaural-demo' -Enabled
    Save-Shot 'plugins-local-loaded'
    $loadedCanvas = [RigPanelWindow]::ReadCanvasPixel($handle, (Join-Path $OutputDir 'plugins-local-loaded.png'))
    $loadedDark = $loadedCanvas.GetBrightness() -lt 0.5
    $dangerOutlineRgb = if ($loadedDark) { @(255, 122, 144) } else { @(184, 38, 51) }
    Assert-ButtonColor $deleteLoaded 'plugins-local-loaded' $dangerOutlineRgb 'destructive outline'
    Invoke-NodeKey $deleteLoaded 0x20
    Wait-FocusedId 'plugin-delete-cancel'
    Save-Shot 'plugins-delete-loaded-confirm'
    $confirmDark = [RigPanelWindow]::ReadCanvasPixel($handle, (Join-Path $OutputDir 'plugins-delete-loaded-confirm.png')).GetBrightness() -lt 0.5
    $dangerFillRgb = if ($confirmDark) { @(200, 30, 62) } else { @(184, 38, 51) }
    Assert-ButtonColor (Wait-SmokeId 'plugin-delete-confirm' -Enabled) 'plugins-delete-loaded-confirm' $dangerFillRgb 'destructive solid fill'
    [RigPanelWindow]::Key($handle, 0x0d)
    Wait-Condition { @(Find-SmokeId 'plugin-delete-preview').Count -eq 0 } 'Enter did not cancel loaded plugin deletion'
    if ($null -eq (Get-ChildItem -LiteralPath $plugins -Filter '*.rgp.luau' -File | Where-Object {
        (Get-FileHash -LiteralPath $_.FullName).Hash -eq $rawHash
    } | Select-Object -First 1)) {
        throw 'Cancelling loaded plugin deletion removed the package'
    }
    Wait-FocusedId 'plugin-delete:example.pureaural-demo'
    if ((Wait-SmokeId 'plugin-rerun:example.pureaural-demo').Current.IsEnabled) {
        throw 'Rerun was enabled before any fixture was chosen'
    }
    Assert-NoLegacyVerifiedPluginUi 'example.pureaural-demo'
    Click-Element (Wait-SmokeId 'plugin-check:example.pureaural-demo' -Enabled)
    Wait-PluginResult '离线校验通过'
    Save-Shot 'plugins-offline-check'
    Set-PluginDebugExpanded $true
    Assert-PluginDebugText 'plugin-debug-capture' '本轮采集级别为 debug'
    Assert-PluginDebugText 'plugin-debug-raw-check' '[info] smoke-info'
    Assert-PluginDebugText 'plugin-debug-raw-check' 'smoke-debug' -Absent
    Click-Element (Wait-SmokeId 'plugin-debug-filter-debug' -Enabled)
    Assert-PluginDebugText 'plugin-debug-raw-check' '[debug] smoke-debug'
    Click-Element (Wait-SmokeId 'plugin-debug-filter-trace' -Enabled)
    Assert-PluginDebugText 'plugin-debug-rerun-hint' '本轮采集级别为 debug，重跑后可查看更低级别日志'
    Assert-PluginDebugText 'plugin-debug-raw-check' 'smoke-trace' -Absent
    Save-Shot 'plugins-debug-filter'
    Click-Element (Wait-SmokeId 'plugin-debug-filter-info' -Enabled)
    Set-PluginDebugExpanded $false
    Wait-Condition {
        $toggle = @(Find-SmokeId 'plugin-debug-toggle')
        $toggle.Count -eq 1 -and $toggle[0].Current.Name -eq '展开调试输出' -and
            @(Find-SmokeId 'plugin-debug-raw-check').Count -eq 0
    } 'Collapsing left the debug details visible'
    Move-LocalPluginListToStart
    Click-Element (Wait-SmokeId 'plugin-test:example.pureaural-demo' -Enabled)
    Wait-PluginResult '离线测试通过'
    Save-Shot 'plugins-offline-test'
    Set-PluginDebugExpanded $true
    Assert-PluginDebugText 'plugin-debug-capture' '本轮采集级别为 debug'
    Assert-PluginDebugText 'plugin-debug-raw-test' '[info] smoke-info'
    Assert-PluginDebugText 'plugin-debug-raw-test' 'smoke-debug' -Absent
    Click-Element (Wait-SmokeId 'plugin-debug-filter-debug' -Enabled)
    Assert-PluginDebugText 'plugin-debug-raw-test' '[debug] smoke-debug'
    Click-Element (Wait-SmokeId 'plugin-debug-filter-info' -Enabled)
    Set-PluginDebugExpanded $false
    Move-LocalPluginListToStart

    # Cancelling the fixture prompt must leave the saved choice undisturbed.
    [IO.File]::WriteAllText($fixturePathFile, '', $utf8)
    Click-Element (Wait-SmokeId 'plugin-test:example.pureaural-demo' -Enabled)
    Wait-Condition {
        $rerun = @(Find-SmokeId 'plugin-rerun:example.pureaural-demo')
        @(Find-SmokeId 'plugin-result-title').Count -eq 0 -and
            $rerun.Count -eq 1 -and $rerun[0].Current.IsEnabled
    } 'Fixture cancellation did not finish before rerunning'
    Click-Element (Wait-SmokeId 'plugin-rerun:example.pureaural-demo' -Enabled)
    Wait-PluginResult '重载并重跑通过'
    Set-PluginDebugExpanded $true
    Assert-PluginDebugText 'plugin-debug-step-check' '校验 · debug'
    Assert-PluginDebugText 'plugin-debug-step-test' '测试 · debug'
    Assert-PluginDebugText 'plugin-debug-raw-check' 'smoke-debug' -Absent
    Assert-PluginDebugText 'plugin-debug-raw-test' 'smoke-debug' -Absent
    Click-Element (Wait-SmokeId 'plugin-debug-filter-debug' -Enabled)
    Assert-PluginDebugText 'plugin-debug-raw-check' '[debug] smoke-debug'
    Assert-PluginDebugText 'plugin-debug-raw-test' '[debug] smoke-debug'
    Assert-PluginLogBudget 'check' $true
    Assert-PluginLogBudget 'test' $true
    Click-Element (Wait-SmokeId 'plugin-debug-filter-trace' -Enabled)
    Assert-PluginDebugText 'plugin-debug-rerun-hint' '本轮采集级别为 debug，重跑后可查看更低级别日志'
    Set-PluginDebugExpanded $false
    Move-LocalPluginListToStart
    Click-Element (Wait-SmokeId 'dismiss-plugin-result' -Enabled)
    Wait-Condition { @(Find-SmokeId 'plugin-result-title').Count -eq 0 } 'Previous rerun result was not dismissed'
    Click-Element (Wait-SmokeId 'plugin-rerun:example.pureaural-demo' -Enabled)
    Wait-PluginResult '重载并重跑通过'
    Set-PluginDebugExpanded $true
    Assert-PluginDebugText 'plugin-debug-step-check' '校验 · trace'
    Assert-PluginDebugText 'plugin-debug-step-test' '测试 · trace'
    Assert-PluginDebugText 'plugin-debug-raw-check' '[trace] smoke-trace'
    Assert-PluginDebugText 'plugin-debug-raw-test' 'HID Trace'
    Assert-PluginDebugText 'plugin-debug-raw-test' '[trace] smoke-trace'
    if (@(Find-SmokeId 'plugin-debug-rerun-hint').Count) { throw 'Trace still shown as unavailable after rerun' }
    Save-Shot 'plugins-debug-rerun'

    Click-Element (Scroll-ToPluginNode 'plugin-debug-copy-summary' -AutomationId)
    Wait-Condition {
        (Read-DebugClipboard).Contains('来源：离线')
    } 'Offline summary was not copied'
    $summary = Read-DebugClipboard
    if (@($summary -split "`r?`n" | Where-Object { $_ -ne '' } |
            Where-Object { $_ -cnotmatch '^(来源|阶段|操作|错误码|事件计数|截断)：' }).Count -ne 0) {
        throw 'The offline summary included content outside its whitelist'
    }
    Click-Element (Scroll-ToPluginNode 'plugin-debug-copy-raw' -AutomationId)
    [void](Wait-SmokeId 'plugin-debug-copy-dialog')
    Save-Shot 'plugins-debug-copy-dialog'
    Invoke-NodeKey (Wait-SmokeId 'plugin-debug-copy-cancel' -Enabled) 0x20
    Wait-Condition { @(Find-SmokeId 'plugin-debug-copy-dialog').Count -eq 0 } 'Copy dialog did not close on cancel'
    if ((Read-DebugClipboard) -cne $summary) { throw 'Cancel copied raw diagnostics' }
    Click-Element (Scroll-ToPluginNode 'plugin-debug-copy-raw' -AutomationId)
    Invoke-NodeKey (Wait-SmokeId 'plugin-debug-copy-confirm' -Enabled) 0x20
    Wait-Condition { @(Find-SmokeId 'plugin-debug-copy-dialog').Count -eq 0 } 'Copy dialog did not close on confirmation'
    Wait-Condition {
        $raw = Read-DebugClipboard
        $raw.Contains('smoke-trace') -and $raw.Contains('HID Trace')
    } 'Confirmed copy did not include captured raw diagnostics'
    $raw = Read-DebugClipboard
    if ($raw.Contains([string][char]27) -or $raw.Contains($fixture) -or $raw.Contains($data)) {
        throw 'Copied details contained a raw escape or host path'
    }

    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    [void](Wait-SmokeId 'plugin-list-refresh' -Enabled)
    Assert-NoBundledPluginUi
    [void](Scroll-ToPluginNode 'plugin-debug-summary' -AutomationId)
    Assert-PluginDebugText 'plugin-debug-summary' '重载并重跑上次测试'
    Click-Element (Scroll-ToPluginNode 'plugin-debug-clear' -AutomationId)
    [void](Wait-SmokeId 'plugin-debug-empty')
    Set-PluginDebugExpanded $false
    Move-LocalPluginListToStart

    [IO.File]::WriteAllText($importPathFile, $replacement, $utf8)
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    [void](Wait-SmokeId 'plugin-replacement-warning')
    $replacementHash = ((Wait-SmokeId 'plugin-preview-sha256').Current.Name -replace '\s', '')
    if ($replacementHash -cnotmatch '^[a-f0-9]{64}$' -or $replacementHash -ceq ($firstHash -replace '\s', '')) {
        throw 'Replacement preview did not show the new complete 64-char fingerprint'
    }
    Save-Shot 'plugins-replacement-preview'
    Click-Element (Wait-SmokeId 'plugin-import-cancel' -Enabled)
    $installed = Get-ChildItem -LiteralPath $plugins -Filter '*.rgp.luau' -File | Where-Object {
        (Get-FileHash -LiteralPath $_.FullName).Hash -eq $rawHash
    }
    if (@($installed).Count -ne 1) { throw 'Replacement cancellation lost the original package' }
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已替换'
    Wait-Condition {
        (Get-FileHash -LiteralPath $installed.FullName).Hash -eq (Get-FileHash -LiteralPath $replacement).Hash
    } 'Confirmed replacement did not preserve the new previewed bytes'
    Click-Element (Wait-SmokeId 'plugin-rerun:example.pureaural-demo' -Enabled)
    Wait-PluginResult '重载并重跑通过'
    Assert-PluginDebugText 'plugin-result-detail' '版本 2.0.0'
    Set-PluginDebugExpanded $true
    Assert-PluginLogBudget 'check' $false
    Assert-PluginLogBudget 'test' $false
    Set-PluginDebugExpanded $false
    Move-LocalPluginListToStart

    [IO.File]::WriteAllText($fixturePathFile, '', $utf8)
    Click-Element (Wait-SmokeId 'plugin-test:example.pureaural-demo' -Enabled)
    Wait-Condition { @(Find-SmokeId 'plugin-result-title').Count -eq 0 } 'Fixture selection did not start'
    Click-Element (Wait-SmokeId 'plugin-rerun:example.pureaural-demo' -Enabled)
    Wait-PluginResult '重载并重跑通过'
    [IO.File]::WriteAllText($fixturePathFile, $fixture, $utf8)

    $missingFixture = "$fixture.moved"
    [IO.File]::Move($fixture, $missingFixture)
    Click-Element (Wait-SmokeId 'plugin-rerun:example.pureaural-demo' -Enabled)
    Wait-PluginResult '重载并重跑未通过'
    Assert-PluginDebugText 'plugin-result-detail' '请重新选择 JSON 夹具'
    [IO.File]::Move($missingFixture, $fixture)
    Click-Element (Wait-SmokeId 'plugin-rerun:example.pureaural-demo' -Enabled)
    Wait-PluginResult '重载并重跑通过'
    [IO.File]::WriteAllText($installed.FullName, '-- missing manifest', $utf8)
    Click-Element (Wait-SmokeId 'plugin-rerun:example.pureaural-demo' -Enabled)
    Wait-PluginResult '重载并重跑未通过'
    Assert-PluginDebugText 'plugin-result-detail' '缺少插件清单'
    Click-Element (Wait-SmokeId 'plugin-list-refresh' -Enabled)
    Invoke-NodeKey (Scroll-ToPluginNode "plugin-delete-rejected:$($installed.Name)" -AutomationId) 0x20
    Wait-FocusedId 'plugin-delete-cancel'
    Save-Shot 'shared-delete-cancel-focus'
    [RigPanelWindow]::Key($handle, 0x0d)
    Wait-Condition { @(Find-SmokeId 'plugin-delete-preview').Count -eq 0 } 'Enter did not cancel the delete confirmation'
    if (![IO.File]::Exists($installed.FullName)) { throw 'The default focused action deleted the plugin' }
    Wait-FocusedId "plugin-delete-rejected:$($installed.Name)"
    Invoke-NodeKey (Scroll-ToPluginNode "plugin-delete-rejected:$($installed.Name)" -AutomationId) 0x20
    Click-Element (Wait-SmokeId 'plugin-delete-confirm' -Enabled)
    Wait-PluginResult '插件已删除'
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    [void](Wait-SmokeId 'plugin-check:example.pureaural-demo' -Enabled)
    if ((Wait-SmokeId 'plugin-rerun:example.pureaural-demo').Current.IsEnabled) {
        throw 'Removing and re-importing the plugin retained an old fixture path'
    }

    [IO.File]::WriteAllText($importPathFile, $packed, $utf8)
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-Condition {
        $null -ne (Get-ChildItem -LiteralPath $plugins -Filter '*.rgp' -File | Where-Object {
            (Get-FileHash -LiteralPath $_.FullName).Hash -eq (Get-FileHash -LiteralPath $packed).Hash
        } | Select-Object -First 1)
    } 'Confirmed ZIP import did not persist the package'

    $broken = Scroll-ToPluginNode 'plugin-rejection:broken.rgp.luau' -AutomationId
    if ($broken.Current.Name -notlike '*缺少插件清单*') {
        throw 'Invalid package did not report its manifest error'
    }
    Save-Shot 'plugins-rejected'
    $conflict = Scroll-ToPluginNode 'plugin-rejection:conflict-a.rgp.luau' -AutomationId
    if ($conflict.Current.Name -notlike '*同一插件 ID*') {
        throw 'Conflicting package did not report its duplicate ID'
    }
    Save-Shot 'plugins-conflict'
    Assert-NoBundledPluginUi
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')

    [RigPanelWindow]::Resize($handle, 1250, 830)
    [void](Scroll-ToPluginNode '合成 PNG 耳放 · 插件设备图')
    $pngFigure = Wait-Node '合成 PNG 耳放 · 插件设备图'
    $webpFigure = Wait-Node '合成 WebP 耳放 · 插件设备图'
    $fallbackFigure = Wait-Node '回退测试耳放 · 设备线稿'
    Save-Shot 'plugins-device-images'
    Assert-PackageFigure $pngFigure 'plugins-device-images' $true $true
    Assert-PackageFigure $webpFigure 'plugins-device-images' $false $true
    Assert-PackageFigure $fallbackFigure 'plugins-device-images' $true $false

    Click-Node '打开 合成 PNG 耳放 的设置'
    [void](Wait-Node '来源：插件附带 · 选择预设开始预览')
    Click-Node '合成插件曲线'
    [void](Wait-Node '预设预览')
    if ((Wait-SmokeId 'apply-plugin-preset').Current.IsEnabled) {
        throw 'An unverified package enabled device EQ writes'
    }
    Save-Shot 'plugins-equalizer-preview'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Write-Output 'Plugin management verified RGP0, fixture replay, session diagnostics, both copies, immutable previews, replacement and packaged resources.'
    Test-DirectForeground
    Test-CustomReadOnly $plugins
    Test-CustomMixed $plugins
    Test-GroupedPluginPresets
}
