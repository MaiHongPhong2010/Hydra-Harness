param(
    [Parameter(Mandatory)][uint32] $BrowserProcessId,
    [Parameter(Mandatory)][uint32] $DesktopProcessId,
    [Parameter(Mandatory)][ValidateSet('Autofill login', 'Autofill contact', 'Quick annotate', 'Pick element', 'Pick region', 'Find shortcut', 'Zoom in shortcut', 'Reset zoom shortcut', 'Bookmark shortcut', 'Source shortcut', 'Source menu', 'Print shortcut', 'Print menu', 'List print windows', 'Cancel print', 'Inspect print', 'Verify print closed', 'Print to PDF', 'DevTools shortcut', 'Inspect menu', 'Verify DevTools window', 'Verify DevTools closed', 'Verify inspected element', 'New tab shortcut', 'Close tab shortcut', 'Next tab shortcut', 'Previous tab shortcut', 'First tab shortcut', 'Second tab shortcut', 'Third tab shortcut', 'F5 shortcut', 'Ctrl+R shortcut', 'Shift+F5 shortcut', 'Ctrl+Shift+R shortcut', 'Address shortcut')][string] $Menu,
    [ValidateSet('OK', 'Cancel', 'Disabled')][string] $Decision,
    [string] $Origin,
    [string] $ExpectedUrl,
    [string] $PreviousPrintWindows,
    [string] $PrintDestination,
    [switch] $LeavePrintOutputOpen,
    [switch] $KeepPageFocus,
    [long] $PrintWindow
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class HydraAutofillSmoke {
    [StructLayout(LayoutKind.Sequential)]
    private struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)]
    private struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)]
    private struct GuiThreadInfo {
        public uint Size, Flags;
        public IntPtr Active, Focus, Capture, MenuOwner, MoveSize, Caret;
        public Rect CaretRect;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct KeyboardInput {
        public ushort Key, Scan;
        public uint Flags, Time;
        public UIntPtr ExtraInfo;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct MouseInput {
        public int X, Y;
        public uint Data, Flags, Time;
        public UIntPtr ExtraInfo;
    }
    [StructLayout(LayoutKind.Explicit)]
    private struct InputValue {
        [FieldOffset(0)] public KeyboardInput Keyboard;
        [FieldOffset(0)] public MouseInput Mouse;
    }
    [StructLayout(LayoutKind.Sequential)]
    private struct Input { public uint Type; public InputValue Value; }
    private delegate bool Visitor(IntPtr window, IntPtr context);

    [DllImport("user32.dll")] private static extern bool EnumWindows(Visitor visitor, IntPtr context);
    [DllImport("user32.dll")] private static extern bool EnumChildWindows(IntPtr parent, Visitor visitor, IntPtr context);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] private static extern bool GetGUIThreadInfo(uint thread, ref GuiThreadInfo info);
    [DllImport("user32.dll")] private static extern uint SendInput(uint count, Input[] input, int size);
    [DllImport("user32.dll")] private static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] private static extern IntPtr GetAncestor(IntPtr window, uint flag);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] private static extern bool IsChild(IntPtr parent, IntPtr window);
    [DllImport("user32.dll")] private static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] private static extern IntPtr WindowFromPoint(Point point);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetClassName(IntPtr window, StringBuilder name, int size);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetWindowText(IntPtr window, StringBuilder text, int size);
    [DllImport("user32.dll")] private static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] private static extern bool GetCursorPos(out Point point);
    [DllImport("user32.dll")] private static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] private static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extra);
    [DllImport("user32.dll")] private static extern IntPtr GetDlgItem(IntPtr dialog, int id);
    [DllImport("user32.dll")] private static extern int GetDlgCtrlID(IntPtr window);
    [DllImport("user32.dll")] private static extern bool PostMessageW(IntPtr dialog, uint message, IntPtr argument, IntPtr control);
    [DllImport("user32.dll", EntryPoint="SendMessageTimeoutW", CharSet=CharSet.Unicode, ExactSpelling=true)]
    private static extern IntPtr WriteControl(IntPtr window, uint message, UIntPtr unused, string text, uint flags, uint timeout, out UIntPtr result);

    private static uint Owner(IntPtr window) {
        uint pid;
        GetWindowThreadProcessId(window, out pid);
        return pid;
    }
    public static IntPtr FindSurface(uint desktopPid, uint workerPid) {
        SetThreadDpiAwarenessContext(new IntPtr(-4));
        IntPtr surface = IntPtr.Zero;
        EnumWindows((window, unused) => {
            if (Owner(window) != desktopPid || !IsWindowVisible(window)) return true;
            EnumChildWindows(window, (child, context) => {
                if (Owner(child) != workerPid || !IsWindowVisible(child)) return true;
                var name = new StringBuilder(64);
                GetClassName(child, name, name.Capacity);
                if (name.ToString() != "HydraCefLab") return true;
                surface = child;
                return false;
            }, IntPtr.Zero);
            return surface == IntPtr.Zero;
        }, IntPtr.Zero);
        if (surface == IntPtr.Zero) throw new InvalidOperationException("Cannot find the visible CEF smoke surface.");
        return surface;
    }
    public static bool HasForegroundSurface(IntPtr surface) {
        return IsWindowVisible(surface) && GetAncestor(GetForegroundWindow(), 2) == GetAncestor(surface, 2);
    }
    public static bool HasKeyboardSurfaceFocus(IntPtr surface) {
        var info = new GuiThreadInfo { Size = (uint)Marshal.SizeOf(typeof(GuiThreadInfo)) };
        return HasForegroundSurface(surface) && GetGUIThreadInfo(0, ref info)
            && IsWindowVisible(info.Focus) && IsChild(surface, info.Focus);
    }
    private static Input Key(ushort key, bool release) {
        return new Input { Type = 1, Value = new InputValue {
            Keyboard = new KeyboardInput { Key = key, Flags = release ? 2u : 0u }
        } };
    }
    private static bool SendKeys(Input[] input) {
        return SendInput((uint)input.Length, input, Marshal.SizeOf(typeof(Input))) == input.Length;
    }
    public static void SendFixtureShortcut(ushort key, bool control, bool shift) {
        var down = new System.Collections.Generic.List<Input>();
        if (control) down.Add(Key(0x11, false));
        if (shift) down.Add(Key(0x10, false));
        down.Add(Key(key, false));
        var up = new System.Collections.Generic.List<Input> { Key(key, true) };
        if (shift) up.Add(Key(0x10, true));
        if (control) up.Add(Key(0x11, true));
        var pressed = SendKeys(down.ToArray());
        Thread.Sleep(80);
        if (!SendKeys(up.ToArray()) || !pressed) throw new InvalidOperationException("Windows did not send the fixture keyboard chord.");
    }
    public static int[] Interact(uint desktopPid, uint workerPid, bool contextMenu, bool drag) {
        var surface = FindSurface(desktopPid, workerPid);
        Rect rect;
        if (!GetWindowRect(surface, out rect))
            throw new InvalidOperationException("Cannot find the visible CEF smoke surface.");
        var parent = GetAncestor(surface, 2);
        if (GetForegroundWindow() != parent && Owner(GetForegroundWindow()) != workerPid) SetForegroundWindow(parent);
        if (GetForegroundWindow() != parent && Owner(GetForegroundWindow()) != workerPid)
            throw new InvalidOperationException("The fixture Desktop is not foreground. Foreground process: " + Owner(GetForegroundWindow()));
        var target = new Point { X = (rect.Left + rect.Right)/2, Y = (rect.Top + rect.Bottom)/2 };
        var hit = WindowFromPoint(target);
        if (hit != surface && !IsChild(surface, hit))
            throw new InvalidOperationException("The smoke Browser is covered.");
        Point original;
        GetCursorPos(out original);
        Move(target.X, target.Y);
        mouse_event(contextMenu ? 0x0008u : 0x0002u, 0, 0, 0, UIntPtr.Zero);
        if (drag) {
            Thread.Sleep(100);
            Move(target.X + 56, target.Y + 44);
            Thread.Sleep(100);
        }
        mouse_event(contextMenu ? 0x0010u : 0x0004u, 0, 0, 0, UIntPtr.Zero);
        return new[] { original.X, original.Y };
    }
    public static void Move(int x, int y) {
        if (!SetCursorPos(x, y)) throw new InvalidOperationException("Cannot move to the Autofill fixture.");
    }
    public static void Answer(uint desktopPid, string origin, string prompt, int id) {
        var until = DateTime.UtcNow.AddSeconds(5);
        while (DateTime.UtcNow < until) {
            bool answered = false;
            EnumWindows((window, arg) => {
                if (Owner(window) != desktopPid || !IsWindowVisible(window)) return true;
                var title = new StringBuilder(64);
                GetWindowText(window, title, title.Capacity);
                if (title.ToString() != prompt) return true;
                bool matchingOrigin = false;
                EnumChildWindows(window, (child, context) => {
                    var text = new StringBuilder(512);
                    GetWindowText(child, text, text.Capacity);
                    matchingOrigin = text.ToString().Contains(origin + "?");
                    return !matchingOrigin;
                }, IntPtr.Zero);
                var button = GetDlgItem(window, id);
                answered = matchingOrigin && button != IntPtr.Zero && PostMessageW(window, 0x0111, new IntPtr(id), button);
                return false;
            }, IntPtr.Zero);
            if (answered) return;
            Thread.Sleep(80);
        }
        throw new InvalidOperationException("Windows did not show an Autofill confirmation for the fixture origin.");
    }
    public static IntPtr[] PrintFrames() {
        var frames = new List<IntPtr>();
        EnumWindows((window, arg) => {
            if (!IsWindowVisible(window)) return true;
            var name = new StringBuilder(64);
            GetClassName(window, name, name.Capacity);
            if (name.ToString() != "ApplicationFrameWindow") return true;
            var title = new StringBuilder(128);
            GetWindowText(window, title, title.Capacity);
            if (title.ToString() == "CEF Bootstrap Application - Print") frames.Add(window);
            return true;
        }, IntPtr.Zero);
        return frames.ToArray();
    }
    public static string ActOnPrint(uint desktopPid, uint workerPid, IntPtr[] previousFrames, bool cancel, Func<IntPtr, bool> act, bool inspect = false) {
        var existing = new HashSet<IntPtr>(previousFrames);
        var until = DateTime.UtcNow.AddSeconds(24);
        string windows = "";
        while (DateTime.UtcNow < until) {
            IntPtr dismissed = IntPtr.Zero;
            IntPtr proxy = IntPtr.Zero;
            IntPtr classic = IntPtr.Zero;
            IntPtr observed = IntPtr.Zero;
            string mode = "classic";
            windows = "";
            EnumWindows((window, arg) => {
                var pid = Owner(window);
                if (!IsWindowVisible(window)) return true;
                var owner = Owner(GetAncestor(window, 3));
                if (pid != desktopPid && pid != workerPid && owner != desktopPid && owner != workerPid) return true;
                var title = new StringBuilder(128);
                var name = new StringBuilder(64);
                GetWindowText(window, title, title.Capacity);
                GetClassName(window, name, name.Capacity);
                string process;
                try { process = Process.GetProcessById((int)pid).ProcessName; }
                catch (ArgumentException) { return true; }
                windows += "[" + name + ": " + title + ", process " + process + ", pid " + pid + ", owner " + owner + "] ";
                if (name.ToString() == "ProxyModalWindow" && process == "explorer") proxy = window;
                if (name.ToString() != "#32770" || title.ToString() != "Print") return true;
                if (cancel && !inspect) {
                    var button = GetDlgItem(window, 2);
                    if (button != IntPtr.Zero && PostMessageW(window, 0x0111, new IntPtr(2), button)) dismissed = window;
                } else {
                    classic = window;
                }
                return dismissed == IntPtr.Zero;
            }, IntPtr.Zero);
            if (dismissed == IntPtr.Zero && proxy != IntPtr.Zero) {
                var candidates = Array.FindAll(PrintFrames(), window => !existing.Contains(window));
                windows += "[new system print frames: " + candidates.Length + "]";
                if (candidates.Length == 1) {
                    var frame = candidates[0];
                    mode = frame == GetForegroundWindow() ? "foreground" : "background";
                    if (act(frame)) {
                        observed = frame;
                        dismissed = proxy;
                    }
                }
            }
            if (dismissed == IntPtr.Zero && classic != IntPtr.Zero && act(classic)) {
                observed = classic;
                dismissed = classic;
            }
            if (dismissed != IntPtr.Zero) {
                if (inspect) return observed.ToInt64().ToString();
                while (DateTime.UtcNow < until && IsWindowVisible(dismissed)) Thread.Sleep(80);
                if (!IsWindowVisible(dismissed)) return mode;
                throw new InvalidOperationException("The fixture Print dialog did not close after the test action.");
            }
            Thread.Sleep(100);
        }
        throw new InvalidOperationException("The fixture did not show an operable Windows Print dialog. " + windows);
    }
    public static void VerifyPrintClosed(IntPtr window) {
        if (window == IntPtr.Zero) throw new ArgumentException("Expected a recorded Print window");
        var until = DateTime.UtcNow.AddSeconds(3);
        while (DateTime.UtcNow < until && IsWindowVisible(window)) Thread.Sleep(80);
        if (IsWindowVisible(window)) throw new InvalidOperationException("The fixture Print dialog stayed visible after the worker exited.");
    }
    public static void SavePrintOutput(uint desktopPid, uint workerPid, string path) {
        var until = DateTime.UtcNow.AddSeconds(12);
        while (DateTime.UtcNow < until) {
            var dialogs = new List<IntPtr>();
            EnumWindows((window, _) => {
                var pid = Owner(window);
                var owner = Owner(GetAncestor(window, 3));
                if (!IsWindowVisible(window) || (pid != workerPid && owner != workerPid && owner != desktopPid)) return true;
                var name = new StringBuilder(32);
                var title = new StringBuilder(64);
                GetClassName(window, name, name.Capacity);
                GetWindowText(window, title, title.Capacity);
                if (name.ToString() == "#32770" && title.ToString() == "Save Print Output As") dialogs.Add(window);
                return true;
            }, IntPtr.Zero);
            if (dialogs.Count == 1) {
                if (String.IsNullOrEmpty(path)) return;
                var dialog = dialogs[0];
                var fields = new List<IntPtr>();
                EnumChildWindows(dialog, (child, _) => {
                    var name = new StringBuilder(32);
                    GetClassName(child, name, name.Capacity);
                    int id = GetDlgCtrlID(child);
                    if (IsWindowVisible(child) && name.ToString() == "Edit" && (id == 1001 || id == 1152)) fields.Add(child);
                    return true;
                }, IntPtr.Zero);
                var save = GetDlgItem(dialog, 1);
                UIntPtr result;
                if (fields.Count == 1 && save != IntPtr.Zero && WriteControl(fields[0], 0x000C, UIntPtr.Zero, path, 2, 500, out result) != IntPtr.Zero
                    && result != UIntPtr.Zero && PostMessageW(dialog, 0x0111, new IntPtr(1), save)) return;
            }
            Thread.Sleep(100);
        }
        throw new InvalidOperationException("The fixture did not show an owned Save Print Output As dialog.");
    }
    public static IntPtr FindDevTools(uint workerPid, string target) {
        IntPtr result = IntPtr.Zero;
        EnumWindows((window, arg) => {
            if (Owner(window) != workerPid || !IsWindowVisible(window)) return true;
            var title = new StringBuilder(512);
            GetWindowText(window, title, title.Capacity);
            string label = title.ToString();
            if (label.IndexOf("DevTools", StringComparison.OrdinalIgnoreCase) < 0 || !label.Contains(target)) return true;
            result = window;
            return false;
        }, IntPtr.Zero);
        return result;
    }
}
'@

