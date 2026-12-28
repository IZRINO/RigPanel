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
    [StructLayout(LayoutKind.Sequential)] struct MonitorInfo {
        public uint Size;
        public Rect Monitor;
        public Rect Work;
        public uint Flags;
    }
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
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr window, uint flags);
    [DllImport("user32.dll")] static extern bool GetMonitorInfo(IntPtr monitor, ref MonitorInfo info);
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

    // Optional simulated render scale (e.g. 1.25 for -RenderDpi 120). Zero uses native window DPI.
    public static double RenderScale = 0;

    public static Rectangle WorkArea(IntPtr w) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            var info = new MonitorInfo { Size = (uint)Marshal.SizeOf(typeof(MonitorInfo)) };
            var monitor = MonitorFromWindow(w, 2);
            if (monitor == IntPtr.Zero || !GetMonitorInfo(monitor, ref info))
                throw new InvalidOperationException("Could not read the monitor work area");
            return Rectangle.FromLTRB(info.Work.Left, info.Work.Top, info.Work.Right, info.Work.Bottom);
        } finally { SetThreadDpiAwarenessContext(old); }
    }

    public static Rectangle WindowBounds(IntPtr w) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect r;
            if (!GetWindowRect(w, out r)) throw new InvalidOperationException("GetWindowRect failed");
            return Rectangle.FromLTRB(r.Left, r.Top, r.Right, r.Bottom);
        } finally { SetThreadDpiAwarenessContext(old); }
    }

    public static void Resize(IntPtr w, int width, int height) {
        if (RenderScale <= 0) {
            double scale = GetDpiForWindow(w) / 96.0;
            var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
            try {
                if (!SetWindowPos(w, IntPtr.Zero, 16, 16, (int)(width * scale), (int)(height * scale), 0x14))
                    throw new InvalidOperationException("SetWindowPos failed");
            } finally { SetThreadDpiAwarenessContext(old); }
            return;
        }
        var oldCtx = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            int targetW = (int)Math.Ceiling(width * RenderScale);
            int targetH = (int)Math.Ceiling(height * RenderScale);
            int x = 16;
            int y = 16;
            var info = new MonitorInfo { Size = (uint)Marshal.SizeOf(typeof(MonitorInfo)) };
            var monitor = MonitorFromWindow(w, 2);
            if (monitor != IntPtr.Zero && GetMonitorInfo(monitor, ref info)) {
                x = info.Work.Left + 16;
                y = info.Work.Top + 16;
                if (x + targetW > info.Work.Right) x = Math.Max(info.Work.Left, info.Work.Right - targetW);
                if (y + targetH > info.Work.Bottom) y = Math.Max(info.Work.Top, info.Work.Bottom - targetH);
            }
            if (!SetWindowPos(w, IntPtr.Zero, x, y, targetW, targetH, 0x14))
                throw new InvalidOperationException("SetWindowPos failed");
        } finally { SetThreadDpiAwarenessContext(oldCtx); }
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

    public static void ScrollMargin(IntPtr w, int notches) {
        var old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect r;
            if (!GetClientRect(w, out r)) throw new InvalidOperationException("GetClientRect failed");
            var p = new Point { X = Math.Max(8, r.Right - 24), Y = r.Bottom / 2 };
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
                int er = isDark ? 249 : 214, eg = isDark ? 115 : 69, eb = isDark ? 58 : 21;
                int count = 0;
                for (var dy = 1; dy <= (int)Math.Ceiling(5 * scale); dy++) {
                    var c = bitmap.GetPixel((int)Math.Round(center) - frame.Left,
                        (int)Math.Round(top) - frame.Top - dy);
                    // RigPanel 2.0 focus ring: unified Aerospace Signal Orange (dark #f9733a / light #d64515).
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
