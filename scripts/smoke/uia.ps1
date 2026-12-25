function Find-Node([string]$Name, [System.Windows.Automation.ControlType]$Type) {
    $tree = [System.Windows.Automation.AutomationElement]::FromHandle($handle)
    $filter = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, $Name)
    if ($Type) {
        $role = [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::ControlTypeProperty, $Type)
        $filter = [System.Windows.Automation.AndCondition]::new($filter, $role)
    }
    $tree.FindAll([System.Windows.Automation.TreeScope]::Descendants, $filter) |
        Where-Object { !$_.Current.IsOffscreen -and !$_.Current.BoundingRectangle.IsEmpty }
}

function Wait-Node([string]$Name, [System.Windows.Automation.ControlType]$Type, [switch]$Enabled) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $found = @(Find-Node $Name $Type | Where-Object { !$Enabled -or $_.Current.IsEnabled })
        if ($found.Count -gt 0) { return $found[0] }
        Start-Sleep -Milliseconds 100
    } while ($timer.ElapsedMilliseconds -lt 5000 -and !$process.HasExited)
    throw "UI Automation did not find '$Name'"
}

function Find-SmokeId([string]$Id) {
    $tree = [System.Windows.Automation.AutomationElement]::FromHandle($handle)
    $filter = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $Id)
    $tree.FindAll([System.Windows.Automation.TreeScope]::Descendants, $filter) |
        Where-Object { !$_.Current.IsOffscreen -and !$_.Current.BoundingRectangle.IsEmpty }
}

function Wait-SmokeId([string]$Id, [switch]$Enabled) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $found = @(Find-SmokeId $Id | Where-Object { !$Enabled -or $_.Current.IsEnabled })
        if ($found.Count -gt 0) { return $found[0] }
        Start-Sleep -Milliseconds 100
    } while ($timer.ElapsedMilliseconds -lt 5000 -and !$process.HasExited)
    throw "UI Automation did not find '$Id'"
}

function Wait-PluginResult([string]$Title) {
    try {
        Wait-Condition {
            $result = @(Find-SmokeId 'plugin-result-title')
            $saved = @(Find-SmokeId 'plugin-status-saved')
            ($result.Count -eq 1 -and ([string]$result[0].Current.Name).Trim() -ceq $Title) -or
                ($saved.Count -eq 1 -and ([string]$saved[0].Current.Name).Trim() -ceq $Title)
        } "Plugin operation did not report '$Title'" 16000
    } catch {
        $actual = @(Find-SmokeId 'plugin-result-title'; Find-SmokeId 'plugin-result-detail'; Find-SmokeId 'plugin-status-saved') |
            ForEach-Object { $_.Current.Name }
        throw "Plugin operation did not report '$Title'. Current result: $($actual -join ' / ')"
    }
}

function Wait-NodeGone([string]$Name) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while (!$process.HasExited -and $timer.ElapsedMilliseconds -lt 5000) {
        if (@(Find-Node $Name).Count -eq 0) { return }
        Start-Sleep -Milliseconds 50
    }
    throw "UI Automation still shows '$Name' or the smoke process exited"
}

function Click-Element([System.Windows.Automation.AutomationElement]$Item) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $prev = $null
    $curr = $null
    $delayMs = 40
    while ($true) {
        try {
            $rect = $Item.Current.BoundingRectangle
        } catch [System.Windows.Automation.ElementNotAvailableException] {
            $curr = $null
            break
        }
        $nonEmpty = !$rect.IsEmpty -and $rect.Width -gt 0 -and $rect.Height -gt 0
        if ($nonEmpty -and $null -ne $prev -and
            [Math]::Abs($rect.Left - $prev.Left) -le 1 -and
            [Math]::Abs($rect.Top - $prev.Top) -le 1 -and
            [Math]::Abs($rect.Width - $prev.Width) -le 1 -and
            [Math]::Abs($rect.Height - $prev.Height) -le 1) {
            $curr = $rect
            break
        }
        $prev = if ($nonEmpty) { $rect } else { $null }
        $curr = if ($nonEmpty) { $rect } else { $null }
        if ($timer.ElapsedMilliseconds -ge 1500 -or $process.HasExited) {
            break
        }
        Start-Sleep -Milliseconds $delayMs
        $delayMs = 60
    }
    if ($null -eq $curr -or $curr.IsEmpty -or $curr.Width -le 0 -or $curr.Height -le 0) {
        $curr = $Item.Current.BoundingRectangle
    }
    [RigPanelWindow]::Click($handle, [int]($curr.X + $curr.Width/2), [int]($curr.Y + $curr.Height/2))
}

