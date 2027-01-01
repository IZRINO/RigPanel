param(
    [string]$OutputDir = (Join-Path $env:TEMP ('rigpanel-ui-' + [guid]::NewGuid().ToString('N'))),
    [ValidateSet('system', 'dark', 'light')][string]$Theme = 'system',
    [string[]]$Suite,
    [switch]$SkipBuild,
    [switch]$PluginSourcesOnly,
    [switch]$MicrophoneGainOnly,
    [switch]$PresetGroupsOnly,
    [switch]$SharedUiOnly,
    [switch]$AppSettingsOnly,
    [switch]$ZeroPluginsOnly,
    [ValidateSet(96, 120, 144)][int]$RenderDpi
)

$ErrorActionPreference = 'Stop'
$validSuites = @(
    'full', 'shared-ui', 'home', 'app-settings', 'about',
    'controls', 'preset-groups', 'microphone-gain', 'plugins',
    'plugin-sources', 'lifecycle', 'zero-plugins', 'workbench', 'automation'
)
$legacyModes = @($PluginSourcesOnly, $MicrophoneGainOnly, $PresetGroupsOnly, $SharedUiOnly, $AppSettingsOnly, $ZeroPluginsOnly | Where-Object { $_ })
if ($legacyModes.Count -gt 1) {
    throw 'Smoke mode switches (-PluginSourcesOnly, -MicrophoneGainOnly, -PresetGroupsOnly, -SharedUiOnly, -AppSettingsOnly, -ZeroPluginsOnly) are mutually exclusive'
}
$hasSuite = $PSBoundParameters.ContainsKey('Suite')
if ($hasSuite -and $legacyModes.Count -gt 0) {
    throw '-Suite cannot be combined with legacy mode switches (-PluginSourcesOnly, -MicrophoneGainOnly, -PresetGroupsOnly, -SharedUiOnly, -AppSettingsOnly, -ZeroPluginsOnly)'
}
$selectedSuites = [Collections.Generic.List[string]]::new()
if ($hasSuite) {
    foreach ($entry in $Suite) {
        if ($null -eq $entry) { continue }
        foreach ($part in ($entry -split ',')) {
            $name = $part.Trim().ToLowerInvariant()
            if (!$name) {
                throw "Empty suite name in -Suite. Valid suites: $($validSuites -join ', ')"
            }
            if ($validSuites -notcontains $name) {
                throw "Unknown suite '$name'. Valid suites: $($validSuites -join ', ')"
            }
            if (!$selectedSuites.Contains($name)) {
                $selectedSuites.Add($name)
            }
        }
    }
    if ($selectedSuites.Count -eq 0) {
        throw "No suites specified in -Suite. Valid suites: $($validSuites -join ', ')"
    }
    if ($selectedSuites.Contains('full') -and $selectedSuites.Count -gt 1) {
        throw "Suite 'full' cannot be combined with other suites"
    }
} elseif ($PluginSourcesOnly) {
    $selectedSuites.Add('plugin-sources')
} elseif ($MicrophoneGainOnly) {
    $selectedSuites.Add('microphone-gain')
} elseif ($PresetGroupsOnly) {
    $selectedSuites.Add('preset-groups')
} elseif ($SharedUiOnly) {
    $selectedSuites.Add('shared-ui')
} elseif ($AppSettingsOnly) {
    $selectedSuites.Add('app-settings')
} elseif ($ZeroPluginsOnly) {
    $selectedSuites.Add('zero-plugins')
} else {
    $selectedSuites.Add('full')
}

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase, System.Drawing, System.Windows.Forms
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem

. (Join-Path $PSScriptRoot 'smoke\win32.ps1')
. (Join-Path $PSScriptRoot 'smoke\uia.ps1')
. (Join-Path $PSScriptRoot 'smoke\process.ps1')
. (Join-Path $PSScriptRoot 'smoke\shared-ui.ps1')
. (Join-Path $PSScriptRoot 'smoke\app-settings.ps1')
. (Join-Path $PSScriptRoot 'smoke\plugins.ps1')
. (Join-Path $PSScriptRoot 'smoke\controls.ps1')
. (Join-Path $PSScriptRoot 'smoke\sources.ps1')
. (Join-Path $PSScriptRoot 'smoke\zero-plugins.ps1')
. (Join-Path $PSScriptRoot 'smoke\workbench.ps1')
. (Join-Path $PSScriptRoot 'smoke\automation.ps1')

$root = Split-Path -Parent $PSScriptRoot
$testName = 'panel::smoke::native_desktop_smoke'
if ($SkipBuild) {
    $worker = Join-Path $root 'target\debug\rigpanel-worker-fixture.exe'
    if (!(Test-Path -LiteralPath $worker -PathType Leaf)) {
        throw "SkipBuild requested, but mock HID worker fixture is missing: $worker. Run without -SkipBuild first."
    }
    $depsDir = Join-Path $root 'target\debug\deps'
    $buildOutDir = Join-Path $root 'target\debug\build\rigpanel-desktop'
    $candidateBins = [Collections.Generic.List[IO.FileInfo]]::new()
    if (Test-Path -LiteralPath $depsDir -PathType Container) {
        foreach ($item in (Get-ChildItem -LiteralPath $depsDir -Filter 'rigpanel_desktop-*.exe' -File -ErrorAction SilentlyContinue)) {
            $candidateBins.Add($item)
        }
    }
    if (Test-Path -LiteralPath $buildOutDir -PathType Container) {
        foreach ($outDir in (Get-ChildItem -LiteralPath $buildOutDir -Directory -ErrorAction SilentlyContinue)) {
            $outPath = Join-Path $outDir.FullName 'out'
            if (Test-Path -LiteralPath $outPath -PathType Container) {
                foreach ($item in (Get-ChildItem -LiteralPath $outPath -Filter 'rigpanel_desktop-*.exe' -File -ErrorAction SilentlyContinue)) {
                    $candidateBins.Add($item)
                }
            }
        }
    }
    $binaryItem = $candidateBins |
        Where-Object { $_.Name -cmatch '^rigpanel_desktop-[0-9a-f]+\.exe$' } |
        Sort-Object LastWriteTimeUtc -Descending |
        Select-Object -First 1
    if (!$binaryItem) {
        throw "SkipBuild requested, but no desktop test executable (rigpanel_desktop-*.exe) was found in '$depsDir' or '$buildOutDir\*\out'. Run without -SkipBuild first."
    }
    $binary = $binaryItem.FullName
    Write-Output "Skipping build; reusing worker='$worker' and test binary='$binary'."
} else {
    Push-Location $root
    try {
        $artifacts = cargo build --locked -p rigpanel-worker --features test-fixtures --bin rigpanel-worker-fixture --message-format json
        if ($LASTEXITCODE -ne 0) { throw 'Could not build the mock HID worker fixture' }
        $worker = $artifacts | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
            Where-Object { $_.executable -and $_.target.name -eq 'rigpanel-worker-fixture' -and !$_.profile.test } |
            Select-Object -Last 1 -ExpandProperty executable
        if (!$worker) { throw 'Mock HID worker fixture not found' }
        $artifacts = cargo test --locked -p rigpanel-desktop --no-run --message-format json
        if ($LASTEXITCODE -ne 0) { throw 'Could not build the desktop test executable' }
        $binary = $artifacts | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
            Where-Object { $_.executable -and $_.target.name -eq 'rigpanel-desktop' -and $_.profile.test } |
            Select-Object -Last 1 -ExpandProperty executable
        if (!$binary) { throw 'Desktop test executable not found' }
    } finally {
        Pop-Location
    }
}

