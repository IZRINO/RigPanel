param(
    [string]$OutputDir = (Join-Path $env:TEMP ('rigpanel-ui-' + [guid]::NewGuid().ToString('N'))),
    [ValidateSet('system', 'dark', 'light')][string]$Theme = 'system',
    [switch]$PluginSourcesOnly,
    [switch]$MicrophoneGainOnly,
    [switch]$PresetGroupsOnly,
    [switch]$SharedUiOnly,
    [switch]$AppSettingsOnly,
    [switch]$ZeroPluginsOnly,
    [ValidateSet(96, 120, 144)][int]$RenderDpi
)

$ErrorActionPreference = 'Stop'
if (@($PluginSourcesOnly, $MicrophoneGainOnly, $PresetGroupsOnly, $SharedUiOnly, $AppSettingsOnly, $ZeroPluginsOnly | Where-Object { $_ }).Count -gt 1) {
    throw 'Smoke mode switches (-PluginSourcesOnly, -MicrophoneGainOnly, -PresetGroupsOnly, -SharedUiOnly, -AppSettingsOnly, -ZeroPluginsOnly) are mutually exclusive'
}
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
        int result = Shell_NotifyIconGetRect(ref icon, out bounds);
        // Explorer also returns S_FALSE with a rectangle for an icon in the overflow area.
        return (result == 0 || result == 1) && bounds.Right > bounds.Left && bounds.Bottom > bounds.Top;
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

    public static double Scale(IntPtr w) { return GetDpiForWindow(w) / 96.0; }

    public static Rectangle ClientBounds(IntPtr w) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect r;
            var origin = new Point();
            if (!GetClientRect(w, out r) || !ClientToScreen(w, ref origin))
                throw new InvalidOperationException("Could not measure the client area");
            return new Rectangle(origin.X, origin.Y, r.Right, r.Bottom);
        } finally { SetThreadDpiAwarenessContext(old); }
    }

    public static void ResizeClient(IntPtr w, int width, int height, double scale) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect frame;
            if (!GetWindowRect(w, out frame)) throw new InvalidOperationException("GetWindowRect failed");
            var client = ClientBounds(w);
            // Widths at a breakpoint must round up to the first physical pixel on that side.
            int outerWidth = (int)Math.Ceiling(width * scale) + frame.Right - frame.Left - client.Width;
            int outerHeight = (int)Math.Ceiling(height * scale) + frame.Bottom - frame.Top - client.Height;
            if (!SetWindowPos(w, IntPtr.Zero, 16, 16, outerWidth, outerHeight, 0x14))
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

    public static void SyncActivation(IntPtr w) {
        if (GetForegroundWindow() == w) Post(w, 0x0006, 1, IntPtr.Zero);
    }

    static Color CanvasPixel(IntPtr w, Rect frame, Bitmap bitmap) {
        Rect client;
        var origin = new Point();
        if (!GetClientRect(w, out client) || !ClientToScreen(w, ref origin))
            throw new InvalidOperationException("Could not locate the application canvas");
        return bitmap.GetPixel(origin.X - frame.Left + client.Right / 2,
            origin.Y - frame.Top + (int)(GetDpiForWindow(w) * 12 / 96));
    }

    public static Color ReadCanvasPixel(IntPtr w, string file) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect frame;
            if (!GetWindowRect(w, out frame)) throw new InvalidOperationException("GetWindowRect failed");
            using (var bitmap = new Bitmap(file)) return CanvasPixel(w, frame, bitmap);
        } finally { SetThreadDpiAwarenessContext(old); }
    }

    public static int FocusPixelsAbove(IntPtr w, string file, double center, double top, double scale) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect frame;
            if (!GetWindowRect(w, out frame)) throw new InvalidOperationException("GetWindowRect failed");
            using (var bitmap = new Bitmap(file)) {
                bool isDark = CanvasPixel(w, frame, bitmap).GetBrightness() < 0.5;
                int er = isDark ? 212 : 214, eg = isDark ? 243 : 69, eb = isDark ? 59 : 21;
                int count = 0;
                for (var dy = 1; dy <= (int)Math.Ceiling(5 * scale); dy++) {
                    var c = bitmap.GetPixel((int)Math.Round(center) - frame.Left,
                        (int)Math.Round(top) - frame.Top - dy);
                    // RigPanel 2.0 focus ring: dark #d4f33b / light #d64515.
                    if (Math.Abs(c.R - er) <= 3 && Math.Abs(c.G - eg) <= 3 && Math.Abs(c.B - eb) <= 3) count++;
                }
                return count;
            }
        } finally { SetThreadDpiAwarenessContext(old); }
    }

    public static string ColorAt(IntPtr w, string file, double x, double y) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect frame;
            if (!GetWindowRect(w, out frame)) throw new InvalidOperationException("GetWindowRect failed");
            using (var bitmap = new Bitmap(file)) {
                var c = bitmap.GetPixel((int)Math.Round(x) - frame.Left, (int)Math.Round(y) - frame.Top);
                return String.Format("{0:x2}{1:x2}{2:x2}", c.R, c.G, c.B);
            }
        } finally { SetThreadDpiAwarenessContext(old); }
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
                    var brightness = CanvasPixel(w, r, bitmap).GetBrightness();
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

    public static bool HasColorInRect(
        IntPtr w, string file, int x, int y, int width, int height, int r, int g, int b, int tolerance
    ) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect frame;
            if (!GetWindowRect(w, out frame)) throw new InvalidOperationException("GetWindowRect failed");
            using (var bitmap = new Bitmap(file)) {
                int startY = Math.Max(0, y - frame.Top);
                int endY = Math.Min(bitmap.Height, y - frame.Top + height);
                int startX = Math.Max(0, x - frame.Left);
                int endX = Math.Min(bitmap.Width, x - frame.Left + width);
                for (int cy = startY; cy < endY; cy++) {
                    for (int cx = startX; cx < endX; cx++) {
                        var c = bitmap.GetPixel(cx, cy);
                        if (Math.Abs(c.R - r) <= tolerance &&
                            Math.Abs(c.G - g) <= tolerance &&
                            Math.Abs(c.B - b) <= tolerance) {
                            return true;
                        }
                    }
                }
                return false;
            }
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
    $r = $Item.Current.BoundingRectangle
    [RigPanelWindow]::Click($handle, [int]($r.X + $r.Width/2), [int]($r.Y + $r.Height/2))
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
    [RigPanelWindow]::Key($handle, 0x25) # Left: dark -> light
    Assert-SavedSettings $false $false $false 'exit' 'light'
    [RigPanelWindow]::Key($handle, 0x25) # Left: light -> system
    Assert-SavedSettings $false $false $false 'exit' 'system'
    Save-Shot 'shared-app-theme'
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
    for ($step = 0; $step -lt $expectedTabOrder.Count; $step++) {
        Key-Ctrl '+{TAB}'
        Start-Sleep -Milliseconds 90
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
    if (!$Node.Current.IsKeyboardFocusable -or $Node.Current.ProcessId -ne $process.Id -or
        ![RigPanelWindow]::IsOwned($handle, $process.Id)) {
        throw "'$name' is not a focusable control of the smoke process"
    }
    $Node.SetFocus()
    # AccessKit applies the focus request asynchronously. The keyboard assertions
    # verify the result in the app, even when UIA reports only the top-level focus.
    # Resync AccessKit focus state if WM_ACTIVATE arrived re-entrantly during UIA SetFocus.
    Start-Sleep -Milliseconds 80
    [RigPanelWindow]::SyncActivation($handle)
    Start-Sleep -Milliseconds 120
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

function Read-SmokeRunValue([string]$Name = 'RigPanel') {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($runKey)
    if (!$key) { return $null }
    try {
        return $key.GetValue($Name, $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    } finally {
        $key.Dispose()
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

function Start-Smoke(
    [switch]$Minimized,
    [string]$DataDir = $data,
    [string]$RunIdValue = $runId,
    [switch]$ZeroPlugins,
    [switch]$NoSnapshot,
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
    if ($MicrophoneGainOnly) { $launch.EnvironmentVariables['RIGPANEL_SMOKE_MICROPHONE_GAIN_ONLY'] = '1' }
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
    if (@(Find-SmokeId 'direct-consent-sha256').Count -eq 0) {
        Click-Element (Wait-SmokeId 'direct-consent-tech-details' -Enabled)
        [void](Wait-SmokeId 'direct-consent-sha256')
    }
    $fields = @{
        'direct-consent-plugin' = 'smoke.webp'
        'direct-consent-model' = '合成 WebP 耳放'
        'direct-consent-target' = 'F102:AA77'
        'direct-consent-usage' = '0xFF01 / 0x0001'
        'direct-consent-input' = '0x01 · 64 字节'
        'direct-consent-output' = '0x01 · 64 字节'
        'direct-consent-settings' = 'audio.eq.peq'
        'direct-consent-risk' = '查询指令也会向设备发送数据'
        'direct-consent-auto-read' = '自动读取'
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
    if ($items.Current.Name -cne '适用范围：均衡器 (audio.eq.peq) · 读取、板载保存') {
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

function Assert-DirectIo([string[]]$Expected) {
    Start-Sleep -Milliseconds 220
    $actual = if (Test-Path -LiteralPath $directIoFile) { @(Get-Content -LiteralPath $directIoFile) }
    if (($actual -join ',') -cne ($Expected -join ',')) {
        throw "Unexpected synthetic Direct HID operations ($($actual -join ',')). Expected ($($Expected -join ','))"
    }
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
return { read = function() return 7 end }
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
return { read = function() return false end, encode = function() return { "\1" } end }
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
    Invoke-NodeKey $option 0x20
    Wait-Condition {
        $current = @(Find-SmokeId $id)
        $current.Count -eq 1 -and $current[0].GetCurrentPattern($patternId).Current.ToggleState -eq $after
    } "Consent option '$Scope' did not reach state '$after'"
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
    $r = (Wait-Node '麦克风增益' $slider -Enabled).Current.BoundingRectangle
    [RigPanelWindow]::Click($handle, [int]($r.X + $r.Width/2), [int]($r.Y + $r.Height/2))
    [void](Wait-Node '0 dB' $text)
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
    if (!(Wait-SmokeId 'direct-consent-settings').Current.Name.Contains('setting.offset')) {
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

function Read-SourceRequests([string]$Path) {
    # The synthetic HTTP transport appends on a background thread. A default
    # ReadAllText/ReadAllLines handle can deny that append on Windows.
    $share = [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete
    $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, $share)
    $reader = [IO.StreamReader]::new($stream)
    try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
}

function Test-PluginSources {
    $sources = Join-Path $data 'plugin-source-smoke'
    $requests = Join-Path $sources 'requests.log'
    $plugins = Join-Path $data 'RigPanel\plugins'
    $package = Join-Path $plugins 'smoke.sources.rgp.luau'
    $device = Join-Path $sources 'connected'
    $slow = Join-Path $sources 'slow-artifact'
    $withdrawn = Join-Path $sources 'withdrawn'
    $mirrorOffline = Join-Path $sources 'mirror-offline'
    $ioBefore = if ([IO.File]::Exists($directIoFile)) { [IO.File]::ReadAllText($directIoFile) } else { '' }
    [RigPanelWindow]::Resize($handle, 1100, 830)
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
    $toggle = Wait-SmokeId 'plugin-source-toggle:official' -Enabled
    if ($toggle.Current.Name -cne '停用官方源') { throw 'Official source was not enabled by default' }
    Wait-Condition {
        $status = @(Find-SmokeId 'plugin-source-status:official')
        $status.Count -eq 1 -and $status[0].Current.Name.Contains('刷新失败')
    } 'Offline traffic did not surface a source error'
    Click-Element $toggle
    Wait-Condition {
        $toggle = @(Find-SmokeId 'plugin-source-toggle:official')
        $toggle.Count -eq 1 -and $toggle[0].Current.Name -ceq '启用官方源'
    } 'Official source did not stop participating after enabling offline mode'
    if (@(Find-SmokeId 'plugin-source-toggle:snapshot').Count -ne 0) {
        throw 'The read-only installation snapshot has an enable toggle'
    }
    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    $snapshot = 'snapshot:smoke.sources:1.0.0'
    $before = Read-SourceRequests $requests
    [IO.File]::WriteAllText($device, '')
    Click-Element (Wait-SmokeId 'plugin-refresh-devices' -Enabled)
    $matchTag = Wait-SmokeId "plugin-candidate-match:$snapshot"
    if ($matchTag.Current.ControlType -ne [System.Windows.Automation.ControlType]::Text -or
        $matchTag.Current.Name -cne '匹配已连接设备') {
        throw "Match status was not rendered as a non-interactive tag: '$($matchTag.Current.Name)'"
    }
    [IO.File]::Delete($device)
    Click-Element (Wait-SmokeId 'plugin-refresh-devices' -Enabled)
    Wait-Condition {
        @(Find-SmokeId "plugin-candidate-match:$snapshot").Count -eq 0
    } 'Removing a synthetic connection did not update the local recommendation'
    if ((Read-SourceRequests $requests) -cne $before) {
        throw 'Local device matching sent a plugin source request'
    }
    $sourceLabel = (Wait-SmokeId "plugin-candidate-source:$snapshot").Current.Name
    if ($sourceLabel -cne '来源：安装包离线快照' -or $sourceLabel.Contains('https://') -or $sourceLabel.Contains('index.json')) {
        throw "Candidate source label was not readable without exposing a raw URL: '$sourceLabel'"
    }
    if ((Wait-SmokeId "plugin-candidate-compat:$snapshot").Current.Name -cne '兼容当前版本' -or
        (Wait-SmokeId "plugin-candidate-signature:$snapshot").Current.Name -cne '官方已验签' -or
        (Wait-SmokeId "plugin-candidate-hardware:$snapshot").Current.Name -cne '实物已验（来源声明）' -or
        (Wait-SmokeId "plugin-candidate-permission:$snapshot").Current.Name -cne '本机权限：导入后单独授权') {
        throw 'Snapshot candidate did not present distinct compatibility, signature, hardware, and permission states'
    }
    $hash = Copy-AndVerifyAbbreviatedSha256 "plugin-candidate-sha256:$snapshot" "plugin-candidate-copy:$snapshot"
    Save-Shot 'plugin-sources-snapshot'
    $snapshotDark = [RigPanelWindow]::ReadCanvasPixel($handle, (Join-Path $OutputDir 'plugin-sources-snapshot.png')).GetBrightness() -lt 0.5
    $primaryRgb = if ($snapshotDark) { @(212, 243, 59) } else { @(197, 60, 14) }
    Assert-ButtonColor (Wait-SmokeId "plugin-candidate-preview:$snapshot" -Enabled) 'plugin-sources-snapshot' $primaryRgb 'primary candidate CTA'
    [RigPanelWindow]::Resize($handle, 540, 700)
    [void](Wait-SmokeId "plugin-candidate-preview:$snapshot" -Enabled)
    Save-Shot 'plugin-sources-snapshot-narrow'
    [RigPanelWindow]::Resize($handle, 1100, 830)
    $copyBtn = Scroll-ToPluginNode "plugin-candidate-copy:$snapshot" -AutomationId
    $copyBtn.SetFocus()
    Wait-FocusedId "plugin-candidate-copy:$snapshot"
    [RigPanelWindow]::Key($handle, 0x09)
    Wait-FocusedId "plugin-candidate-evidence:$snapshot"
    $evidenceLink = Wait-SmokeId "plugin-candidate-evidence:$snapshot" -Enabled
    if ($evidenceLink.Current.ControlType -ne [System.Windows.Automation.ControlType]::Hyperlink) {
        throw 'Hardware evidence action was not exposed as a native Link'
    }
    if ([IO.File]::Exists($openUrlFile)) { [IO.File]::Delete($openUrlFile) }
    [RigPanelWindow]::Key($handle, 0x0d)
    Wait-Condition {
        (Read-ProbeFile $openUrlFile) -ceq 'https://github.com/IZRINO/RigPanel/blob/main/docs/pureaural-development.md'
    } 'Enter on the focused evidence link did not open its record URL'
    Click-Element (Wait-SmokeId "plugin-candidate-preview:$snapshot" -Enabled)
    if (((Wait-SmokeId 'plugin-preview-sha256').Current.Name -replace '\s', '') -cne $hash -or
        !(Wait-SmokeId 'plugin-preview-source').Current.Name.Contains('离线快照')) {
        throw 'Offline preview did not match the selected source and complete 64-char fingerprint'
    }
    [RigPanelWindow]::Resize($handle, 540, 620)
    Save-Shot 'plugin-sources-offline-preview-narrow'
    [RigPanelWindow]::Resize($handle, 1100, 830)
    Click-Element (Wait-SmokeId 'plugin-import-cancel' -Enabled)
    if ([IO.File]::Exists($package)) { throw 'Cancelling the offline preview published a package' }
    Click-Element (Wait-SmokeId "plugin-candidate-preview:$snapshot" -Enabled)
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已导入'
    $original = (Get-FileHash -LiteralPath $package).Hash
    if ((Read-SourceRequests $requests) -cne $before) { throw 'Offline install consulted a network source' }
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    [void](Wait-SmokeId 'plugin-external')
    Assert-SmokeInstalledSource '安装包离线快照'
    [RigPanelWindow]::Resize($handle, 540, 620)
    Move-LocalPluginListToStart
    Assert-SmokeInstalledSource '安装包离线快照'
    Save-Shot 'plugin-sources-installed-narrow'
    [RigPanelWindow]::Resize($handle, 1100, 830)
    Move-LocalPluginListToStart
    if (!(Scroll-ToPluginNode 'plugin-permissions:smoke.sources' -AutomationId).Current.Name.Contains('待授权')) {
        throw 'Offline installation granted operations'
    }
    Grant-SmokeSourceRead
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
    Add-SmokeSource 'https://community.example/index.json?scope=public'
    Add-SmokeSource 'https://mirror.example/index.json' -Official
    Wait-Condition {
        $status = @(Find-SmokeId 'plugin-source-status:3')
        $status.Count -eq 1 -and $status[0].Current.Name.Contains('已验签')
    } 'Official mirror was not refreshed and verified'
    $beforeRefresh = Read-SourceRequests $requests
    $refresh = Scroll-ToPluginNode 'plugin-source-refresh:3' -AutomationId
    $bounds = $refresh.Current.BoundingRectangle
    Invoke-NodeKey (Wait-SmokeId 'plugin-source-refresh:3' -Enabled) 0x20
    Wait-Condition {
        (Read-SourceRequests $requests).Length -gt $beforeRefresh.Length
    } "Manual source refresh did not send a request (button $bounds, previous journal length $($beforeRefresh.Length))"
    if ((Wait-SmokeId 'plugin-source-address:2').Current.Name.Contains('scope=public')) {
        throw 'Source presentation exposed static query parameters'
    }
    Save-Shot 'plugin-sources-settings'
    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    $official = '3:smoke.sources:2.0.0'
    $community = '2:smoke.sources:1.0.0'
    [void](Wait-SmokeId "plugin-candidate-update:$official")
    [void](Scroll-ToPluginNode "plugin-candidate-conflict:$snapshot" -AutomationId)
    $officialSource = (Scroll-ToPluginNode "plugin-candidate-source:$official" -AutomationId).Current.Name
    $communitySource = (Scroll-ToPluginNode "plugin-candidate-source:$community" -AutomationId).Current.Name
    if ($officialSource -cne '来源：官方镜像 · mirror.example' -or
        $communitySource -cne '来源：第三方源 · community.example' -or
        $officialSource.Contains('https://') -or $officialSource.Contains('index.json') -or
        $communitySource.Contains('https://') -or $communitySource.Contains('index.json')) {
        throw "Candidate source labels leaked raw URLs or did not format host: '$officialSource' / '$communitySource'"
    }
    if ((Scroll-ToPluginNode "plugin-candidate-signature:$official" -AutomationId).Current.Name -cne '官方已验签' -or
        (Scroll-ToPluginNode "plugin-candidate-hardware:$official" -AutomationId).Current.Name -cne '离线检查通过' -or
        (Scroll-ToPluginNode "plugin-candidate-signature:$community" -AutomationId).Current.Name -cne '第三方未验签' -or
        (Scroll-ToPluginNode "plugin-candidate-hardware:$community" -AutomationId).Current.Name -cne '无实物记录（来源声明）' -or
        (Scroll-ToPluginNode "plugin-candidate-compat:3:smoke.sources:3.0.0" -AutomationId).Current.Name -cne '需 RigPanel 99.0.0+') {
        throw 'Candidate badges did not reflect mirror, third-party, or incompatible entry states'
    }
    if (@(Find-SmokeId "plugin-candidate-update:$community").Count) {
        throw 'A different distribution source was treated as an update'
    }
    $incompatible = Scroll-ToPluginNode 'plugin-candidate-preview:3:smoke.sources:3.0.0' -AutomationId
    if ($incompatible.Current.IsEnabled) { throw 'An incompatible package could be downloaded' }
    if (!(Scroll-ToPluginNode 'plugin-candidate-unavailable:3:smoke.sources:3.0.0' -AutomationId).Current.Name.Contains('99.0.0')) {
        throw 'An incompatible candidate did not explain the exact required app version'
    }
    [RigPanelWindow]::Scroll($handle, 20)
    Start-Sleep -Milliseconds 180
    $beforeDownload = Read-SourceRequests $requests
    [IO.File]::WriteAllText($slow, '')
    Click-Element (Scroll-ToPluginNode "plugin-candidate-preview:$official" -AutomationId)
    Wait-Condition {
        (Read-SourceRequests $requests).Length -gt $beforeDownload.Length
    } 'Cancellation test did not start a download'
    Click-Element (Wait-SmokeId 'plugin-source-download-cancel' -Enabled)
    Wait-Condition {
        $status = @(Find-SmokeId 'plugin-source-download-status')
        $previewButton = @(Find-SmokeId "plugin-candidate-preview:$official")
        $status.Count -eq 1 -and $status[0].Current.Name.Contains('正在结束') -and
            $previewButton.Count -eq 1 -and !$previewButton[0].Current.IsEnabled
    } 'Cancelled work did not retain the download slot until cleanup'
    [IO.File]::Delete($slow)
    Start-Sleep -Milliseconds 900
    if (@(Find-SmokeId 'plugin-import-preview').Count -or (Get-FileHash -LiteralPath $package).Hash -cne $original) {
        throw 'A cancelled network download changed the installed plugin or displayed a late preview'
    }
    Click-Element (Wait-SmokeId "plugin-candidate-preview:$official" -Enabled)
    [void](Wait-SmokeId 'plugin-replacement-warning')
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已替换'
    if ((Get-FileHash -LiteralPath $package).Hash -ceq $original) { throw 'Confirmed mirror update did not replace bytes' }
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    Assert-SmokeInstalledSource '官方镜像'
    if (!(Scroll-ToPluginNode 'plugin-permissions:smoke.sources' -AutomationId).Current.Name.Contains('待授权')) {
        throw 'A mirror replacement inherited an old grant'
    }
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    Click-Element (Wait-SmokeId "plugin-candidate-preview:$official" -Enabled)
    [void](Wait-SmokeId 'plugin-already-imported')
    [IO.File]::WriteAllText($withdrawn, '')
    Wait-PluginResult '所选插件包已不可用'
    if (@(Find-SmokeId 'plugin-import-confirm').Count) { throw 'Withdrawn official content left a confirm button' }
    Click-Element (Scroll-ToPluginNode "plugin-candidate-preview:$snapshot" -AutomationId)
    [void](Wait-SmokeId 'plugin-replacement-warning')
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已替换'
    if ((Get-FileHash -LiteralPath $package).Hash -cne $original) { throw 'Explicit offline rollback did not restore the selected bytes' }
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    Assert-SmokeInstalledSource '安装包离线快照'
    if (!(Scroll-ToPluginNode 'plugin-permissions:smoke.sources' -AutomationId).Current.Name.Contains('待授权')) {
        throw 'An explicit rollback resurrected the old grant'
    }
    Grant-SmokeSourceRead
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    if ((Scroll-ToPluginNode "plugin-candidate-permission:$snapshot" -AutomationId).Current.Name -cne '本机权限：已安装 · 已授权') {
        throw 'Candidate permission badge did not reflect the active read grant'
    }

    [RigPanelWindow]::Scroll($handle, 30)
    Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-source-edit:2' -Enabled)
    Set-SmokeSourceUrl 'https://community.example/a-new-index.json'
    Click-Element (Wait-SmokeId 'plugin-source-form-save' -Enabled)
    Wait-PluginResult '插件源已保存'
    Wait-Condition {
        $url = @(Find-SmokeId 'plugin-source-address:2')
        $url.Count -eq 1 -and $url[0].Current.Name.EndsWith('/a-new-index.json')
    } 'Source did not change URL'
    Click-Element (Wait-SmokeId 'plugin-source-remove:2' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-source-remove-confirm' -Enabled)
    Wait-PluginResult '插件源已移除'
    Wait-Condition { @(Find-SmokeId 'plugin-source-name:2').Count -eq 0 } 'Source was not removed'

    # Exercise catalog filter empty state, signature verification failure banner, and offline-with-cache banner.
    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-local-device-filter' -Enabled)
    Wait-Condition {
        $e = @(Find-SmokeId 'plugin-candidates-empty')
        $e.Count -eq 1 -and $e[0].Current.Name -ceq '当前目录没有匹配已连接设备的插件'
    } 'Connected-device filter did not show the no-matches empty state'
    Click-Element (Wait-SmokeId 'plugin-catalog-show-all' -Enabled)
    Wait-Condition { @(Find-SmokeId 'plugin-candidates-empty').Count -eq 0 } 'Show-all action did not restore candidates'

    Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
    Add-SmokeSource 'https://bad-signature.example/index.json' -Official
    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    Wait-Condition {
        $title = @(Find-SmokeId 'plugin-catalog-status-title')
        $title.Count -eq 1 -and $title[0].Current.Name -ceq '插件源签名校验失败'
    } 'Tampered official mirror did not trigger signature-failure banner'
    [void](Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled)
    [void](Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
    Save-Shot 'plugin-sources-signature-fail'
    Click-Element (Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
    Click-Element (Scroll-ToPluginNode 'plugin-source-remove:4' -AutomationId)
    Wait-FocusedId 'plugin-source-remove-cancel'
    Click-Element (Wait-SmokeId 'plugin-source-remove-confirm' -Enabled)
    Wait-PluginResult '插件源已移除'
    Wait-Condition { @(Find-SmokeId 'plugin-source-name:4').Count -eq 0 } 'Bad-signature source was not removed'

    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    [IO.File]::WriteAllText($mirrorOffline, '')
    Click-Element (Wait-SmokeId 'plugin-refresh-sources' -Enabled)
    Wait-Condition {
        $title = @(Find-SmokeId 'plugin-catalog-status-title')
        $title.Count -eq 1 -and $title[0].Current.Name -ceq '部分插件源刷新失败，正在显示可用目录'
    } 'Network error with usable cache did not surface the offline-with-cache banner'
    if ((Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled).Current.Name -cne '重试刷新') {
        throw 'Offline-with-cache banner omitted retry refresh action'
    }
    [void](Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
    Save-Shot 'plugin-sources-offline-cache'

    if ((Get-FileHash -LiteralPath $package).Hash -cne $original) { throw 'Source changes touched installed bytes' }
    $ioAfter = if ([IO.File]::Exists($directIoFile)) { [IO.File]::ReadAllText($directIoFile) } else { '' }
    if ($ioAfter -cne $ioBefore) { throw 'Source workflows opened a synthetic device' }
    Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
    Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
    [void](Wait-Node '我的设备')
    Write-Output 'Plugin Sources verified local-only device matching, official mirror, cross-source conflict, incompatible entries, offline import, cancellation, update, rollback, catalog states and separate authorization.'
}

function Grant-SmokeSourceRead {
    Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.sources' -AutomationId)
    Invoke-NodeKey (Wait-SmokeId 'direct-consent-read' -Enabled) 0x20
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    Wait-PluginResult '设备控制权限已更新'
    [void](Scroll-ToPluginNode 'plugin-direct-granted:smoke.sources' -AutomationId)
}

function Move-LocalPluginListToStart {
    Wait-Condition {
        $headings = @(Find-SmokeId 'plugin-external')
        foreach ($heading in $headings) {
            $bounds = $heading.Current.BoundingRectangle
            if ([RigPanelWindow]::VisibleInContent(
                $handle, [int]$bounds.X, [int]$bounds.Y, [int]$bounds.Width, [int]$bounds.Height)) {
                return $true
            }
        }
        # A resize can change the scroll offset before the first wheel event.
        [RigPanelWindow]::Scroll($handle, 30)
        return $false
    } 'Could not scroll back to the local plugin list heading'
}

function Assert-SmokeInstalledSource([string]$Expected) {
    $label = Scroll-ToPluginNode 'plugin-installed-source:smoke.sources' -AutomationId
    if ($label.Current.Name -cne "分发来源：$Expected") {
        throw "Installed source did not match '$Expected'"
    }
}

function Test-PluginSourceRestart {
    Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
    Assert-SmokeInstalledSource '安装包离线快照'
    if (!(Scroll-ToPluginNode 'plugin-direct-granted:smoke.sources' -AutomationId).Current.Name.Contains('读取')) {
        throw 'Restart did not preserve the independent read grant'
    }
    Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
    Wait-Condition {
        $title = @(Find-SmokeId 'plugin-catalog-status-title')
        $title.Count -eq 1 -and $title[0].Current.Name -ceq '插件目录缓存已过期'
    } 'Restart with recent failed mirror did not show the stale catalog banner'
    if ((Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled).Current.Name -cne '立即刷新') {
        throw 'Stale catalog banner did not show 立即刷新 action'
    }
    Save-Shot 'plugin-sources-stale'
    $mirrorOffline = Join-Path $data 'plugin-source-smoke\mirror-offline'
    if ([IO.File]::Exists($mirrorOffline)) { [IO.File]::Delete($mirrorOffline) }
    Click-Element (Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled)
    Wait-Condition { @(Find-SmokeId 'plugin-catalog-status').Count -eq 0 } 'Stale banner did not clear after refreshing restored mirror'

    Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
    if ((Wait-SmokeId 'plugin-source-toggle:official' -Enabled).Current.Name -cne '启用官方源') {
        throw 'Restart enabled a disabled official source'
    }
    Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
    Click-Element (Wait-SmokeId 'plugin-candidate-preview:snapshot:smoke.sources:1.0.0' -Enabled)
    [void](Wait-SmokeId 'plugin-already-imported')
    if (@(Find-SmokeId 'plugin-import-confirm').Count) {
        throw 'Restart offered to replace identical snapshot bytes'
    }
    Click-Element (Wait-SmokeId 'plugin-import-cancel' -Enabled)
    Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
    Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
    [void](Wait-Node '我的设备')
    Write-Output 'Plugin Sources restart preserved disabled network settings, stale-cache recovery, package identity and separate local consent.'
}

function Test-PluginSourcesNoSnapshotStates {
    $utf8 = [Text.UTF8Encoding]::new($false)
    $subRunId = [guid]::NewGuid().ToString('N')
    $subData = Join-Path $OutputDir "data-$subRunId"
    $subRunKey = "Software\RigPanel\NativeSmoke\$subRunId"
    $savedProcess = $script:process
    $savedHandle = $script:handle
    $subProcess = $null
    [void][IO.Directory]::CreateDirectory($subData)
    try {
        [IO.File]::WriteAllText((Join-Path $subData $isolationMarker), $subRunId, $utf8)
        $registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($subRunKey)
        try {
            $registry.SetValue('KeepForSmoke', 'unchanged')
        } finally {
            $registry.Dispose()
        }
        $subProcess = Start-Smoke -DataDir $subData -RunIdValue $subRunId -ZeroPlugins -NoSnapshot -AppearanceFile ''
        $script:process = $subProcess
        $script:handle = Wait-VisibleSmokeWindow $subProcess 'sources no-snapshot states sub-launch'
        [void](Wait-Node '我的设备')
        Click-Element (Wait-SmokeId 'nav-plugins' -Enabled)
        Click-Element (Wait-SmokeId 'plugin-sources-tab' -Enabled)
        Wait-Condition {
            $title = @(Find-SmokeId 'plugin-catalog-status-title')
            $title.Count -eq 1 -and $title[0].Current.Name -ceq '无法获取插件目录，且没有可用缓存'
        } 'Offline without snapshot did not enter OfflineNoCache state'
        if ((Wait-SmokeId 'plugin-candidates-empty').Current.Name -cne '当前无可用缓存或离线快照') {
            throw 'OfflineNoCache state did not show empty message'
        }
        [void](Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled)
        [void](Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
        [void](Wait-SmokeId 'plugin-catalog-import-local' -Enabled)
        Save-Shot 'plugin-sources-no-cache'

        Click-Element (Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
        Click-Element (Wait-SmokeId 'plugin-source-toggle:official' -Enabled)
        Wait-Condition {
            $toggle = @(Find-SmokeId 'plugin-source-toggle:official')
            $toggle.Count -eq 1 -and $toggle[0].Current.Name -ceq '启用官方源'
        } 'Official source was not disabled before testing empty catalog'
        Add-SmokeSource 'https://empty.example/index.json'
        Click-Element (Wait-SmokeId 'plugin-source-catalog-tab' -Enabled)
        Wait-Condition {
            @(Find-SmokeId 'plugin-catalog-status').Count -eq 0 -and
                @(Find-SmokeId 'plugin-candidates-empty').Count -eq 1 -and
                (Find-SmokeId 'plugin-candidates-empty')[0].Current.Name -ceq '当前没有可浏览的插件目录'
        } 'Valid empty source index did not render EmptyCatalog state'
        [void](Wait-SmokeId 'plugin-catalog-retry-refresh' -Enabled)
        [void](Wait-SmokeId 'plugin-catalog-open-settings' -Enabled)
        [void](Wait-SmokeId 'plugin-catalog-import-local' -Enabled)
        Save-Shot 'plugin-sources-empty'

        [RigPanelWindow]::CloseOwnedWindow($script:handle, $subProcess.Id)
        Assert-SmokeExit $subProcess 'sources no-snapshot states sub-launch exit'
        Write-Output 'Plugin Sources verified offline-no-cache and empty-catalog directory states.'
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

function Set-SmokeSourceUrl([string]$Url) {
    $field = Wait-SmokeId 'plugin-source-url' -Enabled
    $value = $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue($Url)
    Wait-Condition { $value.Current.Value -ceq $Url } 'Source URL input did not accept the requested address'
}

function Add-SmokeSource([string]$Url, [switch]$Official) {
    Click-Element (Wait-SmokeId 'plugin-source-add' -Enabled)
    Set-SmokeSourceUrl $Url
    if ($Official) { Click-Element (Wait-SmokeId 'plugin-source-official-mirror' -Enabled) }
    Click-Element (Wait-SmokeId 'plugin-source-form-save' -Enabled)
    Wait-PluginResult '插件源已保存'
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

function Set-ConsentCheckbox([string]$Id, [bool]$Checked) {
    $expected = if ($Checked) { 'On' } else { 'Off' }
    $box = Wait-SmokeId $Id -Enabled
    $pattern = $box.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
    if ($pattern.Current.ToggleState.ToString() -cne $expected) {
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
    [RigPanelWindow]::Scroll($handle, 30)
    Wait-Condition {
        $nodes = @(Find-SmokeId 'app-theme-dark')
        if ($nodes.Count -ne 1 -or !$nodes[0].Current.IsEnabled) { return $false }
        $r = $nodes[0].Current.BoundingRectangle
        [RigPanelWindow]::VisibleInContent($handle, [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height)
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

function Write-ZeroSmokePackage([string]$Path, [string]$Id, [string]$Name, [string]$PidHex) {
    $utf8 = [Text.UTF8Encoding]::new($false)
    $source = @"
--[[rigpanel
schema_version = 3
grant_version = 1
version = "1.0.0"
plugin_id = "$Id"
device = "$Name"
short_name = "$Name"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0xfa62
pid = $PidHex
connection = "usb"

[hid]
interface = 0
usage_page = 0xff01
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1

[[settings]]
id = "status"
label = "状态"
group = "常规"
type = "integer"
min = 0
max = 100
step = 1
access = "read"
readback = "exact"
]]
return { read = function() return 0 end }
"@
    if ($Id -eq 'smoke.third') {
        $source = $source.Replace('vid = 0xfa62', 'vid = 0xfa63')
    }
    [IO.File]::WriteAllText($Path, $source, $utf8)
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

function Test-ZeroPluginsHome([string]$SourcesDir, [string]$PluginsDir, [string]$InitialScanHoldFile) {
    $utf8 = [Text.UTF8Encoding]::new($false)
    $sourceConnectFile = Join-Path $SourcesDir 'connected'
    $refreshFailedFile = Join-Path $SourcesDir 'refresh-failed'
    $connectedCountsFile = Join-Path $SourcesDir 'connected-counts'

    # 1. Initial scan state (#17)
    [void](Wait-SmokeId 'home-scanning-title')
    if ((Wait-SmokeId 'home-scanning-title').Current.Name -cne '正在查找设备与插件…' -or
        (Wait-SmokeId 'home-inventory-status').Current.Name -cne '正在查找设备…') {
        throw 'Initial zero-plugin scan did not surface expected scanning title or inventory status'
    }
    Save-Shot 'zero-initial-scan'
    if ([IO.File]::Exists($InitialScanHoldFile)) { [IO.File]::Delete($InitialScanHoldFile) }
    [RigPanelWindow]::Resize($handle, 1100, 800)

    # 2. Zero-plugin empty guide without matching candidates (#17 + #24)
    Wait-Condition {
        @(Find-SmokeId 'home-empty-title').Count -eq 1 -and
            (Find-SmokeId 'home-browse-plugin-sources').Count -eq 1 -and
            @(Find-SmokeId 'home-catalog-status').Count -eq 0
    } 'Zero-plugin empty guide did not finish loading with Ready snapshot catalog'
    if ((Wait-SmokeId 'home-empty-title').Current.Name -cne '还没有设备插件' -or
        (Wait-SmokeId 'home-empty-description').Current.Name -cne '浏览插件源为设备选装插件，或导入你已有的插件包。') {
        throw 'Zero-plugin empty guide copy did not match specification'
    }
    [void](Wait-SmokeId 'home-browse-plugin-sources' -Enabled)
    [void](Wait-SmokeId 'home-import-plugin' -Enabled)
    if (@(Find-SmokeId 'home-connected-count').Count -ne 0 -or
        @(Find-SmokeId 'device-card-inzone.h6_air').Count -ne 0) {
        throw 'Zero-plugin home showed a connected count or retired bundled device'
    }
    Assert-NoHomeExternalCapsule
    Save-Shot 'zero-empty-no-match'

    # Primary empty CTA opens 插件源, and 本地插件 shows 已导入插件 without 随附插件
    Click-Element (Wait-SmokeId 'home-browse-plugin-sources' -Enabled)
    Assert-SelectedItem 'plugin-sources-tab' ([System.Windows.Automation.ControlType]::TabItem) $true
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    [void](Wait-SmokeId 'plugin-external')
    [void](Wait-Node '已导入插件')
    [void](Wait-Node '还没有已导入的插件')
    Assert-NoBundledPluginUi
    Save-Shot 'zero-plugins-local-empty'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'home-empty-title')

    # Secondary empty CTA opens local import preview safely without importing when cancelled
    $exampleImport = Join-Path $data 'zero-import-sample.rgp.luau'
    Write-ZeroSmokePackage $exampleImport 'smoke.import-sample' '合成导入示例' '0x0010'
    [IO.File]::WriteAllText($importPathFile, $exampleImport, $utf8)
    Click-Element (Wait-SmokeId 'home-import-plugin' -Enabled)
    [void](Wait-SmokeId 'plugin-import-preview')
    Click-Element (Wait-SmokeId 'plugin-import-cancel' -Enabled)
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'home-empty-title')

    # 3. Rejected local package state + navigation (#17)
    $brokenPath = Join-Path $PluginsDir 'broken.rgp.luau'
    [IO.File]::WriteAllText($brokenPath, '-- missing manifest', $utf8)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'home-rejected-plugins-hint')
    [void](Wait-SmokeId 'home-view-rejected-plugins' -Enabled)
    Save-Shot 'zero-rejected-hint'
    Click-Element (Wait-SmokeId 'home-view-rejected-plugins' -Enabled)
    [void](Scroll-ToPluginNode 'plugin-rejection:broken.rgp.luau' -AutomationId)
    Assert-NoBundledPluginUi
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'home-empty-title')
    [IO.File]::Delete($brokenPath)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    Wait-Condition { @(Find-SmokeId 'home-rejected-plugins-hint').Count -eq 0 } 'Rejected hint did not clear'

    # 4. Refresh failure state and retry recovery (#17)
    [IO.File]::WriteAllText($refreshFailedFile, '')
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'home-scan-error-title')
    if ((Wait-SmokeId 'home-inventory-status').Current.Name -cne '设备数量待确认') {
        throw 'Refresh failure did not replace top-bar count with 设备数量待确认'
    }
    [void](Wait-SmokeId 'home-retry-refresh' -Enabled)
    Save-Shot 'zero-refresh-failed'
    [IO.File]::Delete($refreshFailedFile)
    Click-Element (Wait-SmokeId 'home-retry-refresh' -Enabled)
    [void](Wait-SmokeId 'home-empty-title')
    if (@(Find-Node '关闭设备列表提示').Count -gt 0) {
        Click-Node '关闭设备列表提示'
        Wait-NodeGone '关闭设备列表提示'
    }

    # 5. Offline snapshot match -> matching filter -> preview -> import -> separate authorization (#17 + #24)
    [IO.File]::WriteAllText($sourceConnectFile, '')
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'home-empty-match-hint')
    $viewMatching = Wait-SmokeId 'home-view-matching-plugins' -Enabled
    if ($viewMatching.Current.Name -cne '查看匹配插件') {
        throw "Unexpected matching CTA label: $($viewMatching.Current.Name)"
    }
    Save-Shot 'zero-empty-match'
    Click-Element $viewMatching
    Assert-SelectedItem 'plugin-sources-tab' ([System.Windows.Automation.ControlType]::TabItem) $true
    $filterToggle = (Wait-SmokeId 'plugin-local-device-filter').GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState.ToString()
    if ($filterToggle -cne 'On') {
        throw '查看匹配插件 did not pre-enable the matching device filter'
    }
    $snapshotId = 'snapshot:smoke.sources:1.0.0'
    $installedSource = Join-Path $PluginsDir 'smoke.sources.rgp.luau'
    Click-Element (Scroll-ToPluginNode "plugin-candidate-preview:$snapshotId" -AutomationId)
    if (((Wait-SmokeId 'plugin-preview-sha256').Current.Name -replace '\s', '') -cnotmatch '^[a-f0-9]{64}$') {
        throw 'Offline snapshot preview omitted full 64-char SHA-256'
    }
    if ([IO.File]::Exists($installedSource)) {
        throw 'Preview wrote the plugin package before confirmation'
    }
    Click-Element (Wait-SmokeId 'plugin-import-confirm' -Enabled)
    Wait-PluginResult '插件已导入'
    Click-Element (Wait-SmokeId 'plugin-local-tab' -Enabled)
    if (!(Scroll-ToPluginNode 'plugin-permissions:smoke.sources' -AutomationId).Current.Name.Contains('待授权')) {
        throw 'Importing from offline snapshot granted device operations prematurely'
    }
    Assert-NoBundledPluginUi
    Click-Element (Scroll-ToPluginNode 'plugin-direct:smoke.sources' -AutomationId)
    Set-ConsentCheckbox 'direct-consent-read' $true
    Click-Element (Wait-SmokeId 'direct-consent-confirm' -Enabled)
    Wait-PluginResult '设备控制权限已更新'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'device-card-smoke.sources')
    if ((Wait-SmokeId 'home-connected-count').Current.Name -cne '已连接 1 台') {
        throw 'Connected count did not update to 已连接 1 台 after importing & connecting smoke.sources'
    }
    Assert-NoHomeExternalCapsule
    Save-Shot 'zero-first-card-authorized'

    # 6. Match banner with existing cards, physical device dedup, breakpoints (1/2/3 cols @ 16 DIP), and all-offline
    if ([IO.File]::Exists($installedSource)) { [IO.File]::Delete($installedSource) }
    $dedupA = Join-Path $PluginsDir 'smoke.dedup-a.rgp.luau'
    $dedupB = Join-Path $PluginsDir 'smoke.dedup-b.rgp.luau'
    $third = Join-Path $PluginsDir 'smoke.third.rgp.luau'
    Write-ZeroSmokePackage $dedupA 'smoke.dedup-a' '物理去重甲' '0x0001'
    Write-ZeroSmokePackage $dedupB 'smoke.dedup-b' '物理去重乙' '0x0001'
    Write-ZeroSmokePackage $third 'smoke.third' '第三设备丙' '0x0002'

    # 6a. Two valid packages match same physical USB (1 unit) + 1 uninstalled matching snapshot candidate -> count 1 + match banner
    [IO.File]::WriteAllText($connectedCountsFile, "smoke.dedup-a=1`nsmoke.dedup-b=1`nsmoke.third=0", $utf8)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'device-card-smoke.dedup-a')
    if ((Wait-SmokeId 'home-connected-count').Current.Name -cne '已连接 1 台') {
        throw 'Physical dedup across two matching packages plus uninstalled candidate did not count 1'
    }
    $bannerRect = (Wait-SmokeId 'home-match-banner-title').Current.BoundingRectangle
    $firstCardRect = (Wait-SmokeId 'device-card-smoke.dedup-a').Current.BoundingRectangle
    if ($bannerRect.Bottom -gt $firstCardRect.Top + 2) {
        throw 'Compact match banner was not placed above the device card grid'
    }
    Assert-NoHomeExternalCapsule
    Save-Shot 'zero-match-banner-dedup-1'
    Click-Element (Wait-SmokeId 'open-plugin-recommendations' -Enabled)
    if ((Wait-SmokeId 'plugin-local-device-filter').GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState.ToString() -cne 'On') {
        throw 'Compact match banner button did not open Sources with matching filter enabled'
    }
    [void](Wait-SmokeId 'back-from-plugin-management' -Enabled)
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'plugin-external')
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-SmokeId 'device-card-smoke.dedup-a')

    # 6b. Two physical units of same shared model -> count 2; remove uninstalled match -> banner disappears
    [IO.File]::WriteAllText($connectedCountsFile, "smoke.dedup-a=2`nsmoke.dedup-b=2`nsmoke.third=0", $utf8)
    if ([IO.File]::Exists($sourceConnectFile)) { [IO.File]::Delete($sourceConnectFile) }
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    Wait-Condition {
        $cnt = @(Find-SmokeId 'home-connected-count')
        $cnt.Count -eq 1 -and $cnt[0].Current.Name -ceq '已连接 2 台' -and
            @(Find-SmokeId 'home-match-banner-title').Count -eq 0
    } 'Expected count 2 and no match banner after removing uninstalled connected device'

    # 6c. 3 cards across breakpoints (<640 1 col, 640..1039 2 cols, >=1040 3 cols) with 16 logical px spacing
    [IO.File]::WriteAllText($connectedCountsFile, "smoke.dedup-a=1`nsmoke.dedup-b=1`nsmoke.third=1", $utf8)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'device-card-smoke.dedup-a')
    [void](Wait-SmokeId 'device-card-smoke.dedup-b')
    [void](Wait-SmokeId 'device-card-smoke.third')
    $threeIds = @('smoke.dedup-a', 'smoke.dedup-b', 'smoke.third')

    [void](Set-SharedViewport 520 400)
    Start-Sleep -Milliseconds 180
    $r1Top = Get-CardBoundsSorted @('smoke.dedup-a', 'smoke.dedup-b')
    if ([Math]::Abs($r1Top[1].Left - $r1Top[0].Left) -gt 2) {
        throw '520x400 did not render a single card column'
    }
    Assert-GridGap ($r1Top[1].Top - $r1Top[0].Bottom) '520x400 row 0->1'
    Save-Shot 'zero-grid-520x400'
    [void](Set-SharedViewport 520 760)
    Start-Sleep -Milliseconds 180
    $r1 = Get-CardBoundsSorted $threeIds
    if ([Math]::Abs($r1[1].Left - $r1[0].Left) -gt 2 -or [Math]::Abs($r1[2].Left - $r1[0].Left) -gt 2) {
        throw '520x760 did not render a single card column'
    }
    Assert-GridGap ($r1[1].Top - $r1[0].Bottom) '520x760 row 0->1'
    Assert-GridGap ($r1[2].Top - $r1[1].Bottom) '520x760 row 1->2'

    [void](Set-SharedViewport 960 700)
    Start-Sleep -Milliseconds 180
    $r2 = Get-CardBoundsSorted $threeIds
    if ([Math]::Abs($r2[1].Top - $r2[0].Top) -gt 2 -or $r2[2].Top -le $r2[0].Bottom) {
        throw '960x700 did not render a 2-column grid (2 cards top row, 1 bottom row)'
    }
    Assert-GridGap ($r2[1].Left - $r2[0].Right) '960x700 col gap'
    Assert-GridGap ($r2[2].Top - $r2[0].Bottom) '960x700 row gap'
    Save-Shot 'zero-grid-960x700'

    [void](Set-SharedViewport 1280 700)
    Start-Sleep -Milliseconds 180
    $r3 = Get-CardBoundsSorted $threeIds
    if ([Math]::Abs($r3[1].Top - $r3[0].Top) -gt 2 -or [Math]::Abs($r3[2].Top - $r3[0].Top) -gt 2) {
        throw '1280x700 did not render all 3 cards on one 3-column row'
    }
    Assert-GridGap ($r3[1].Left - $r3[0].Right) '1280x700 col 0->1'
    Assert-GridGap ($r3[2].Left - $r3[1].Right) '1280x700 col 1->2'
    Save-Shot 'zero-grid-1280x700'

    # 6d. All imported plugins offline + refresh recovery
    [void](Set-SharedViewport 960 700)
    [IO.File]::WriteAllText($connectedCountsFile, "smoke.dedup-a=0`nsmoke.dedup-b=0`nsmoke.third=0", $utf8)
    Click-Element (Wait-Node '刷新' ([System.Windows.Automation.ControlType]::Button) -Enabled)
    [void](Wait-SmokeId 'home-all-offline-text')
    if ((Wait-SmokeId 'home-connected-count').Current.Name -cne '已连接 0 台') {
        throw 'All-offline state did not report 已连接 0 台'
    }
    Save-Shot 'zero-all-offline'
    [IO.File]::WriteAllText($connectedCountsFile, "smoke.dedup-a=1`nsmoke.dedup-b=0`nsmoke.third=0", $utf8)
    Click-Element (Wait-SmokeId 'home-offline-refresh' -Enabled)
    Wait-Condition {
        @(Find-SmokeId 'home-all-offline-text').Count -eq 0 -and
            @(Find-SmokeId 'home-connected-count').Count -eq 1 -and
            (Find-SmokeId 'home-connected-count')[0].Current.Name -ceq '已连接 1 台'
    } 'All-offline refresh action did not recover when a device reconnected'

    [RigPanelWindow]::CloseOwnedWindow($script:handle, $script:process.Id)
    Assert-SmokeExit $script:process 'zero-plugins primary exit'

    # 7. Uncached/unavailable and valid empty catalog home states in an isolated -ZeroPlugins -NoSnapshot launch
    $subRunId = [guid]::NewGuid().ToString('N')
    $subData = Join-Path $OutputDir "data-$subRunId"
    $subRunKey = "Software\RigPanel\NativeSmoke\$subRunId"
    $savedProcess = $script:process
    $savedHandle = $script:handle
    $subProcess = $null
    [void][IO.Directory]::CreateDirectory($subData)
    try {
        [IO.File]::WriteAllText((Join-Path $subData $isolationMarker), $subRunId, $utf8)
        $registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($subRunKey)
        try {
            $registry.SetValue('KeepForSmoke', 'unchanged')
        } finally {
            $registry.Dispose()
        }
        $subProcess = Start-Smoke -DataDir $subData -RunIdValue $subRunId -ZeroPlugins -NoSnapshot -AppearanceFile ''
        $script:process = $subProcess
        $script:handle = Wait-VisibleSmokeWindow $subProcess 'zero-plugins no-snapshot catalog sub-launch'
        [void](Wait-Node '我的设备')
        Wait-Condition {
            $status = @(Find-SmokeId 'home-catalog-status')
            $status.Count -eq 1 -and $status[0].Current.Name.Contains('暂时不可用') -and
                @(Find-SmokeId 'home-retry-catalog').Count -eq 1
        } 'Home empty guide did not show unavailable catalog status and retry button'
        Save-Shot 'zero-catalog-unavailable'

        Click-Element (Wait-SmokeId 'home-browse-plugin-sources' -Enabled)
        Click-Element (Wait-SmokeId 'plugin-source-settings-tab' -Enabled)
        Click-Element (Wait-SmokeId 'plugin-source-toggle:official' -Enabled)
        Wait-Condition {
            $toggle = @(Find-SmokeId 'plugin-source-toggle:official')
            $toggle.Count -eq 1 -and $toggle[0].Current.Name -ceq '启用官方源'
        } 'Official source was not disabled before checking home empty-catalog copy'
        Add-SmokeSource 'https://empty.example/index.json'
        Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
        [void](Wait-SmokeId 'plugin-external')
        Click-Element (Wait-SmokeId 'back-from-plugin-management' -Enabled)
        Wait-Condition {
            $status = @(Find-SmokeId 'home-catalog-status')
            $status.Count -eq 1 -and $status[0].Current.Name.Contains('暂无可用候选插件') -and
                @(Find-SmokeId 'home-retry-catalog').Count -eq 0
        } 'Home empty guide did not transition to EmptyDirectory catalog state'
        Save-Shot 'zero-catalog-empty'

        [RigPanelWindow]::CloseOwnedWindow($script:handle, $subProcess.Id)
        Assert-SmokeExit $subProcess 'zero-plugins no-snapshot catalog exit'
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
    Write-Output "Zero-plugins native smoke verified #17 and #24 home states across breakpoints ($Theme): $OutputDir"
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

$hostThemeBefore = Read-HostAppsUseLightTheme
$OutputDir = [IO.Path]::GetFullPath($OutputDir)
$runId = [guid]::NewGuid().ToString('N')
$data = Join-Path $OutputDir "data-$runId"
$settingsFile = Join-Path $data 'RigPanel\app-settings.json'
$importPathFile = Join-Path $data 'plugin-import-path.txt'
$fixturePathFile = Join-Path $data 'plugin-fixture-path.txt'
$debugClipboardFile = Join-Path $data 'plugin-debug-clipboard.txt'
$fingerprintClipboardFile = Join-Path $data 'plugin-fingerprint-clipboard.txt'
$openUrlFile = Join-Path $data 'plugin-open-url.txt'
$openPathFile = Join-Path $data 'plugin-open-path.txt'
$directIoFile = Join-Path $data 'direct-io.txt'
$appearanceFile = if ($Theme -eq 'system') { Join-Path $data 'smoke-appearance.txt' } else { '' }
$runKey = "Software\RigPanel\NativeSmoke\$runId"
$isolationMarker = '.rigpanel-native-smoke'
$children = [Collections.Generic.List[object]]::new()
[void][IO.Directory]::CreateDirectory($data)
try {
    [IO.File]::WriteAllText((Join-Path $data $isolationMarker), $runId)
    $registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($runKey)
    try {
        $registry.SetValue('KeepForSmoke', 'unchanged')
    } finally {
        $registry.Dispose()
    }
    if ($ZeroPluginsOnly) {
        $zeroSources = Join-Path $data 'plugin-source-smoke'
        $zeroPlugins = Join-Path $data 'RigPanel\plugins'
        $zeroHold = Join-Path $zeroSources 'initial-scan-hold'
        [void][IO.Directory]::CreateDirectory($zeroSources)
        [void][IO.Directory]::CreateDirectory($zeroPlugins)
        [IO.File]::WriteAllText($zeroHold, '')
        $process = Start-Smoke -ZeroPlugins
        $handle = Wait-VisibleSmokeWindow $process 'zero-plugins home'
        $uiScale = if ($RenderDpi) { $RenderDpi / 96.0 } else { [RigPanelWindow]::Scale($handle) }
        $os = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
        Write-Output "Windows $($os.DisplayVersion) $($os.CurrentBuild).$($os.UBR), native scale $([RigPanelWindow]::Scale($handle)), render scale $uiScale, theme $Theme."
        [void](Wait-Node '我的设备')
        Test-ZeroPluginsHome $zeroSources $zeroPlugins $zeroHold
        Assert-HostThemeUnchanged $hostThemeBefore
        Write-Output "Zero-plugins native smoke passed: $OutputDir"
        return
    }
    $process = Start-Smoke
    $handle = Wait-VisibleSmokeWindow $process
    $uiScale = if ($RenderDpi) { $RenderDpi / 96.0 } else { [RigPanelWindow]::Scale($handle) }
    $os = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion'
    Write-Output "Windows $($os.DisplayVersion) $($os.CurrentBuild).$($os.UBR), native scale $([RigPanelWindow]::Scale($handle)), render scale $uiScale, theme $Theme."
    $quotedExe = '"{0}"' -f $process.MainModule.FileName
    [void](Wait-Node '我的设备')
    if ($AppSettingsOnly) {
        Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
        [void](Wait-Node '应用设置')
        Save-Shot 'app-settings-defaults'
        $startupCanvas = [RigPanelWindow]::ReadCanvasPixel($handle, (Join-Path $OutputDir 'app-settings-defaults.png'))
        Test-SharedTheme
        if ($Theme -eq 'system') {
            $startupTheme = if ($startupCanvas.GetBrightness() -lt 0.5) { 'dark' } else { 'light' }
            Test-SystemAppearanceFollow $startupTheme
        }
        [RigPanelWindow]::CloseOwnedWindow($handle, $process.Id)
        Assert-SmokeExit $process 'app settings only initial exit'
        Test-AppSettingsDisabledSwitchAndBreakpoints
        Test-ExternalBatteryTrayGate
        Assert-HostThemeUnchanged $hostThemeBefore
        Write-Output "App Settings native smoke passed: $OutputDir"
        return
    }
    if ($MicrophoneGainOnly) {
        Test-MicrophoneGain
        Write-Output "Microphone Gain native smoke passed: $OutputDir"
        return
    }
    if ($PresetGroupsOnly) {
        Open-SmokePresetPackage 'smoke.legacy-presets' '合成旧版耳放'
        [void](Wait-Node '插件附带' ([System.Windows.Automation.ControlType]::TabItem) -Enabled)
        [void](Wait-Node '来源：插件附带 · 选择预设开始预览')
        Assert-OfflinePresetPreview '合成插件曲线'
        [RigPanelWindow]::Key($handle, 0x1b)
        [void](Wait-Node '我的设备')
        Assert-DirectIo @()
        Test-GroupedPluginPresets
        Write-Output "Preset Groups native smoke passed: $OutputDir"
        return
    }
    if ($PluginSourcesOnly) {
        Test-PluginSources
        [RigPanelWindow]::CloseOwnedWindow($handle, $process.Id)
        Assert-SmokeExit $process 'source test restart'
        $process = Start-Smoke
        $handle = Wait-VisibleSmokeWindow $process
        Test-PluginSourceRestart
        [RigPanelWindow]::CloseOwnedWindow($handle, $process.Id)
        Assert-SmokeExit $process 'source test restart exit'
        Test-PluginSourcesNoSnapshotStates
        Write-Output "Plugin Sources native smoke passed: $OutputDir"
        return
    }
    Test-SharedHome
    if ($SharedUiOnly) {
        Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
        Test-SharedTheme
        Click-Element (Wait-SmokeId 'back-from-app-settings')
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
        Write-Output "Shared UI native smoke passed: $OutputDir"
        return
    }
    $amp = '打开 测试耳放 的设置'
    $mouse = '检测 测试无线鼠标 的状态'
    [RigPanelWindow]::Resize($handle, 540, 700)
    if ((Wait-Node $mouse).Current.BoundingRectangle.Top -le (Wait-Node $amp).Current.BoundingRectangle.Top) {
        throw 'Expected a single column at the narrow viewport'
    }
    [void](Wait-Node '18%')
    Save-Shot 'home-narrow'
    [RigPanelWindow]::Scroll($handle, -8)
    [void](Wait-Node '允许操控设备')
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
    Click-Element (Wait-SmokeId 'back-from-app-settings' -Enabled)
    [void](Wait-Node '我的设备')
    Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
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
    $frame = Scroll-ToPluginNode 'full-third-party-notices-frame' -AutomationId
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
    Click-Element (Wait-SmokeId 'direct-consent-tech-details' -Enabled)
    if (((Wait-SmokeId 'direct-consent-sha256').Current.Name -replace '\s', '') -cne 'a536c2f759e1bc84367a3d5b9dfe8434a8bc012c3b458a27cc8fd5d9f5e11976') {
        throw 'Home direct consent did not display the complete plugin SHA-256'
    }
    if ((Wait-SmokeId 'direct-consent-settings').Current.Name -cne '固件版本 (device.firmware_version) · 状态检查') {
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

    Click-Node '已连接测试音频盒 的更多操作'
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

    $slider = [System.Windows.Automation.ControlType]::Slider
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
    $localSlider = Wait-Node '全局增益 (dB)滑块' $slider -Enabled
    $r = $localSlider.Current.BoundingRectangle
    [RigPanelWindow]::Click($handle, [int]($r.X + $r.Width * 0.66), [int]($r.Y + $r.Height/2))
    Key-Ctrl '^s'
    [void](Wait-Node '另存为自定义预设')
    Key-Ctrl 'smoke-local'
    Click-Node '保存到本机'
    [void](Wait-Node '自定义预设已保存到本机')

    [RigPanelWindow]::Resize($handle, 1250, 800)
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
    Wait-NodeGone '· 固件'
    if (@(Find-Node '功放模式：CLASS-H' $radio | Where-Object { $_.Current.IsEnabled }).Count -ne 0) {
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
    [RigPanelWindow]::Resize($handle, 540, 620)
    [RigPanelWindow]::Scroll($handle, -3)
    Save-Shot 'equalizer-narrow'
    [RigPanelWindow]::Key($handle, 0x1b)
    [void](Wait-Node '我的设备')
    [void](Wait-Node '73%')
    [void](Wait-Node 'CLASS-AB')
    [void](Wait-Node '烟测音乐二')
    Save-Shot 'home-return'

    Assert-LivePluginDebug '提交设置'
    [RigPanelWindow]::Resize($handle, 1100, 830)
    Click-Node $amp
    Click-Element (Wait-Node '重新读取设备设置' $button -Enabled)
    Click-Element (Wait-Node '返回我的设备' $button -Enabled)
    [void](Wait-Node '我的设备')
    Assert-LivePluginDebug '读取设置'
    Test-PluginManagement
    Test-PluginSources
    [RigPanelWindow]::Scroll($handle, 15)
    [RigPanelWindow]::Resize($handle, 1250, 800)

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

    $trayHost = Find-TrayHost $process
    if (![RigPanelWindow]::HasTrayIcon($trayHost)) { throw 'The desktop has no shell notification icon' }
    Hide-SmokeWindow $trayHost
    Assert-SmokeExit (Start-Smoke -Minimized) 'quiet duplicate launch'
    Assert-QuietWindow $process $handle
    Assert-SmokeExit (Start-Smoke) 'normal duplicate launch'
    if ((Wait-VisibleSmokeWindow $process 'normal duplicate launch') -ne $handle) { throw 'Duplicate launch created a replacement window' }
    [void](Wait-Node '设备控制权限已更新')

    Hide-SmokeWindow $trayHost
    [RigPanelWindow]::TrayClick($trayHost, $process.Id, 0x202)
    if ((Wait-VisibleSmokeWindow $process 'tray click') -ne $handle) { throw 'Tray click did not reveal the original window' }
    Hide-SmokeWindow $trayHost
    [RigPanelWindow]::TrayClick($trayHost, $process.Id, 0x203)
    if ((Wait-VisibleSmokeWindow $process 'tray double-click') -ne $handle) { throw 'Tray double-click did not reveal the original window' }
    Hide-SmokeWindow $trayHost
    Invoke-TrayMenu $trayHost '打开 RigPanel'
    if ((Wait-VisibleSmokeWindow $process 'tray menu Open') -ne $handle) { throw 'Tray Open did not reveal the original window' }
    Hide-SmokeWindow $trayHost
    Invoke-TrayMenu $trayHost '退出 RigPanel'
    Assert-SmokeExit $process 'tray Exit' $trayHost

    $process = Start-Smoke -Minimized
    Assert-QuietWindow $process
    Wait-Condition { [RigPanelWindow]::HasTrayIcon((Find-TrayHost $process)) } 'Quiet startup did not register a shell icon'
    Assert-QuietWindow $process
    $trayHost = Find-TrayHost $process
    [RigPanelWindow]::TrayClick($trayHost, $process.Id, 0x202)
    $handle = Wait-VisibleSmokeWindow $process 'tray click after quiet startup'
    [void](Wait-Node '我的设备')
    [RigPanelWindow]::Resize($handle, 1250, 800)
    Save-Shot 'app-theme-after-restart' -ExpectedTheme $restartCanvasTheme
    Test-PluginSourceRestart
    Click-Element (Wait-SmokeId 'nav-app-settings' -Enabled)
    Assert-SettingsControls $true $true $true $false
    Assert-ThemeChoices $restartTheme
    Click-Element (Wait-Node '退出程序' $radio -Enabled)
    Assert-SavedSettings $true $true $true 'exit' $restartTheme
    Click-Element (Wait-Node '开机自启动' $button -Enabled)
    Assert-SavedSettings $false $true $true 'exit' $restartTheme
    [RigPanelWindow]::CloseOwnedWindow($handle, $process.Id)
    Assert-SmokeExit $process 'window close with Exit selected' $trayHost
    Write-Output 'Lifecycle verified quiet and normal duplicate launches, both tray callbacks, quiet startup, theme restoration, and process/icon cleanup.'
    Test-AppSettingsDisabledSwitchAndBreakpoints
    Test-ExternalBatteryTrayGate
    Test-PluginSourcesNoSnapshotStates
} catch {
    Write-Warning $_.ScriptStackTrace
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
        Remove-SmokeDataDirectory $data $runId
    }
}
Assert-HostThemeUnchanged $hostThemeBefore
Write-Output "Native smoke passed: $OutputDir"
