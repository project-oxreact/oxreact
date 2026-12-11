// SPDX-License-Identifier: MIT
import AppKit
import ApplicationServices

struct Failure: Error, CustomStringConvertible {
    let description: String
    init(_ message: String) { description = message }
}

func check(_ result: AXError, _ operation: String) throws {
    guard result == .success else { throw Failure("\(operation) returned AXError \(result.rawValue)") }
}

func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success else { return nil }
    return value
}

func waitFor<T>(_ description: String, _ read: () -> T?) throws -> T {
    let deadline = ProcessInfo.processInfo.systemUptime + 8
    repeat {
        if let result = read() { return result }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.05))
    } while ProcessInfo.processInfo.systemUptime < deadline
    throw Failure("Timed out waiting for \(description)")
}

func find(_ roots: [AXUIElement], roles: [String], name: String) -> AXUIElement? {
    var pending = roots
    while let node = pending.popLast() {
        if let role = attribute(node, kAXRoleAttribute) as? String, roles.contains(role),
           [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
               attribute(node, $0) as? String == name
           }) { return node }
        pending += attribute(node, kAXChildrenAttribute) as? [AXUIElement] ?? []
    }
    return nil
}

func settable(_ node: AXUIElement, _ key: String) throws -> Bool {
    var result = DarwinBoolean(false)
    let status = AXUIElementIsAttributeSettable(node, key as CFString, &result)
    if status == .attributeUnsupported { return false }
    try check(status, "query \(key)")
    return result.boolValue
}

func press(_ node: AXUIElement) throws {
    try check(AXUIElementPerformAction(node, kAXPressAction as CFString), "AXPress")
}

final class Notifications { var focused = false }