$hostThemeBefore = Read-HostAppsUseLightTheme
$OutputDir = [IO.Path]::GetFullPath($OutputDir)
$isolationMarker = '.rigpanel-native-smoke'

function Resize-SmokeWindow([int]$Width, [int]$Height) {
    [RigPanelWindow]::Resize($script:handle, $Width, $Height)
    if ($RenderDpi) {
        $expectedW = [int][Math]::Ceiling($Width * $script:uiScale)
        $expectedH = [int][Math]::Ceiling($Height * $script:uiScale)
        $actual = [RigPanelWindow]::WindowBounds($script:handle)
        if ($actual.Width -lt $expectedW -or $actual.Height -lt $expectedH) {
            $work = [RigPanelWindow]::WorkArea($script:handle)
            Write-Warning "Window clamped at render scale $($script:uiScale): requested ${Width}x${Height} DIP (${expectedW}x${expectedH} px), got $($actual.Width)x$($actual.Height) px (work area $($work.Width)x$($work.Height) px)."
        }
    }
}

function Start-SmokeSession([string]$SuiteName, [switch]$ZeroPlugins, [switch]$MicrophoneGain) {
    $stage = if ($ZeroPlugins) { 'zero-plugins home' } else { 'start' }
    $script:process = Start-Smoke -ZeroPlugins:$ZeroPlugins -MicrophoneGain:$MicrophoneGain
    $script:handle = Wait-VisibleSmokeWindow $script:process $stage
    $script:uiScale = if ($RenderDpi) { $RenderDpi / 96.0 } else { [RigPanelWindow]::Scale($script:handle) }
    $os = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
    $osMajor = if ([int]$os.CurrentBuild -ge 22000) { 11 } else { 10 }
    Write-Output "Windows $osMajor $($os.DisplayVersion) $($os.CurrentBuild).$($os.UBR), native scale $([RigPanelWindow]::Scale($script:handle)), render scale $($script:uiScale), theme $Theme."
    if ($RenderDpi -and !$ZeroPlugins) {
        $work = [RigPanelWindow]::WorkArea($script:handle)
        Write-Output "Work area: $($work.Width)x$($work.Height) px ($([Math]::Round($work.Width / $script:uiScale, 1))x$([Math]::Round($work.Height / $script:uiScale, 1)) DIP at render scale $($script:uiScale))."
        if ($SuiteName -eq 'full') {
            $maxW = [int][Math]::Ceiling(1250 * $script:uiScale)
            $maxH = [int][Math]::Ceiling(960 * $script:uiScale)
            if ($maxW -gt $work.Width -or $maxH -gt $work.Height) {
                Write-Warning "Full smoke max outer window 1250x960 DIP (${maxW}x${maxH} px at render scale $($script:uiScale)) exceeds work area $($work.Width)x$($work.Height) px; Windows may clamp windows during layout checks."
            }
        }
    }
    if (!$ZeroPlugins) {
        $script:quotedExe = '"{0}"' -f $script:process.MainModule.FileName
    }
    [void](Wait-Node '我的设备')
}

function Invoke-SmokeHomeLayout {
    $amp = '打开 测试耳放 的设置'
    $mouse = '检测 测试无线鼠标 的状态'
    Resize-SmokeWindow 540 700
    Wait-Condition {
        (Wait-Node $mouse).Current.BoundingRectangle.Top -gt (Wait-Node $amp).Current.BoundingRectangle.Top
    } 'Expected a single column at the narrow viewport'
    [void](Wait-Node '18%')
    Save-Shot 'home-narrow'
    [RigPanelWindow]::Scroll($handle, -8)
    [void](Wait-Node '允许操控设备')
    [void](Wait-Node '离线')
    Save-Shot 'home-narrow-scrolled'
    [RigPanelWindow]::Scroll($handle, 12)

    Resize-SmokeWindow 960 760
    Start-Sleep -Milliseconds 220
    $a = (Wait-Node $amp).Current.BoundingRectangle
    $b = (Wait-Node $mouse).Current.BoundingRectangle
    $c = (Wait-Node '测试磁轴键盘').Current.BoundingRectangle
    if ($a.Top -ne $b.Top -or $b.X -le $a.X -or $c.Top -le $a.Bottom) { throw 'Expected two columns' }
    Save-Shot 'home-medium'

    Resize-SmokeWindow 1250 800
    Start-Sleep -Milliseconds 220
    $a = (Wait-Node $amp).Current.BoundingRectangle
    $b = (Wait-Node $mouse).Current.BoundingRectangle
    $c = (Wait-Node '测试磁轴键盘').Current.BoundingRectangle
    if ($a.Top -ne $b.Top -or $c.X -le $b.X -or $c.Top -ge $a.Bottom) { throw 'Expected three columns' }
    Save-Shot 'home-wide'
}

