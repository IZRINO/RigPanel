param(
    [string]$OutputDir = (Join-Path $env:TEMP ('rigpanel-ui-' + [guid]::NewGuid().ToString('N'))),
    [ValidateSet('system', 'dark', 'light')][string]$Theme = 'system'
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase, System.Drawing, System.Windows.Forms
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
Add-Type -ReferencedAssemblies System.Drawing, Accessibility -TypeDefinition @'
using Accessibility;
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;

public static class RigPanelWindow {
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] struct TrayIcon {
        public uint Size;
        public IntPtr Window;
        public uint Id;
        public Guid ItemGuid;
    }
    delegate bool EnumWindow(IntPtr window, IntPtr context);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindow callback, IntPtr context);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out int processId);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder name, int size);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Rect bounds);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr window, out Rect bounds);
    [DllImport("user32.dll")] static extern bool ScreenToClient(IntPtr window, ref Point point);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr window, IntPtr target, uint flags);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr window, uint flags);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("shell32.dll")] static extern int Shell_NotifyIconGetRect(ref TrayIcon icon, out Rect bounds);
    [DllImport("oleacc.dll")] static extern int AccessibleObjectFromWindow(IntPtr window, uint objectId,
        ref Guid interfaceId, [MarshalAs(UnmanagedType.Interface)] out IAccessible accessible);

    public static bool IsOwned(IntPtr window, int expectedProcessId) {
        int actualProcessId;
        return GetWindowThreadProcessId(window, out actualProcessId) != 0 && actualProcessId == expectedProcessId;
    }

    public static IntPtr FindOwnedWindow(int processId, string className, bool prefix) {
        IntPtr found = IntPtr.Zero;
        var name = new StringBuilder(256);
        EnumWindows((window, context) => {
            if (!IsOwned(window, processId) || GetClassName(window, name, name.Capacity) == 0) return true;
            string kind = name.ToString();
            if (!(prefix ? kind.StartsWith(className, StringComparison.Ordinal) : kind == className)) return true;
            found = window;
            return false;
        }, IntPtr.Zero);
        return found;
    }

    static bool TrayBounds(IntPtr host, out Rect bounds) {
        var icon = new TrayIcon { Size = (uint)Marshal.SizeOf(typeof(TrayIcon)), Window = host, Id = 1 };
        return Shell_NotifyIconGetRect(ref icon, out bounds) == 0;
    }

    public static bool HasTrayIcon(IntPtr host) {
        Rect bounds;
        return host != IntPtr.Zero && TrayBounds(host, out bounds);
    }

    public static void TrayClick(IntPtr host, int processId, int windowMessage) {
        if (!IsOwned(host, processId)) throw new InvalidOperationException("Tray host does not belong to the smoke process");
        Rect bounds;
        if (!TrayBounds(host, out bounds)) throw new InvalidOperationException("The smoke icon is missing from the notification area");
        var point = new Point { X = (bounds.Left + bounds.Right) / 2, Y = (bounds.Top + bounds.Bottom) / 2 };
        // NOTIFYICON_VERSION_4 carries the icon ID and mouse event in lParam.
        if (!PostMessage(host, 0x8127, Coords(point), new IntPtr((1 << 16) | windowMessage)))
            throw new InvalidOperationException("The smoke tray callback could not be posted");
    }

    static IAccessible OwnedMenu(IntPtr popup, int processId) {
        if (!IsOwned(popup, processId)) throw new InvalidOperationException("Menu does not belong to the smoke process");
        var iid = typeof(IAccessible).GUID;
        const uint ObjIdClient = unchecked((uint)-4);
        IAccessible menu;
        return AccessibleObjectFromWindow(popup, ObjIdClient, ref iid, out menu) == 0 ? menu : null;
    }

    public static string[] MenuItemNames(IntPtr popup, int processId) {
        var menu = OwnedMenu(popup, processId);
        if (menu == null) return new string[0];
        var names = new string[menu.accChildCount];
        for (int i = 0; i < names.Length; i++) names[i] = menu.get_accName(i + 1);
        return names;
    }

    public static void InvokeMenuItem(IntPtr popup, int processId, int item) {
        var menu = OwnedMenu(popup, processId);
        if (menu == null || item < 1 || item > menu.accChildCount)
            throw new InvalidOperationException("The smoke menu item is unavailable");
        menu.accDoDefaultAction(item);
    }

    public static void CloseOwnedWindow(IntPtr window, int processId) {
        if (!IsOwned(window, processId)) throw new InvalidOperationException("Window does not belong to the smoke process");
        Post(window, 0x10, 0, IntPtr.Zero);
    }

    static IntPtr Coords(Point p) { return new IntPtr((p.Y << 16) | (p.X & 0xffff)); }
    static void Post(IntPtr w, uint msg, int key, IntPtr payload) {
        if (!PostMessage(w, msg, new IntPtr(key), payload)) throw new InvalidOperationException("PostMessage failed");
    }

    public static void Resize(IntPtr w, int width, int height) {
        double scale = GetDpiForWindow(w) / 96.0;
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            if (!SetWindowPos(w, IntPtr.Zero, 16, 16, (int)(width * scale), (int)(height * scale), 0x14))
                throw new InvalidOperationException("SetWindowPos failed");
        } finally { SetThreadDpiAwarenessContext(old); }
    }

    public static void Click(IntPtr w, int x, int y) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect r;
            var p = new Point { X = x, Y = y };
            if (!ScreenToClient(w, ref p) || !GetClientRect(w, out r) || p.X < 0 || p.Y < 0 || p.X >= r.Right || p.Y >= r.Bottom)
                throw new InvalidOperationException("Click would fall outside the smoke window");
            Post(w, 0x200, 0, Coords(p));
            Post(w, 0x201, 1, Coords(p));
            Post(w, 0x202, 0, Coords(p));
        } finally { SetThreadDpiAwarenessContext(old); }
    }

    public static void Scroll(IntPtr w, int notches) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect r;
            if (!GetClientRect(w, out r)) throw new InvalidOperationException("GetClientRect failed");
            var p = new Point { X = r.Right / 2, Y = 3 * r.Bottom / 4 };
            if (!ClientToScreen(w, ref p)) throw new InvalidOperationException("ClientToScreen failed");
            Post(w, 0x20a, (120 * notches) << 16, Coords(p));
        } finally { SetThreadDpiAwarenessContext(old); }
    }

    public static void Key(IntPtr w, int code) {
        Post(w, 0x100, code, new IntPtr(1));
        Post(w, 0x101, code, new IntPtr(unchecked((int)0xc0000001)));
    }

    public static string Capture(IntPtr w, string file, string theme) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect r;
            if (!GetWindowRect(w, out r)) throw new InvalidOperationException("GetWindowRect failed");
            using (var bitmap = new Bitmap(r.Right-r.Left, r.Bottom-r.Top))
            using (var graphics = Graphics.FromImage(bitmap)) {
                var target = graphics.GetHdc();
                try {
                    if (!PrintWindow(w, target, 2)) throw new InvalidOperationException("PrintWindow failed");
                } finally { graphics.ReleaseHdc(target); }
                var colors = new System.Collections.Generic.HashSet<int>();
                for (int y = 16; y < bitmap.Height - 16; y += 7)
                    for (int x = 16; x < bitmap.Width - 16; x += 7) colors.Add(bitmap.GetPixel(x, y).ToArgb());
                if (colors.Count < 8) throw new InvalidOperationException("Screenshot is blank");
                bitmap.Save(file, ImageFormat.Png);
                if (theme != "system") {
                    Rect client;
                    var origin = new Point();
                    if (!GetClientRect(w, out client) || !ClientToScreen(w, ref origin))
                        throw new InvalidOperationException("Could not locate the application canvas");
                    var brightness = bitmap.GetPixel(origin.X - r.Left + client.Right / 2,
                        origin.Y - r.Top + (int)(GetDpiForWindow(w) * 12 / 96)).GetBrightness();
                    if (theme == "dark" && brightness > 0.25)
                        throw new InvalidOperationException("Dark smoke displayed a light canvas");
                    if (theme == "light" && brightness < 0.75)
                        throw new InvalidOperationException("Light smoke displayed a dark canvas");
                }
                return bitmap.Width + "x" + bitmap.Height + ", " + colors.Count + " colors sampled";
            }
        } finally { SetThreadDpiAwarenessContext(old); }
    }

    public static int CountFixturePixels(IntPtr w, string file, int x, int y, int width, int height, bool green) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect r;
            if (!GetWindowRect(w, out r)) throw new InvalidOperationException("GetWindowRect failed");
            using (var bitmap = new Bitmap(file)) {
                int count = 0;
                for (int cy = Math.Max(0, y-r.Top); cy < Math.Min(bitmap.Height, y-r.Top+height); cy++) {
                    for (int cx = Math.Max(0, x-r.Left); cx < Math.Min(bitmap.Width, x-r.Left+width); cx++) {
                        var c = bitmap.GetPixel(cx, cy);
                        if (green ? c.G > c.R + 48 && c.G > c.B + 32 :
                            c.R > c.G + 50 && c.B > c.G + 26) count++;
                    }
                }
                return count;
            }
        } finally { SetThreadDpiAwarenessContext(old); }
    }

    public static bool VisibleInContent(IntPtr w, int x, int y, int width, int height) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect r;
            var origin = new Point();
            if (!GetClientRect(w, out r) || !ClientToScreen(w, ref origin))
                throw new InvalidOperationException("Could not locate the window client");
            var header = (int)(GetDpiForWindow(w) * 95 / 96);
            return x >= origin.X && y >= origin.Y + header &&
                x + width <= origin.X + r.Right && y + height <= origin.Y + r.Bottom;
        } finally { SetThreadDpiAwarenessContext(old); }
    }
}
'@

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
    Wait-Condition {
        $result = @(Find-SmokeId 'plugin-result-title')
        $result.Count -eq 1 -and ([string]$result[0].Current.Name).Trim() -ceq $Title
    } "Plugin operation did not report '$Title'" 16000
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
    $r = $Item.Current.BoundingRectangle
    [RigPanelWindow]::Click($handle, [int]($r.X + $r.Width/2), [int]($r.Y + $r.Height/2))
}

