# SPDX-License-Identifier: MIT
param([int]$FixturePid, [switch]$Probe)
$ErrorActionPreference = "Stop"
if ($env:OS -ne "Windows_NT" -or -not [Environment]::UserInteractive -or
    [Diagnostics.Process]::GetCurrentProcess().SessionId -eq 0) {
    Write-Output "SKIP UI Automation needs an interactive Windows desktop"
    exit 77
}
# OpenInputDesktop only succeeds when this process can inspect the active desktop.
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class InputDesktop {
    [DllImport("user32.dll")] static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);
    [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr desktop);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool GetUserObjectInformation(
        IntPtr handle, int index, System.Text.StringBuilder name, int bytes, out int needed);
    public static bool Available() {
        var desktop = OpenInputDesktop(0, false, 1);
        if (desktop == IntPtr.Zero) return false;
        try {
            var name = new System.Text.StringBuilder(256);
            int needed;
            return GetUserObjectInformation(desktop, 2, name, name.Capacity * 2, out needed)
                && String.Equals(name.ToString(), "Default", StringComparison.OrdinalIgnoreCase);
        } finally { CloseDesktop(desktop); }
    }
}
'@
if (-not [InputDesktop]::Available()) { Write-Output "SKIP Windows desktop locked or unavailable"; exit 77 }
try {
    Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes,WindowsBase
} catch [System.IO.FileNotFoundException] {
    Write-Output "SKIP Windows UI Automation assemblies unavailable"
    exit 77
}
if ($Probe) { exit 0 }
if ($FixturePid -le 0) { throw "Expected fixture process ID" }

# UIA delivers events on its own threads. Keep .NET callbacks independent of PowerShell's runspace.
Add-Type -ReferencedAssemblies @([System.Windows.Automation.Automation].Assembly.Location,
    [System.Windows.Automation.AutomationProperty].Assembly.Location, [System.Windows.Rect].Assembly.Location) -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows;
using System.Windows.Automation;

public static class FixtureMenuBar {
    [StructLayout(LayoutKind.Sequential)]
    struct RECT { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern IntPtr GetMenu(IntPtr hwnd);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern int GetMenuString(IntPtr menu, uint item, StringBuilder text, int count, uint flags);
    [DllImport("user32.dll")]
    static extern bool GetMenuItemRect(IntPtr hwnd, IntPtr menu, uint item, out RECT rect);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);

    public static string FirstLabel(IntPtr menu) {
        var text = new StringBuilder(256);
        GetMenuString(menu, 0, text, text.Capacity, 0x400); // MF_BYPOSITION
        return text.ToString();
    }
    public static Point? FirstItemCenter(IntPtr hwnd, IntPtr menu) {
        // UIA FromPoint takes physical screen coordinates.
        var previous = SetThreadDpiAwarenessContext(new IntPtr(-3)); // per-monitor aware
        try {
            RECT rect;
            if (!GetMenuItemRect(hwnd, menu, 0, out rect) || rect.Right <= rect.Left || rect.Bottom <= rect.Top)
                return null;
            return new Point((rect.Left + rect.Right) / 2.0, (rect.Top + rect.Bottom) / 2.0);
        } finally {
            if (previous != IntPtr.Zero) SetThreadDpiAwarenessContext(previous);
        }
    }
}

public sealed class FixtureEvents : IDisposable {
    readonly int pid;
    public int Focus, Names, Live;
    public FixtureEvents(int pid) { this.pid = pid; }
    public void Start(AutomationElement window) {
        Automation.AddAutomationFocusChangedEventHandler(Focused);
        Automation.AddAutomationPropertyChangedEventHandler(window, TreeScope.Subtree, Renamed, AutomationElement.NameProperty);
        var live = AutomationElementIdentifiers.LiveRegionChangedEvent;
        Automation.AddAutomationEventHandler(live, window, TreeScope.Subtree, Announced);
    }
    void Focused(object sender, AutomationFocusChangedEventArgs args) {
        try {
            if (((AutomationElement)sender).Current.ProcessId == pid) Interlocked.Increment(ref Focus);
        } catch (ElementNotAvailableException) { }
    }
    void Renamed(object sender, AutomationPropertyChangedEventArgs args) {
        if (Equals(args.NewValue, "Count 1")) Interlocked.Increment(ref Names);
    }
    void Announced(object sender, AutomationEventArgs args) { Interlocked.Increment(ref Live); }
    public void Dispose() { Automation.RemoveAllEventHandlers(); }
}
'@

