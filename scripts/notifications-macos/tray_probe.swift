// Read the fixture presenter's on-screen windows and WebKit accessibility tree.
import AppKit
import ApplicationServices

let args = CommandLine.arguments
guard args.count >= 3, let pid = Int32(args[1]),
      NSRunningApplication(processIdentifier: pid)?.executableURL?.lastPathComponent == "GentDesktop"
else { exit(1) }

let records = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                         kCGNullWindowID) as? [[String: Any]] ?? []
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
func contains(_ node: AXUIElement, _ text: String, depth: Int = 0) -> Bool {
    guard depth < 35 else { return false }
    if [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute].contains(where: {
        attr(node, $0 as String) as? String == text
    }) { return true }
    return (attr(node, kAXChildrenAttribute as String) as? [AXUIElement] ?? []).contains {
        contains($0, text, depth: depth + 1)
    }
}

switch args[2] {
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
    if contains(extra as! AXUIElement, "Quit Gent Desktop") { exit(0) }
    let rect = bounds(menu)
    var hit: AXUIElement?
    AXUIElementCopyElementAtPosition(AXUIElementCreateSystemWide(), Float(rect.midX),
                                     Float(rect.minY + 15), &hit)
    guard let hit, let parent = attr(hit, kAXParentAttribute as String) else { exit(1) }
    var owner: pid_t = 0
    AXUIElementGetPid(hit, &owner)
    exit(owner == pid && contains(parent as! AXUIElement, "Quit Gent Desktop") ? 0 : 1)
case "has":
    let panels = attr(app, kAXWindowsAttribute as String) as? [AXUIElement] ?? []
    exit(panels.contains { attr($0, kAXTitleAttribute as String) as? String == "Gent Dashboards"
                           && contains($0, args[3]) } ? 0 : 1)
case "ready", "activate":
    guard let item = windows.first(where: { layer($0) == 25 && bounds($0).width < 65 }) else { exit(1) }
    if args[2] == "activate" {
        let rect = bounds(item), point = CGPoint(x: rect.midX, y: rect.midY)
        for kind in [CGEventType.leftMouseDown, .leftMouseUp] {
            CGEvent(mouseEventSource: nil, mouseType: kind, mouseCursorPosition: point,
                    mouseButton: .left)?.post(tap: .cghidEventTap)
            Thread.sleep(forTimeInterval: 0.04)
        }
    }
case "escape":
    for down in [true, false] {
        let event = CGEvent(keyboardEventSource: nil, virtualKey: 53, keyDown: down)
        event?.flags = []
        event?.post(tap: .cghidEventTap)
        Thread.sleep(forTimeInterval: 0.07)
    }
default:
    exit(2)
}
