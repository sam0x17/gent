// Read the fixture presenter's on-screen windows and WebKit accessibility tree.
import AppKit
import ApplicationServices

let args = CommandLine.arguments
let peerTitle = "Gent fixture foreground window"
if args.count == 2 && args[1] == "--foreground-window" {
    let application = NSApplication.shared
    application.setActivationPolicy(.regular)
    let window = NSWindow(contentRect: NSRect(x: 40, y: 140, width: 260, height: 180),
                          styleMask: [.titled], backing: .buffered, defer: false)
    window.title = peerTitle
    let field = NSTextField(frame: NSRect(x: 10, y: 70, width: 240, height: 26))
    window.contentView?.addSubview(field)
    window.makeFirstResponder(field)
    window.makeKeyAndOrderFront(nil)
    application.activate(ignoringOtherApps: true)
    application.run()
    exit(0)
}
guard args.count >= 3, let pid = Int32(args[1]),
      NSRunningApplication(processIdentifier: pid)?.executableURL?.lastPathComponent == "GentDesktop"
else { exit(1) }

func visibleWindows() -> [[String: Any]] {
    CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                               kCGNullWindowID) as? [[String: Any]] ?? []
}
let records = visibleWindows()
let windows = records.filter { ($0[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value == pid }
func bounds(_ item: [String: Any]) -> CGRect {
    guard let data = item[kCGWindowBounds as String] as? NSDictionary else { return .zero }
    return CGRect(dictionaryRepresentation: data) ?? .zero
}
func layer(_ item: [String: Any]) -> Int {
    (item[kCGWindowLayer as String] as? NSNumber)?.intValue ?? -1
}

let app = AXUIElementCreateApplication(pid)
func attr(_ element: AXUIElement, _ key: String) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyAttributeValue(element, key as CFString, &value) == .success ? value : nil
}
func find(_ node: AXUIElement, _ text: String, depth: Int = 0) -> AXUIElement? {
    guard depth < 35 else { return nil }
    if [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
        attr(node, $0 as String) as? String == text
    }) { return node }
    for child in attr(node, kAXChildrenAttribute as String) as? [AXUIElement] ?? [] {
        if let found = find(child, text, depth: depth + 1) { return found }
    }
    return nil
}

func mouse(_ kind: CGEventType, at point: CGPoint) {
    let event = CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: point, mouseButton: .left)
    event?.flags = []
    event?.setIntegerValueField(.mouseEventClickState, value: 1)
    event?.post(tap: .cghidEventTap)
}

func click(_ point: CGPoint) {
    for kind in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
        mouse(kind, at: point)
        Thread.sleep(forTimeInterval: 0.04)
    }
}

func key(_ code: CGKeyCode) {
    for down in [true, false] {
        let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: down)
        event?.flags = []
        event?.post(tap: .cghidEventTap)
        Thread.sleep(forTimeInterval: 0.04)
    }
}

