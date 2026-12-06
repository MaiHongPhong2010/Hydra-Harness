param(
    [Parameter(Mandatory)][int] $BrowserProcessId,
    [Parameter(Mandatory)][string] $ExpectedName,
    [Parameter(Mandatory)][ValidateSet('Save', 'Cancel', 'Inspect', 'VerifyOpen', 'VerifyReveal')][string] $Action,
    [Parameter(Mandatory)][string] $Destination
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes

$element = [System.Windows.Automation.AutomationElement]
$scope = [System.Windows.Automation.TreeScope]
$rootElement = $element::RootElement
$control = [System.Windows.Automation.ControlType]
$condition = [System.Windows.Automation.PropertyCondition]
$defaultNames = @($ExpectedName, [IO.Path]::GetFileNameWithoutExtension($ExpectedName))
$deadline = [DateTime]::UtcNow.AddSeconds(10)

if ($Action -eq 'VerifyReveal') {
    $shell = New-Object -ComObject Shell.Application
    $folder = [IO.Path]::GetDirectoryName($Destination)
    $tab = $condition::new($element::ControlTypeProperty, $control::TabItem)
    while ([DateTime]::UtcNow -lt $deadline) {
        foreach ($window in $shell.Windows()) {
            if ([IO.Path]::GetFileName($window.FullName) -ine 'explorer.exe') { continue }
            $document = $window.Document
            if ($document.Folder.Self.Path -ine $folder) { continue }
            $items = $document.SelectedItems()
            if ($items.Count -eq 1 -and $items.Item(0).Path -ieq $Destination) {
                $explorer = $element::FromHandle([IntPtr][long]$window.HWND)
                if ($explorer.FindAll($scope::Descendants, $tab).Count -le 1) { $window.Quit() }
                exit 0
            }
        }
        Start-Sleep -Milliseconds 100
    }
    throw "File Explorer did not select the downloaded fixture $ExpectedName."
}

if ($Action -eq 'VerifyOpen') {
    $expectedText = (Get-Content -LiteralPath $Destination -Raw).TrimEnd("`r", "`n")
    $documents = $condition::new($element::ControlTypeProperty, $control::Document)
    $tabs = [System.Windows.Automation.OrCondition]::new([System.Windows.Automation.Condition[]]@(
        $condition::new($element::ControlTypeProperty, $control::TabItem),
        $condition::new($element::ControlTypeProperty, $control::ListItem)
    ))
    $fixtureLabel = $condition::new($element::NameProperty, $ExpectedName)
    $closeButton = $condition::new($element::AutomationIdProperty, 'CloseButton')
    $all = [System.Windows.Automation.Condition]::TrueCondition
    while ([DateTime]::UtcNow -lt $deadline) {
        foreach ($window in $rootElement.FindAll($scope::Children, $all)) {
            if ($window.Current.ProcessId -eq $BrowserProcessId -or !$window.Current.Name.Contains($defaultNames[1])) { continue }
            foreach ($document in $window.FindAll($scope::Descendants, $documents)) {
                $text = $null
                if (!$document.TryGetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern, [ref] $text)) { continue }
                if ($text.DocumentRange.GetText(-1).TrimEnd("`r", "`n") -cne $expectedText) { continue }
                $editor = (Get-Process -Id $window.Current.ProcessId).ProcessName
                $tabItems = $window.FindAll($scope::Descendants, $tabs)
                $fixtureTab = $tabItems | Where-Object {
                    $_.Current.Name -in $defaultNames -or ($_.Current.Name.StartsWith("$ExpectedName.") -and
                        $null -ne $_.FindFirst($scope::Children, $fixtureLabel))
                } | Select-Object -First 1
                $button = if ($null -ne $fixtureTab) { $fixtureTab.FindFirst($scope::Descendants, $closeButton) }
                $close = $null
                if ($null -ne $button -and $button.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref] $close)) {
                    $close.Invoke()
                } elseif ($null -ne $fixtureTab -and $tabItems.Count -eq 1 -and $window.TryGetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern, [ref] $close)) {
                    $close.Close()
                } elseif ($editor -ieq 'Notepad') {
                    throw 'Could not close the verified test document in Notepad.'
                }
                Write-Output $editor
                exit 0
            }
        }
        Start-Sleep -Milliseconds 100
    }
    throw "Windows did not display the downloaded fixture $ExpectedName in its file association."
}

$actionId = if ($Action -eq 'Save') { 1 } else { 2 }
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

