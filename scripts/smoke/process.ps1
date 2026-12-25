function Read-HostAppsUseLightTheme {
    $path = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
    if (!(Test-Path -LiteralPath $path)) { return $null }
    $props = Get-ItemProperty -LiteralPath $path -Name 'AppsUseLightTheme' -ErrorAction SilentlyContinue
    if ($null -eq $props) { return $null }
    return $props.AppsUseLightTheme
}

function Assert-HostThemeUnchanged($Before) {
    $after = Read-HostAppsUseLightTheme
    if (![object]::Equals($Before, $after)) {
        throw "Smoke modified host AppsUseLightTheme: '$Before' -> '$after'"
    }
}


function Read-SmokeRunValue([string]$Name = 'RigPanel') {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($runKey)
    if (!$key) { return $null }
    try {
        return $key.GetValue($Name, $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    } finally {
        $key.Dispose()
    }
}


function Start-Smoke(
    [switch]$Minimized,
    [string]$DataDir = $data,
    [string]$RunIdValue = $runId,
    [switch]$ZeroPlugins,
    [switch]$NoSnapshot,
    [switch]$MicrophoneGain,
    [string]$AppearanceFile = $appearanceFile,
    [string]$BatteryFixtureFile = '',
    [string]$TrayStateFile = ''
) {
    $launch = [Diagnostics.ProcessStartInfo]::new($binary)
    $launch.UseShellExecute = $false
    $launch.CreateNoWindow = $true
    $launch.Arguments = "--ignored --nocapture --exact $testName"
    $launch.EnvironmentVariables['RIGPANEL_NATIVE_SMOKE'] = '1'
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_THEME'] = $Theme
    $launch.EnvironmentVariables.Remove('RIGPANEL_SMOKE_RENDER_DPI')
    if ($RenderDpi) { $launch.EnvironmentVariables['RIGPANEL_SMOKE_RENDER_DPI'] = [string]$RenderDpi }
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_RUN_ID'] = $RunIdValue
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_WORKER'] = $worker
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_IMPORT_PATH_FILE'] = $importPathFile
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_FIXTURE_PATH_FILE'] = $fixturePathFile
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_DEBUG_CLIPBOARD_FILE'] = $debugClipboardFile
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_FINGERPRINT_CLIPBOARD_FILE'] = $fingerprintClipboardFile
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_OPEN_URL_FILE'] = $openUrlFile
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_OPEN_PATH_FILE'] = $openPathFile
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_DIRECT_IO_FILE'] = $directIoFile
    $launch.EnvironmentVariables['LOCALAPPDATA'] = $DataDir
    $launch.EnvironmentVariables.Remove('RIGPANEL_SMOKE_MINIMIZED')
    if ($Minimized) { $launch.EnvironmentVariables['RIGPANEL_SMOKE_MINIMIZED'] = '1' }
    $launch.EnvironmentVariables.Remove('RIGPANEL_SMOKE_MICROPHONE_GAIN_ONLY')
    if ($MicrophoneGain) { $launch.EnvironmentVariables['RIGPANEL_SMOKE_MICROPHONE_GAIN_ONLY'] = '1' }
    $launch.EnvironmentVariables.Remove('RIGPANEL_SMOKE_ZERO_PLUGINS')
    if ($ZeroPlugins) { $launch.EnvironmentVariables['RIGPANEL_SMOKE_ZERO_PLUGINS'] = '1' }
    $launch.EnvironmentVariables.Remove('RIGPANEL_SMOKE_NO_SNAPSHOT')
    if ($NoSnapshot) { $launch.EnvironmentVariables['RIGPANEL_SMOKE_NO_SNAPSHOT'] = '1' }
    $launch.EnvironmentVariables.Remove('RIGPANEL_SMOKE_APPEARANCE_FILE')
    if ($AppearanceFile) { $launch.EnvironmentVariables['RIGPANEL_SMOKE_APPEARANCE_FILE'] = $AppearanceFile }
    $launch.EnvironmentVariables.Remove('RIGPANEL_SMOKE_BATTERY_FIXTURE_FILE')
    if ($BatteryFixtureFile) { $launch.EnvironmentVariables['RIGPANEL_SMOKE_BATTERY_FIXTURE_FILE'] = $BatteryFixtureFile }
    $launch.EnvironmentVariables.Remove('RIGPANEL_SMOKE_TRAY_STATE_FILE')
    if ($TrayStateFile) { $launch.EnvironmentVariables['RIGPANEL_SMOKE_TRAY_STATE_FILE'] = $TrayStateFile }
    $launch.RedirectStandardOutput = $true
    $launch.RedirectStandardError = $true
    $child = [Diagnostics.Process]::Start($launch)
    $record = [pscustomobject]@{ Process = $child; Output = $null; Errors = $null }
    $children.Add($record)
    $record.Output = $child.StandardOutput.ReadToEndAsync()
    $record.Errors = $child.StandardError.ReadToEndAsync()
    return $child
}

function Wait-VisibleSmokeWindow([Diagnostics.Process]$Child, [string]$Stage = 'start') {
    Wait-Condition {
        $Child.Refresh()
        !$Child.HasExited -and [RigPanelWindow]::IsOwned($Child.MainWindowHandle, $Child.Id) -and
            [RigPanelWindow]::IsWindowVisible($Child.MainWindowHandle)
    } "Native smoke window did not open ($Stage)"
    return $Child.MainWindowHandle
}

function Find-TrayHost([Diagnostics.Process]$Child) {
    return [RigPanelWindow]::FindOwnedWindow($Child.Id, 'RigPanel.Lifecycle.', $true)
}

function Hide-SmokeWindow([IntPtr]$TrayHost) {
    [RigPanelWindow]::CloseOwnedWindow($handle, $process.Id)
    Wait-Condition {
        !$process.HasExited -and [RigPanelWindow]::IsOwned($handle, $process.Id) -and
            ![RigPanelWindow]::IsWindowVisible($handle) -and [RigPanelWindow]::HasTrayIcon($TrayHost)
    } 'Closing the smoke window did not leave its process and icon in the notification area'
}

function Assert-QuietWindow([Diagnostics.Process]$Child, [IntPtr]$KnownWindow = [IntPtr]::Zero) {
    for ($i = 0; $i -lt 10; $i++) {
        $Child.Refresh()
        if ($Child.HasExited -or [RigPanelWindow]::IsWindowVisible($KnownWindow) -or
            $Child.MainWindowHandle -ne [IntPtr]::Zero) {
            throw 'The quiet launch did not leave a hidden primary process'
        }
        Start-Sleep -Milliseconds 75
    }
}

function Assert-SmokeExit([Diagnostics.Process]$Child, [string]$Action, [IntPtr]$TrayHost = [IntPtr]::Zero) {
    if (!$Child.WaitForExit(7000)) { throw "'$Action' did not end the smoke process" }
    if ($Child.ExitCode -ne 0) { throw "'$Action' ended the smoke process with code $($Child.ExitCode)" }
    if ($TrayHost -ne [IntPtr]::Zero) {
        Wait-Condition {
            ![RigPanelWindow]::IsOwned($TrayHost, $Child.Id) -and ![RigPanelWindow]::HasTrayIcon($TrayHost)
        } "'$Action' left the native tray host or icon behind"
    }
}

function Invoke-TrayMenu([IntPtr]$TrayHost, [string]$Choice) {
    [RigPanelWindow]::TrayClick($TrayHost, $process.Id, 0x7b)
    Wait-Condition {
        $popup = [RigPanelWindow]::FindOwnedWindow($process.Id, '#32768', $false)
        $popup -ne [IntPtr]::Zero -and [RigPanelWindow]::IsWindowVisible($popup)
    } 'The scoped tray callback did not open a native popup'
    $popup = [RigPanelWindow]::FindOwnedWindow($process.Id, '#32768', $false)
    # The system popup exposes its items through MSAA on the popup HWND.
    $names = @([RigPanelWindow]::MenuItemNames($popup, $process.Id))
    if ($names.Count -ne 2 -or $names[0] -cne '打开 RigPanel' -or $names[1] -cne '退出 RigPanel') {
        throw 'The owned tray popup did not expose the Open and Exit menu items'
    }
    $item = [Array]::IndexOf($names, $Choice)
    [RigPanelWindow]::InvokeMenuItem($popup, $process.Id, ($item + 1))
    Wait-Condition { ![RigPanelWindow]::IsWindowVisible($popup) } "The tray menu did not dismiss after '$Choice'"
}


function Assert-DirectIo([string[]]$Expected) {
    Start-Sleep -Milliseconds 220
    $actual = if (Test-Path -LiteralPath $directIoFile) { @(Get-Content -LiteralPath $directIoFile) }
    if (($actual -join ',') -cne ($Expected -join ',')) {
        throw "Unexpected synthetic Direct HID operations ($($actual -join ',')). Expected ($($Expected -join ','))"
    }
}


function Clear-SmokeReadOnly([IO.DirectoryInfo]$Directory) {
    foreach ($entry in $Directory.GetFileSystemInfos()) {
        if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Unexpected reparse point in isolated smoke data'
        }
        if ($entry -is [IO.DirectoryInfo]) {
            Clear-SmokeReadOnly $entry
        } elseif ($entry.IsReadOnly) {
            $entry.IsReadOnly = $false
        }
    }
}