function Click-Node([string]$Name) {
    Click-Element (Wait-Node $Name -Enabled)
}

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
    $r = $item.Current.BoundingRectangle
    [RigPanelWindow]::Click($button, [int]($r.X + $r.Width/2), [int]($r.Y + $r.Height/2))
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ([RigPanelWindow]::IsWindow($window) -and $timer.ElapsedMilliseconds -lt 5000) {
        Start-Sleep -Milliseconds 50
    }
    if ([RigPanelWindow]::IsWindow($window)) { throw "Prompt did not close after clicking '$Name'" }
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
    }
    if ([RigPanelWindow]::GetForegroundWindow() -ne $handle) {
        throw 'RigPanel smoke window lost foreground; no keys were sent'
    }
    [System.Windows.Forms.SendKeys]::SendWait($Keys)
}

function Save-Shot([string]$Name, [IntPtr]$Window = $handle) {
    Start-Sleep -Milliseconds 220
    $canvasTheme = if ($Window -eq $handle) { $Theme } else { 'system' }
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
    if (!$Node.Current.IsKeyboardFocusable -or $Node.Current.ProcessId -ne $process.Id -or
        ![RigPanelWindow]::IsOwned($handle, $process.Id)) {
        throw "'$name' is not a focusable control of the smoke process"
    }
    $Node.SetFocus()
    # AccessKit applies the focus request asynchronously. The keyboard assertions
    # verify the result in the app, even when UIA reports only the top-level focus.
    Start-Sleep -Milliseconds 180
}