function Click-Node([string]$Name) {
    Click-Element (Wait-Node $Name -Enabled)
}

function Set-SharedViewport([int]$Width, [int]$Height) {
    [RigPanelWindow]::ResizeClient($handle, $Width, $Height, $uiScale)
    Start-Sleep -Milliseconds 150
    $client = [RigPanelWindow]::ClientBounds($handle)
    if ($client.Width -ne [Math]::Ceiling($Width * $uiScale) -or $client.Height -ne [Math]::Ceiling($Height * $uiScale)) {
        throw "Windows did not grant the requested ${Width}x${Height} client at scale $uiScale ($client)"
    }
    return $client
}

function Assert-SharedLeft($Node, $Client) {
    $width = $Client.Width / $uiScale
    $rail = if ($width -lt 640) { 0 } else { 58 }
    $contentWidth = $width - $rail
    $gutter = if ($width -lt 640) { 16 } else { 24 }
    $inset = $rail + $gutter + [Math]::Max(0, ($contentWidth - 1200) / 2)
    $actual = ($Node.Current.BoundingRectangle.Left - $Client.Left) / $uiScale
    if ([Math]::Abs($actual - $inset) -gt 1) {
        throw "At $width DIP '$($Node.Current.Name)' starts at $actual DIP (expected $inset)"
    }
}


function Assert-SelectedItem([string]$Id, $Type, [bool]$Selected) {
    $item = Wait-SmokeId $Id
    $pattern = $item.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
    if ($item.Current.ControlType -ne $Type -or $pattern.Current.IsSelected -ne $Selected) {
        throw "'$Id' has the wrong UIA role or selection (expected $($Type.ProgrammaticName), selected=$Selected)"
    }
}

function Assert-KeyboardVisible([string]$ExpectedLabel) {
    $lastRect = $null
    $lastClient = $null
    $lastId = ''
    try {
        Wait-Condition {
            try {
                $focused = [System.Windows.Automation.AutomationElement]::FocusedElement
                $r = $focused.Current.BoundingRectangle
                $c = [RigPanelWindow]::ClientBounds($handle)
                $lastRect = $r
                $lastClient = $c
                $lastId = $focused.Current.AutomationId
                $r.Width -gt 0 -and $r.Height -gt 0 -and
                    $r.Left - 3 * $uiScale -ge $c.Left -and
                    $r.Right + 3 * $uiScale -le $c.Right -and
                    $r.Top - 3 * $uiScale -ge $c.Top + 64 * $uiScale -and
                    $r.Bottom + 3 * $uiScale -le $c.Bottom
            } catch {
                $false
            }
        } "Keyboard focus on '$ExpectedLabel' ($lastId) is clipped ($lastRect, client $lastClient)" 2000
    } catch {
        throw
    }
}


function Wait-FocusedId([string]$Id) {
    Wait-Condition {
        try {
            [System.Windows.Automation.AutomationElement]::FocusedElement.Current.AutomationId -ceq $Id
        } catch {
            $false
        }
    } (
        "Expected UIA keyboard focus on '$Id', actual '$(try {
            $el = [System.Windows.Automation.AutomationElement]::FocusedElement
            "$($el.Current.AutomationId) (fg=$([RigPanelWindow]::GetForegroundWindow() -eq $handle), pid=$($el.Current.ProcessId)/$($process.Id), type=$($el.Current.ControlType.ProgrammaticName), name=$($el.Current.Name))"
        } catch { '' })'"
    )
}

function Read-ProbeFile([string]$Path) {
    $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
    try {
        $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share)
    } catch [IO.FileNotFoundException] { return '' }
    $reader = [IO.StreamReader]::new($stream)
    try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
}

function Assert-ButtonColor([System.Windows.Automation.AutomationElement]$Node, [string]$ShotName, [int[]]$Rgb, [string]$Description) {
    $r = $Node.Current.BoundingRectangle
    $file = Join-Path $OutputDir "$ShotName.png"
    if (![RigPanelWindow]::HasColorInRect(
            $handle, $file, [int]$r.X - 1, [int]$r.Y - 1, [int]$r.Width + 2, [int]$r.Height + 2,
            $Rgb[0], $Rgb[1], $Rgb[2], 8)) {
        throw "Button '$($Node.Current.AutomationId)' did not paint expected $Description ($($Rgb -join ',')) in $ShotName"
    }
}