$shortcuts = @{ 'Find shortcut' = '^f'; 'Zoom in shortcut' = '^='; 'Reset zoom shortcut' = '^0'; 'Bookmark shortcut' = '^d'; 'Source shortcut' = '^u'; 'Print shortcut' = '^p'; 'DevTools shortcut' = '{F12}' }
if ($KeepPageFocus -and $Menu -eq 'Reset zoom shortcut') {
    $surface = [HydraAutofillSmoke]::FindSurface($DesktopProcessId, $BrowserProcessId)
    if (![HydraAutofillSmoke]::HasKeyboardSurfaceFocus($surface)) { throw 'Browser zoom moved keyboard focus out of the page.' }
    [HydraAutofillSmoke]::SendFixtureShortcut(0x30, $true, $false)
    exit 0
}
$browserShortcuts = @{ 'New tab shortcut' = 0x54; 'Close tab shortcut' = 0x57; 'Next tab shortcut' = 0x09;
    'Previous tab shortcut' = 0x09; 'First tab shortcut' = 0x31; 'Second tab shortcut' = 0x32; 'Third tab shortcut' = 0x33;
    'F5 shortcut' = 0x74; 'Ctrl+R shortcut' = 0x52; 'Shift+F5 shortcut' = 0x74; 'Ctrl+Shift+R shortcut' = 0x52; 'Address shortcut' = 0x4c }