function Set-SmokeAppSettingsForRestart {
    $button = [System.Windows.Automation.ControlType]::Button
    $radio = [System.Windows.Automation.ControlType]::RadioButton
    Invoke-NodeKey (Wait-Node '开机自启动' $button -Enabled) 0x20 # Space
    Assert-SavedSettings $true $false $false 'exit'
    Click-Element (Wait-Node '自启动时最小化到托盘' $button -Enabled)
    Assert-SavedSettings $true $true $false 'exit'
    Click-Element (Wait-Node '任务栏显示设备电量' $button -Enabled)
    Assert-SavedSettings $true $true $true 'exit'
    Invoke-NodeKey (Wait-Node '隐藏到托盘' $radio -Enabled) 0x20
    Assert-SavedSettings $true $true $true 'minimize_to_tray'
    Click-Element (Wait-Node '开机自启动' $button -Enabled)
    Assert-SavedSettings $false $true $true 'minimize_to_tray'
    Click-Element (Wait-Node '开机自启动' $button -Enabled)
    Assert-SavedSettings $true $true $true 'minimize_to_tray'
}

function Invoke-SmokeAppSettingsFlow {
    $button = [System.Windows.Automation.ControlType]::Button
    $gear = Wait-SmokeId 'nav-app-settings' -Enabled
    [void](Wait-Node '刷新' $button -Enabled)
    Focus-SmokeNode $gear
    Save-Shot 'home-settings-focus'
    [RigPanelWindow]::Key($handle, 0x0d) # Enter
    [void](Wait-Node '应用设置')
    [void](Wait-Node '系统')
    Assert-SettingsControls $false $false $false $true
    Assert-ThemeChoices 'system'
    if ($null -ne (Read-SmokeRunValue)) { throw 'The fresh profile registered startup' }
    Save-Shot 'app-settings-defaults'
    if ($Theme -eq 'system') {
        $startupCanvas = [RigPanelWindow]::ReadCanvasPixel($handle, (Join-Path $OutputDir 'app-settings-defaults.png'))
    }
    Test-SharedTheme
    Click-Element (Wait-SmokeId 'nav-devices' -Enabled)
    [void](Wait-Node '我的设备')
    Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
    Set-SmokeAppSettingsForRestart
    Save-Shot 'app-settings-saved'
    Write-Output 'App settings verified with keyboard and UI Automation, versioned persistence, and isolated Run enable/update/remove.'

    if ($Theme -eq 'system') {
        $startupTheme = if ($startupCanvas.GetBrightness() -lt 0.5) { 'dark' } else { 'light' }
        $restartTheme = if ($startupTheme -eq 'dark') { 'light' } else { 'dark' }
        # Leave the canvas in the opposite palette before restoring the system choice.
        foreach ($choice in @($startupTheme, $restartTheme)) {
            Click-Element (Wait-SmokeId "app-theme-$choice" -Enabled)
            Assert-SavedSettings $true $true $true 'minimize_to_tray' $choice
            Save-Shot "app-theme-$choice" -ExpectedTheme $choice
        }
        Click-Element (Wait-SmokeId 'app-theme-system' -Enabled)
        Assert-SavedSettings $true $true $true 'minimize_to_tray' 'system'
        Save-Shot 'app-theme-system'
        $restoredCanvas = [RigPanelWindow]::ReadCanvasPixel($handle, (Join-Path $OutputDir 'app-theme-system.png'))
        if ($restoredCanvas.ToArgb() -ne $startupCanvas.ToArgb()) {
            throw 'System theme did not restore the startup canvas color'
        }
        Test-SystemAppearanceFollow $startupTheme
        $restartCanvasTheme = $restartTheme
    } else {
        $restartTheme = if ($Theme -eq 'dark') { 'light' } else { 'dark' }
        $restartCanvasTheme = $Theme
    }
    Invoke-NodeKey (Wait-SmokeId "app-theme-$restartTheme" -Enabled) 0x20 # Space
    Assert-SavedSettings $true $true $true 'minimize_to_tray' $restartTheme
    Save-Shot 'app-theme-before-restart' -ExpectedTheme $restartCanvasTheme
    Write-Output "Theme verified with exclusive radio selection, Space activation, saved $restartTheme preference and $restartCanvasTheme canvas."
    return @{ RestartTheme = $restartTheme; RestartCanvasTheme = $restartCanvasTheme }
}