function Wait-For($Description, [scriptblock]$Read) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        try {
            $result = & $Read
            if ($result) { return $result }
        } catch [System.Windows.Automation.ElementNotAvailableException] {}
        Start-Sleep -Milliseconds 80
    } while ($clock.Elapsed.TotalSeconds -lt 8)
    throw "Timed out waiting for $Description"
}

$element = [System.Windows.Automation.AutomationElement]
$scope = [System.Windows.Automation.TreeScope]
function Find-Named($Root, $Name, $Type) {
    $byName = [System.Windows.Automation.PropertyCondition]::new($element::NameProperty, $Name)
    $byType = [System.Windows.Automation.PropertyCondition]::new($element::ControlTypeProperty, $Type)
    $condition = [System.Windows.Automation.AndCondition]::new($byName, $byType)
    $Root.FindFirst($scope::Descendants, $condition)
}
$type = [System.Windows.Automation.ControlType]
$proc = Get-Process -Id $FixturePid
$byProcess = [System.Windows.Automation.PropertyCondition]::new($element::ProcessIdProperty, $FixturePid)
function Top-Level { $element::RootElement.FindAll($scope::Children, $byProcess) }
# MainWindowHandle can describe a startup/helper window. Identify the fixture
# by its live document and reacquire each candidate across provider activation.
try {
    $window = Wait-For "the fixture window with its Native accessibility heading" {
        if ($proc.HasExited) { throw "Fixture exited" }
        foreach ($top in (Top-Level)) {
            if (Find-Named $top "Native accessibility" $type::Text) { return $top }
        }
    }
} catch {
    foreach ($top in (Top-Level)) {
        $info = $top.Current
        Write-Output "UIA candidate HWND=$($info.NativeWindowHandle) class=$($info.ClassName) framework=$($info.FrameworkId) name=$($info.Name)"
    }
    throw
}
function Control($Name, $Kind) { Wait-For $Name { Find-Named $window $Name $Kind } }
function Invoke-Control($Node) { $Node.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke() }