func focus() -> [String: Any] {
    let system = AXUIElementCreateSystemWide()
    var focusedPID: pid_t = 0
    var title = "", role = "", label = ""
    if let appRef = attr(system, kAXFocusedApplicationAttribute as String) {
        let focusedApp = appRef as! AXUIElement
        AXUIElementGetPid(focusedApp, &focusedPID)
        if let window = attr(focusedApp, kAXFocusedWindowAttribute as String) {
            title = attr(window as! AXUIElement, kAXTitleAttribute as String) as? String ?? ""
        }
        if let element = attr(focusedApp, kAXFocusedUIElementAttribute as String) {
            role = attr(element as! AXUIElement, kAXRoleAttribute as String) as? String ?? ""
            label = attr(element as! AXUIElement, kAXDescriptionAttribute as String) as? String ?? ""
        }
    }
    let panel = visibleWindows().contains {
        ($0[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value == pid && layer($0) == 3 && bounds($0).height > 100
    }
    return ["front": NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0, "focus": focusedPID,
            "window": title, "role": role, "label": label, "panel": panel]
}

func report(_ values: [String: Any]) throws {
    print(String(decoding: try JSONSerialization.data(withJSONObject: values), as: UTF8.self))
}

switch args[2] {
case "focus":
    try report(focus())
case "click-peer":
    guard args.count == 4, let peer = Int32(args[3]),
          (attr(AXUIElementCreateApplication(peer), kAXWindowsAttribute as String) as? [AXUIElement] ?? [])
            .contains(where: { attr($0, kAXTitleAttribute as String) as? String == peerTitle }),
          let item = records.first(where: { ($0[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value == peer
                                            && layer($0) == 0 && bounds($0).height > 100 }) else { exit(1) }
    let rect = bounds(item), point = CGPoint(x: rect.midX, y: rect.midY)
    var hit: AXUIElement?
    var owner: pid_t = 0
    guard AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(point.x), Float(point.y),
                                           &hit) == .success, let hit,
          AXUIElementGetPid(hit, &owner) == .success, owner == peer else { exit(1) }
    click(point)
case "click-button":
    let panels = attr(app, kAXWindowsAttribute as String) as? [AXUIElement] ?? []
    guard let panel = panels.first(where: { attr($0, kAXTitleAttribute as String) as? String == "Gent Dashboards" }),
          let button = find(panel, args[3]),
          attr(button, kAXRoleAttribute as String) as? String == kAXButtonRole as String,
          let pos = attr(button, kAXPositionAttribute as String),
          let size = attr(button, kAXSizeAttribute as String) else { exit(1) }
    var origin = CGPoint.zero, extent = CGSize.zero
    guard AXValueGetValue(pos as! AXValue, .cgPoint, &origin),
          AXValueGetValue(size as! AXValue, .cgSize, &extent), extent.width > 0, extent.height > 0 else { exit(1) }
    let point = CGPoint(x: origin.x + extent.width / 2, y: origin.y + extent.height / 2)
    var hit: AXUIElement?
    AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(point.x), Float(point.y), &hit)
    guard let hit, CFEqual(hit, button), attr(button, kAXEnabledAttribute as String) as? Bool == true
    else { exit(1) }
    click(point)
case "panel":
    exit(windows.contains { layer($0) == 3 && bounds($0).height > 100 } ? 0 : 1)
case "pixels":
    guard let w = windows.first(where: { layer($0) == 3 && bounds($0).height > 100 }),
          let id = w[kCGWindowNumber as String] as? NSNumber,
          let image = CGWindowListCreateImage(.null, .optionIncludingWindow, id.uint32Value,
                                              [.boundsIgnoreFraming, .bestResolution]),
          let rgb = CGColorSpace(name: CGColorSpace.sRGB),
          let context = CGContext(data: nil, width: image.width, height: image.height,
                                  bitsPerComponent: 8, bytesPerRow: image.width * 4, space: rgb,
                                  bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue),
          let bytes = context.data?.assumingMemoryBound(to: UInt8.self) else { exit(1) }
    context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
    var count = 0
    for i in stride(from: 0, to: image.width * image.height * 4, by: 4) {
        if abs(Int(bytes[i]) - 243) < 4 && abs(Int(bytes[i+1]) - 23) < 4 && abs(Int(bytes[i+2]) - 171) < 4 {
            count += 1
        }
    }
    print(count)
case "menu":
    guard let menu = windows.first(where: { layer($0) >= 100 && bounds($0).height > 35 }),
          let extra = attr(app, "AXExtrasMenuBar") else { exit(1) }
    if find(extra as! AXUIElement, "Quit Gent Desktop") != nil { exit(0) }
    let rect = bounds(menu)
    var hit: AXUIElement?
    AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(rect.midX),
                                     Float(rect.minY + 15), &hit)
    guard let hit, let parent = attr(hit, kAXParentAttribute as String) else { exit(1) }
    var owner: pid_t = 0
    AXUIElementGetPid(hit, &owner)
    exit(owner == pid && find(parent as! AXUIElement, "Quit Gent Desktop") != nil ? 0 : 1)
case "has":
    let panels = attr(app, kAXWindowsAttribute as String) as? [AXUIElement] ?? []
    exit(panels.contains { attr($0, kAXTitleAttribute as String) as? String == "Gent Dashboards"
                           && find($0, args[3]) != nil } ? 0 : 1)
case "ready", "activate", "hold-release-escape":
    guard let item = windows.first(where: { layer($0) == 25 && bounds($0).width < 65 }) else { exit(1) }
    let rect = bounds(item), point = CGPoint(x: rect.midX, y: rect.midY)
    if args[2] == "activate" {
        click(point)
    } else if args[2] == "hold-release-escape" {
        mouse(.mouseMoved, at: point)
        mouse(.leftMouseDown, at: point)
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.18))
        let held = focus()
        let release = ProcessInfo.processInfo.systemUptime
        mouse(.leftMouseUp, at: point)
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.05))
        let released = focus()
        let elapsed = ProcessInfo.processInfo.systemUptime - release
        key(53)
        try report(["held": held, "released": released, "escape_ms": Int(elapsed * 1000)])
    }
case "escape", "space":
    key(args[2] == "escape" ? 53 : 49)
default:
    exit(2)
}
