function Assert-TitlebarControls {
    [void](Wait-SmokeId 'window-titlebar')
    foreach ($pair in @(
        @('window-minimize', '最小化'),
        @('window-maximize', '最大化'),
        @('window-close', '关闭')
    )) {
        $btn = Wait-SmokeId $pair[0] -Enabled
        if ($btn.Current.ControlType -ne [System.Windows.Automation.ControlType]::Button -or
            $btn.Current.Name -cne $pair[1]) {
            throw "Titlebar control '$($pair[0])' expected Button '$($pair[1])', got '$($btn.Current.ControlType.ProgrammaticName)' '$($btn.Current.Name)'"
        }
    }
}

function Test-SharedHome {
    Assert-TitlebarControls
    $initial = [RigPanelWindow]::ClientBounds($handle)
    if (!$RenderDpi -and ($initial.Width -ne [Math]::Round(960 * $uiScale) -or
                          $initial.Height -ne [Math]::Round(700 * $uiScale))) {
        throw "Default client is $($initial.Width)x$($initial.Height) at scale $uiScale (expected 960x700 DIP)"
    }
    [RigPanelWindow]::ResizeClient($handle, 300, 250, $uiScale)
    $minimum = [RigPanelWindow]::ClientBounds($handle)
    if ([Math]::Abs($minimum.Width / $uiScale - 520) -gt 1 -or
        [Math]::Abs($minimum.Height / $uiScale - 400) -gt 1) {
        throw "Windows did not clamp the window to the 520x400 minimum ($minimum)"
    }
    foreach ($width in @(520, 639, 640, 641, 960, 1039, 1040, 1041, 1119, 1120, 1121, 1200, 1280)) {
        $height = if ($width -eq 520) { 400 } else { 700 }
        $client = Set-SharedViewport $width $height
        Assert-SharedLeft (Wait-Node '我的设备') $client
        Assert-SharedLeft (Wait-SmokeId 'device-card-fixture.amp') $client
        if ($width -in @(520, 960, 1280)) { Save-Shot "shared-home-${width}x${height}" }
        if ($width -eq 520) {
            $label = '离线测试音频盒 · 带有很长中文名称的合成桌面设备（只读）'
            [void](Scroll-ToPluginNode $label)
            Save-Shot 'shared-long-model-name'
            [RigPanelWindow]::Scroll($handle, 40)
            [void](Wait-SmokeId 'device-card-fixture.amp')
        }
    }
    Write-Output "Home title and first card align at 13 client widths, renderer $uiScale / native $([RigPanelWindow]::Scale($handle))."
}


function Test-SharedDetail {
    $tab = [System.Windows.Automation.ControlType]::TabItem
    $group = Wait-SmokeId 'device-tabs'
    if ($group.Current.Name -cne '设备设置页面' -or $group.Current.ControlType -ne [System.Windows.Automation.ControlType]::Tab) {
        throw 'Device tabs did not expose a named Tab group'
    }
    $client = Set-SharedViewport 1280 700
    Assert-SharedLeft (Wait-SmokeId 'settings-back') $client
    Assert-SharedLeft (Wait-SmokeId 'tab-adjust') $client
    $adjust = (Wait-SmokeId 'detail-body').Current.BoundingRectangle
    Assert-SharedLeft (Wait-SmokeId 'detail-body') $client
    Focus-SmokeNode (Wait-SmokeId 'tab-adjust')
    [RigPanelWindow]::Key($handle, 0x27) # Right: move without activating
    Assert-SelectedItem 'tab-adjust' $tab $true
    Assert-SelectedItem 'tab-equalizer' $tab $false
    Save-Shot 'shared-tab-focus'
    if ($uiScale -eq 1) {
        $bounds = (Wait-SmokeId 'tab-equalizer').Current.BoundingRectangle
        $pixels = [RigPanelWindow]::FocusPixelsAbove(
            $handle, (Join-Path $OutputDir 'shared-tab-focus.png'), $bounds.X + $bounds.Width / 2, $bounds.Y, $uiScale)
        if ($pixels -ne 2) { throw "Keyboard focus is $pixels opaque pixels above the tab (expected 2)" }
    }
    [RigPanelWindow]::Key($handle, 0x0d)
    Wait-Condition { try { Assert-SelectedItem 'tab-equalizer' $tab $true; $true } catch { $false } } 'Enter did not activate the focused equalizer tab'
    $eq = (Wait-SmokeId 'detail-body').Current.BoundingRectangle
    if ($eq.Left -ne $adjust.Left -or $eq.Width -ne $adjust.Width) {
        throw "Changing tabs moved detail edges: $adjust -> $eq"
    }
    Save-Shot 'shared-detail-equalizer'
    [void](Set-SharedViewport 520 400)
    [RigPanelWindow]::Scroll($handle, -4)
    Assert-SharedLeft (Wait-SmokeId 'tab-adjust') ([RigPanelWindow]::ClientBounds($handle))
    Save-Shot 'shared-detail-equalizer-520-scrolled'
    [void](Set-SharedViewport 1280 700)
    Invoke-NodeKey (Wait-SmokeId 'tab-equalizer') 0x25
    Assert-SelectedItem 'tab-equalizer' $tab $true
    [RigPanelWindow]::Key($handle, 0x20)
    Wait-Condition { try { Assert-SelectedItem 'tab-adjust' $tab $true; $true } catch { $false } } 'Space did not activate the focused settings tab'
    [RigPanelWindow]::Scroll($handle, 30)
    Save-Shot 'shared-detail-general'
    Write-Output "Detail TabItem selection, Right/Left + Enter/Space, scroll and fixed content edges verified ($($eq.Width / $uiScale) DIP wide)."
}