function Remove-SmokeDataDirectory([string]$Dir, [string]$RunIdValue) {
    if ([IO.Directory]::Exists($Dir)) {
        $isolated = Get-Item -LiteralPath $Dir
        $output = Get-Item -LiteralPath $OutputDir
        if ($isolated.Parent.FullName -ine $output.FullName -or
            $isolated.Name -cne "data-$RunIdValue" -or
            ($isolated.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0 -or
            [IO.File]::ReadAllText((Join-Path $isolated.FullName $isolationMarker)) -cne $RunIdValue) {
            throw 'Could not verify the isolated smoke data directory'
        }
        # Snapshot paths include both a commit and content hash; use the
        # extended path prefix for Windows PowerShell 5.1 on long temp paths.
        $extendedPath = if ($isolated.FullName.StartsWith('\\')) {
            '\\?\UNC\' + $isolated.FullName.Substring(2)
        } else {
            '\\?\' + $isolated.FullName
        }
        Clear-SmokeReadOnly ([IO.DirectoryInfo]::new($extendedPath))
        Remove-Item -LiteralPath $extendedPath -Recurse
    }
}

function Wait-CanvasDark([bool]$Dark, [string]$Stage, [string]$ProbeDir = $data) {
    $probe = Join-Path $ProbeDir 'canvas-probe.png'
    try {
        Wait-Condition {
            [void][RigPanelWindow]::Capture($handle, $probe, 'system')
            $b = [RigPanelWindow]::ReadCanvasPixel($handle, $probe).GetBrightness()
            if ($Dark) { $b -lt 0.25 } else { $b -gt 0.75 }
        } "Canvas did not switch to $(if ($Dark) { 'dark' } else { 'light' }) theme ($Stage)"
    } finally {
        if ([IO.File]::Exists($probe)) { [IO.File]::Delete($probe) }
    }
}

function Wait-TrayState([string]$File, [bool]$BatteryIcon, [string]$Tooltip) {
    $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
    Wait-Condition {
        if (![IO.File]::Exists($File)) { return $false }
        try {
            $reader = [IO.StreamReader]::new(
                [IO.File]::Open($File, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share),
                [Text.Encoding]::UTF8
            )
            try {
                $state = $reader.ReadToEnd() | ConvertFrom-Json
            } finally {
                $reader.Dispose()
            }
            return ($state.battery_icon -is [bool]) -and
                ($state.battery_icon -eq $BatteryIcon) -and
                ($state.tooltip -ceq $Tooltip)
        } catch {
            return $false
        }
    } "Tray did not expose battery_icon=$BatteryIcon, tooltip='$Tooltip'" 10000
}

function Wait-BatteryHelp([string]$ExpectedSubstring) {
    Wait-Condition {
        $nodes = @(Find-SmokeId 'show-battery-in-taskbar-help')
        $nodes.Count -eq 1 -and ([string]$nodes[0].Current.Name).Contains($ExpectedSubstring)
    } "App Settings battery help did not contain '$ExpectedSubstring'" 10000
}