function Invoke-SmokeAboutFlow {
    $button = [System.Windows.Automation.ControlType]::Button
    $text = [System.Windows.Automation.ControlType]::Text
    [void](Scroll-ToSettingsNode '关于 RigPanel')
    $version = [regex]::Match(
        [IO.File]::ReadAllText((Join-Path $root 'Cargo.toml')),
        '(?m)^version = "([^"]+)"').Groups[1].Value
    [void](Scroll-ToSettingsNode "版本 $version · Windows 10 / 11 x64" $text)
    $link = Scroll-ToSettingsNode '项目仓库' ([System.Windows.Automation.ControlType]::Hyperlink)
    $linkAction = $link.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
    if (!$link.Current.IsKeyboardFocusable -or !$linkAction) {
        throw 'The About repository link did not expose activation and keyboard focus'
    }
    [void](Scroll-ToSettingsNode '© RigPanel 项目贡献者 · 开源许可 MPL-2.0' $text)
    Save-Shot 'app-settings-about'
    Invoke-NodeKey (Scroll-ToSettingsNode '第三方许可' $button) 0x0d
    [void](Scroll-ToSettingsNode '主要依赖')
    $license = Scroll-ToSettingsNode '完整第三方许可声明' ([System.Windows.Automation.ControlType]::Document)
    $licenseText = $license.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
    $document = $licenseText.DocumentRange
    $readOnly = $document.GetAttributeValue([System.Windows.Automation.TextPattern]::IsReadOnlyAttribute)
    $expectedNotices = [IO.File]::ReadAllText((Join-Path $root 'THIRD_PARTY_NOTICES.md'), [Text.Encoding]::UTF8)
    if ($readOnly -ne $true -or $document.GetText(-1) -cne $expectedNotices) {
        throw 'About did not expose the embedded read-only notices'
    }
    Focus-SmokeNode $license
    $before = @($licenseText.GetSelection())[0]
    if (!$before) { throw 'The notice text did not expose its keyboard caret' }
    [RigPanelWindow]::Key($handle, 0x22) # Page Down
    $start = [System.Windows.Automation.Text.TextPatternRangeEndpoint]::Start
    Wait-Condition {
        $after = @($licenseText.GetSelection())[0]
        $after -and $after.CompareEndpoints($start, $before, $start) -gt 0
    } 'Page Down did not move through the full notices'
    Wait-Condition {
        $frame = Wait-SmokeId 'full-third-party-notices-frame'
        $b = $frame.Current.BoundingRectangle
        if ([RigPanelWindow]::VisibleInContent($handle, [int]$b.X, [int]$b.Y, [int]$b.Width, [int]$b.Height)) {
            return $true
        }
        [RigPanelWindow]::ScrollMargin($handle, -6)
        $false
    } 'Could not scroll full-third-party-notices-frame into the window content'
    # Let GPUI repaint the focus outline after Page Down / scrolling.
    Start-Sleep -Milliseconds 250
    $frame = Wait-SmokeId 'full-third-party-notices-frame'
    Save-Shot 'app-settings-notices-scrolled'
    if ($uiScale -eq 1) {
        $file = Join-Path $OutputDir 'app-settings-notices-scrolled.png'
        $r = $frame.Current.BoundingRectangle
        $pixels = [RigPanelWindow]::FocusPixelsAbove($handle, $file, $r.X + $r.Width / 2, $r.Y, $uiScale)
        if ($pixels -ne 2) { throw "Read-only license document has a $pixels px focus outline (expected 2)" }
    }
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Wait-NodeGone '应用设置'
    Write-Output 'About verified the repository link, version, project license, read-only notices, scrolling, and Escape navigation.'
}