function Test-SharedTheme {
    $group = Wait-SmokeId 'app-theme'
    if ($group.Current.Name -cne '主题' -or $group.Current.ControlType -ne [System.Windows.Automation.ControlType]::Group) {
        throw 'Theme choices did not expose their named Group control'
    }
    $radio = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::RadioButton)
    $choices = $group.FindAll([System.Windows.Automation.TreeScope]::Descendants, $radio)
    if ($choices.Count -ne 3) { throw "The named theme group contains $($choices.Count) radio buttons" }
    # Enter via the ordinary tab chain, without focusing a radio through UIA.
    Focus-SmokeNode (Wait-SmokeId 'back-from-app-settings' -Enabled)
    [RigPanelWindow]::Key($handle, 0x09)
    Wait-FocusedId 'app-theme-system'
    Start-Sleep -Milliseconds 80
    Save-Shot 'shared-radio-focus'
    if ($uiScale -eq 1) {
        $bounds = (Wait-SmokeId 'app-theme-system').Current.BoundingRectangle
        $file = Join-Path $OutputDir 'shared-radio-focus.png'
        $x = $bounds.X + $bounds.Width / 2
        $y = $bounds.Y
        $border = [RigPanelWindow]::ColorAt($handle, $file, $x, $y)
        $fill = [RigPanelWindow]::ColorAt($handle, $file, $x, ($y + 3))
        $ring = [RigPanelWindow]::FocusPixelsAbove($handle, $file, $x, $y, 1)
        $isDark = [RigPanelWindow]::ReadCanvasPixel($handle, $file).GetBrightness() -lt 0.5
        $expectedBorder = if ($isDark) { 'd4f33b' } else { 'd64515' }
        $subtle = if ($isDark) { '1e2614' } else { 'fcece6' }
        if ($border -ne $expectedBorder -or $fill -ne $subtle -or $ring -ne 2) {
            throw "Focused, selected theme radio: edge $border, fill $fill, outer ring $ring px (expected $expectedBorder, $subtle, 2 px)"
        }
    }
    [RigPanelWindow]::Key($handle, 0x27) # Right: system -> light
    Assert-SavedSettings $false $false $false 'exit' 'light'
    [RigPanelWindow]::Key($handle, 0x28) # Down: light -> dark
    Assert-SavedSettings $false $false $false 'exit' 'dark'
    [RigPanelWindow]::Key($handle, 0x27) # Right wraparound: dark -> system
    Assert-SavedSettings $false $false $false 'exit' 'system'
    [RigPanelWindow]::Key($handle, 0x25) # Left wraparound: system -> dark
    Assert-SavedSettings $false $false $false 'exit' 'dark'
    [RigPanelWindow]::Key($handle, 0x26) # Up: dark -> light
    Assert-SavedSettings $false $false $false 'exit' 'light'

    $beforeTime = [IO.File]::GetLastWriteTimeUtc($settingsFile)
    $beforeContent = [IO.File]::ReadAllText($settingsFile)
    [RigPanelWindow]::Key($handle, 0x20)
    Click-Element (Wait-SmokeId 'app-theme-light' -Enabled)
    Start-Sleep -Milliseconds 400
    Assert-ThemeChoices 'light'
    if ([IO.File]::GetLastWriteTimeUtc($settingsFile) -ne $beforeTime -or
        [IO.File]::ReadAllText($settingsFile) -cne $beforeContent) {
        throw 'Reselecting the active theme wrote to app-settings.json'
    }

    Invoke-NodeKey (Wait-SmokeId 'app-theme-dark' -Enabled) 0x20 # Space on focused unselected radio
    Assert-SavedSettings $false $false $false 'exit' 'dark'
    Wait-FocusedId 'app-theme-dark'
    [RigPanelWindow]::Key($handle, 0x25) # Left: dark -> light
    Assert-SavedSettings $false $false $false 'exit' 'light'
    Wait-FocusedId 'app-theme-light'
    [RigPanelWindow]::Key($handle, 0x25) # Left: light -> system
    Assert-SavedSettings $false $false $false 'exit' 'system'
    Save-Shot 'shared-app-theme'
}