func inspect(_ pid: pid_t) throws {
    let app = AXUIElementCreateApplication(pid)
    try check(AXUIElementSetMessagingTimeout(app, 1), "set messaging timeout")
    func windows() -> [AXUIElement] { attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? [] }
    let main = try waitFor("window containing the named heading") {
        windows().first { find([$0], roles: ["AXHeading", "Heading"], name: "Native accessibility") != nil }
    }
    func control(_ role: String, _ name: String) throws -> AXUIElement {
        try waitFor(name) { find([main], roles: [role], name: name) }
    }
    let button = try control(kAXButtonRole, "Count 0")
    guard let rawSize = attribute(button, kAXSizeAttribute), CFGetTypeID(rawSize) == AXValueGetTypeID() else {
        throw Failure("Button has no AXSize")
    }
    var size = CGSize.zero
    guard AXValueGetValue(rawSize as! AXValue, .cgSize, &size), size.width > 0, size.height > 0 else {
        throw Failure("Empty button bounds")
    }

    let events = Notifications()
    var observer: AXObserver?
    try check(AXObserverCreate(pid, { _, _, _, context in
        if let context { Unmanaged<Notifications>.fromOpaque(context).takeUnretainedValue().focused = true }
    }, &observer), "create AXObserver")
    guard let observer else { throw Failure("Missing AXObserver") }
    let notification = kAXFocusedUIElementChangedNotification as CFString
    try check(AXObserverAddNotification(observer, app, notification, Unmanaged.passUnretained(events).toOpaque()),
              "subscribe to focus changes")
    let source = AXObserverGetRunLoopSource(observer)
    CFRunLoopAddSource(CFRunLoopGetCurrent(), source, .defaultMode)
    defer {
        AXObserverRemoveNotification(observer, app, notification)
        CFRunLoopRemoveSource(CFRunLoopGetCurrent(), source, .defaultMode)
        withExtendedLifetime(events) {}
    }

    let field = try control(kAXTextFieldRole, "Display name")
    func focus(_ element: AXUIElement, _ id: String) throws {
        func snapshot() -> String {
            func same(_ key: String, _ target: AXUIElement) -> Bool {
                guard let value = attribute(app, key) else { return false }
                return CFEqual(value, target)
            }
            var focused: CFTypeRef?
            let status = AXUIElementCopyAttributeValue(element, kAXFocusedAttribute as CFString, &focused)
            let active = NSRunningApplication(processIdentifier: pid)?.isActive
            let key = same(kAXFocusedWindowAttribute, main)
            let current = same(kAXFocusedUIElementAttribute, element)
            let title = attribute(main, kAXTitleAttribute) as? String
            return "appActive=\(String(describing: active)) focusedWindow=\(key) " +
                   "focusedUIElement=\(current) AXFocused=\(String(describing: focused)) " +
                   "AXError=\(status.rawValue) windowTitle=\(title ?? "unavailable")"
        }
        print("Request focus on \(id), \(snapshot())")
        try check(AXUIElementSetAttributeValue(element, kAXFocusedAttribute as CFString, kCFBooleanTrue), "set focus on \(id)")
        do {
            _ = try waitFor("focus readback on \(id)") { () -> Bool? in
                guard (attribute(element, kAXFocusedAttribute) as? Bool) == true,
                      let current = attribute(app, kAXFocusedUIElementAttribute) else { return nil }
                return CFEqual(current, element) ? true : nil
            }
        } catch {
            throw Failure("\(error); \(snapshot())")
        }
    }
    try focus(field, "name")
    try focus(button, "counter")
    guard (attribute(field, kAXFocusedAttribute) as? Bool) == false else {
        throw Failure("Display name still reports focus after the button took focus")
    }
    _ = try waitFor("AX focus notification") { events.focused ? true : nil }
    try press(button)
    _ = try control(kAXButtonRole, "Count 1")
    try focus(field, "name")
    if try settable(field, kAXValueAttribute) {
        try check(AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, "Robin" as CFString), "set AXValue")
        _ = try waitFor("edited value") { attribute(field, kAXValueAttribute) as? String == "Robin" ? true : nil }
    } else { print("AXValue is read-only on this provider") }
    guard try settable(field, kAXSelectedTextRangeAttribute) else {
        throw Failure("Display name has no settable AXSelectedTextRange")
    }
    var range = CFRange(location: 0, length: 2)
    guard let value = AXValueCreate(.cfRange, &range) else { throw Failure("Cannot create AX text range") }
    try check(AXUIElementSetAttributeValue(field, kAXSelectedTextRangeAttribute as CFString, value), "set selection")
    _ = try waitFor("selected range") { () -> Bool? in
        guard let raw = attribute(field, kAXSelectedTextRangeAttribute), CFGetTypeID(raw) == AXValueGetTypeID()
            else { return nil }
        var actual = CFRange()
        return AXValueGetValue(raw as! AXValue, .cfRange, &actual) && actual.location == 0 && actual.length == 2 ? true : nil
    }
    let toggle = try control(kAXCheckBoxRole, "Announce changes")
    guard (attribute(toggle, kAXValueAttribute) as? NSNumber)?.boolValue == true else { throw Failure("Checkbox initially off") }
    try press(toggle)
    _ = try waitFor("checkbox off") { (attribute(toggle, kAXValueAttribute) as? NSNumber)?.boolValue == false ? true : nil }

    guard let rawMenu = attribute(app, kAXMenuBarAttribute), CFGetTypeID(rawMenu) == AXUIElementGetTypeID(),
          let menu = find([rawMenu as! AXUIElement], roles: [kAXMenuBarItemRole], name: "Fixture") else {
        throw Failure("Fixture menu missing from native menu bar")
    }
    try press(menu)
    let item = try waitFor("native Mark reviewed command") { find([menu], roles: [kAXMenuItemRole], name: "Mark reviewed") }
    try press(item)
    _ = try waitFor("menu command result") { find([main], roles: [kAXStaticTextRole, kAXGroupRole], name: "Reviewed") }

    try press(try control(kAXButtonRole, "Open second window"))
    let second = try waitFor("independent second window") {
        windows().first { !CFEqual($0, main) && find([$0], roles: ["AXHeading", "Heading"], name: "Second window") != nil }
    }
    guard let close = find([second], roles: [kAXButtonRole], name: "Close second window") else {
        throw Failure("Second window has no close control")
    }
    try press(close)
    _ = try waitFor("second window to close") { windows().contains { CFEqual($0, second) } ? nil : true }
    print("PASS macOS AX roles, bounds, focus notification, actions, native menu and two windows")
}

func run() throws {
    guard let session = CGSessionCopyCurrentDictionary() as? [String: Any],
          session[kCGSessionOnConsoleKey as String] as? Bool == true,
          session["CGSSessionScreenIsLocked"] as? Bool != true else {
        print("SKIP macOS needs an unlocked console session"); exit(77)
    }
    guard AXIsProcessTrusted() else { print("SKIP invoking tool lacks macOS Accessibility permission"); exit(77) }
    if CommandLine.arguments.dropFirst().first == "--probe" { return }
    guard CommandLine.arguments.count == 2, let pid = pid_t(CommandLine.arguments[1]), pid > 0 else {
        throw Failure("Expected fixture process ID")
    }
    try inspect(pid)
}

do { try run() } catch { FileHandle.standardError.write(Data("\(error)\n".utf8)); exit(1) }
