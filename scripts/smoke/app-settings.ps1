function Scroll-ToSettingsNode([string]$Name, [System.Windows.Automation.ControlType]$Type) {
    for ($i = 0; $i -lt 8; $i++) {
        $node = @(Find-Node $Name $Type)
        if ($node.Count -gt 0) { return $node[0] }
        [RigPanelWindow]::Scroll($handle, -2)
        Start-Sleep -Milliseconds 180
    }
    return Wait-Node $Name $Type
}

function Assert-SettingsControls([bool]$Startup, [bool]$Minimized, [bool]$Battery, [bool]$ExitOnClose) {
    foreach ($setting in @(
        @{ Name = '开机自启动'; Checked = $Startup }
        @{ Name = '自启动时最小化到托盘'; Checked = $Minimized }
        @{ Name = '任务栏显示设备电量'; Checked = $Battery }
    )) {
        $node = Wait-Node $setting.Name ([System.Windows.Automation.ControlType]::Button) -Enabled
        $pattern = $node.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
        $expected = if ($setting.Checked) { 'On' } else { 'Off' }
        if (!$node.Current.IsKeyboardFocusable -or $pattern.Current.ToggleState.ToString() -cne $expected) {
            throw "Switch '$($setting.Name)' did not expose its confirmed state and keyboard focus"
        }
    }
    foreach ($choice in @(
        @{ Name = '隐藏到任务栏托盘'; Selected = !$ExitOnClose }
        @{ Name = '退出程序'; Selected = $ExitOnClose }
    )) {
        $node = Wait-Node $choice.Name ([System.Windows.Automation.ControlType]::RadioButton) -Enabled
        $pattern = $node.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
        if (!$node.Current.IsKeyboardFocusable -or $pattern.Current.IsSelected -ne $choice.Selected) {
            throw "Radio button '$($choice.Name)' did not expose its confirmed state and keyboard focus"
        }
    }
}

function Assert-ThemeChoices([string]$Preference) {
    foreach ($choice in @(
        @{ Value = 'system'; Name = '跟随系统' }
        @{ Value = 'light'; Name = '浅色' }
        @{ Value = 'dark'; Name = '深色' }
    )) {
        $node = Wait-SmokeId "app-theme-$($choice.Value)" -Enabled
        if ($node.Current.Name -cne $choice.Name -or
            $node.Current.ControlType -ne [System.Windows.Automation.ControlType]::RadioButton -or
            !$node.Current.IsKeyboardFocusable) {
            throw "Theme choice '$($choice.Value)' did not expose its label, radio role and keyboard focus"
        }
        $pattern = $node.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
        if ($pattern.Current.IsSelected -ne ($choice.Value -ceq $Preference)) {
            throw "Theme choice '$($choice.Value)' did not expose the exclusive selection '$Preference'"
        }
    }
}


function Assert-SavedSettings(
    [bool]$Startup, [bool]$Minimized, [bool]$Battery, [string]$CloseAction,
    [string]$ThemePreference = 'system'
) {
    # Wait for the save callback before opening the file. Windows can deny a
    # pending atomic replacement even if a polling reader shares delete access.
    Wait-Condition {
        try {
            Assert-SettingsControls $Startup $Minimized $Battery ($CloseAction -eq 'exit')
            Assert-ThemeChoices $ThemePreference
            return $true
        } catch {
            return $false
        }
    } "Settings controls did not confirm Startup=$Startup, Minimized=$Minimized, Battery=$Battery, CloseAction=$CloseAction, Theme=$ThemePreference"
    Wait-Condition {
        if (![IO.File]::Exists($settingsFile)) { return $false }
        $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
        $reader = [IO.StreamReader]::new([IO.File]::Open($settingsFile, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share))
        try {
            $saved = $reader.ReadToEnd() | ConvertFrom-Json
        } finally {
            $reader.Dispose()
        }
        return $saved.version -eq 1 -and
            $saved.launch_on_startup -is [bool] -and $saved.launch_on_startup -eq $Startup -and
            $saved.start_minimized_to_tray -is [bool] -and $saved.start_minimized_to_tray -eq $Minimized -and
            $saved.show_battery_in_taskbar -is [bool] -and $saved.show_battery_in_taskbar -eq $Battery -and
            $saved.close_action -ceq $CloseAction -and $saved.theme -ceq $ThemePreference
    } "Settings did not persist Startup=$Startup, Minimized=$Minimized, Battery=$Battery, CloseAction=$CloseAction, Theme=$ThemePreference"
    [void](Wait-Node '应用设置已保存')
    $expected = if ($Startup -and $Minimized) { "$quotedExe --minimized" } elseif ($Startup) { $quotedExe }
    if ((Read-SmokeRunValue) -cne $expected -or (Read-SmokeRunValue 'KeepForSmoke') -cne 'unchanged') {
        throw 'Disposable Run values do not match the confirmed settings'
    }
}