public static class HydraSaveAsSmoke {
    private delegate bool ChildVisitor(IntPtr child, IntPtr context);

    [DllImport("user32.dll")]
    private static extern bool EnumWindows(ChildVisitor visitor, IntPtr context);

    [DllImport("user32.dll")]
    private static extern bool EnumChildWindows(IntPtr parent, ChildVisitor visitor, IntPtr context);

    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out uint processId);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr window);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int GetClassNameW(IntPtr window, StringBuilder buffer, int capacity);

    [DllImport("user32.dll", EntryPoint = "SendMessageTimeoutW", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern IntPtr ReadControl(IntPtr window, uint message, UIntPtr capacity, StringBuilder text, uint flags, uint timeout, out UIntPtr result);

    [DllImport("user32.dll", EntryPoint = "SendMessageTimeoutW", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern IntPtr WriteControl(IntPtr window, uint message, UIntPtr unused, string text, uint flags, uint timeout, out UIntPtr result);

    [DllImport("user32.dll")]
    public static extern IntPtr GetDlgItem(IntPtr dialog, int id);

    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool PostMessageW(IntPtr dialog, uint message, IntPtr argument, IntPtr control);

    public static IntPtr[] FindDialogs(uint expectedProcessId) {
        var dialogs = new List<IntPtr>();
        EnumWindows((window, context) => {
            uint processId;
            GetWindowThreadProcessId(window, out processId);
            if (processId == expectedProcessId) {
                var name = new StringBuilder(64);
                GetClassNameW(window, name, name.Capacity);
                if (name.ToString() == "#32770") dialogs.Add(window);
            }
            return true;
        }, IntPtr.Zero);
        return dialogs.ToArray();
    }

    public static IntPtr FindFilename(IntPtr dialog, string expected) {
        IntPtr field = IntPtr.Zero;
        EnumChildWindows(dialog, (child, context) => {
            var name = new StringBuilder(64);
            GetClassNameW(child, name, name.Capacity);
            if (name.ToString() != "Edit") return true;
            var text = new StringBuilder(32768);
            UIntPtr result;
            if (ReadControl(child, 0x000D, (UIntPtr)text.Capacity, text, 2, 500, out result) == IntPtr.Zero) return true;
            string value = Path.GetFileName(text.ToString().Trim().Trim('"'));
            if (!String.Equals(value, expected, StringComparison.OrdinalIgnoreCase) &&
                !String.Equals(value, Path.GetFileNameWithoutExtension(expected), StringComparison.OrdinalIgnoreCase)) return true;
            field = child;
            return false;
        }, IntPtr.Zero);
        return field;
    }

    public static bool SetFilename(IntPtr field, string value) {
        UIntPtr result;
        return WriteControl(field, 0x000C, UIntPtr.Zero, value, 2, 500, out result) != IntPtr.Zero && result != UIntPtr.Zero;
    }
}
'@
$seen = @{}
$deadline = [DateTime]::UtcNow.AddSeconds(10)

while ([DateTime]::UtcNow -lt $deadline) {
    foreach ($handle in [HydraSaveAsSmoke]::FindDialogs($BrowserProcessId)) {
        if (![HydraSaveAsSmoke]::IsWindowVisible($handle)) {
            $seen[$handle] = 'The dialog window is hidden.'
            continue
        }
        $button = [HydraSaveAsSmoke]::GetDlgItem($handle, $actionId)
        if ($button -eq [IntPtr]::Zero) {
            $seen[$handle] = 'The dialog has no matching Save or Cancel control.'
            continue
        }
        $filename = [HydraSaveAsSmoke]::FindFilename($handle, $ExpectedName)
        if ($filename -eq [IntPtr]::Zero) {
            $seen[$handle] = 'The dialog filename differs from the fixture name.'
            continue
        }
        if ($Action -eq 'Inspect') { exit 0 }
        if ($Action -eq 'Save' -and ![HydraSaveAsSmoke]::SetFilename($filename, $Destination)) {
            throw 'Could not change the verified fixture filename.'
        }
        if (![HydraSaveAsSmoke]::PostMessageW($handle, 0x0111, [IntPtr] $actionId, $button)) {
            throw 'Could not activate the verified fixture dialog action.'
        }
        exit 0
    }
    Start-Sleep -Milliseconds 100
}

$windows = ($seen.GetEnumerator() | ForEach-Object { "$($_.Key) $($_.Value)" }) -join '; '
throw "The test-owned CEF worker $BrowserProcessId did not show a matching Save As dialog for $ExpectedName. Observed: $windows"