if ($browserShortcuts.ContainsKey($Menu)) {
    $control = $Menu -notin @('F5 shortcut', 'Shift+F5 shortcut')
    $shift = $Menu -in @('Previous tab shortcut', 'Shift+F5 shortcut', 'Ctrl+Shift+R shortcut')
    Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
    $surface = [HydraAutofillSmoke]::FindSurface($DesktopProcessId, $BrowserProcessId)
    $root = [System.Windows.Automation.AutomationElement]::FromHandle($surface)
    $name = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty, 'CEF tab keyboard fixture')
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ([HydraAutofillSmoke]::HasForegroundSurface($surface)) {
            $field = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $name)
            if ($field -and !$field.Current.IsOffscreen) {
                $field.SetFocus()
                if ($field.Current.HasKeyboardFocus -and [HydraAutofillSmoke]::HasKeyboardSurfaceFocus($surface)) {
                    [HydraAutofillSmoke]::SendFixtureShortcut($browserShortcuts[$Menu], $control, $shift)
                    exit 0
                }
            }
        }
        Start-Sleep -Milliseconds 80
    }
    throw 'Windows did not focus the visible CEF keyboard fixture.'
}
if ($Menu -in @('Verify DevTools closed', 'Verify DevTools window', 'Verify inspected element')) {
    $address = [Uri] $ExpectedUrl
    $target = $address.Authority + $address.PathAndQuery
    if ($Menu -eq 'Verify inspected element') { Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes }
    $deadline = [DateTime]::UtcNow.AddSeconds(8)
    while ([DateTime]::UtcNow -lt $deadline) {
        $window = [HydraAutofillSmoke]::FindDevTools($BrowserProcessId, $target)
        if ($Menu -eq 'Verify DevTools closed' -and $window -eq [IntPtr]::Zero) { exit 0 }
        if ($Menu -eq 'Verify DevTools window' -and $window -ne [IntPtr]::Zero) { exit 0 }
        if ($Menu -eq 'Verify inspected element' -and $window -ne [IntPtr]::Zero) {
            $root = [System.Windows.Automation.AutomationElement]::FromHandle($window)
            $selected = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.SelectionItemPattern]::IsSelectedProperty, $true)
            $descendants = [System.Windows.Automation.TreeScope]::Descendants
            foreach ($item in $root.FindAll($descendants, $selected)) {
                if ($item.Current.Name.Contains('hydra-inspection-target')) { exit 0 }
            }
        }
        Start-Sleep -Milliseconds 80
    }
    throw "The fixture could not verify $Menu for the selected Browser address."
}
if ($Menu -eq 'List print windows') {
    ([HydraAutofillSmoke]::PrintFrames() | ForEach-Object { $_.ToInt64() }) -join ','
    exit 0
}
if ($Menu -eq 'Verify print closed') {
    [HydraAutofillSmoke]::VerifyPrintClosed([IntPtr] $PrintWindow)
    exit 0
}
if ($Menu -in @('Print shortcut', 'Print menu', 'Cancel print', 'Print to PDF', 'Inspect print')) {
    Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
    $previousFrames = if ($Menu -in @('Cancel print', 'Print to PDF', 'Inspect print')) {
        $PreviousPrintWindows -split ',' | Where-Object { $_ -ne '' } | ForEach-Object { [IntPtr][long]$_ }
    } else { [HydraAutofillSmoke]::PrintFrames() }
    [IntPtr[]] $printBaseline = @($previousFrames | Where-Object { $null -ne $_ })
    $cancelPrint = $Menu -ne 'Print to PDF'
    $inspectPrint = $Menu -eq 'Inspect print'
    $actOnPrint = [Func[IntPtr, bool]]{
        param([IntPtr] $Window)
        try {
            $element = [System.Windows.Automation.AutomationElement]::FromHandle($Window)
            if (!$element) { return $false }
            $scope = [System.Windows.Automation.TreeScope]::Descendants
            $name = [System.Windows.Automation.AutomationElement]::NameProperty
            $title = [System.Windows.Automation.PropertyCondition]::new($name, 'CEF Bootstrap Application - Print')
            if ($element.Current.Name -notin @('Print', 'CEF Bootstrap Application - Print') -and !$element.FindFirst($scope, $title)) { return $false }
            $condition = [System.Windows.Automation.PropertyCondition]
            $control = [System.Windows.Automation.ControlType]
            $controlProperty = [System.Windows.Automation.AutomationElement]::ControlTypeProperty
            if (!$cancelPrint) {
                $printerName = 'Microsoft Print to PDF'
                $printerCondition = $condition::new($name, $printerName)
                $printer = $element.FindFirst($scope, $printerCondition)
                $selected = $null
                if (!$printer -or !$printer.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref] $selected)) {
                    $combo = $element.FindFirst($scope, $condition::new($controlProperty, $control::ComboBox))
                    if (!$combo) { return $false }
                    $expand = $combo.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern)
                    if ($expand.Current.ExpandCollapseState -eq 'Collapsed') { $expand.Expand() }
                    $printer = $element.FindFirst($scope, $printerCondition)
                    if (!$printer -or !$printer.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref] $selected)) { return $false }
                }
                if (!$selected.Current.IsSelected) { $selected.Select() }
                if (!$selected.Current.IsSelected) { return $false }
            }
            $label = if ($cancelPrint) { 'Cancel' } else { 'Print' }
            $action = [System.Windows.Automation.AndCondition]::new(
                $condition::new($name, $label),
                [System.Windows.Automation.PropertyCondition]::new(
                    [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
                    [System.Windows.Automation.ControlType]::Button))
            $button = $element.FindFirst($scope, $action)
            if (!$button -or !$button.Current.IsEnabled -or $button.Current.IsOffscreen) { return $false }
            if ($inspectPrint) { return $true }
            $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
            return $true
        } catch { return $false }
    }
}
if ($Menu -in @('Cancel print', 'Print to PDF', 'Inspect print')) {
    if (!$cancelPrint -and !$LeavePrintOutputOpen -and (![IO.Path]::IsPathRooted($PrintDestination) -or [IO.Path]::GetExtension($PrintDestination) -ne '.pdf' -or (Test-Path -LiteralPath $PrintDestination))) {
        throw 'The Print action needs a new absolute fixture PDF path.'
    }
    [HydraAutofillSmoke]::ActOnPrint($DesktopProcessId, $BrowserProcessId, $printBaseline, $cancelPrint, $actOnPrint, $inspectPrint)
    if (!$cancelPrint) {
        $destination = if (!$LeavePrintOutputOpen) { $PrintDestination }
        [HydraAutofillSmoke]::SavePrintOutput($DesktopProcessId, $BrowserProcessId, $destination)
    }
    exit 0
}
$pick = $Menu -in @('Pick element', 'Pick region') -or $shortcuts.ContainsKey($Menu)
$quick = $Menu -eq 'Quick annotate'
$original = [HydraAutofillSmoke]::Interact($DesktopProcessId, $BrowserProcessId, !$pick, ($Menu -eq 'Pick region'))
try {
    Start-Sleep -Milliseconds 300
    if ($shortcuts.ContainsKey($Menu)) {
        [System.Windows.Forms.SendKeys]::SendWait($shortcuts[$Menu])
        if ($Menu -eq 'Print shortcut') { [HydraAutofillSmoke]::ActOnPrint($DesktopProcessId, $BrowserProcessId, $printBaseline, $true, $actOnPrint) }
    }
    elseif ($quick) { [System.Windows.Forms.SendKeys]::SendWait('{END}{UP 3}{ENTER}') }
    elseif ($Menu -eq 'Source menu') { [System.Windows.Forms.SendKeys]::SendWait('{END}{UP 4}{ENTER}') }
    elseif ($Menu -eq 'Inspect menu') { [System.Windows.Forms.SendKeys]::SendWait('{END}{UP 6}{ENTER}') }
    elseif ($Menu -eq 'Print menu') {
        [System.Windows.Forms.SendKeys]::SendWait('{END}{UP 5}{ENTER}')
        [HydraAutofillSmoke]::ActOnPrint($DesktopProcessId, $BrowserProcessId, $printBaseline, $true, $actOnPrint)
    }
    elseif (!$pick) {
        [System.Windows.Forms.SendKeys]::SendWait('{END}')
        if ($Menu -eq 'Autofill login') { [System.Windows.Forms.SendKeys]::SendWait('{UP}') }
        [System.Windows.Forms.SendKeys]::SendWait('{RIGHT}')
        Start-Sleep -Milliseconds 300
        if ($Decision -eq 'Disabled') {
            [System.Windows.Forms.SendKeys]::SendWait('{HOME}{ENTER}')
            [System.Windows.Forms.SendKeys]::SendWait('{ESC}{ESC}')
            exit 0
        }
        [System.Windows.Forms.SendKeys]::SendWait('{HOME}{ENTER}')
    }
    if ($Decision) {
        $button = if ($Decision -eq 'OK') { 1 } else { 2 }
        $prompt = if ($quick -or $pick) { 'Include annotation screenshot?' } else { 'Fill contact information?' }
        [HydraAutofillSmoke]::Answer($DesktopProcessId, $Origin, $prompt, $button)
    }
} finally {
    [HydraAutofillSmoke]::Move($original[0], $original[1])
}
