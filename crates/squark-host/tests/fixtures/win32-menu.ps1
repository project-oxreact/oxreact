# SPDX-License-Identifier: MIT
param([int]$RuntimePid, [string]$Title, [string]$Action)
$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class WindowMenu {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
    [DllImport("user32.dll")] public static extern IntPtr GetMenu(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr GetSubMenu(IntPtr menu, int index);
    [DllImport("user32.dll")] public static extern uint GetMenuItemID(IntPtr menu, int index);
    [DllImport("user32.dll")] public static extern uint GetMenuState(IntPtr menu, uint index, uint flags);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint msg, UIntPtr w, IntPtr l, uint flags, uint timeout, out UIntPtr result);
}
'@
$hwnd = [WindowMenu]::FindWindow($null, $Title)
$owner = 0
[void][WindowMenu]::GetWindowThreadProcessId($hwnd, [ref]$owner)
if ($owner -ne $RuntimePid) { throw "Missing runtime window $Title" }
$bar = [WindowMenu]::GetMenu($hwnd)
if ($Action -eq "absent") {
    if ($bar -ne [IntPtr]::Zero) { throw "Window still has a menu" }
    exit 0
}
$sub = [WindowMenu]::GetSubMenu($bar, 0)
if ($sub -eq [IntPtr]::Zero) { throw "Missing submenu" }
# MF_BYPOSITION. The second item is checked and the third disabled.
if (([WindowMenu]::GetMenuState($sub, 1, 0x400) -band 8) -eq 0) { throw "Missing checkmark" }
if (([WindowMenu]::GetMenuState($sub, 2, 0x400) -band 3) -eq 0) { throw "Disabled item enabled" }
$id = [WindowMenu]::GetMenuItemID($sub, 0)
if ($id -eq [uint32]::MaxValue) { throw "Missing command" }
$result = [UIntPtr]::Zero
if ([WindowMenu]::SendMessageTimeout($hwnd, 0x111, [UIntPtr]$id, [IntPtr]::Zero, 2, 2000, [ref]$result) -eq [IntPtr]::Zero) {
    throw "Window did not handle WM_COMMAND"
}