function Invoke-NodeKey([System.Windows.Automation.AutomationElement]$Node, [int]$Key) {
    Focus-SmokeNode $Node
    [RigPanelWindow]::Key($handle, $Key)
}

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

function Read-SmokeRunValue([string]$Name = 'RigPanel') {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($runKey)
    if (!$key) { return $null }
    try {
        return $key.GetValue($Name, $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    } finally {
        $key.Dispose()
    }
}

function Assert-SavedSettings([bool]$Startup, [bool]$Minimized, [bool]$Battery, [string]$CloseAction) {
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
            $saved.close_action -ceq $CloseAction
    } "Settings did not persist Startup=$Startup, Minimized=$Minimized, Battery=$Battery, CloseAction=$CloseAction"
    [void](Wait-Node '应用设置已保存')
    Assert-SettingsControls $Startup $Minimized $Battery ($CloseAction -eq 'exit')
    $expected = if ($Startup -and $Minimized) { "$quotedExe --minimized" } elseif ($Startup) { $quotedExe }
    if ((Read-SmokeRunValue) -cne $expected -or (Read-SmokeRunValue 'KeepForSmoke') -cne 'unchanged') {
        throw 'Disposable Run values do not match the confirmed settings'
    }
}

function Start-Smoke([switch]$Minimized) {
    $launch = [Diagnostics.ProcessStartInfo]::new($binary)
    $launch.UseShellExecute = $false
    $launch.CreateNoWindow = $true
    $launch.Arguments = "--ignored --nocapture --exact $testName"
    $launch.EnvironmentVariables['RIGPANEL_NATIVE_SMOKE'] = '1'
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_THEME'] = $Theme
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_RUN_ID'] = $runId
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_WORKER'] = $worker
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_IMPORT_PATH_FILE'] = $importPathFile
    $launch.EnvironmentVariables['RIGPANEL_SMOKE_FIXTURE_PATH_FILE'] = $fixturePathFile
    $launch.EnvironmentVariables['LOCALAPPDATA'] = $data
    $launch.EnvironmentVariables.Remove('RIGPANEL_SMOKE_MINIMIZED')
    if ($Minimized) { $launch.EnvironmentVariables['RIGPANEL_SMOKE_MINIMIZED'] = '1' }
    $launch.RedirectStandardOutput = $true
    $launch.RedirectStandardError = $true
    $child = [Diagnostics.Process]::Start($launch)
    $record = [pscustomobject]@{ Process = $child; Output = $null; Errors = $null }
    $children.Add($record)
    $record.Output = $child.StandardOutput.ReadToEndAsync()
    $record.Errors = $child.StandardError.ReadToEndAsync()
    return $child
}