function Key-Ctrl([string]$Keys) {
    if ([RigPanelWindow]::GetForegroundWindow() -ne $handle) {
        $shell = New-Object -ComObject WScript.Shell
        [void]$shell.AppActivate($process.Id)
        Start-Sleep -Milliseconds 150
    }
    if ([RigPanelWindow]::GetForegroundWindow() -ne $handle) {
        $window = [System.Windows.Automation.AutomationElement]::FromHandle($handle)
        if ($window.Current.ProcessId -ne $process.Id -or
            $window.Current.NativeWindowHandle -ne $handle.ToInt32()) {
            throw 'UI Automation did not resolve the smoke window'
        }
        try {
            $window.SetFocus()
        } catch [System.InvalidOperationException] {
            Write-Verbose 'UI Automation could not focus the smoke window'
        }
        Start-Sleep -Milliseconds 150
        [RigPanelWindow]::SyncActivation($handle)
        Start-Sleep -Milliseconds 50
    }
    if ([RigPanelWindow]::GetForegroundWindow() -ne $handle) {
        throw 'RigPanel smoke window lost foreground; no keys were sent'
    }
    [System.Windows.Forms.SendKeys]::SendWait($Keys)
}

function Save-Shot([string]$Name, [IntPtr]$Window = $handle, [string]$ExpectedTheme = $Theme) {
    Start-Sleep -Milliseconds 220
    $canvasTheme = if ($Window -eq $handle) { $ExpectedTheme } else { 'system' }
    Write-Output ("{0}: {1}" -f $Name, [RigPanelWindow]::Capture(
        $Window, (Join-Path $OutputDir "$Name.png"), $canvasTheme))
}

function Wait-Condition([scriptblock]$Test, [string]$Failure, [int]$TimeoutMs = 7000) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if (& $Test) { return }
        Start-Sleep -Milliseconds 75
    } while ($timer.ElapsedMilliseconds -lt $TimeoutMs)
    throw $Failure
}

function Focus-SmokeNode([System.Windows.Automation.AutomationElement]$Node) {
    $name = $Node.Current.Name
    $targetId = $Node.Current.AutomationId
    if (!$Node.Current.IsKeyboardFocusable -or $Node.Current.ProcessId -ne $process.Id -or
        ![RigPanelWindow]::IsOwned($handle, $process.Id)) {
        throw "'$name' is not a focusable control of the smoke process"
    }
    for ($attempt = 0; $attempt -lt 2; $attempt++) {
        $Node.SetFocus()
        # AccessKit applies the focus request asynchronously. Wait briefly for UIA
        # to report the focus transition before dispatching keys (and resync if
        # WM_ACTIVATE arrived re-entrantly during UIA SetFocus).
        Start-Sleep -Milliseconds 80
        [RigPanelWindow]::SyncActivation($handle)
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while ($timer.ElapsedMilliseconds -lt 500) {
            try {
                $focused = [System.Windows.Automation.AutomationElement]::FocusedElement
                if ($focused -and $focused.Current.ProcessId -eq $process.Id) {
                    if ($targetId -and $focused.Current.AutomationId -ceq $targetId) {
                        Start-Sleep -Milliseconds 60
                        return
                    }
                    if (!$targetId -and $focused.Current.Name -ceq $name) {
                        Start-Sleep -Milliseconds 60
                        return
                    }
                }
            } catch {}
            Start-Sleep -Milliseconds 40
        }
    }
    Start-Sleep -Milliseconds 60
}

function Invoke-NodeKey([System.Windows.Automation.AutomationElement]$Node, [int]$Key) {
    Focus-SmokeNode $Node
    [RigPanelWindow]::Key($handle, $Key)
}


function Assert-GridGap([double]$GapPx, [string]$Context) {
    $dip = $GapPx / $uiScale
    if ([Math]::Abs($dip - 16.0) -gt 2.0) {
        throw "Unexpected card gap in ${Context}: $dip DIP (raw $GapPx px at scale $uiScale, expected 16 DIP)"
    }
}

function Get-CardBoundsSorted([string[]]$Ids) {
    $rects = foreach ($id in $Ids) {
        (Wait-SmokeId "device-card-$id").Current.BoundingRectangle
    }
    return @($rects | Sort-Object { [Math]::Round($_.Top / 4.0) }, { $_.Left })
}
