# SPDX-License-Identifier: MIT
param([int]$RuntimePid, [string]$Title, [string]$Action)
$ErrorActionPreference = 'Stop'

Write-Output "$([DateTime]::UtcNow.ToString('o')) Add-Type starting: action=$Action PID=$RuntimePid expected title='$Title'"
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class WindowMenu {
    private delegate bool EnumProc(IntPtr hwnd, IntPtr data);
    [DllImport("user32.dll", SetLastError=true)] private static extern bool EnumWindows(EnumProc visit, IntPtr data);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int count);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr hwnd);

    public static IntPtr FindOwnedWindow(int pid, string title) {
        var owned = new List<string>();
        IntPtr found = IntPtr.Zero;
        bool ok = EnumWindows(delegate(IntPtr hwnd, IntPtr unused) {
            int owner;
            GetWindowThreadProcessId(hwnd, out owner);
            if (owner != pid) return true;
            var text = new StringBuilder(256);
            GetWindowText(hwnd, text, text.Capacity);
            string caption = text.ToString();
            string description = String.Format("HWND=0x{0:X} PID={1} visible={2} title='{3}'",
                hwnd.ToInt64(), owner, IsWindowVisible(hwnd), caption);
            owned.Add(description);
            if (caption == title) {
                Console.WriteLine(description);
                found = hwnd;
            }
            return true;
        }, IntPtr.Zero);
        if (!ok) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        if (found == IntPtr.Zero) throw new InvalidOperationException(String.Format(
            "Missing title '{0}' for PID {1}. Owned top-level windows: {2}", title, pid,
            owned.Count == 0 ? "(none)" : String.Join("; ", owned.ToArray())));
        return found;
    }

    [DllImport("user32.dll")] public static extern IntPtr GetMenu(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr GetSubMenu(IntPtr menu, int index);
    [DllImport("user32.dll")] public static extern uint GetMenuItemID(IntPtr menu, int index);
    [DllImport("user32.dll")] public static extern uint GetMenuState(IntPtr menu, uint index, uint flags);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)] public static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, UIntPtr w, IntPtr l, uint flags, uint timeout, out UIntPtr result);
}
'@
Write-Output "$([DateTime]::UtcNow.ToString('o')) Add-Type completed: Win32 menu probe action=$Action PID=$RuntimePid expected title='$Title'"
$hwnd = [WindowMenu]::FindOwnedWindow($RuntimePid, $Title)
$bar = [WindowMenu]::GetMenu($hwnd)
if ($Action -eq "absent") {
    if ($bar -ne [IntPtr]::Zero) { throw "Window still has menu $bar" }
    exit 0
}
$sub = [WindowMenu]::GetSubMenu($bar, 0)
if ($sub -eq [IntPtr]::Zero) { throw "No submenu at index 0 on menu $bar" }
# MF_BYPOSITION. The second item is checked and the third disabled.
$checked = [WindowMenu]::GetMenuState($sub, 1, 0x400)
$disabled = [WindowMenu]::GetMenuState($sub, 2, 0x400)
if ($checked -eq [uint32]::MaxValue -or ($checked -band 8) -eq 0) { throw "Expected checked item at index 1, state=$checked" }
if ($disabled -eq [uint32]::MaxValue -or ($disabled -band 3) -eq 0) { throw "Expected disabled item at index 2, state=$disabled" }
$id = [WindowMenu]::GetMenuItemID($sub, 0)
if ($id -eq [uint32]::MaxValue) { throw "Missing command" }
$result = [UIntPtr]::Zero
if ([WindowMenu]::SendMessageTimeout($hwnd, 0x111, [UIntPtr]$id, [IntPtr]::Zero, 2, 2000, [ref]$result) -eq [IntPtr]::Zero) {
    $code = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
    throw "WM_COMMAND for item $id timed out or failed (Win32 error $code)"
}