function Wait-VisibleSmokeWindow([Diagnostics.Process]$Child) {
    Wait-Condition {
        $Child.Refresh()
        !$Child.HasExited -and [RigPanelWindow]::IsOwned($Child.MainWindowHandle, $Child.Id) -and
            [RigPanelWindow]::IsWindowVisible($Child.MainWindowHandle)
    } 'Native smoke window did not open'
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

function New-SmokePackage([string]$Path, [string]$Id, [string]$Name, [string]$Extension, [string]$Image) {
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
    $presets = @{
        version = 1
        sample_rate_hz = 96000
        presets = @(@{ name = '合成插件曲线'; description = '烟测专用 · 1 kHz 提升 1.75 dB'
                       curve = @{ bands = $bands; preamp_db = -2 } })
    } | ConvertTo-Json -Compress -Depth 8
    $entries = [ordered]@{
        'manifest.toml' = [Text.Encoding]::UTF8.GetBytes($manifest)
        'plugin.luau' = [Text.Encoding]::UTF8.GetBytes('error("Synthetic resource package must not run during discovery")')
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

function Test-PluginManagement {
    $plugins = Join-Path $data 'RigPanel\plugins'
    [void][IO.Directory]::CreateDirectory($plugins)
    $utf8 = [Text.UTF8Encoding]::new($false)
    $example = Join-Path $root 'plugins\examples\pureaural-demo.rgp.luau'
    $fixture = Join-Path $root 'plugins\examples\pureaural-demo.fixture.json'
    $replacement = Join-Path $data 'pureaural-replacement.rgp.luau'
    $exampleText = [IO.File]::ReadAllText($example, $utf8)
    [IO.File]::WriteAllText($replacement, "$exampleText`n-- Synthetic new distribution`n", $utf8)
    [IO.File]::WriteAllText((Join-Path $plugins 'broken.rgp.luau'), '-- missing manifest', $utf8)
    $conflict = $exampleText.Replace('example.pureaural-demo', 'smoke.duplicate')
    [IO.File]::WriteAllText((Join-Path $plugins 'conflict-a.rgp.luau'), $conflict, $utf8)
    [IO.File]::WriteAllText((Join-Path $plugins 'conflict-b.rgp.luau'), "$conflict`n-- duplicate ID", $utf8)

    # Tiny synthetic transparent shapes. The damaged PNG has intact dimensions and a bad IDAT.
    $png = 'iVBORw0KGgoAAAANSUhEUgAAADwAAAAgCAYAAABO6BuSAAAAw0lEQVR4nO2YwQ0DIQwE1yuKILpXarhG0koqoZU0kjKQrookul9yCgmID8aeH8gIr9ZGFoDjOI4ipOfwsl2fGJwck3QL1iC0JJwwBi24+563Ozw7Acp5rLePNe+Xn/FBa08ehR73S8KJicTWxBDGkNNyri7pf/0xirulnHNMYs5hwhiEMcIIfdnCnm9tH/OLNnMOEwqpqcpSjLReNtpk1jJa5phE/Szd+gYRxiCMwd5PMS1kq39a0nN4tBd7pop0HNTxAuamOOXYvid3AAAAAElFTkSuQmCC'
    $brokenPng = $png.Replace('08ehR73S8KJ', '08ehR73W8KJ')
    $webp = 'UklGRmwAAABXRUJQVlA4TF8AAAAvO8AHEBcwGwKBJI39jSYSCCSpDLn//AesH1hFktXofSPl+UmgBhNIuLQ2r8gIiOj/BNBhMxp/b0sYgVZeScBoTXK1qZQ+kVITkdXQqlKmJLmYiGoQdGCJtyWMyC20OAA='
    $packed = Join-Path $data 'smoke-device.rgp'
    New-SmokePackage $packed 'smoke.png' '合成 PNG 耳放' 'png' $png
    New-SmokePackage (Join-Path $plugins 'smoke.webp.rgp') 'smoke.webp' '合成 WebP 耳放' 'webp' $webp
    New-SmokePackage (Join-Path $plugins 'smoke.fallback.rgp') 'smoke.fallback' '回退测试耳放' 'png' $brokenPng
    [IO.File]::WriteAllText($importPathFile, $example, $utf8)
    [IO.File]::WriteAllText($fixturePathFile, $fixture, $utf8)

    [RigPanelWindow]::Resize($handle, 1100, 830)
    Click-Element (Wait-SmokeId 'open-plugin-management' -Enabled)
    [void](Wait-Node '插件管理')
    [void](Wait-SmokeId 'plugin-external')
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    $firstHash = (Wait-SmokeId 'plugin-preview-sha256').Current.Name
    if (($firstHash -replace '\s', '') -cnotmatch '^[a-f0-9]{64}$') { throw 'Preview lacks the complete digest' }
    [void](Wait-SmokeId 'plugin-preview-copy-sha256' -Enabled)
    Save-Shot 'plugins-import-preview'
    [RigPanelWindow]::Resize($handle, 540, 620)
    Save-Shot 'plugins-import-narrow'
    [RigPanelWindow]::Resize($handle, 1100, 830)
    Click-Element (Wait-SmokeId 'plugin-import-cancel' -Enabled)
    if (Get-ChildItem -LiteralPath $plugins -File | Where-Object {
        (Get-FileHash -LiteralPath $_.FullName).Hash -eq (Get-FileHash -LiteralPath $example).Hash
    }) { throw 'Cancel imported a plugin' }
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    $rawHash = (Get-FileHash -LiteralPath $example).Hash
    Wait-Condition {
        $null -ne (Get-ChildItem -LiteralPath $plugins -File | Where-Object {
            (Get-FileHash -LiteralPath $_.FullName).Hash -eq $rawHash
        } | Select-Object -First 1)
    } 'Confirmed import did not preserve the previewed bytes'
    Click-Element (Wait-SmokeId 'plugin-check:example.pureaural-demo' -Enabled)
    Wait-PluginResult '离线校验通过'
    Save-Shot 'plugins-offline-check'
    Click-Element (Wait-SmokeId 'plugin-test:example.pureaural-demo' -Enabled)
    Wait-PluginResult '离线测试通过'
    Save-Shot 'plugins-offline-test'

    [IO.File]::WriteAllText($importPathFile, $replacement, $utf8)
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    [void](Wait-SmokeId 'plugin-replacement-warning')
    if ((Wait-SmokeId 'plugin-preview-sha256').Current.Name -ceq $firstHash) {
        throw 'Replacement preview showed the old fingerprint'
    }
    Save-Shot 'plugins-replacement-preview'
    Click-Element (Wait-SmokeId 'plugin-import-cancel' -Enabled)
    $installed = Get-ChildItem -LiteralPath $plugins -File | Where-Object {
        (Get-FileHash -LiteralPath $_.FullName).Hash -eq $rawHash
    }
    if (@($installed).Count -ne 1) { throw 'Replacement cancellation lost the original package' }
    Click-Element (Wait-SmokeId 'plugin-import' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-Condition {
        (Get-FileHash -LiteralPath $installed.FullName).Hash -eq (Get-FileHash -LiteralPath $replacement).Hash
    } 'Confirmed replacement did not preserve the new previewed bytes'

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
    [void](Scroll-ToPluginNode '随附插件')
    [void](Scroll-ToPluginNode 'Sony INZONE H6 Air')
    Save-Shot 'plugins-bundled'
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
    Write-Output 'Plugin management verified immutable previews, replacement, RGP0, PNG/WebP rendering, SVG fallback and a local-only EQ preview.'
}

$root = Split-Path -Parent $PSScriptRoot
$testName = 'panel::smoke::native_desktop_smoke'
Push-Location $root
try {
    $artifacts = cargo build --locked -p rigpanel-desktop --message-format json
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the offline desktop worker' }
    $worker = $artifacts | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
        Where-Object { $_.executable -and $_.target.name -eq 'rigpanel-desktop' -and !$_.profile.test } |
        Select-Object -Last 1 -ExpandProperty executable
    if (!$worker) { throw 'Desktop offline worker not found' }
    $artifacts = cargo test --locked -p rigpanel-desktop --no-run --message-format json
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the desktop test executable' }
    $binary = $artifacts | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
        Where-Object { $_.executable -and $_.target.name -eq 'rigpanel-desktop' -and $_.profile.test } |
        Select-Object -Last 1 -ExpandProperty executable
    if (!$binary) { throw 'Desktop test executable not found' }
} finally {
    Pop-Location
}

$OutputDir = [IO.Path]::GetFullPath($OutputDir)
$runId = [guid]::NewGuid().ToString('N')
$data = Join-Path $OutputDir "data-$runId"
$settingsFile = Join-Path $data 'RigPanel\app-settings.json'
$importPathFile = Join-Path $data 'plugin-import-path.txt'
$fixturePathFile = Join-Path $data 'plugin-fixture-path.txt'
$runKey = "Software\RigPanel\NativeSmoke\$runId"
$children = [Collections.Generic.List[object]]::new()
[void][IO.Directory]::CreateDirectory($data)
try {
    $registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($runKey)
    try {
        $registry.SetValue('KeepForSmoke', 'unchanged')
    } finally {
        $registry.Dispose()
    }
    $process = Start-Smoke
    $handle = Wait-VisibleSmokeWindow $process
    $quotedExe = '"{0}"' -f $process.MainModule.FileName
    [void](Wait-Node '我的设备')
    $amp = '打开 测试耳放 的设置'
    $mouse = '检测 测试无线鼠标 的状态'
    [RigPanelWindow]::Resize($handle, 540, 700)
    if ((Wait-Node $mouse).Current.BoundingRectangle.Top -le (Wait-Node $amp).Current.BoundingRectangle.Top) {
        throw 'Expected a single column at the narrow viewport'
    }
    [void](Wait-Node '18%')
    Save-Shot 'home-narrow'
    [RigPanelWindow]::Scroll($handle, -8)
    [void](Wait-Node '启用设备')
    [void](Wait-Node '离线')
    Save-Shot 'home-narrow-scrolled'
    [RigPanelWindow]::Scroll($handle, 12)

    [RigPanelWindow]::Resize($handle, 960, 760)
    Start-Sleep -Milliseconds 220
    $a = (Wait-Node $amp).Current.BoundingRectangle
    $b = (Wait-Node $mouse).Current.BoundingRectangle
    $c = (Wait-Node '测试磁轴键盘').Current.BoundingRectangle
    if ($a.Top -ne $b.Top -or $b.X -le $a.X -or $c.Top -le $a.Bottom) { throw 'Expected two columns' }
    Save-Shot 'home-medium'

    [RigPanelWindow]::Resize($handle, 1250, 800)
    Start-Sleep -Milliseconds 220
    $a = (Wait-Node $amp).Current.BoundingRectangle
    $b = (Wait-Node $mouse).Current.BoundingRectangle
    $c = (Wait-Node '测试磁轴键盘').Current.BoundingRectangle
    if ($a.Top -ne $b.Top -or $c.X -le $b.X -or $c.Top -ge $a.Bottom) { throw 'Expected three columns' }
    Save-Shot 'home-wide'

    $button = [System.Windows.Automation.ControlType]::Button
    $text = [System.Windows.Automation.ControlType]::Text
    $radio = [System.Windows.Automation.ControlType]::RadioButton
    $gear = Wait-Node '打开应用设置' $button -Enabled
    $refresh = Wait-Node '刷新' $button -Enabled
    if ($gear.Current.BoundingRectangle.Left -lt $refresh.Current.BoundingRectangle.Right) {
        throw 'The settings gear is not to the right of Refresh'
    }
    [RigPanelWindow]::Key($handle, 0x09) # Tab to Refresh
    Start-Sleep -Milliseconds 100
    [RigPanelWindow]::Key($handle, 0x09) # Tab to Settings
    Save-Shot 'home-settings-focus'
    [RigPanelWindow]::Key($handle, 0x0d) # Enter
    [void](Wait-Node '应用设置')
    [void](Wait-Node '系统')
    Assert-SettingsControls $false $false $false $true
    if ($null -ne (Read-SmokeRunValue)) { throw 'The fresh profile registered startup' }
    Save-Shot 'app-settings-defaults'
    Click-Element (Wait-Node '返回' $button -Enabled)
    [void](Wait-Node '我的设备')
    Click-Element (Wait-Node '打开应用设置' $button -Enabled)
    Invoke-NodeKey (Wait-Node '开机自启动' $button -Enabled) 0x20 # Space
    Assert-SavedSettings $true $false $false 'exit'
    Click-Element (Wait-Node '自启动时最小化到托盘' $button -Enabled)
    Assert-SavedSettings $true $true $false 'exit'
    Click-Element (Wait-Node '任务栏显示设备电量' $button -Enabled)
    Assert-SavedSettings $true $true $true 'exit'
    Invoke-NodeKey (Wait-Node '隐藏到任务栏托盘' $radio -Enabled) 0x20
    Assert-SavedSettings $true $true $true 'minimize_to_tray'
    Click-Element (Wait-Node '开机自启动' $button -Enabled)
    Assert-SavedSettings $false $true $true 'minimize_to_tray'
    Click-Element (Wait-Node '开机自启动' $button -Enabled)
    Assert-SavedSettings $true $true $true 'minimize_to_tray'
    Save-Shot 'app-settings-saved'
    Write-Output 'App settings verified with keyboard and UI Automation, versioned persistence, and isolated Run enable/update/remove.'

    [void](Scroll-ToSettingsNode '关于 RigPanel')
    $version = [regex]::Match(
        [IO.File]::ReadAllText((Join-Path $root 'Cargo.toml')),
        '(?m)^version = "([^"]+)"').Groups[1].Value
    [void](Scroll-ToSettingsNode "版本 $version · Windows 11 x64" $text)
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
    Save-Shot 'app-settings-notices-scrolled'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    Wait-NodeGone '应用设置'
    Write-Output 'About verified the repository link, version, project license, read-only notices, scrolling, and Escape navigation.'

    $consentText = @(
        '确认启用外部插件'
        "插件 ID`nfixture.keyboard.mmmmmmmmmmmmmmm`n$('m' * 32)`n$('m' * 16)`nSHA-256"
        "SHA-256`na536c2f759e1bc84367a3d5b9dfe8434`na8bc012c3b458a27cc8fd5d9f5e11976`n`n声明能力"
        '固件版本 (device.firmware_version)'
        '设备音量 (audio.device.volume)'
        '本次仅授权检查此设备的状态。'
    )
    $externalActions = '测试磁轴键盘 的更多操作'
    [void](Wait-Node '外部插件')
    Click-Node '启用设备'
    Invoke-PromptButton '取消' 'external-plugin-consent' $consentText
    [void](Wait-Node '启用设备')
    if (@(Find-Node $externalActions).Count -ne 0 -or @(Find-Node '设备已启用').Count -ne 0) {
        throw 'Cancel enabled the external plugin'
    }
    Click-Node '启用设备'
    Invoke-PromptButton '启用' -ExpectedText $consentText
    [void](Wait-Node '设备已启用')
    [void](Wait-Node $externalActions)
    Click-Node '关闭设备列表提示'
    # Dismissing the notice moves the device cards up. Use the new bounds.
    Wait-NodeGone '关闭设备列表提示'
    Write-Output 'External plugin consent displayed the fingerprint and capabilities, and verified cancel/enable.'

    Click-Node '已连接测试音频盒 的更多操作'
    Click-Element (Wait-Node '检测状态' ([System.Windows.Automation.ControlType]::MenuItem) -Enabled)
    [void](Wait-Node '检测结果')
    [void](Wait-Node '麦克风')
    Click-Node '关闭设备列表提示'
    Wait-NodeGone '关闭设备列表提示'

    $slider = [System.Windows.Automation.ControlType]::Slider
    $music = @('烟测曲线', '烟测音乐二', '烟测音乐三', '烟测音乐四')
    $game = @('烟测脚步', '烟测枪声', '烟测语音', '烟测氛围')

    Click-Node $amp
    Invoke-PromptButton '取消' 'settings-permission-confirm' @('允许操控设备？')
    [void](Wait-Node '常规设置')
    [void](Wait-Node '尚未读取设备设置')
    [void](Wait-Node '允许操控设备' $button -Enabled)
    Assert-PresetGroup $music $game $false
    Click-Node '游戏'
    Assert-PresetGroup $game $music $false
    Click-Element (Wait-Node '烟测脚步' $button)
    Click-Node '音乐'
    Assert-PresetGroup $music $game $false
    if (@(Find-Node '设备音量' $slider).Count -ne 0) {
        throw 'Cancel exposed a device volume control'
    }
    if (@(Find-Node '允许' $button).Count -ne 0) {
        throw 'Device control consent was shown again after cancellation'
    }
    Save-Shot 'settings-permission'
    Click-Node '返回我的设备'
    [void](Wait-Node '我的设备')
    Click-Node $amp
    [void](Wait-Node '允许操控设备' $button -Enabled)
    if (@(Find-Node '允许' $button).Count -ne 0) {
        throw 'Returning to the same device prompted again after cancellation'
    }
    Click-Node '均衡器'
    Click-Node '新建本地曲线'
    [void](Wait-Node '本地曲线' $text)
    $localSlider = Wait-Node '全局增益 (dB)滑块' $slider -Enabled
    $r = $localSlider.Current.BoundingRectangle
    [RigPanelWindow]::Click($handle, [int]($r.X + $r.Width * 0.66), [int]($r.Y + $r.Height/2))
    Key-Ctrl '^s'
    [void](Wait-Node '另存为自定义预设')
    Key-Ctrl 'smoke-local'
    Click-Node '保存到本机'
    [void](Wait-Node '自定义预设已保存到本机')

    Click-Node '允许操控设备'
    Invoke-PromptButton '允许' -ExpectedText @('允许操控设备？')
    [void](Wait-Node '设备当前预设：烟测曲线' $text)
    [void](Wait-Node '本地曲线' $text)
    Click-Node '放弃本地编辑'
    Click-Node '音乐'
    Click-Node '常规设置'
    [void](Wait-Node '42%' $text)
    Click-Node '输出增益：中'
    [void](Wait-Node '中' $text)
    Click-Node '功放模式：CLASS-AB'
    [void](Wait-Node 'CLASS-AB' $text)
    $r = (Wait-Node '设备音量' $slider -Enabled).Current.BoundingRectangle
    [RigPanelWindow]::Click($handle, [int]($r.X + $r.Width * 0.73), [int]($r.Y + $r.Height/2))
    [void](Wait-Node '73%' $text)
    [void](Wait-Node '0.5')
    Save-Shot 'settings-confirmed'

    Click-Node '输出增益：高'
    [void](Wait-Node '无法确认是否已写入')
    [void](Wait-Node '设备值尚不可用')
    if (@(Find-Node '功放模式：CLASS-H' $button | Where-Object { $_.Current.IsEnabled }).Count -ne 0) {
        throw 'A second device write remained available after an unconfirmed write'
    }
    $blocked = Wait-Node '烟测音乐二' $button
    if ($blocked.Current.IsEnabled) { throw 'Preset write remained enabled after an unconfirmed write' }
    Click-Element $blocked
    Save-Shot 'settings-unconfirmed'
    Click-Node '重新读取设备设置'
    [void](Wait-Node '高' $text)
    [void](Wait-Node '73%' $text)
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
    [void](Wait-Node '设备当前预设：烟测音乐二' $text)
    Click-Node '打开均衡器'
    $r = (Wait-Node '均衡器频响曲线').Current.BoundingRectangle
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
    [RigPanelWindow]::Resize($handle, 540, 620)
    [RigPanelWindow]::Scroll($handle, -3)
    Save-Shot 'equalizer-narrow'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    [void](Wait-Node '73%')
    [void](Wait-Node 'CLASS-AB')
    [void](Wait-Node '烟测音乐二')
    Save-Shot 'home-return'

    Test-PluginManagement
    [RigPanelWindow]::Scroll($handle, 15)
    [RigPanelWindow]::Resize($handle, 540, 620)

    Click-Node $amp
    [void](Wait-Node '设备音量' $slider -Enabled)
    Click-Node '撤销控制权限'
    [void](Wait-Node '已撤销设备控制权限')
    [void](Wait-Node '允许操控设备' $button -Enabled)

    $trayHost = Find-TrayHost $process
    if (![RigPanelWindow]::HasTrayIcon($trayHost)) { throw 'The desktop has no shell notification icon' }
    Hide-SmokeWindow $trayHost
    Assert-SmokeExit (Start-Smoke -Minimized) 'quiet duplicate launch'
    Assert-QuietWindow $process $handle
    Assert-SmokeExit (Start-Smoke) 'normal duplicate launch'
    if ((Wait-VisibleSmokeWindow $process) -ne $handle) { throw 'Duplicate launch created a replacement window' }
    [void](Wait-Node '已撤销设备控制权限')

    Hide-SmokeWindow $trayHost
    [RigPanelWindow]::TrayClick($trayHost, $process.Id, 0x202)
    if ((Wait-VisibleSmokeWindow $process) -ne $handle) { throw 'Tray click did not reveal the original window' }
    Hide-SmokeWindow $trayHost
    [RigPanelWindow]::TrayClick($trayHost, $process.Id, 0x203)
    if ((Wait-VisibleSmokeWindow $process) -ne $handle) { throw 'Tray double-click did not reveal the original window' }
    Hide-SmokeWindow $trayHost
    Invoke-TrayMenu $trayHost '打开 RigPanel'
    if ((Wait-VisibleSmokeWindow $process) -ne $handle) { throw 'Tray Open did not reveal the original window' }
    Hide-SmokeWindow $trayHost
    Invoke-TrayMenu $trayHost '退出 RigPanel'
    Assert-SmokeExit $process 'tray Exit' $trayHost

    $process = Start-Smoke -Minimized
    Assert-QuietWindow $process
    Wait-Condition { [RigPanelWindow]::HasTrayIcon((Find-TrayHost $process)) } 'Quiet startup did not register a shell icon'
    Assert-QuietWindow $process
    $trayHost = Find-TrayHost $process
    [RigPanelWindow]::TrayClick($trayHost, $process.Id, 0x202)
    $handle = Wait-VisibleSmokeWindow $process
    [void](Wait-Node '我的设备')
    [RigPanelWindow]::Resize($handle, 1250, 800)
    Click-Element (Wait-Node '打开应用设置' $button -Enabled)
    Assert-SettingsControls $true $true $true $false
    Click-Element (Wait-Node '退出程序' $radio -Enabled)
    Assert-SavedSettings $true $true $true 'exit'
    Click-Element (Wait-Node '开机自启动' $button -Enabled)
    Assert-SavedSettings $false $true $true 'exit'
    [RigPanelWindow]::CloseOwnedWindow($handle, $process.Id)
    Assert-SmokeExit $process 'window close with Exit selected' $trayHost
    Write-Output 'Lifecycle verified quiet and normal duplicate launches, both tray callbacks, quiet startup, and process/icon cleanup.'
} catch {
    if ($handle -and [RigPanelWindow]::IsWindow($handle)) {
        try { Save-Shot 'failure' } catch { Write-Warning $_ }
    }
    throw
} finally {
    try {
        foreach ($record in $children) {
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
        [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKey($runKey, $false)
    }
}
Write-Output "Native smoke passed: $OutputDir"
