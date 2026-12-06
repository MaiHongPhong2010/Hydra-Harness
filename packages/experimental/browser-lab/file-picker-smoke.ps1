param(
    [Parameter(Mandatory)][int] $BrowserProcessId,
    [Parameter(Mandatory)][int] $DesktopProcessId,
    [Parameter(Mandatory)][ValidateSet('Inspect', 'Open', 'Folder', 'ConfirmFolder', 'Cancel')][string] $Action,
    [string] $SelectionBase64
)

$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class HydraFilePickerSmoke {
    private delegate bool ChildVisitor(IntPtr child, IntPtr context);

    [DllImport("user32.dll")]
    private static extern bool EnumChildWindows(IntPtr parent, ChildVisitor visitor, IntPtr context);

    [DllImport("user32.dll")]
    private static extern bool EnumWindows(ChildVisitor visitor, IntPtr context);

    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);

    [DllImport("user32.dll")]
    private static extern IntPtr GetWindow(IntPtr window, uint direction);

    [DllImport("user32.dll")]
    private static extern bool IsWindowVisible(IntPtr window);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int GetClassNameW(IntPtr window, StringBuilder buffer, int capacity);

    [DllImport("user32.dll", EntryPoint = "SendMessageTimeoutW", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern IntPtr WriteControl(IntPtr window, uint message, UIntPtr unused, string text, uint flags, uint timeout, out UIntPtr result);

    [DllImport("user32.dll")]
    public static extern IntPtr GetDlgItem(IntPtr dialog, int id);

    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool PostMessageW(IntPtr dialog, uint message, IntPtr argument, IntPtr control);

    public static IntPtr[] Dialogs(uint workerPid, uint desktopPid, List<string> seen) {
        var dialogs = new List<IntPtr>();
        EnumWindows((window, context) => {
            var name = new StringBuilder(64);
            GetClassNameW(window, name, name.Capacity);
            if (name.ToString() != "#32770" || !IsWindowVisible(window)) return true;
            uint pid, ownerPid = 0;
            GetWindowThreadProcessId(window, out pid);
            var owner = GetWindow(window, 4);
            for (int depth = 0; owner != IntPtr.Zero && depth < 8; depth++) {
                GetWindowThreadProcessId(owner, out ownerPid);
                if (ownerPid == desktopPid || ownerPid == workerPid) break;
                owner = GetWindow(owner, 4);
            }
            var entry = pid + "/" + ownerPid;
            if (!seen.Contains(entry)) seen.Add(entry);
            if (pid == workerPid || ownerPid == workerPid || ownerPid == desktopPid) dialogs.Add(window);
            return true;
        }, IntPtr.Zero);
        return dialogs.ToArray();
    }

    public static IntPtr FilenameField(IntPtr dialog) {
        var combo = GetDlgItem(dialog, 1148);
        if (combo == IntPtr.Zero) return GetDlgItem(dialog, 1152);
        IntPtr field = IntPtr.Zero;
        EnumChildWindows(combo, (child, context) => {
            var name = new StringBuilder(64);
            GetClassNameW(child, name, name.Capacity);
            if (name.ToString() != "Edit") return true;
            field = child;
            return false;
        }, IntPtr.Zero);
        return field;
    }

    public static bool Select(IntPtr field, string value) {
        UIntPtr result;
        return WriteControl(field, 0x000C, UIntPtr.Zero, value, 2, 500, out result) != IntPtr.Zero && result != UIntPtr.Zero;
    }
}
'@

$actionId = if ($Action -eq 'Cancel') { 2 } else { 1 }
$selection = if ($SelectionBase64) { [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($SelectionBase64)) }
$deadline = [DateTime]::UtcNow.AddSeconds(8)
if ($Action -eq 'ConfirmFolder') {
    Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
    $element = [Windows.Automation.AutomationElement]
    $root = $element::RootElement
    $scope = [Windows.Automation.TreeScope]
    $folderName = [IO.Path]::GetFileName($selection)
    $name = [Windows.Automation.PropertyCondition]::new($element::NameProperty, 'Upload')
    $text = [Windows.Automation.PropertyCondition]::new($element::ControlTypeProperty, [Windows.Automation.ControlType]::Text)
    $seen = @{}
    while ([DateTime]::UtcNow -lt $deadline) {
        foreach ($window in $root.FindAll($scope::Children, [Windows.Automation.Condition]::TrueCondition)) {
            if ($window.Current.ProcessId -notin @($BrowserProcessId, $DesktopProcessId)) { continue }
            $seen[$window.Current.ClassName] = 'visible'
            if (!($window.FindAll($scope::Descendants, $text) | Where-Object { $_.Current.Name.Contains($folderName) })) { continue }
            foreach ($item in $window.FindAll($scope::Descendants, $name)) {
                $pattern = $null
                if ($item.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref] $pattern)) {
                    $pattern.Invoke()
                    exit 0
                }
            }
        }
        Start-Sleep -Milliseconds 100
    }
    throw "Chromium did not show the fixture folder upload confirmation. Visible window classes: $($seen.Keys -join ', ')"
}
$seen = [Collections.Generic.List[string]]::new()
$missing = @{}
while ([DateTime]::UtcNow -lt $deadline) {
    foreach ($handle in [HydraFilePickerSmoke]::Dialogs($BrowserProcessId, $DesktopProcessId, $seen)) {
        $button = [HydraFilePickerSmoke]::GetDlgItem($handle, $actionId)
        $filename = [HydraFilePickerSmoke]::FilenameField($handle)
        if ($button -eq [IntPtr]::Zero -or $filename -eq [IntPtr]::Zero) {
            $missing[$handle] = "action found: $($button -ne [IntPtr]::Zero), filename found: $($filename -ne [IntPtr]::Zero)"
            continue
        }
        if ($Action -eq 'Inspect') { exit 0 }
        if ($Action -eq 'Folder') {
            Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
            $parent = [IO.Path]::GetDirectoryName($selection)
            if (![HydraFilePickerSmoke]::Select($filename, $parent) -or
                ![HydraFilePickerSmoke]::PostMessageW($handle, 0x0111, [IntPtr] $actionId, $button)) {
                throw 'Could not open the temporary fixture directory in the picker.'
            }
            $element = [Windows.Automation.AutomationElement]
            $root = $element::FromHandle($handle)
            $name = [Windows.Automation.PropertyCondition]::new($element::NameProperty, [IO.Path]::GetFileName($selection))
            $folderDeadline = [DateTime]::UtcNow.AddSeconds(5)
            while ([DateTime]::UtcNow -lt $folderDeadline) {
                foreach ($item in $root.FindAll([Windows.Automation.TreeScope]::Descendants, $name)) {
                    $pattern = $null
                    if ($item.TryGetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern, [ref] $pattern)) {
                        $pattern.Select()
                        if (![HydraFilePickerSmoke]::PostMessageW($handle, 0x0111, [IntPtr] $actionId, $button)) {
                            throw 'Could not open the selected fixture folder.'
                        }
                        exit 0
                    }
                }
                Start-Sleep -Milliseconds 100
            }
            throw 'The picker did not list the expected fixture subfolder.'
        }
        if ($Action -eq 'Open' -and ![HydraFilePickerSmoke]::Select($filename, $selection)) {
            throw 'The Windows picker did not accept the fixture path.'
        }
        if (![HydraFilePickerSmoke]::PostMessageW($handle, 0x0111, [IntPtr] $actionId, $button)) {
            throw 'Could not activate the verified fixture dialog action.'
        }
        exit 0
    }
    Start-Sleep -Milliseconds 100
}
$windows = $seen -join ', '
throw "The test-owned CEF worker $BrowserProcessId and Desktop $DesktopProcessId did not show a matching file picker. Observed process/owner pairs: $windows. Missing controls: $($missing.Values -join '; ')"