function Invoke-SmokeControlsFlow {
    $amp = '打开 测试耳放 的设置'
    $button = [System.Windows.Automation.ControlType]::Button
    $text = [System.Windows.Automation.ControlType]::Text
    $radio = [System.Windows.Automation.ControlType]::RadioButton
    $slider = [System.Windows.Automation.ControlType]::Slider

    $keyboardPlugin = "fixture.keyboard.$('m' * 63)"
    $keyboardActions = '测试磁轴键盘 的更多操作'
    Assert-NoHomeExternalCapsule
    $enableKeyboard = Wait-SmokeId "enable-device-$keyboardPlugin" -Enabled
    if ($enableKeyboard.Current.Name -cne '允许操控设备') {
        throw "Unexpected home action label for external keyboard: $($enableKeyboard.Current.Name)"
    }
    Click-Element $enableKeyboard
    if ((Wait-SmokeId 'direct-consent-title').Current.Name -cne '允许操控设备') {
        throw 'Home direct consent modal had unexpected title'
    }
    $wrappedId = "插件 ID  fixture.keyboard.mmmmmmmmmmmmmmm`n$('m' * 32)`n$('m' * 16)"
    $actualPlugin = ((Wait-SmokeId 'direct-consent-plugin').Current.Name).Replace("`r`n", "`n")
    if ($actualPlugin -cne $wrappedId) {
        throw "Home direct consent wrapped plugin ID unexpectedly: $actualPlugin"
    }
    Click-Element (Wait-Node '技术端点与完整指纹' $button -Enabled)
    if (((Wait-SmokeId 'direct-consent-sha256').Current.Name -replace '\s', '') -cne 'a536c2f759e1bc84367a3d5b9dfe8434a8bc012c3b458a27cc8fd5d9f5e11976') {
        throw 'Home direct consent did not display the complete plugin SHA-256'
    }
    if ((Wait-SmokeId 'direct-consent-settings').Current.Name -cne '固件版本 · 状态检查' -or
        (Wait-SmokeId 'direct-consent-tech-capabilities').Current.Name -cne '技术标识  device.firmware_version') {
        throw 'Home direct consent did not show fixed firmware inspection scope'
    }
    if (@(Find-SmokeId 'direct-consent-read').Count -ne 0 -or
        (Wait-SmokeId 'direct-consent-confirm').Current.IsEnabled) {
        throw 'Inspect-only home consent offered settings read or enabled confirm early'
    }
    Save-Shot 'external-plugin-consent'
    Click-Element (Wait-SmokeId 'direct-consent-cancel' -Enabled)
    Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on cancel'
    [void](Wait-SmokeId "enable-device-$keyboardPlugin" -Enabled)
    if (@(Find-Node $keyboardActions).Count -ne 0 -or @(Find-Node '设备控制权限已更新').Count -ne 0) {
        throw 'Cancel authorized the external plugin'
    }
    Click-Element (Wait-SmokeId "enable-device-$keyboardPlugin" -Enabled)
    [void](Wait-SmokeId 'direct-consent-title')
    Start-Sleep -Milliseconds 150
    Invoke-NodeKey (Wait-SmokeId 'direct-consent-inspect' -Enabled) 0x20
    Wait-Condition {
        $box = @(Find-SmokeId 'direct-consent-inspect')
        $box.Count -eq 1 -and
            $box[0].GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState.ToString() -ceq 'On'
    } 'Keyboard Space did not toggle direct-consent-inspect'
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    [void](Wait-Node '设备控制权限已更新')
    [void](Wait-Node $keyboardActions)
    Click-Node $keyboardActions
    Click-Element (Wait-Node '检测状态' ([System.Windows.Automation.ControlType]::MenuItem) -Enabled)
    [void](Wait-Node '检测结果')
    [void](Wait-Node '0.5' $text)
    Click-Node '关闭设备列表提示'
    Wait-NodeGone '关闭设备列表提示'
    Write-Output 'External plugin direct consent displayed the fingerprint and inspect scope, and verified cancel/authorize/inspect.'

    Click-Element (Scroll-ToPluginNode '已连接测试音频盒 的更多操作')
    Click-Element (Wait-Node '检测状态' ([System.Windows.Automation.ControlType]::MenuItem) -Enabled)
    [void](Wait-Node '检测结果')
    [void](Wait-Node '麦克风')
    Click-Node '关闭设备列表提示'
    Wait-NodeGone '关闭设备列表提示'
    Set-DeveloperMode $true
    Assert-LivePluginDebug '检查设备'
    Click-Element (Wait-Node '刷新' -Enabled)
    [void](Wait-Node $amp -Enabled)
    Assert-LivePluginDebug '检查设备'

    Click-Node '测试耳放 的更多操作'
    Click-Element (Wait-Node '检测状态' ([System.Windows.Automation.ControlType]::MenuItem) -Enabled)
    [void](Wait-Node '检测结果')
    [void](Wait-Node '0.5' $text)
    Click-Node '关闭设备列表提示'
    Wait-NodeGone '关闭设备列表提示'

    $music = @('烟测曲线', '烟测音乐二', '烟测音乐三', '烟测音乐四')
    $game = @('烟测脚步', '烟测枪声', '烟测语音', '烟测氛围')

    Click-Node $amp
    [void](Wait-SmokeId 'direct-consent-title')
    Save-Shot 'settings-permission-confirm'
    Click-Element (Wait-SmokeId 'direct-consent-cancel' -Enabled)
    Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on cancel'
    Test-SharedDetail
    [void](Wait-Node '常规设置')
    [void](Wait-Node '· 固件' $text)
    [void](Wait-Node '0.5' $text)
    [void](Wait-Node '尚未读取设备设置')
    $directBtn = Wait-SmokeId 'settings-direct' -Enabled
    if ($directBtn.Current.Name -cne '管理权限') {
        throw "Expected authorized device settings permission action '管理权限', got '$($directBtn.Current.Name)'"
    }
    if (@(Find-Node '允许操控设备' $button).Count -ne 0) {
        throw 'Legacy bundled control prompt button remained visible'
    }
    Assert-PresetGroup $music $game $true
    Click-Node '游戏'
    Assert-PresetGroup $game $music $true
    Click-Element (Wait-Node '烟测脚步' $button)
    [void](Wait-Node '预设预览')
    if ((Wait-SmokeId 'apply-plugin-preset').Current.IsEnabled) {
        throw 'Unauthorized plugin preset enabled device write'
    }
    Click-Node '常规设置'
    [void](Wait-Node '打开均衡器')
    Click-Node '音乐'
    Assert-PresetGroup $music $game $true
    if (@(Find-Node '设备音量' $slider).Count -ne 0) {
        throw 'Cancel exposed a device volume control'
    }
    if (@(Find-SmokeId 'direct-consent-title').Count -ne 0) {
        throw 'Device control consent was shown again after cancellation'
    }
    Save-Shot 'settings-permission'
    Click-Node '返回我的设备'
    [void](Wait-Node '我的设备')
    Click-Node $amp
    [void](Wait-SmokeId 'settings-direct' -Enabled)
    if (@(Find-SmokeId 'direct-consent-title').Count -ne 0) {
        throw 'Returning to the same device prompted again after cancellation'
    }
    Click-Node '均衡器'
    Click-Node '新建本地曲线'
    [void](Wait-Node '本地曲线' $text)
    $localSlider = Wait-Node '全局增益（dB）滑块' $slider -Enabled
    $r = $localSlider.Current.BoundingRectangle
    [RigPanelWindow]::Click($handle, [int]($r.X + $r.Width * 0.66), [int]($r.Y + $r.Height/2))
    Start-Sleep -Milliseconds 150
    Key-Ctrl '^s'
    [void](Wait-Node '另存为自定义预设')
    Key-Ctrl 'smoke-local'
    Click-Node '保存到本机'
    [void](Wait-Node '自定义预设已保存到本机')

    Resize-SmokeWindow 1250 800
    Click-Element (Wait-SmokeId 'settings-direct' -Enabled)
    [void](Wait-SmokeId 'direct-consent-title')
    Set-ConsentCheckbox 'direct-consent-read' $true
    Set-ConsentCheckbox 'direct-consent-adjust' $true
    Set-ConsentCheckbox 'direct-consent-onboard' $true
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on confirm'
    [void](Wait-Node '设备控制权限已更新')
    Click-Node '重新读取设备设置'
    [void](Wait-Node '设备当前预设：烟测曲线' $text)
    [void](Wait-Node '本地曲线' $text)
    Click-Node '放弃本地编辑'
    Click-Node '音乐'
    [void](Wait-Node '烟测曲线' $button)
    Click-Node '常规设置'
    [void](Wait-Node '42%' $text)
    Click-Node '输出增益：中'
    [void](Wait-Node '中' $text)
    Click-Node '功放模式：Class AB'
    [void](Wait-Node 'Class AB' $text)
    $r = (Wait-Node '设备音量' $slider -Enabled).Current.BoundingRectangle
    # Slider adds px_3 (12 logical px) horizontal padding around the track.
    $pad = 12 * $uiScale
    [RigPanelWindow]::Click($handle, [int][Math]::Round($r.X + $pad + ($r.Width - 2 * $pad) * 0.73), [int]($r.Y + $r.Height/2))
    [void](Wait-Node '73%' $text)
    [void](Wait-Node '0.5')
    Save-Shot 'settings-confirmed'

    Click-Node '输出增益：高'
    [void](Wait-Node '无法确认是否已写入')
    [void](Wait-Node '设备值尚不可用')
    Wait-NodeGone '· 固件'
    if (@(Find-Node '功放模式：Class H' $radio | Where-Object { $_.Current.IsEnabled }).Count -ne 0) {
        throw 'A second device write remained available after an unconfirmed write'
    }
    Save-Shot 'settings-unconfirmed'
    Click-Node '重新读取设备设置'
    [void](Wait-Node '高' $text)
    [void](Wait-Node '73%' $text)
    if (@(Find-Node '· 固件' $text).Count -ne 0) {
        throw 'Settings recovery displayed firmware without a new fixed inspection'
    }
    Click-Node '输出增益：低'
    [void](Wait-Node '低' $text)

    [RigPanelWindow]::Scroll($handle, -8)
    [void](Wait-Node '设备当前预设：烟测曲线' $text)
    Assert-PresetGroup $music $game $true
    Click-Node '游戏'
    Assert-PresetGroup $game $music $true
    [void](Wait-Node '设备当前预设：烟测曲线' $text)
    Click-Node '音乐'
    Click-Node '烟测音乐二'
    [void](Wait-Node '预设预览')
    Click-Element (Wait-SmokeId 'apply-plugin-preset' -Enabled)
    [void](Wait-Node '设备当前预设：烟测音乐二' $text)
    $r = (Scroll-ToPluginNode '均衡器频响曲线').Current.BoundingRectangle
    $inset = $r.Height / 22
    $x = $r.X + $inset + [Math]::Log10(16000 / 20) / 3 * ($r.Width - 2*$inset)
    [RigPanelWindow]::Click($handle, [int]$x, [int]($r.Y + $r.Height/2))
    [void](Wait-Node '选中频段 10')
    Save-Shot 'equalizer-wide'
    Key-Ctrl '^s'
    [void](Wait-Node '另存为自定义预设')
    [RigPanelWindow]::Key($handle, 0x1b) # Esc: close form, not the detail page
    [void](Wait-Node '选中频段 10')
    Start-Sleep -Milliseconds 200
    if (@(Find-Node '另存为自定义预设').Count -ne 0) { throw 'Escape did not close the save form' }
    Resize-SmokeWindow 540 620
    [RigPanelWindow]::Scroll($handle, -3)
    Save-Shot 'equalizer-narrow'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    [void](Wait-Node '73%')
    [void](Wait-Node 'Class AB')
    [void](Wait-Node '烟测音乐二')
    Save-Shot 'home-return'

    Assert-LivePluginDebug '提交设置'
    Resize-SmokeWindow 1100 830
    Click-Node $amp
    Click-Element (Wait-Node '重新读取设备设置' $button -Enabled)
    Click-Element (Wait-Node '返回我的设备' $button -Enabled)
    [void](Wait-Node '我的设备')
    Assert-LivePluginDebug '读取设置'
}