$button = Control "Count 0" $type::Button
$rectangle = $button.Current.BoundingRectangle
if ($rectangle.IsEmpty -or $rectangle.Width -le 0 -or $rectangle.Height -le 0) { throw "Invalid button bounds" }
$events = [FixtureEvents]::new($FixturePid)
try {
    $events.Start($window)
    $field = Control "Display name" $type::Edit
    $field.SetFocus()
    $button.SetFocus()
    $null = Wait-For "button focus and focus notification" { $button.Current.HasKeyboardFocus -and $events.Focus -gt 0 }
    $liveBefore = $events.Live
    Invoke-Control $button
    $null = Control "Count 1" $type::Button
    $null = Wait-For "counter rename and live announcement" { $events.Names -gt 0 -and $events.Live -gt $liveBefore }

    $field.SetFocus()
    $value = $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $value.SetValue("Robin")
    $null = Wait-For "edited value" { $value.Current.Value -eq "Robin" }
    $text = $field.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
    $range = $text.DocumentRange
    if ($range.GetText(-1).TrimEnd() -ne "Robin") { throw "TextPattern returned the wrong field value" }
    $range.MoveEndpointByRange("End", $range, "Start")
    $null = $range.MoveEndpointByUnit("End", "Character", 2)
    $range.Select()
    $null = Wait-For "selected text" { $text.GetSelection()[0].GetText(-1) -eq "Ro" }
    $toggle = (Control "Announce changes" $type::CheckBox).GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
    if ($toggle.Current.ToggleState -ne "On") { throw "Checkbox initially off" }
    $toggle.Toggle()
    $null = Wait-For "checkbox off" { $toggle.Current.ToggleState -eq "Off" }
    $radio = (Control "Courier" $type::RadioButton).GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
    $radio.Select()
    $null = Wait-For "radio selection" { $radio.Current.IsSelected }
    $volume = (Control "Volume" $type::Slider).GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
    $volume.SetValue(8)
    $null = Wait-For "volume 8" { $volume.Current.Value -eq 8 }
    $shelf = Control "Last shelf" $type::Button
    $scroll = $null
    if ($shelf.TryGetCurrentPattern([System.Windows.Automation.ScrollItemPattern]::Pattern, [ref]$scroll)) {
        $scroll.ScrollIntoView()
        $null = Wait-For "last shelf on screen" { -not $shelf.Current.IsOffscreen }
    } else { Write-Output "ScrollItemPattern unavailable" }
    $summary = Control "Delivery details" $type::Button
    $expand = $null
    if ($summary.TryGetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$expand)) {
        $expand.Expand()
        $null = Wait-For "disclosure open" { $expand.Current.ExpandCollapseState -eq "Expanded" }
        $expand.Collapse()
        $null = Wait-For "disclosure closed" { $expand.Current.ExpandCollapseState -eq "Collapsed" }
    } else { Write-Output "ExpandCollapsePattern unavailable" }

    # Muda attaches an HMENU to the HWND. The bar belongs to the Win32
    # non-client provider, while the document controls belong to AccessKit.
    $hwnd = [IntPtr]::new($window.Current.NativeWindowHandle)
    if ($hwnd -eq [IntPtr]::Zero) { throw "Fixture window has no UIA NativeWindowHandle" }
    $nativeBar = Wait-For "an attached HMENU on fixture HWND=$hwnd" {
        $handle = [FixtureMenuBar]::GetMenu($hwnd)
        if ($handle -ne [IntPtr]::Zero) { return $handle }
    }
    $caption = [FixtureMenuBar]::FirstLabel($nativeBar)
    Write-Host "Win32 HWND=$hwnd HMENU=$nativeBar first caption='$caption'"
    $observed = @{ Hit = "no visible item rectangle"; Parent = ""; Route = "window tree" }
    try {
        $menu = Wait-For "Fixture MenuItem in the native MenuBar" {
            $route = "window tree"
            $item = Find-Named ($element::FromHandle($hwnd)) "Fixture" $type::MenuItem
            if (-not $item) {
                $point = [FixtureMenuBar]::FirstItemCenter($hwnd, $nativeBar)
                if ($null -eq $point) { return }
                $item = $element::FromPoint($point)
                if ($null -eq $item) { return }
                $info = $item.Current
                $observed.Hit = "$point PID=$($info.ProcessId) $($info.ControlType.ProgrammaticName) '$($info.Name)'"
                if ($info.ProcessId -ne $FixturePid -or $info.ControlType -ne $type::MenuItem -or $info.Name -cne "Fixture") { return }
                $route = "UIA hit test"
            }
            $parent = [System.Windows.Automation.TreeWalker]::ControlViewWalker.GetParent($item)
            if ($parent) {
                $observed.Parent = $parent.Current.ControlType.ProgrammaticName
                if ($parent.Current.ControlType -eq $type::MenuBar) {
                    $observed.Route = $route
                    return (Find-Named $parent "Fixture" $type::MenuItem)
                }
            }
        }
    } catch {
        Write-Host "UIA menu hit=$($observed.Hit) parent=$($observed.Parent)"
        throw
    }
    Write-Host "UIA found MenuBar > Fixture MenuItem via $($observed.Route)"
    $menu.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand()
    # The Win32 proxy can parent the open popup under its menu item or
    # expose it as a separate desktop child.
    $command = Wait-For "native Mark reviewed command" {
        $item = Find-Named $menu "Mark reviewed" $type::MenuItem
        if ($item) { return $item }
        foreach ($top in (Top-Level)) {
            $item = Find-Named $top "Mark reviewed" $type::MenuItem
            if ($item) { return $item }
        }
    }
    Invoke-Control $command
    $null = Control "Reviewed" $type::Text
    Invoke-Control (Control "Open second window" $type::Button)
    $second = Wait-For "independent second window" {
        foreach ($top in (Top-Level)) {
            if ($top.Current.NativeWindowHandle -ne $window.Current.NativeWindowHandle -and
                (Find-Named $top "Second window" $type::Text)) { return $top }
        }
    }
    $hwnd = $second.Current.NativeWindowHandle
    Invoke-Control (Find-Named $second "Close second window" $type::Button)
    $null = Wait-For "second window to close" { $hwnd -notin @((Top-Level) | ForEach-Object { $_.Current.NativeWindowHandle }) }
    Write-Output "PASS Windows UIA roles, bounds, focus, events, actions, menu and two windows"
} finally { $events.Dispose() }
