param(
    [string]$OutputDir = (Join-Path $env:TEMP ('rigpanel-ui-' + [guid]::NewGuid().ToString('N'))),
    [ValidateSet('system', 'dark')][string]$Theme = 'system'
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, WindowsBase, System.Drawing, System.Windows.Forms
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

public static class RigPanelWindow {
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] struct Point { public int X, Y; }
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

    public static string Capture(IntPtr w, string file, bool requireDark) {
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
                if (requireDark) {
                    var canvas = bitmap.GetPixel(bitmap.Width / 2, 44);
                    if (canvas.GetBrightness() > 0.25)
                        throw new InvalidOperationException("Dark smoke displayed a light canvas");
                }
                return bitmap.Width + "x" + bitmap.Height + ", " + colors.Count + " colors sampled";
            }
        } finally { SetThreadDpiAwarenessContext(old); }
    }
}
'@

function Find-Node([string]$Name) {
    $tree = [System.Windows.Automation.AutomationElement]::FromHandle($handle)
    $filter = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, $Name)
    $tree.FindAll([System.Windows.Automation.TreeScope]::Descendants, $filter) |
        Where-Object { !$_.Current.IsOffscreen -and !$_.Current.BoundingRectangle.IsEmpty }
}

function Wait-Node([string]$Name) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $found = @(Find-Node $Name)
        if ($found.Count -gt 0) { return $found[0] }
        Start-Sleep -Milliseconds 100
    } while ($timer.ElapsedMilliseconds -lt 5000 -and !$process.HasExited)
    throw "UI Automation did not find '$Name'"
}

function Click-Node([string]$Name) {
    $r = (Wait-Node $Name).Current.BoundingRectangle
    [RigPanelWindow]::Click($handle, [int]($r.X + $r.Width/2), [int]($r.Y + $r.Height/2))
}

function Invoke-PromptButton([string]$Name, [string]$Screenshot) {
    $item = Wait-Node $Name
    $button = [IntPtr]$item.Current.NativeWindowHandle
    $window = [RigPanelWindow]::GetAncestor($button, 2)
    if ($window -eq [IntPtr]::Zero -or $window -eq $handle -or $item.Current.ProcessId -ne $process.Id) {
        throw 'Confirmation button does not belong to the smoke prompt'
    }
    if ($Screenshot) {
        Save-Shot $Screenshot $window
    }
    $r = $item.Current.BoundingRectangle
    [RigPanelWindow]::Click($button, [int]($r.X + $r.Width/2), [int]($r.Y + $r.Height/2))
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
    Write-Output ("{0}: {1}" -f $Name, [RigPanelWindow]::Capture(
        $Window, (Join-Path $OutputDir "$Name.png"), ($Theme -eq 'dark' -and $Window -eq $handle)))
}

$root = Split-Path -Parent $PSScriptRoot
$testName = 'panel::smoke::native_desktop_smoke'
Push-Location $root
try {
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
$data = Join-Path $OutputDir ('data-' + [guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($data)
$launch = [Diagnostics.ProcessStartInfo]::new($binary)
$launch.UseShellExecute = $false
$launch.CreateNoWindow = $true
$launch.Arguments = "--ignored --exact $testName"
$launch.EnvironmentVariables['RIGPANEL_NATIVE_SMOKE'] = '1'
$launch.EnvironmentVariables['RIGPANEL_SMOKE_THEME'] = $Theme
$launch.EnvironmentVariables['LOCALAPPDATA'] = $data
$launch.RedirectStandardOutput = $true
$launch.RedirectStandardError = $true
$process = [Diagnostics.Process]::Start($launch)
$stdout = $process.StandardOutput.ReadToEndAsync()
$stderr = $process.StandardError.ReadToEndAsync()
$completed = $false
try {
    for ($i = 0; $i -lt 50; $i++) {
        $process.Refresh()
        $handle = $process.MainWindowHandle
        if ($handle -ne [IntPtr]::Zero -or $process.HasExited) { break }
        Start-Sleep -Milliseconds 100
    }
    if ($handle -eq [IntPtr]::Zero) { throw 'Native smoke window did not open' }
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

    Click-Node '已连接测试音频盒 的更多操作'
    Click-Node '检测状态'
    [void](Wait-Node '检测结果')
    [void](Wait-Node '麦克风')
    Click-Node '关闭设备列表提示'

    Click-Node $amp
    [void](Wait-Node '常规设置')
    if (@(Find-Node '开启控制权限').Count -ne 1) { throw 'Expected one inline permission action' }
    Save-Shot 'settings-permission'
    Click-Node '开启控制权限'
    Invoke-PromptButton '授权' 'settings-permission-confirm'
    [void](Wait-Node '设备音量')
    Click-Node '开启控制权限'
    Invoke-PromptButton '授权'
    Click-Node '输出增益：中'
    Click-Node '功放模式：CLASS-AB'
    [void](Wait-Node '全部写入设备')
    Save-Shot 'settings-batch'
    Click-Node '全部还原'
    Start-Sleep -Milliseconds 180
    if (@(Find-Node '全部写入设备').Count -ne 0) { throw 'Restore all did not clear the batch bar' }
    Click-Node '输出增益：中'
    Click-Node '功放模式：CLASS-AB'
    Click-Node '全部写入设备'
    [void](Wait-Node '已写入 2 项设置。')
    [void](Wait-Node '0.5')
    [RigPanelWindow]::Key($handle, 0x74) # F5
    Start-Sleep -Milliseconds 180
    if (@(Find-Node '已写入 2 项设置。').Count -ne 0) { throw 'F5 did not re-read device settings' }
    Click-Node '输出增益：高'
    Key-Ctrl '^r'
    Invoke-PromptButton '取消'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '放弃并返回')
    Invoke-PromptButton '取消'
    Click-Node '还原输出增益'

    Click-Node '均衡器'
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
    [void](Wait-Node '42%')
    [void](Wait-Node 'CLASS-AB')
    [void](Wait-Node '烟测曲线')
    Save-Shot 'home-return'

    $completed = $true
} finally {
    if (!$process.HasExited) { [void]$process.CloseMainWindow() }
    if (!$process.WaitForExit(3000)) { Stop-Process -Id $process.Id; $process.WaitForExit() }
    if ($stdout.Result) { Write-Output $stdout.Result }
    if ($stderr.Result) { Write-Output $stderr.Result }
    if ($completed -and $process.ExitCode -ne 0) { throw "Native test exited with code $($process.ExitCode)" }
}
Write-Output "Native smoke passed: $OutputDir"