function Invoke-SmokeRevokeDirectRead {
    $amp = '打开 测试耳放 的设置'
    $slider = [System.Windows.Automation.ControlType]::Slider
    Click-Node $amp
    [void](Wait-Node '设备音量' $slider -Enabled)
    Click-Element (Wait-SmokeId 'settings-direct' -Enabled)
    [void](Wait-SmokeId 'direct-consent-title')
    Set-ConsentCheckbox 'direct-consent-read' $false
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on revoke'
    [void](Wait-Node '设备控制权限已更新')
    if (@(Find-Node '设备音量' $slider).Count -ne 0) {
        throw 'Revoking Direct HID read left device volume controls visible'
    }
}

function Invoke-SmokeLifecycleFlow(
    [string]$RestartTheme,
    [string]$RestartCanvasTheme,
    [string]$ExpectedDuplicateNode,
    [switch]$VerifySourceRestart
) {
    $button = [System.Windows.Automation.ControlType]::Button
    $radio = [System.Windows.Automation.ControlType]::RadioButton
    $trayHost = Find-TrayHost $script:process
    if (![RigPanelWindow]::HasTrayIcon($trayHost)) { throw 'The desktop has no shell notification icon' }
    Hide-SmokeWindow $trayHost
    Assert-SmokeExit (Start-Smoke -Minimized) 'quiet duplicate launch'
    Assert-QuietWindow $script:process $script:handle
    Assert-SmokeExit (Start-Smoke) 'normal duplicate launch'
    if ((Wait-VisibleSmokeWindow $script:process 'normal duplicate launch') -ne $script:handle) { throw 'Duplicate launch created a replacement window' }
    [void](Wait-Node $ExpectedDuplicateNode)

    Hide-SmokeWindow $trayHost
    [RigPanelWindow]::TrayClick($trayHost, $script:process.Id, 0x202)
    if ((Wait-VisibleSmokeWindow $script:process 'tray click') -ne $script:handle) { throw 'Tray click did not reveal the original window' }
    Hide-SmokeWindow $trayHost
    [RigPanelWindow]::TrayClick($trayHost, $script:process.Id, 0x203)
    if ((Wait-VisibleSmokeWindow $script:process 'tray double-click') -ne $script:handle) { throw 'Tray double-click did not reveal the original window' }
    Hide-SmokeWindow $trayHost
    Invoke-TrayMenu $trayHost '打开 RigPanel'
    if ((Wait-VisibleSmokeWindow $script:process 'tray menu Open') -ne $script:handle) { throw 'Tray Open did not reveal the original window' }
    Hide-SmokeWindow $trayHost
    Invoke-TrayMenu $trayHost '退出 RigPanel'
    Assert-SmokeExit $script:process 'tray Exit' $trayHost

    $script:process = Start-Smoke -Minimized
    Assert-QuietWindow $script:process
    Wait-Condition { [RigPanelWindow]::HasTrayIcon((Find-TrayHost $script:process)) } 'Quiet startup did not register a shell icon'
    Assert-QuietWindow $script:process
    $trayHost = Find-TrayHost $script:process
    [RigPanelWindow]::TrayClick($trayHost, $script:process.Id, 0x202)
    $script:handle = Wait-VisibleSmokeWindow $script:process 'tray click after quiet startup'
    [void](Wait-Node '我的设备')
    Resize-SmokeWindow 1250 800
    Save-Shot 'app-theme-after-restart' -ExpectedTheme $RestartCanvasTheme
    if ($VerifySourceRestart) {
        Test-PluginSourceRestart
    }
    Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
    Assert-SettingsControls $true $true $true $false
    Assert-ThemeChoices $RestartTheme
    Click-Element (Wait-Node '退出程序' $radio -Enabled)
    Assert-SavedSettings $true $true $true 'exit' $RestartTheme
    Click-Element (Wait-Node '开机自启动' $button -Enabled)
    Assert-SavedSettings $false $true $true 'exit' $RestartTheme
    [RigPanelWindow]::CloseOwnedWindow($script:handle, $script:process.Id)
    Assert-SmokeExit $script:process 'window close with Exit selected' $trayHost
    Write-Output 'Lifecycle verified quiet and normal duplicate launches, both tray callbacks, quiet startup, theme restoration, and process/icon cleanup.'
}

