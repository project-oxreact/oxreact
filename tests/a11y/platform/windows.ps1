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

Add-Type -AssemblyName Accessibility
# UIA delivers events on its own threads. Keep .NET callbacks independent of PowerShell's runspace.
Add-Type -ReferencedAssemblies @([System.Windows.Automation.Automation].Assembly.Location,
    [System.Windows.Automation.AutomationProperty].Assembly.Location, [System.Windows.Rect].Assembly.Location,
    [Accessibility.IAccessible].Assembly.Location) -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows;
using System.Windows.Automation;

public static class FixtureMenuBar {
    const int OBJID_MENU = -3, OBJID_CLIENT = -4, ROLE_SYSTEM_MENUITEM = 0x0c, STATE_SYSTEM_FOCUSED = 0x4;
    const uint WM_CANCELMODE = 0x001F, WM_SYSCOMMAND = 0x0112, SC_KEYMENU = 0xF100, KEYEVENTF_KEYUP = 2;
    const byte VK_RETURN = 0x0D, VK_MENU = 0x12, VK_ESCAPE = 0x1B, VK_DOWN = 0x28;
    [StructLayout(LayoutKind.Sequential)]
    struct MENUBARINFO {
        public int Size;
        public RECT Bar;
        public IntPtr Menu, Popup;
        public uint FocusFlags;
    }
    delegate bool EnumWindowsProc(IntPtr hwnd, IntPtr lParam);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindowsProc proc, IntPtr lParam);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int count);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern int GetClassName(IntPtr hwnd, StringBuilder text, int count);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll", SetLastError=true)]
    static extern bool GetMenuBarInfo(IntPtr hwnd, int objectId, int item, ref MENUBARINFO info);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("oleacc.dll")]
    static extern int AccessibleObjectFromWindow(IntPtr hwnd, int objectId, ref Guid iid,
        [MarshalAs(UnmanagedType.Interface)] out Accessibility.IAccessible accessible);
    [DllImport("oleacc.dll")]
    static extern int AccessibleChildren([MarshalAs(UnmanagedType.Interface)] Accessibility.IAccessible container,
        int start, int count,
        [Out, MarshalAs(UnmanagedType.LPArray, SizeParamIndex=2, ArraySubType=UnmanagedType.Struct)] object[] children,
        out int obtained);

    static bool ReadMenuBar(IntPtr hwnd, int item, out MENUBARINFO info) {
        info = new MENUBARINFO { Size = Marshal.SizeOf(typeof(MENUBARINFO)) };
        return GetMenuBarInfo(hwnd, OBJID_MENU, item, ref info);
    }

    public static void DescribeWindow(IntPtr hwnd) {
        var foreground = GetForegroundWindow();
        Console.WriteLine("Win32 HWND={0} visible={1} foreground={2} foregroundHWND={3}",
            hwnd, IsWindowVisible(hwnd), foreground == hwnd, foreground);
        MENUBARINFO info;
        if (ReadMenuBar(hwnd, 0, out info)) {
            Console.WriteLine("GetMenuBarInfo(OBJID_MENU) HMENU={0} popupHWND={1} rect=({2},{3})-({4},{5}) barFocused={6} itemFocused={7}",
                info.Menu, info.Popup, info.Bar.Left, info.Bar.Top, info.Bar.Right, info.Bar.Bottom,
                (info.FocusFlags & 1) != 0, (info.FocusFlags & 2) != 0);
        } else {
            Console.WriteLine("GetMenuBarInfo(OBJID_MENU) failed, Win32 error={0}", Marshal.GetLastWin32Error());
        }
    }

    public static void DumpProcessWindows(int targetPid) {
        EnumWindows((hwnd, _) => {
            uint pid;
            GetWindowThreadProcessId(hwnd, out pid);
            if (pid == (uint)targetPid) {
                var title = new StringBuilder(256);
                var cls = new StringBuilder(256);
                GetWindowText(hwnd, title, title.Capacity);
                GetClassName(hwnd, cls, cls.Capacity);
                Console.WriteLine("Win32 process HWND={0} visible={1} class='{2}' title='{3}'",
                    hwnd, IsWindowVisible(hwnd), cls, title);
            }
            return true;
        }, IntPtr.Zero);
    }

    // Finds a menu item through MSAA on either OBJID_MENU (bar) or OBJID_CLIENT
    // (open #32768 popup). A simple child is a 1-based integer ID on the
    // container; a child object exposes its own IAccessible with CHILDID_SELF (0).
    static bool TryFindMsaaMenuItem(IntPtr hwnd, int objectId, string wanted, bool log,
            out Accessibility.IAccessible owner, out object id, out int position, out string summary) {
        owner = null; id = null; position = 0; summary = "";
        Accessibility.IAccessible container;
        var iid = typeof(Accessibility.IAccessible).GUID;
        if (AccessibleObjectFromWindow(hwnd, objectId, ref iid, out container) != 0 || container == null)
            return false;
        int count = container.accChildCount;
        var children = new object[count];
        if (log) Console.WriteLine("MSAA obj={0} childCount={1}", objectId, count);
        int obtained = 0;
        if (count > 0 && AccessibleChildren(container, 0, count, children, out obtained) != 0)
            return false;
        var seen = new StringBuilder();
        for (int i = 0; i < obtained; i++) {
            var child = children[i] as Accessibility.IAccessible;
            if (child == null && !(children[i] is int)) continue;
            var item = child ?? container;
            object itemId = child == null ? children[i] : 0;
            string name = (item.get_accName(itemId) ?? "").Replace("&", "");
            var role = item.get_accRole(itemId);
            if (log) Console.WriteLine("MSAA menu child role={0} name='{1}'", role, name);
            seen.AppendFormat(" [role={0} '{1}']", role, name);
            if (Equals(role, ROLE_SYSTEM_MENUITEM) && name == wanted) {
                owner = item;
                id = itemId;
                position = i + 1;
                summary = seen.ToString();
                return true;
            }
        }
        summary = seen.ToString();
        return false;
    }

    static bool IsMsaaFocused(Accessibility.IAccessible owner, object id, out int state) {
        state = 0;
        try { state = Convert.ToInt32(owner.get_accState(id)); } catch (Exception) { }
        return (state & STATE_SYSTEM_FOCUSED) != 0;
    }

    // True while the menu bar is active with the item focused: GetMenuBarInfo
    // (what the MSAA menu proxy reads) or the item's MSAA state says so.
    static bool MenuBarActive(IntPtr hwnd, Accessibility.IAccessible owner, object id, out string detail) {
        MENUBARINFO info;
        bool win32 = ReadMenuBar(hwnd, 0, out info) && (info.FocusFlags & 3) == 3;
        int state;
        bool msaa = IsMsaaFocused(owner, id, out state);
        detail = string.Format("GetMenuBarInfo barFocused={0} itemFocused={1}, MSAA accState=0x{2:x}",
            (info.FocusFlags & 1) != 0, (info.FocusFlags & 2) != 0, state);
        return win32 || msaa;
    }

    static bool WaitMenuBar(bool active, int milliseconds, IntPtr hwnd, Accessibility.IAccessible owner, object id) {
        var clock = System.Diagnostics.Stopwatch.StartNew();
        string detail;
        do {
            if (MenuBarActive(hwnd, owner, id, out detail) == active) return true;
            Thread.Sleep(40);
        } while (clock.ElapsedMilliseconds < milliseconds);
        return false;
    }

    static IntPtr WaitPopup(IntPtr hwnd, int itemIndex, int milliseconds) {
        var clock = System.Diagnostics.Stopwatch.StartNew();
        do {
            MENUBARINFO info;
            if (ReadMenuBar(hwnd, itemIndex, out info) && info.Popup != IntPtr.Zero) return info.Popup;
            Thread.Sleep(40);
        } while (clock.ElapsedMilliseconds < milliseconds);
        return IntPtr.Zero;
    }

    static void Key(byte key, bool up) { keybd_event(key, 0, up ? KEYEVENTF_KEYUP : 0, UIntPtr.Zero); }
    static void Tap(byte key) { Key(key, false); Key(key, true); }

    static void LeaveMenuMode(IntPtr hwnd, Accessibility.IAccessible owner, object id) {
        Tap(VK_ESCAPE);
        if (!WaitMenuBar(false, 800, hwnd, owner, id)) Tap(VK_ESCAPE);
        if (!WaitMenuBar(false, 800, hwnd, owner, id)) PostMessage(hwnd, WM_CANCELMODE, IntPtr.Zero, IntPtr.Zero);
        WaitMenuBar(false, 1500, hwnd, owner, id);
    }

    // What a keyboard or screen-reader user does: verify the menu bar item is
    // exposed through MSAA, activate the bar with Alt (or SC_KEYMENU), open
    // the submenu with Down (or Enter), confirm the command item is exposed on
    // the open popup, and choose it with Enter.
    public static void InvokeMenuCommandWithKeyboard(IntPtr hwnd, string barWanted, string commandWanted) {
        Accessibility.IAccessible owner;
        object id;
        int itemIndex;
        string seen;
        if (!TryFindMsaaMenuItem(hwnd, OBJID_MENU, barWanted, true, out owner, out id, out itemIndex, out seen)) {
            throw new InvalidOperationException("MSAA OBJID_MENU has no menu item (role 12) named '" + barWanted
                + "'; it exposes:" + (seen.Length == 0 ? " nothing" : seen));
        }
        Console.WriteLine("MSAA exposes '{0}' with role menu item (position {1})", barWanted, itemIndex);
        string detail;
        if (MenuBarActive(hwnd, owner, id, out detail)) LeaveMenuMode(hwnd, owner, id);
        bool foreground = SetForegroundWindow(hwnd);
        Thread.Sleep(200);
        Console.WriteLine("SetForegroundWindow={0} foreground={1}", foreground, GetForegroundWindow() == hwnd);
        string how = null;
        Tap(VK_MENU); // an Alt tap activates the menu bar
        if (WaitMenuBar(true, 1500, hwnd, owner, id)) how = "Alt";
        else {
            // Posted, not sent: the menu's modal loop runs inside this message.
            PostMessage(hwnd, WM_SYSCOMMAND, new IntPtr(SC_KEYMENU), IntPtr.Zero);
            if (WaitMenuBar(true, 3000, hwnd, owner, id)) how = "WM_SYSCOMMAND SC_KEYMENU";
        }
        MenuBarActive(hwnd, owner, id, out detail);
        if (how == null) {
            DescribeWindow(hwnd);
            throw new InvalidOperationException("Neither Alt nor SC_KEYMENU activated the menu bar with '" + barWanted + "' focused: " + detail);
        }
        Console.WriteLine("Menu bar active via {0} with '{1}' focused: {2}", how, barWanted, detail);
        try {
            Tap(VK_DOWN);
            IntPtr popup = WaitPopup(hwnd, itemIndex, 1500);
            if (popup == IntPtr.Zero) {
                Tap(VK_RETURN);
                popup = WaitPopup(hwnd, itemIndex, 1500);
            }
            if (popup == IntPtr.Zero) {
                DescribeWindow(hwnd);
                throw new InvalidOperationException("Opening '" + barWanted + "' by keyboard did not show a popup menu");
            }
            Accessibility.IAccessible cmdOwner = null;
            object cmdId = null;
            int cmdPos = 0;
            string cmdSeen = "";
            var clock = System.Diagnostics.Stopwatch.StartNew();
            while (clock.ElapsedMilliseconds < 2000) {
                if (TryFindMsaaMenuItem(popup, OBJID_CLIENT, commandWanted, false, out cmdOwner, out cmdId, out cmdPos, out cmdSeen))
                    break;
                Thread.Sleep(40);
            }
            if (cmdOwner == null) {
                DescribeWindow(hwnd);
                throw new InvalidOperationException("Open popup HWND=" + popup + " has no MSAA menu item named '"
                    + commandWanted + "'; it exposes:" + (cmdSeen.Length == 0 ? " nothing" : cmdSeen));
            }
            int cmdState;
            if (!IsMsaaFocused(cmdOwner, cmdId, out cmdState)) {
                Tap(VK_DOWN);
                var focusClock = System.Diagnostics.Stopwatch.StartNew();
                while (focusClock.ElapsedMilliseconds < 1000 && !IsMsaaFocused(cmdOwner, cmdId, out cmdState)) {
                    Thread.Sleep(40);
                }
            }
            Console.WriteLine("Open popup HWND={0} exposes '{1}' (state=0x{2:x}); pressing Enter", popup, commandWanted, cmdState);
            Tap(VK_RETURN);
            if (!WaitMenuBar(false, 2000, hwnd, owner, id)) {
                DescribeWindow(hwnd);
                throw new InvalidOperationException("The menu stayed active after choosing '" + commandWanted + "'");
            }
            Console.WriteLine("Keyboard chose '{0}' and closed the menu", commandWanted);
        } catch {
            LeaveMenuMode(hwnd, owner, id);
            throw;
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    struct RECT { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern IntPtr GetMenu(IntPtr hwnd);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern int GetMenuString(IntPtr menu, uint item, StringBuilder text, int count, uint flags);

    public static string FirstLabel(IntPtr menu) {
        var text = new StringBuilder(256);
        GetMenuString(menu, 0, text, text.Capacity, 0x400); // MF_BYPOSITION
        return text.ToString();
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

function Wait-For($Description, [scriptblock]$Read, [double]$TimeoutSeconds = 8) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        try {
            $result = & $Read
            if ($result) { return $result }
        } catch [System.Windows.Automation.ElementNotAvailableException] {}
        Start-Sleep -Milliseconds 80
    } while ($clock.Elapsed.TotalSeconds -lt $TimeoutSeconds)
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
    # Managed System.Windows.Automation (UIAutomationClient.dll) registers a
    # legacy in-process HWND proxy that suppresses uiautomationcore's Non-Client
    # Proxy, hiding Win32 HMENU bars from this process even though native UIA
    # clients (Inspect, screen readers) see MenuBar "Application" > "Fixture".
    # Verify the HMENU through MSAA and drive Fixture > Mark reviewed via the
    # keyboard, then confirm the command's DOM update through UIA.
    [FixtureMenuBar]::InvokeMenuCommandWithKeyboard($hwnd, "Fixture", "Mark reviewed")
    $null = Control "Reviewed" $type::Text
    Write-Host "PASS native menu accessible and Mark reviewed command ran via keyboard"

    Invoke-Control (Control "Open second window" $type::Button)
    # Auxiliary windows stay hidden on Windows until their first GPU present.
    # Cold software WARP runners take 10-14 s for a window's first present, so
    # allow longer than the 8 s default wait used for in-window UIA updates.
    try {
        $second = Wait-For "independent second window" {
            if ($proc.HasExited) { throw "Fixture exited while waiting for second window" }
            foreach ($top in (Top-Level)) {
                if ($top.Current.NativeWindowHandle -ne $window.Current.NativeWindowHandle -and
                    (Find-Named $top "Second window" $type::Text)) { return $top }
            }
        } -TimeoutSeconds 45
    } catch {
        [FixtureMenuBar]::DumpProcessWindows($FixturePid)
        foreach ($top in (Top-Level)) {
            $info = $top.Current
            Write-Output "UIA candidate HWND=$($info.NativeWindowHandle) class=$($info.ClassName) framework=$($info.FrameworkId) name=$($info.Name)"
        }
        throw
    }
    $hwnd = $second.Current.NativeWindowHandle
    Invoke-Control (Find-Named $second "Close second window" $type::Button)
    $null = Wait-For "second window to close" { $hwnd -notin @((Top-Level) | ForEach-Object { $_.Current.NativeWindowHandle }) }
    Write-Output "PASS Windows UIA roles, bounds, focus, events, actions and two windows; native menu accessible"
} finally { $events.Dispose() }
