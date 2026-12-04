param([int]$ProcessId, [string]$Window, [int]$X, [int]$Y, [string]$Path)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms,System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;
public static class HydraDropFixture {
    delegate bool EnumWindow(IntPtr window, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindow callback, IntPtr data);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extra);
    public static string[] Windows(int process) {
        var windows = new List<string>();
        EnumWindows((window, unused) => {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == process && IsWindowVisible(window)) windows.Add(window.ToInt64().ToString());
            return true;
        }, IntPtr.Zero);
        return windows.ToArray();
    }
    public static string Drop(long handle, int x, int y, string path) {
        var target = new IntPtr(handle);
        var scale = GetDpiForWindow(target) / 96.0;
        var point = new Point((int)Math.Round(x * scale), (int)Math.Round(y * scale));
        if (!ClientToScreen(target, ref point)) throw new Exception("Drop target window disappeared");
        var result = "timeout";
        using (var form = new Form()) using (var button = new Button()) using (var timer = new System.Windows.Forms.Timer()) {
            form.StartPosition = FormStartPosition.Manual;
            form.Location = new Point(10, 10);
            form.Size = new Size(200, 80);
            form.Text = "Hydra isolated drop fixture";
            form.TopMost = true;
            button.Dock = DockStyle.Fill;
            button.Text = "Fixture image";
            form.Controls.Add(button);
            button.MouseDown += (sender, args) => {
                Task.Run(() => {
                    Thread.Sleep(150);
                    SetForegroundWindow(target);
                    var start = Cursor.Position;
                    for (int i = 1; i <= 20; i++) {
                        Cursor.Position = new Point(start.X + (point.X - start.X) * i / 20,
                            start.Y + (point.Y - start.Y) * i / 20);
                        Thread.Sleep(20);
                    }
                    Thread.Sleep(200);
                    mouse_event(4, 0, 0, 0, UIntPtr.Zero);
                });
                var files = new DataObject(DataFormats.FileDrop, new string[] { path });
                result = button.DoDragDrop(files, DragDropEffects.Copy).ToString();
                form.Close();
            };
            form.Shown += (sender, args) => {
                var start = button.PointToScreen(new Point(button.Width / 2, button.Height / 2));
                Task.Run(() => {
                    Thread.Sleep(200);
                    Cursor.Position = start;
                    mouse_event(2, 0, 0, 0, UIntPtr.Zero);
                });
            };
            timer.Interval = 10000;
            timer.Tick += (sender, args) => form.Close();
            timer.Start();
            try { Application.Run(form); }
            finally { mouse_event(4, 0, 0, 0, UIntPtr.Zero); }
        }
        return result;
    }
}
'@
if ($Window) {
    [HydraDropFixture]::Drop([long]$Window, $X, $Y, $Path)
} else {
    ConvertTo-Json -InputObject @([HydraDropFixture]::Windows($ProcessId)) -Compress
}