function Invoke-SmokeSuite([string]$SuiteName) {
    $script:runId = [guid]::NewGuid().ToString('N')
    $script:data = Join-Path $OutputDir "data-$($script:runId)"
    $script:settingsFile = Join-Path $script:data 'RigPanel\app-settings.json'
    $script:importPathFile = Join-Path $script:data 'plugin-import-path.txt'
    $script:fixturePathFile = Join-Path $script:data 'plugin-fixture-path.txt'
    $script:debugClipboardFile = Join-Path $script:data 'plugin-debug-clipboard.txt'
    $script:fingerprintClipboardFile = Join-Path $script:data 'plugin-fingerprint-clipboard.txt'
    $script:openUrlFile = Join-Path $script:data 'plugin-open-url.txt'
    $script:openPathFile = Join-Path $script:data 'plugin-open-path.txt'
    $script:directIoFile = Join-Path $script:data 'direct-io.txt'
    $script:appearanceFile = if ($Theme -eq 'system') { Join-Path $script:data 'smoke-appearance.txt' } else { '' }
    $script:runKey = "Software\RigPanel\NativeSmoke\$($script:runId)"
    $script:children = [Collections.Generic.List[object]]::new()
    $script:process = $null
    $script:handle = [IntPtr]::Zero
    $script:uiScale = 1
    $script:quotedExe = ''
    [void][IO.Directory]::CreateDirectory($script:data)
    try {
        [RigPanelWindow]::RenderScale = if ($RenderDpi) { $RenderDpi / 96.0 } else { 0 }
        [IO.File]::WriteAllText((Join-Path $script:data $isolationMarker), $script:runId)
        $registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($script:runKey)
        try {
            $registry.SetValue('KeepForSmoke', 'unchanged')
        } finally {
            $registry.Dispose()
        }

        switch ($SuiteName) {
            'zero-plugins' {
                $zeroSources = Join-Path $script:data 'plugin-source-smoke'
                $zeroPlugins = Join-Path $script:data 'RigPanel\plugins'
                $zeroHold = Join-Path $zeroSources 'initial-scan-hold'
                [void][IO.Directory]::CreateDirectory($zeroSources)
                [void][IO.Directory]::CreateDirectory($zeroPlugins)
                [IO.File]::WriteAllText($zeroHold, '')
                Start-SmokeSession $SuiteName -ZeroPlugins
                Test-ZeroPluginsHome $zeroSources $zeroPlugins $zeroHold
                $label = 'Zero-plugins'
            }
            'app-settings' {
                Start-SmokeSession $SuiteName
                Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
                [void](Wait-Node '应用设置')
                Save-Shot 'app-settings-defaults'
                $startupCanvas = [RigPanelWindow]::ReadCanvasPixel($script:handle, (Join-Path $OutputDir 'app-settings-defaults.png'))
                Test-SharedTheme
                if ($Theme -eq 'system') {
                    $startupTheme = if ($startupCanvas.GetBrightness() -lt 0.5) { 'dark' } else { 'light' }
                    Test-SystemAppearanceFollow $startupTheme
                }
                [RigPanelWindow]::CloseOwnedWindow($script:handle, $script:process.Id)
                Assert-SmokeExit $script:process 'app settings only initial exit'
                Test-AppSettingsDisabledSwitchAndBreakpoints
                Test-ExternalBatteryTrayGate
                $label = 'App Settings'
            }
            'about' {
                Start-SmokeSession $SuiteName
                Resize-SmokeWindow 1250 800
                Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
                [void](Wait-Node '应用设置')
                Invoke-SmokeAboutFlow
                $label = 'About'
            }
            'home' {
                Start-SmokeSession $SuiteName
                Test-SharedHome
                Invoke-SmokeHomeLayout
                $label = 'Home'
            }
            'shared-ui' {
                Start-SmokeSession $SuiteName
                Test-SharedHome
                Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
                Test-SharedTheme
                Click-Element (Wait-SmokeId 'nav-devices' -Enabled)
                Click-Node '打开 测试耳放 的设置'
                [void](Wait-SmokeId 'device-tabs')
                if (@(Find-SmokeId 'direct-consent-cancel').Count -gt 0) {
                    Click-Element (Wait-SmokeId 'direct-consent-cancel' -Enabled)
                    Wait-Condition { @(Find-SmokeId 'direct-consent-title').Count -eq 0 } 'Direct consent dialog did not close on cancel'
                }
                Test-SharedDetail
                Click-Element (Wait-SmokeId 'settings-back')
                Set-DeveloperMode $true
                Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
                Test-SharedPluginPages
                $label = 'Shared UI'
            }
            'controls' {
                Start-SmokeSession $SuiteName
                Resize-SmokeWindow 1250 800
                Invoke-SmokeControlsFlow
                [RigPanelWindow]::Scroll($script:handle, 15)
                Resize-SmokeWindow 1250 800
                Invoke-SmokeRevokeDirectRead
                $label = 'Controls'
            }
            'microphone-gain' {
                Start-SmokeSession $SuiteName -MicrophoneGain
                Test-MicrophoneGain
                $label = 'Microphone Gain'
            }
            'preset-groups' {
                Start-SmokeSession $SuiteName
                Open-SmokePresetPackage 'smoke.legacy-presets' '合成旧版耳放'
                [void](Wait-Node '插件附带' ([System.Windows.Automation.ControlType]::TabItem) -Enabled)
                [void](Wait-Node '来源：插件附带 · 选择预设开始预览')
                Assert-OfflinePresetPreview '合成插件曲线'
                [RigPanelWindow]::Key($script:handle, 0x1b)
                [void](Wait-Node '我的设备')
                Assert-DirectIo @()
                Test-GroupedPluginPresets
                $label = 'Preset Groups'
            }
            'plugins' {
                Start-SmokeSession $SuiteName
                Set-DeveloperMode $true
                Test-PluginManagement
                $label = 'Plugins'
            }
            'plugin-sources' {
                Start-SmokeSession $SuiteName
                Test-PluginSources
                [RigPanelWindow]::CloseOwnedWindow($script:handle, $script:process.Id)
                Assert-SmokeExit $script:process 'source test restart'
                $script:process = Start-Smoke
                $script:handle = Wait-VisibleSmokeWindow $script:process
                Test-PluginSourceRestart
                [RigPanelWindow]::CloseOwnedWindow($script:handle, $script:process.Id)
                Assert-SmokeExit $script:process 'source test restart exit'
                Test-PluginSourcesNoSnapshotStates
                $label = 'Plugin Sources'
            }
            'lifecycle' {
                Start-SmokeSession $SuiteName
                Resize-SmokeWindow 1250 800
                Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
                [void](Wait-Node '应用设置')
                if ($Theme -eq 'system') {
                    $probe = Join-Path $script:data 'canvas-probe.png'
                    try {
                        [void][RigPanelWindow]::Capture($script:handle, $probe, 'system')
                        $startupCanvas = [RigPanelWindow]::ReadCanvasPixel($script:handle, $probe)
                    } finally {
                        if ([IO.File]::Exists($probe)) { [IO.File]::Delete($probe) }
                    }
                    $startupTheme = if ($startupCanvas.GetBrightness() -lt 0.5) { 'dark' } else { 'light' }
                    $restartTheme = if ($startupTheme -eq 'dark') { 'light' } else { 'dark' }
                    $restartCanvasTheme = $restartTheme
                } else {
                    $restartTheme = if ($Theme -eq 'dark') { 'light' } else { 'dark' }
                    $restartCanvasTheme = $Theme
                }
                Set-SmokeAppSettingsForRestart
                Invoke-NodeKey (Wait-SmokeId "app-theme-$restartTheme" -Enabled) 0x20 # Space
                Assert-SavedSettings $true $true $true 'minimize_to_tray' $restartTheme
                Invoke-SmokeLifecycleFlow -RestartTheme $restartTheme -RestartCanvasTheme $restartCanvasTheme -ExpectedDuplicateNode '应用设置已保存'
                $label = 'Lifecycle'
            }
            'workbench' {
                Start-SmokeSession $SuiteName
                Test-WorkbenchSmoke
                $label = 'Workbench'
            }
            'automation' {
                Start-SmokeSession $SuiteName
                Test-AutomationSmoke
                $label = 'Automation'
            }
            'full' {
                Start-SmokeSession $SuiteName
                Test-SharedHome
                Invoke-SmokeHomeLayout
                $themeState = Invoke-SmokeAppSettingsFlow
                Invoke-SmokeAboutFlow
                Invoke-SmokeControlsFlow
                Test-PluginManagement
                Test-PluginSources
                [RigPanelWindow]::Scroll($script:handle, 15)
                Resize-SmokeWindow 1250 800
                Invoke-SmokeRevokeDirectRead
                Invoke-SmokeLifecycleFlow -RestartTheme $themeState.RestartTheme -RestartCanvasTheme $themeState.RestartCanvasTheme -ExpectedDuplicateNode '设备控制权限已更新' -VerifySourceRestart
                Test-AppSettingsDisabledSwitchAndBreakpoints
                Test-ExternalBatteryTrayGate
                Test-PluginSourcesNoSnapshotStates
                $label = 'Native'
            }
        }
    } catch {
        Write-Warning $_.ScriptStackTrace
        if ($script:handle -and [RigPanelWindow]::IsWindow($script:handle)) {
            try { Save-Shot 'failure' } catch { Write-Warning $_ }
        }
        throw
    } finally {
        try {
            foreach ($record in $script:children) {
                $child = $record.Process
                if (!$child.HasExited) {
                    $ownedHost = Find-TrayHost $child
                    if ([RigPanelWindow]::IsOwned($ownedHost, $child.Id)) {
                        [RigPanelWindow]::CloseOwnedWindow($ownedHost, $child.Id)
                    } else {
                        [void]$child.CloseMainWindow()
                    }
                    if (!$child.WaitForExit(3000)) {
                        Stop-Process -Id $child.Id
                        $child.WaitForExit()
                    }
                }
                if ($record.Output -and $record.Output.Result) { Write-Output $record.Output.Result }
                if ($record.Errors -and $record.Errors.Result) { Write-Output $record.Errors.Result }
                $child.Dispose()
            }
        } finally {
            $script:handle = [IntPtr]::Zero
            $script:process = $null
            [RigPanelWindow]::RenderScale = 0
            [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKey($script:runKey, $false)
            Remove-SmokeDataDirectory $script:data $script:runId
        }
    }
    Assert-HostThemeUnchanged $hostThemeBefore
    if ($SuiteName -eq 'full') {
        Write-Output "Native smoke passed: $OutputDir"
    } else {
        Write-Output "$label native smoke passed: $OutputDir"
    }
}

foreach ($suiteName in $selectedSuites) {
    if ($selectedSuites.Count -gt 1) {
        Write-Output "=== Running smoke suite: $suiteName ==="
    }
    Invoke-SmokeSuite $suiteName
}
if ($selectedSuites.Count -gt 1) {
    Write-Output "Selected smoke suites passed ($($selectedSuites -join ', ')): $OutputDir"
}
