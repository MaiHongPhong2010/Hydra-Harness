param(
    [Parameter(Mandatory)][uint32] $BrowserProcessId,
    [Parameter(Mandatory)][uint32] $DesktopProcessId,
    [Parameter(Mandatory)][string] $PathsBase64
)

$ErrorActionPreference = 'Stop'
Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;

public static class HydraFileDropSmoke {
    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    private struct MouseInput {
        public int X, Y;
        public uint Data, Flags, Time;
        public UIntPtr ExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Input { public uint Type; public MouseInput Mouse; }

    private delegate bool WindowVisitor(IntPtr window, IntPtr context);

    [DllImport("user32.dll")] private static extern bool EnumWindows(WindowVisitor visitor, IntPtr context);
    [DllImport("user32.dll")] private static extern bool EnumChildWindows(IntPtr parent, WindowVisitor visitor, IntPtr context);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] private static extern bool IsChild(IntPtr parent, IntPtr window);
    [DllImport("user32.dll")] private static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll")] private static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] private static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] private static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll", SetLastError = true)] private static extern uint SendInput(uint count, Input[] input, int size);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] private static extern int GetClassName(IntPtr window, StringBuilder name, int length);

    private static uint Pid(IntPtr window) {
        uint pid;
        GetWindowThreadProcessId(window, out pid);
        return pid;
    }

    private static IntPtr BrowserSurface(uint workerPid, uint desktopPid) {
        IntPtr surface = IntPtr.Zero;
        EnumWindows((desktop, unused) => {
            if (Pid(desktop) != desktopPid || !IsWindowVisible(desktop)) return true;
            EnumChildWindows(desktop, (window, ignored) => {
                if (Pid(window) != workerPid || !IsWindowVisible(window)) return true;
                var name = new StringBuilder(64);
                GetClassName(window, name, name.Capacity);
                if (name.ToString() != "HydraCefLab") return true;
                surface = window;
                return false;
            }, IntPtr.Zero);
            return surface == IntPtr.Zero;
        }, IntPtr.Zero);
        return surface;
    }

    private static void Button(uint flag) {
        var input = new Input { Mouse = new MouseInput { Flags = flag } };
        if (SendInput(1, new[] {input}, Marshal.SizeOf(typeof(Input))) != 1)
            throw new InvalidOperationException("Windows did not accept fixture mouse input: " + Marshal.GetLastWin32Error());
    }

    public static string Drop(uint workerPid, uint desktopPid, string[] paths) {
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        var surface = BrowserSurface(workerPid, desktopPid);
        Rect bounds;
        if (surface == IntPtr.Zero || !GetWindowRect(surface, out bounds) || Pid(GetForegroundWindow()) != desktopPid)
            throw new InvalidOperationException("The test Desktop must be foreground with its CEF surface visible.");
        int width = bounds.Right - bounds.Left;
        int height = bounds.Bottom - bounds.Top;
        var target = new Point(bounds.Left + width / 2, bounds.Top + height * 77 / 100);
        if (!IsChild(surface, WindowFromPoint(target)) || GetAsyncKeyState(1) < 0)
            throw new InvalidOperationException("The fixture target must be exposed with the mouse button released.");

        var original = Cursor.Position;
        var start = new Point(bounds.Left + width / 5, bounds.Top + height / 4);
        Exception failure = null;
        bool started = false;
        bool pressed = false;
        var outcome = DragDropEffects.None;
        using (var source = new Form {
            FormBorderStyle = FormBorderStyle.None, StartPosition = FormStartPosition.Manual,
            Bounds = new Rectangle(start.X - 18, start.Y - 18, 36, 36),
            ShowInTaskbar = false, TopMost = true, BackColor = Color.SteelBlue,
        })
        using (var timer = new System.Windows.Forms.Timer { Interval = 2500 }) {
            source.MouseDown += (sender, mouse) => {
                if (mouse.Button != MouseButtons.Left || !pressed || started) return;
                started = true;
                timer.Stop();
                var data = new DataObject(DataFormats.FileDrop, paths);
                var move = new Thread(() => {
                    SetThreadDpiAwarenessContext(new IntPtr(-4));
                    try {
                        Thread.Sleep(180);
                        if (!IsChild(surface, WindowFromPoint(target)) || !SetCursorPos(target.X, target.Y))
                            throw new InvalidOperationException("The CEF fixture target was covered during the drag.");
                        Thread.Sleep(480);
                    } catch (Exception error) { failure = error; }
                    finally {
                        try { Button(4); }
                        catch (Exception error) { failure = error; }
                    }
                }) { IsBackground = true };
                move.Start();
                try { outcome = source.DoDragDrop(data, DragDropEffects.Copy); }
                catch (Exception error) { failure = error; }
                finally {
                    move.Join();
                    source.Close();
                }
            };
            timer.Tick += (sender, args) => source.Close();
            source.Shown += (sender, args) => source.BeginInvoke((MethodInvoker)delegate {
                try {
                    if (WindowFromPoint(start) != source.Handle || !SetCursorPos(start.X, start.Y))
                        throw new InvalidOperationException("The OLE fixture source was covered.");
                    pressed = true;
                    Button(2);
                } catch (Exception error) { failure = error; source.Close(); }
            });
            try { timer.Start(); Application.Run(source); }
            finally {
                if (pressed && GetAsyncKeyState(1) < 0) Button(4);
                if (Cursor.Position == target || Cursor.Position == start) SetCursorPos(original.X, original.Y);
            }
        }
        if (failure != null) throw failure;
        if (!started) throw new InvalidOperationException("The fixture source did not receive the Windows button press.");
        return outcome.ToString();
    }
}
'@

$paths = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($PathsBase64)).Split("`n")
[HydraFileDropSmoke]::Drop($BrowserProcessId, $DesktopProcessId, $paths)