function Assert-NoBundledPluginUi {
    if (@(Find-SmokeId 'plugin-bundled').Count -ne 0 -or
        @(Find-Node '随附插件').Count -ne 0 -or
        @(Find-Node 'Sony INZONE H6 Air').Count -ne 0) {
        throw 'Retired bundled plugins UI remained visible'
    }
}

function Assert-NoHomeExternalCapsule {
    if (@(Find-Node '外部插件').Count -ne 0) {
        throw 'Home device card must not display the retired 外部插件 capsule'
    }
}

function Set-DeveloperMode([bool]$Enabled) {
    Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
    [void](Wait-Node '应用设置')
    $toggle = Wait-SmokeId 'developer-mode' -Enabled
    $pattern = $toggle.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
    $expected = if ($Enabled) { 'On' } else { 'Off' }
    if ($pattern.Current.ToggleState.ToString() -cne $expected) {
        Click-Element $toggle
        Wait-Condition {
            $node = @(Find-SmokeId 'developer-mode')
            $node.Count -eq 1 -and
                $node[0].GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState.ToString() -ceq $expected
        } "Developer mode toggle did not switch to $expected"
    }
    Click-Element (Wait-SmokeId 'nav-devices' -Enabled)
    [void](Wait-Node '我的设备')
}

function Test-SharedPluginPages {
    $group = Wait-SmokeId 'plugin-tabs'
    if ($group.Current.Name -cne '插件管理页面') { throw 'Plugin tabs did not expose their group name' }
    Move-LocalPluginListToStart
    Assert-NoBundledPluginUi
    $debugToggle = Scroll-ToPluginNode 'plugin-debug-toggle' -AutomationId
    if ($debugToggle.Current.Name -cne '展开调试输出') {
        throw 'Debug output did not start collapsed at the bottom of the local plugin list'
    }
    Move-LocalPluginListToStart
    Save-Shot 'shared-local-plugins'

    Click-Element (Wait-SmokeId 'plugin-template' -Enabled)
    [void](Wait-SmokeId 'plugin-template-name' -Enabled)
    Wait-FocusedId 'plugin-template-name'
    [void](Set-SharedViewport 520 400)
    Save-Shot 'shared-plugin-template'

    $expectedTabOrder = @(
        @{ Id = 'plugin-template-vid'; Role = $null; Name = $null },
        @{ Id = 'plugin-template-pid'; Role = $null; Name = $null },
        @{ Id = $null; Role = [System.Windows.Automation.ControlType]::RadioButton; Name = '解码耳放' },
        @{ Id = $null; Role = [System.Windows.Automation.ControlType]::RadioButton; Name = '有线供电' },
        @{ Id = 'plugin-template-cancel'; Role = $null; Name = $null },
        @{ Id = 'plugin-template-confirm'; Role = $null; Name = $null }
    )
    foreach ($expected in $expectedTabOrder) {
        $label = if ($expected.Id) { $expected.Id } else { $expected.Name }
        [RigPanelWindow]::Key($handle, 0x09)
        Wait-Condition {
            try {
                $item = [System.Windows.Automation.AutomationElement]::FocusedElement
                if ($expected.Id) {
                    $item.Current.AutomationId -ceq $expected.Id
                } else {
                    $item.Current.ControlType -eq $expected.Role -and $item.Current.Name -ceq $expected.Name
                }
            } catch {
                $false
            }
        } "Template Tab traversal did not land on expected control ($label)"
        Assert-KeyboardVisible $label
    }
    Save-Shot 'shared-plugin-template-actions'
    $reverseExpected = @($expectedTabOrder[($expectedTabOrder.Count - 2)..0]) + @(@{ Id = 'plugin-template-name'; Role = $null; Name = $null })
    foreach ($expected in $reverseExpected) {
        $label = if ($expected.Id) { $expected.Id } else { $expected.Name }
        Key-Ctrl '+{TAB}'
        Wait-Condition {
            try {
                $item = [System.Windows.Automation.AutomationElement]::FocusedElement
                if ($expected.Id) {
                    $item.Current.AutomationId -ceq $expected.Id
                } else {
                    $item.Current.ControlType -eq $expected.Role -and $item.Current.Name -ceq $expected.Name
                }
            } catch {
                $false
            }
        } "Template Shift+Tab traversal did not land on expected control ($label)"
    }
    Wait-FocusedId 'plugin-template-name'
    Assert-KeyboardVisible 'plugin-template-name'
    Save-Shot 'shared-plugin-template-return-focus'
    [RigPanelWindow]::Key($handle, 0x1b)
    Wait-Condition { @(Find-SmokeId 'plugin-template-form').Count -eq 0 } 'Escape did not cancel the template form'
    Wait-FocusedId 'plugin-template'

    # Re-open from keyboard, complete creation, and verify focus returns to the entry button.
    [RigPanelWindow]::Key($handle, 0x20)
    [void](Wait-SmokeId 'plugin-template-name' -Enabled)
    Wait-FocusedId 'plugin-template-name'
    if ([IO.File]::Exists($openPathFile)) { [IO.File]::Delete($openPathFile) }
    $nameField = (Wait-SmokeId 'plugin-template-name' -Enabled).GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $nameField.SetValue('烟测模板设备')
    $vidField = (Wait-SmokeId 'plugin-template-vid' -Enabled).GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $vidField.SetValue('F199')
    $pidField = (Wait-SmokeId 'plugin-template-pid' -Enabled).GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $pidField.SetValue('0019')
    (Wait-SmokeId 'plugin-template-pid' -Enabled).SetFocus()
    Wait-FocusedId 'plugin-template-pid'
    $confirmSteps = @(
        @{ Role = [System.Windows.Automation.ControlType]::RadioButton; Name = '解码耳放' },
        @{ Role = [System.Windows.Automation.ControlType]::RadioButton; Name = '有线供电' },
        @{ Id = 'plugin-template-cancel' },
        @{ Id = 'plugin-template-confirm' }
    )
    foreach ($step in $confirmSteps) {
        [RigPanelWindow]::Key($handle, 0x09)
        Wait-Condition {
            try {
                $item = [System.Windows.Automation.AutomationElement]::FocusedElement
                if ($step.Id) {
                    $item.Current.AutomationId -ceq $step.Id
                } else {
                    $item.Current.ControlType -eq $step.Role -and $item.Current.Name -ceq $step.Name
                }
            } catch {
                $false
            }
        } "Keyboard Tab to submit template did not land on $(if ($step.Id) { $step.Id } else { $step.Name })"
    }
    Assert-KeyboardVisible 'plugin-template-confirm'
    [RigPanelWindow]::Key($handle, 0x20)
    Wait-PluginResult '插件模板已创建'
    Wait-FocusedId 'plugin-template'
    Wait-Condition { (Read-ProbeFile $openPathFile) -ne '' } 'Template completion did not open generated file path'
    $createdTemplate = Read-ProbeFile $openPathFile
    if (![IO.File]::Exists($createdTemplate)) {
        throw "Generated template file was not created at '$createdTemplate'"
    }
    [void](Set-SharedViewport 1280 700)
    Click-Element (Wait-SmokeId 'dismiss-plugin-result' -Enabled)
    Wait-Condition { @(Find-SmokeId 'plugin-result-title').Count -eq 0 } 'Template banner did not dismiss'
    [IO.File]::Delete($createdTemplate)
    Click-Element (Wait-SmokeId 'plugin-list-refresh' -Enabled)
    [void](Wait-SmokeId 'plugin-list-refresh' -Enabled)
    $decl = Join-Path ([IO.Path]::GetDirectoryName($createdTemplate)) 'rigpanel.d.luau'
    if ([IO.File]::Exists($decl)) { [IO.File]::Delete($decl) }
    Click-Element (Wait-SmokeId 'plugin-list-refresh' -Enabled)
    [void](Wait-SmokeId 'plugin-template' -Enabled)

    [void](Set-SharedViewport 960 700)
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    [void](Wait-SmokeId 'source-tabs')
    Assert-SelectedItem 'plugin-sources-tab' ([System.Windows.Automation.ControlType]::TabItem) $true
    Save-Shot 'shared-plugin-source'
    Focus-SmokeNode (Wait-SmokeId 'plugin-source-catalog-tab')
    [RigPanelWindow]::Key($handle, 0x27)
    [RigPanelWindow]::Key($handle, 0x0d)
    [void](Wait-SmokeId 'plugin-source-list-title')
    Assert-SelectedItem 'plugin-source-settings-tab' ([System.Windows.Automation.ControlType]::TabItem) $true
    # Activate twice from the keyboard, without moving focus again through UIA.
    [RigPanelWindow]::Key($handle, 0x25)
    [RigPanelWindow]::Key($handle, 0x20)
    Wait-Condition {
        try { Assert-SelectedItem 'plugin-source-catalog-tab' ([System.Windows.Automation.ControlType]::TabItem) $true; $true } catch { $false }
    } 'The source tabs lost keyboard focus after switching to source settings'
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    [void](Wait-SmokeId 'plugin-template')
}