function Test-SystemAppearanceFollow([string]$StartupTheme) {
    $utf8 = [Text.UTF8Encoding]::new($false)
    $repoLinkType = [System.Windows.Automation.ControlType]::Hyperlink
    [void](Set-SharedViewport 960 440)
    $themeBefore = (Wait-SmokeId 'app-theme').Current.BoundingRectangle
    [void](Scroll-ToPluginNode 'third-party-licenses' -AutomationId)
    $scrolled = @(Find-SmokeId 'app-theme')
    if ($scrolled.Count -gt 0 -and $scrolled[0].Current.BoundingRectangle.Top -ge ($themeBefore.Top - 40 * $uiScale)) {
        throw "App Settings did not scroll before system appearance transitions (before=$($themeBefore.Top), after=$($scrolled[0].Current.BoundingRectangle.Top))"
    }
    Focus-SmokeNode (Wait-Node '项目仓库' $repoLinkType -Enabled)
    [RigPanelWindow]::Key($handle, 0x09)
    Start-Sleep -Milliseconds 220
    $rectBefore = (Wait-SmokeId 'third-party-licenses').Current.BoundingRectangle

    # Light -> Dark -> Light while keeping focus and scroll offset intact.
    [IO.File]::WriteAllText($appearanceFile, 'light', $utf8)
    Wait-CanvasDark $false 'follow-system light'
    $rectLight = (Wait-SmokeId 'third-party-licenses').Current.BoundingRectangle
    if ([Math]::Abs($rectLight.Top - $rectBefore.Top) -gt 1 -or
        [Math]::Abs($rectLight.Left - $rectBefore.Left) -gt 1) {
        throw "Follow-system light moved scroll ($rectBefore -> $rectLight)"
    }
    Save-Shot 'app-theme-system-follow-light' -ExpectedTheme 'light'
    $followLightFile = Join-Path $OutputDir 'app-theme-system-follow-light.png'
    $bandHeight = [int][Math]::Ceiling(6 * $uiScale)
    if (![RigPanelWindow]::HasColorInRect(
            $handle, $followLightFile, [int]$rectLight.X, [int]$rectLight.Y - $bandHeight,
            [int]$rectLight.Width, $bandHeight, 214, 69, 21, 4)) {
        throw 'Focus outline was lost on follow-system light'
    }
    if ($uiScale -eq 1) {
        $lightRing = [RigPanelWindow]::FocusPixelsAbove(
            $handle, $followLightFile, $rectLight.X + $rectLight.Width / 2, $rectLight.Y, 1)
        if ($lightRing -ne 2) { throw "Focus outline was lost on follow-system light ($lightRing px)" }
    }

    [IO.File]::WriteAllText($appearanceFile, 'dark', $utf8)
    Wait-CanvasDark $true 'follow-system dark (light -> dark)'
    $rectDark = (Wait-SmokeId 'third-party-licenses').Current.BoundingRectangle
    if ([Math]::Abs($rectDark.Top - $rectBefore.Top) -gt 1 -or
        [Math]::Abs($rectDark.Left - $rectBefore.Left) -gt 1) {
        throw "Follow-system light -> dark moved scroll ($rectBefore -> $rectDark)"
    }
    Save-Shot 'app-theme-system-follow-dark' -ExpectedTheme 'dark'
    $followDarkFile = Join-Path $OutputDir 'app-theme-system-follow-dark.png'
    if (![RigPanelWindow]::HasColorInRect(
            $handle, $followDarkFile, [int]$rectDark.X, [int]$rectDark.Y - $bandHeight,
            [int]$rectDark.Width, $bandHeight, 212, 243, 59, 4)) {
        throw 'Focus outline was lost on follow-system dark'
    }
    if ($uiScale -eq 1) {
        $darkRing = [RigPanelWindow]::FocusPixelsAbove(
            $handle, $followDarkFile, $rectDark.X + $rectDark.Width / 2, $rectDark.Y, 1)
        if ($darkRing -ne 2) { throw "Focus outline was lost on follow-system dark ($darkRing px)" }
    }

    [IO.File]::WriteAllText($appearanceFile, 'light', $utf8)
    Wait-CanvasDark $false 'follow-system light (dark -> light)'
    $rectBack = (Wait-SmokeId 'third-party-licenses').Current.BoundingRectangle
    if ([Math]::Abs($rectBack.Top - $rectBefore.Top) -gt 1 -or
        [Math]::Abs($rectBack.Left - $rectBefore.Left) -gt 1) {
        throw "Follow-system dark -> light moved scroll ($rectBefore -> $rectBack)"
    }

    # Verify in-app focus remained active by toggling license details with Enter without refocusing.
    [RigPanelWindow]::Key($handle, 0x0d)
    [void](Wait-Node '主要依赖')
    [RigPanelWindow]::Key($handle, 0x0d)
    Wait-NodeGone '主要依赖'

    # Scroll back to top and verify manual theme ignores simulated OS changes.
    [RigPanelWindow]::Resize($handle, 960, 700)
    Start-Sleep -Milliseconds 150
    [RigPanelWindow]::Scroll($handle, 30)
    Wait-Condition {
        $nodes = @(Find-SmokeId 'app-theme-dark')
        if ($nodes.Count -ne 1 -or !$nodes[0].Current.IsEnabled) { return $false }
        $r = $nodes[0].Current.BoundingRectangle
        if ([RigPanelWindow]::VisibleInContent($handle, [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height)) {
            return $true
        }
        [RigPanelWindow]::Scroll($handle, 12)
        $false
    } 'Failed to return to theme choices after system follow check'
    Start-Sleep -Milliseconds 180
    Click-Element (Wait-SmokeId 'app-theme-dark' -Enabled)
    Wait-Condition {
        $pattern = (Wait-SmokeId 'app-theme-dark' -Enabled).GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
        $pattern.Current.IsSelected
    } 'Clicking dark theme did not select app-theme-dark'
    Wait-CanvasDark $true 'manual dark before ignored system notification'
    [IO.File]::WriteAllText($appearanceFile, 'light', $utf8)
    Start-Sleep -Milliseconds 350
    Wait-CanvasDark $true 'manual dark must ignore system appearance changes'

    [IO.File]::WriteAllText($appearanceFile, 'system', $utf8)
    Click-Element (Wait-SmokeId 'app-theme-system' -Enabled)
    Wait-Condition {
        $pattern = (Wait-SmokeId 'app-theme-system' -Enabled).GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
        $pattern.Current.IsSelected
    } 'Returning to system theme failed'
    Wait-CanvasDark ($StartupTheme -eq 'dark') 'restored host system appearance'
    if ([IO.File]::Exists($appearanceFile)) { [IO.File]::Delete($appearanceFile) }
    [RigPanelWindow]::Resize($handle, 1250, 800)
    Start-Sleep -Milliseconds 150
    Write-Output 'Follow-system theme verified bidirectional Light <-> Dark transitions with preserved keyboard focus and scroll position.'
}

function Test-AppSettingsDisabledSwitchAndBreakpoints {
    $subRunId = [guid]::NewGuid().ToString('N')
    $subData = Join-Path $OutputDir "data-$subRunId"
    $subRunKey = "Software\RigPanel\NativeSmoke\$subRunId"
    $subSettingsFile = Join-Path $subData 'RigPanel\app-settings.json'
    $savedProcess = $script:process
    $savedHandle = $script:handle
    $subProcess = $null
    [void][IO.Directory]::CreateDirectory($subData)
    try {
        [IO.File]::WriteAllText((Join-Path $subData $isolationMarker), $subRunId)
        $registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($subRunKey)
        try {
            $registry.SetValue('RigPanel', 'C:\OtherInstall\RigPanel.exe')
            $registry.SetValue('KeepForSmoke', 'unchanged')
        } finally {
            $registry.Dispose()
        }
        $subProcess = Start-Smoke -DataDir $subData -RunIdValue $subRunId -AppearanceFile ''
        $script:process = $subProcess
        $script:handle = Wait-VisibleSmokeWindow $subProcess 'disabled switch sub-launch'
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
        [void](Wait-Node '应用设置')

        foreach ($viewport in @(@(520, 400), @(960, 700), @(1280, 700))) {
            $client = Set-SharedViewport $viewport[0] $viewport[1]
            Assert-SharedLeft (Wait-SmokeId 'back-from-app-settings') $client
            Assert-SharedLeft (Wait-Node '外观') $client
            if ($viewport[0] -eq 520) {
                $darkBounds = (Wait-SmokeId 'app-theme-dark').Current.BoundingRectangle
                if ($darkBounds.Right -gt $client.Right) {
                    throw "Theme segment overflowed narrow viewport ($($darkBounds.Right) > $($client.Right))"
                }
                Save-Shot 'app-settings-narrow-520x400'
            }
        }
        [void](Set-SharedViewport 960 700)

        $startupSwitch = Wait-SmokeId 'launch-on-startup' -Enabled
        $startupPattern = $startupSwitch.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
        if ($startupPattern.Current.ToggleState.ToString() -cne 'On') {
            throw "Foreign startup command did not render launch-on-startup as On ($($startupPattern.Current.ToggleState))"
        }
        $minimizedSwitch = Wait-SmokeId 'start-minimized-to-tray'
        $minimizedPattern = $minimizedSwitch.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
        if ($minimizedSwitch.Current.IsEnabled -or $minimizedPattern.Current.ToggleState.ToString() -cne 'Off') {
            throw 'Foreign startup command did not disable start-minimized-to-tray in Off state'
        }
        $minimizedHelp = Wait-SmokeId 'start-minimized-to-tray-help'
        if (!$minimizedHelp.Current.Name.Contains('已禁用：当前自启动项指向其他命令')) {
            throw "Disabled switch lacked explicit reason: $($minimizedHelp.Current.Name)"
        }
        $batterySwitch = Wait-SmokeId 'show-battery-in-taskbar' -Enabled
        $batteryPattern = $batterySwitch.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
        if ($batteryPattern.Current.ToggleState.ToString() -cne 'Off') {
            throw 'Expected show-battery-in-taskbar to start Off'
        }

        Save-Shot 'app-settings-switch-states'
        $shotFile = Join-Path $OutputDir 'app-settings-switch-states.png'
        $isDark = [RigPanelWindow]::ReadCanvasPixel($handle, $shotFile).GetBrightness() -lt 0.5
        $checks = @(
            @{ Node = $batterySwitch; Label = 'OFF track'; Color = $(if ($isDark) { @(106, 128, 144) } else { @(93, 110, 124) }) }
            @{ Node = $batterySwitch; Label = 'OFF thumb'; Color = $(if ($isDark) { @(12, 16, 18) } else { @(255, 255, 255) }) }
            @{ Node = $startupSwitch; Label = 'ON track'; Color = $(if ($isDark) { @(212, 243, 59) } else { @(197, 60, 14) }) }
            @{ Node = $startupSwitch; Label = 'ON thumb'; Color = $(if ($isDark) { @(12, 16, 18) } else { @(255, 255, 255) }) }
            @{ Node = $minimizedSwitch; Label = 'Disabled track'; Color = $(if ($isDark) { @(13, 17, 20) } else { @(231, 235, 239) }) }
            @{ Node = $minimizedSwitch; Label = 'Disabled thumb'; Color = $(if ($isDark) { @(136, 155, 169) } else { @(78, 94, 108) }) }
        )
        foreach ($check in $checks) {
            $r = $check.Node.Current.BoundingRectangle
            if (![RigPanelWindow]::HasColorInRect(
                $handle, $shotFile, [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height,
                $check.Color[0], $check.Color[1], $check.Color[2], 6)) {
                throw "Switch state visual check failed for '$($check.Label)' in $(if ($isDark) { 'dark' } else { 'light' }) palette"
            }
        }

        # Clicking or sending Space/Enter to the disabled switch must do nothing and write no file.
        Click-Element $minimizedSwitch
        [RigPanelWindow]::Key($handle, 0x20)
        [RigPanelWindow]::Key($handle, 0x0d)
        Start-Sleep -Milliseconds 350
        $minimizedAfter = Wait-SmokeId 'start-minimized-to-tray'
        $minimizedAfterPattern = $minimizedAfter.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
        if ($minimizedAfter.Current.IsEnabled -or
            $minimizedAfterPattern.Current.ToggleState.ToString() -cne 'Off' -or
            [IO.File]::Exists($subSettingsFile)) {
            throw 'Disabled start-minimized-to-tray responded to pointer or keyboard activation'
        }

        # Tab from launch-on-startup must skip the disabled switch and land on show-battery-in-taskbar.
        Focus-SmokeNode (Wait-SmokeId 'launch-on-startup' -Enabled)
        [RigPanelWindow]::Key($handle, 0x09)
        Start-Sleep -Milliseconds 180
        [RigPanelWindow]::Key($handle, 0x20)
        Wait-Condition {
            ((Wait-SmokeId 'show-battery-in-taskbar').GetCurrentPattern(
                [System.Windows.Automation.TogglePattern]::Pattern)).Current.ToggleState.ToString() -ceq 'On'
        } 'Tab from launch-on-startup did not skip the disabled switch onto show-battery-in-taskbar'
        [RigPanelWindow]::Key($handle, 0x20)
        Wait-Condition {
            ((Wait-SmokeId 'show-battery-in-taskbar').GetCurrentPattern(
                [System.Windows.Automation.TogglePattern]::Pattern)).Current.ToggleState.ToString() -ceq 'Off'
        } 'Failed to restore show-battery-in-taskbar after Tab skip verification'

        # Turning off launch-on-startup clears the foreign command and re-enables start-minimized-to-tray.
        Click-Element (Wait-SmokeId 'launch-on-startup' -Enabled)
        [void](Wait-SmokeId 'start-minimized-to-tray' -Enabled)
        if ((Wait-SmokeId 'start-minimized-to-tray-help').Current.Name.Contains('已禁用')) {
            throw 'Clearing foreign startup command kept the disabled explanation'
        }

        [RigPanelWindow]::CloseOwnedWindow($handle, $subProcess.Id)
        Assert-SmokeExit $subProcess 'disabled switch sub-launch exit'
        Write-Output 'App Settings verified narrow/medium/wide breakpoints, switch track/thumb pixels across states, and disabled switch blocking.'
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

function Test-ExternalBatteryTrayGate {
    $utf8 = [Text.UTF8Encoding]::new($false)
    $subRunId = [guid]::NewGuid().ToString('N')
    $subData = Join-Path $OutputDir "data-$subRunId"
    $subPlugins = Join-Path $subData 'RigPanel\plugins'
    $subRunKey = "Software\RigPanel\NativeSmoke\$subRunId"
    $fixtureFile = Join-Path $subData 'battery-fixture.txt'
    $trayStateFile = Join-Path $subData 'tray-state.json'
    $pluginPath = Join-Path $subPlugins 'smoke.battery.rgp.luau'
    $savedProcess = $script:process
    $savedHandle = $script:handle
    $subProcess = $null
    [void][IO.Directory]::CreateDirectory($subPlugins)
    try {
        [IO.File]::WriteAllText((Join-Path $subData $isolationMarker), $subRunId)
        $registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($subRunKey)
        try {
            $registry.SetValue('KeepForSmoke', 'unchanged')
        } finally {
            $registry.Dispose()
        }
        $pluginSource = @'
--[[rigpanel
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "smoke.battery"
device = "合成无线鼠标"
short_name = "合成无线鼠标"
category = "mouse"
power_source = "battery"

capabilities = [
    { id = "power.battery", type = "battery_status", access = "read", readback = "exact" },
]

[match]
vid = 0xf104
pid = 0x5679
connection = "usb"

[hid]
interface = 0
usage_page = 0xff00
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x01
output_report_id = 0x01
]]
return {
    read = function(hid, id)
        return { percent = 82, charging = true }
    end,
}
'@
        [IO.File]::WriteAllText($pluginPath, $pluginSource, $utf8)
        [IO.File]::WriteAllText($fixtureFile, "connected=1`nepoch=1`nreading=82,charging", $utf8)

        $subProcess = Start-Smoke -DataDir $subData -RunIdValue $subRunId -ZeroPlugins `
            -AppearanceFile '' -BatteryFixtureFile $fixtureFile -TrayStateFile $trayStateFile
        $script:process = $subProcess
        $script:handle = Wait-VisibleSmokeWindow $subProcess 'external battery tray gate sub-launch'
        [void](Wait-Node '我的设备')
        [void](Wait-SmokeId 'enable-device-smoke.battery' -Enabled)

        # 1. Global taskbar battery switch OFF -> normal RigPanel tray icon.
        Wait-TrayState $trayStateFile $false 'RigPanel'
        Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
        Wait-BatteryHelp '启用后可在托盘查看支持设备的电量和充电状态。'

        # 2. Switch ON without grants -> NeedsAuthorization, normal tray icon.
        Click-Element (Wait-SmokeId 'show-battery-in-taskbar' -Enabled)
        Wait-BatteryHelp '缺少授权'
        Wait-TrayState $trayStateFile $false 'RigPanel'
        Save-Shot 'app-settings-battery-needs-auth'

        # 3. Grant ONLY read -> still NeedsAuthorization, normal tray icon.
        Click-Element (Wait-SmokeId 'back-from-app-settings' -Enabled)
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
        [void](Wait-SmokeId 'plugin-external')
        Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.battery' -AutomationId)
        [void](Wait-SmokeId 'direct-consent-title')
        if ((Wait-SmokeId 'direct-consent-background-battery').Current.IsEnabled) {
            throw 'Background battery checkbox was enabled without DirectHid read consent'
        }
        Set-ConsentCheckbox 'direct-consent-read' $true
        [void](Wait-SmokeId 'direct-consent-background-battery' -Enabled)
        Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
        Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on confirm'
        Wait-PluginResult '设备控制权限已更新'
        [RigPanelWindow]::Key($handle, 0x1b)
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
        Wait-BatteryHelp '缺少授权'
        Wait-TrayState $trayStateFile $false 'RigPanel'

        # 4. Grant background_battery with no confirmed reading -> AwaitingReading, normal tray icon.
        [IO.File]::WriteAllText($fixtureFile, "connected=1`nepoch=1`nreading=none", $utf8)
        Click-Element (Wait-SmokeId 'back-from-app-settings' -Enabled)
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
        [void](Wait-SmokeId 'plugin-external')
        Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.battery' -AutomationId)
        [void](Wait-SmokeId 'direct-consent-title')
        Set-ConsentCheckbox 'direct-consent-background-battery' $true
        Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
        Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on confirm'
        Wait-PluginResult '设备控制权限已更新'
        [RigPanelWindow]::Key($handle, 0x1b)
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
        Wait-BatteryHelp '等待读数'
        Wait-TrayState $trayStateFile $false 'RigPanel'
        Save-Shot 'app-settings-battery-awaiting'

        # 5. Confirmed charging reading -> App Settings and Tray display exact matching readout.
        [IO.File]::WriteAllText($fixtureFile, "connected=1`nepoch=1`nreading=82,charging", $utf8)
        Wait-BatteryHelp '托盘显示 合成无线鼠标 · 82% · 充电中'
        Wait-TrayState $trayStateFile $true '合成无线鼠标 · 82% · 充电中'
        Save-Shot 'app-settings-battery-available'

        # 6. Discharging transition -> both update immediately to discharging readout.
        [IO.File]::WriteAllText($fixtureFile, "connected=1`nepoch=1`nreading=47,discharging", $utf8)
        Wait-BatteryHelp '托盘显示 合成无线鼠标 · 47% · 未充电'
        Wait-TrayState $trayStateFile $true '合成无线鼠标 · 47% · 未充电'

        # 7. Ambiguous physical binding (connected=2) -> stale value cleared, normal tray icon.
        [IO.File]::WriteAllText($fixtureFile, "connected=2`nepoch=1`nreading=47,discharging", $utf8)
        Wait-BatteryHelp '等待读数'
        Wait-TrayState $trayStateFile $false 'RigPanel'

        # 8. Unique binding restored, then package content_sha256 changes -> NeedsAuthorization.
        [IO.File]::WriteAllText($fixtureFile, "connected=1`nepoch=2`nreading=64,discharging", $utf8)
        Wait-BatteryHelp '托盘显示 合成无线鼠标 · 64% · 未充电'
        Wait-TrayState $trayStateFile $true '合成无线鼠标 · 64% · 未充电'
        [IO.File]::AppendAllText($pluginPath, "`n-- fingerprint mutated`n", $utf8)
        Click-Element (Wait-SmokeId 'back-from-app-settings' -Enabled)
        [void](Wait-Node '我的设备')
        Click-Node '刷新'
        Wait-TrayState $trayStateFile $false 'RigPanel'
        [void](Wait-Node '刷新' -Enabled)
        Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
        Wait-BatteryHelp '缺少授权'

        # 9. Re-grant under new sha256, then revoke ONLY background_battery (advances grant_generation).
        [IO.File]::WriteAllText($fixtureFile, "connected=1`nepoch=2`nreading=55,charging", $utf8)
        Click-Element (Wait-SmokeId 'back-from-app-settings' -Enabled)
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
        [void](Wait-SmokeId 'plugin-external')
        Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.battery' -AutomationId)
        [void](Wait-SmokeId 'direct-consent-title')
        Set-ConsentCheckbox 'direct-consent-read' $true
        [void](Wait-SmokeId 'direct-consent-background-battery' -Enabled)
        Set-ConsentCheckbox 'direct-consent-background-battery' $true
        Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
        Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on confirm'
        Wait-PluginResult '设备控制权限已更新'
        Wait-TrayState $trayStateFile $true '合成无线鼠标 · 55% · 充电中'
        Start-Sleep -Milliseconds 150

        Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.battery' -AutomationId)
        [void](Wait-SmokeId 'direct-consent-title')
        Set-ConsentCheckbox 'direct-consent-background-battery' $false
        Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
        Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on confirm'
        Wait-PluginResult '设备控制权限已更新'
        Wait-TrayState $trayStateFile $false 'RigPanel'
        [RigPanelWindow]::Key($handle, 0x1b)
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
        Wait-BatteryHelp '缺少授权'

        # 10. Re-grant background_battery, then disable global taskbar battery switch -> normal tray icon.
        Click-Element (Wait-SmokeId 'back-from-app-settings' -Enabled)
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
        [void](Wait-SmokeId 'plugin-external')
        Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.battery' -AutomationId)
        [void](Wait-SmokeId 'direct-consent-title')
        Set-ConsentCheckbox 'direct-consent-background-battery' $true
        Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
        Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on confirm'
        Wait-PluginResult '设备控制权限已更新'
        [RigPanelWindow]::Key($handle, 0x1b)
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
        Wait-BatteryHelp '托盘显示 合成无线鼠标 · 55% · 充电中'
        Wait-TrayState $trayStateFile $true '合成无线鼠标 · 55% · 充电中'
        Click-Element (Wait-SmokeId 'show-battery-in-taskbar' -Enabled)
        Wait-TrayState $trayStateFile $false 'RigPanel'
        Wait-BatteryHelp '启用后可在托盘查看支持设备的电量和充电状态。'

        [RigPanelWindow]::CloseOwnedWindow($handle, $subProcess.Id)
        Assert-SmokeExit $subProcess 'external battery tray gate sub-launch exit'
        Write-Output 'External plugin 4-condition taskbar battery gate verified across grants, generations, sha256 changes, unique binding, and readouts.'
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


