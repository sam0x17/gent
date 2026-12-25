import AppKit
import CoreServices
import Security
import UserNotifications
import WebKit
import OSLog

private final class NotificationPresentation: NSObject, UNUserNotificationCenterDelegate {
    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification,
                                withCompletionHandler reply: @escaping (UNNotificationPresentationOptions) -> Void) {
        reply([.banner, .list, .badge])
    }
}

// The bridge entry points run on the app's main thread. Keep the center's weak delegate alive.
private let presentation = NotificationPresentation()
private var delivery: NativeNotifications?

@_cdecl("gent_mac_hour_cycle")
public func hourCycle() -> Int32 {
    let pattern = DateFormatter.dateFormat(fromTemplate: "j", options: 0, locale: .autoupdatingCurrent) ?? ""
    var quoted = false
    for c in pattern {
        if c == "'" { quoted.toggle() }
        if quoted { continue }
        if c == "h" || c == "K" { return 12 }
        if c == "H" || c == "k" { return 24 }
    }
    return 0
}

public typealias TrayClick = @convention(c) (Bool) -> Void
public typealias TrayDismiss = @convention(c) () -> Void
public typealias TrayEscape = @convention(c) () -> Bool

public typealias TraySizeRead = @convention(c) (UnsafePointer<CChar>, UnsafeMutablePointer<Int32>,
                                               UnsafeMutablePointer<Int32>) -> Bool
public typealias TraySizeSave = @convention(c) (UnsafePointer<CChar>, Int32, Int32) -> Void
public typealias TrayDockRead = @convention(c) (UnsafePointer<CChar>, UnsafeMutablePointer<Int32>) -> Bool
public typealias TrayDockSave = @convention(c) (UnsafePointer<CChar>, Int32) -> Void

// The button owns this view. Tauri's tray also has a mouse target on the
// button; handle presses above it so each press reaches exactly one action.
private weak var trayControl: TrayControl?
private let trayLog = Logger(subsystem: "link.gent.notifications", category: "tray")

private extension NSScreen {
    var trayDisplayID: CGDirectDisplayID? {
        (deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value
    }

    var trayDisplayKey: String? {
        guard let id = trayDisplayID, let uuid = CGDisplayCreateUUIDFromDisplayID(id)?.takeRetainedValue() else { return nil }
        return (CFUUIDCreateString(nil, uuid) as String).lowercased()
    }
}

// Horizontal dock position in ten-thousandths of the available travel.
private extension NSRect {
    func trayOffset(left: CGFloat, width: CGFloat, fallback: Int32) -> Int32 {
        let travel = self.width - width
        guard travel > 0 else { return fallback }
        return Int32((min(1, max(0, (left - minX) / travel)) * 10_000).rounded())
    }

    func trayFrame(size: NSSize, offset: Int32) -> NSRect {
        let width = min(size.width, self.width), height = min(size.height, self.height)
        let x = minX + ((self.width - width) * CGFloat(offset) / 10_000).rounded()
        return NSRect(x: x, y: maxY - height, width: width, height: height)
    }
}

// Wire values match popup::ResizeEdge.
private enum ResizeEdge: Int32 {
    case top, bottom, left, bottomLeft
}

private final class TrayControl: NSView {
    weak var popup: NSWindow?
    private var openOnRelease = false
    private var clickedDisplay: CGDirectDisplayID?
    // A screen without a stable UUID can still remember a size for this session.
    private var sessionSizes: [CGDirectDisplayID: NSSize] = [:]
    private var sessionDock: (display: CGDirectDisplayID, offset: Int32)?
    private var pressPoint: NSPoint?
    private var moveAnchor: CGFloat?
    private var movedDock: (screen: NSScreen, offset: Int32)?
    private var resizeDrag: (edge: ResizeEdge, frame: NSRect, screen: NSScreen, key: String?, latest: NSSize?)?
    private var dockedLevel: NSWindow.Level?
    private var changingFullscreen = false
    let click: TrayClick
    let dismiss: TrayDismiss
    let escapeKey: TrayEscape
    let readTraySize: TraySizeRead
    let saveTraySize: TraySizeSave
    let readDock: TrayDockRead
    let saveDock: TrayDockSave
    var localMonitor: Any?
    var globalMonitor: Any?

    init(button: NSStatusBarButton, click: @escaping TrayClick, dismiss: @escaping TrayDismiss, escapeKey: @escaping TrayEscape,
         read: @escaping TraySizeRead, save: @escaping TraySizeSave,
         readDock: @escaping TrayDockRead, saveDock: @escaping TrayDockSave) {
        self.click = click
        self.dismiss = dismiss
        self.escapeKey = escapeKey
        self.readTraySize = read
        self.saveTraySize = save
        self.readDock = readDock
        self.saveDock = saveDock
        super.init(frame: button.bounds)
        autoresizingMask = [.width, .height]
        setAccessibilityElement(false)
        button.addSubview(self, positioned: .above, relativeTo: nil)
        button.target = self
        button.action = #selector(activate)
        NotificationCenter.default.addObserver(self, selector: #selector(willTerminate(_:)),
                                               name: NSApplication.willTerminateNotification, object: nil)
    }

    required init?(coder: NSCoder) { nil }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    @objc private func activate() {
        trayLog.notice("Primary menu-bar activation")
        finishGesture()
        clickedDisplay = window?.screen?.trayDisplayID
        watchForDismissal()
        click(false)
    }

    override func mouseDown(with event: NSEvent) {
        openOnRelease = false
        if event.modifierFlags.contains(.control) {
            click(true)
        } else if popup != nil {
            activate()
        } else {
            // Let the menu-bar press finish before transferring keyboard focus.
            openOnRelease = true
        }
    }

    override func mouseUp(with event: NSEvent) {
        guard openOnRelease else { return }
        openOnRelease = false
        if bounds.contains(convert(event.locationInWindow, from: nil)) { activate() }
    }

    override func rightMouseDown(with event: NSEvent) { click(true) }

    private func watchForDismissal() {
        guard localMonitor == nil else { return }
        let presses: NSEvent.EventTypeMask = [.leftMouseDown, .rightMouseDown, .otherMouseDown]
        // Start at the press, so a click elsewhere also cancels a pending dashboard read.
        localMonitor = NSEvent.addLocalMonitorForEvents(matching: presses.union([.keyDown, .leftMouseDragged, .leftMouseUp])) { [weak self] event in
            guard let self else { return event }
            switch event.type {
            case .keyDown:
                guard event.keyCode == 53, let panel = self.popup, event.window === panel,
                      event.modifierFlags.intersection([.shift, .control, .option, .command]).isEmpty else { return event }
                if event.isARepeat || self.escapeKey() { return nil }
                if self.dockedLevel != nil { return event }
                self.clickedAway()
                return nil
            case .leftMouseDragged, .leftMouseUp:
                self.drag(to: event.cgEvent?.unflippedLocation ?? NSEvent.mouseLocation)
                if event.type == .leftMouseUp {
                    self.finishGesture()
                }
            default:
                if let target = event.window, target === self.popup {
                    if event.type == .leftMouseDown {
                        // The WebKit pointerdown reaches the bridge asynchronously.
                        self.pressPoint = target.convertPoint(toScreen: event.locationInWindow)
                    }
                } else if let target = event.window,
                          !(target === self.window && self.bounds.contains(self.convert(event.locationInWindow, from: nil))) {
                    self.clickedAway()
                }
            }
            return event
        }
        globalMonitor = NSEvent.addGlobalMonitorForEvents(matching: presses) { [weak self] _ in
            self?.clickedAway()
        }
    }

    @objc private func clickedAway() {
        // A fullscreen gallery may hand focus to a native WebKit menu.
        // The compact panel resumes click-away dismissal when it docks again.
        guard dockedLevel == nil else { return }
        stopWatching()
        dismiss()
    }

    func stopWatching() {
        finishGesture()
        if let localMonitor { NSEvent.removeMonitor(localMonitor) }
        if let globalMonitor { NSEvent.removeMonitor(globalMonitor) }
        localMonitor = nil
        globalMonitor = nil
        NotificationCenter.default.removeObserver(self, name: NSWindow.didResignKeyNotification, object: popup)
        NotificationCenter.default.removeObserver(self, name: NSApplication.didChangeScreenParametersNotification, object: nil)
        restoreLevel()
        popup = nil
        clickedDisplay = nil
    }

    private func dockOffset(on screen: NSScreen) -> Int32? {
        if let sessionDock { return screen.trayDisplayID == sessionDock.display ? sessionDock.offset : nil }
        var offset: Int32 = 0
        guard let key = screen.trayDisplayKey, readDock(key, &offset) else { return nil }
        return offset
    }

    private func rememberDock(on screen: NSScreen, offset: Int32) {
        if let key = screen.trayDisplayKey {
            sessionDock = nil
            saveDock(key, offset)
        } else if let id = screen.trayDisplayID {
            sessionDock = (id, offset)
        }
    }

    private var selectedScreen: NSScreen? {
        let screens = NSScreen.screens
        return screens.first { dockOffset(on: $0) != nil }
            ?? screens.first { $0.trayDisplayID == clickedDisplay }
            ?? screens.first { $0.trayDisplayID == window?.screen?.trayDisplayID } ?? screens.first
    }

    private func place(_ panel: NSWindow, frame: NSRect) {
        if panel.frame != frame { panel.setFrame(frame, display: true) }
    }

    private func preferredSize(on screen: NSScreen) -> NSSize {
        let area = screen.visibleFrame
        return savedSize(on: screen, key: screen.trayDisplayKey)
            ?? NSSize(width: (area.width / 2).rounded(), height: (area.height / 2).rounded())
    }

    private func layout(_ panel: NSWindow, on screen: NSScreen) {
        let frame = dockedLevel != nil ? screen.frame :
            screen.visibleFrame.trayFrame(size: preferredSize(on: screen), offset: dockOffset(on: screen) ?? 10_000)
        place(panel, frame: frame)
    }

    private func savedSize(on screen: NSScreen, key: String?) -> NSSize? {
        guard let key else { return screen.trayDisplayID.flatMap { sessionSizes[$0] } }
        var width: Int32 = 0, height: Int32 = 0
        guard readTraySize(key, &width, &height) else { return nil }
        return NSSize(width: Int(width), height: Int(height))
    }

    private func saveResize(from start: NSSize, to size: NSSize, on screen: NSScreen, key: String?) {
        guard size != start else { return }
        // Keep the preferred extent of an untouched axis even if its visible frame was clipped.
        let previous = savedSize(on: screen, key: key) ?? start
        let preferred = NSSize(width: size.width == start.width ? previous.width : size.width,
                               height: size.height == start.height ? previous.height : size.height)
        if let key {
            saveTraySize(key, Int32(preferred.width), Int32(preferred.height))
        } else if let id = screen.trayDisplayID {
            sessionSizes[id] = preferred
        }
    }

    private func finishGesture() {
        if let drag = resizeDrag, let size = drag.latest,
           NSScreen.screens.contains(where: { $0.trayDisplayID == drag.screen.trayDisplayID }) {
            saveResize(from: drag.frame.size, to: size, on: drag.screen, key: drag.key)
            if size.width != drag.frame.width { rememberResizedDock(on: drag.screen) }
        }
        if let movedDock, NSScreen.screens.contains(where: { $0.trayDisplayID == movedDock.screen.trayDisplayID }) {
            rememberDock(on: movedDock.screen, offset: movedDock.offset)
        }
        pressPoint = nil
        resizeDrag = nil
        moveAnchor = nil
        movedDock = nil
    }

    @objc private func willTerminate(_ note: Notification) { finishGesture() }

    private func restoreLevel() {
        if let previous = dockedLevel {
            dockedLevel = nil
            popup?.level = previous
        }
    }

    func setFullscreen(_ panel: NSWindow, enabled: Bool) -> Bool {
        if !enabled && dockedLevel == nil { return true }
        guard popup === panel, !enabled || panel.isVisible else { return false }
        if enabled == (dockedLevel != nil) { return true }
        finishGesture()
        guard let screen = selectedScreen else { return false }
        changingFullscreen = true
        defer { changingFullscreen = false }
        if enabled {
            // AppKit simple fullscreen keeps this borderless tray on its current display and Space.
            dockedLevel = panel.level
            // Accessory apps can still have a status item above their fullscreen exit button.
            panel.level = NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 1)
        } else {
            restoreLevel()
        }
        layout(panel, on: screen)
        return true
    }

    private func rememberResizedDock(on screen: NSScreen) {
        guard let panel = popup, let previous = dockOffset(on: screen) else { return }
        let offset = screen.visibleFrame.trayOffset(left: panel.frame.minX, width: panel.frame.width, fallback: previous)
        if offset != previous { rememberDock(on: screen, offset: offset) }
    }

    private func resize(_ panel: NSWindow, on screen: NSScreen, to requested: NSSize, right: CGFloat) -> NSSize? {
        let area = screen.visibleFrame
        let size = NSSize(width: min(area.width, max(240, requested.width.rounded())),
                          height: min(area.height, max(160, requested.height.rounded())))
        guard size != panel.frame.size else { return nil }
        // Pin the opposite edge until the panel reaches the left edge of the work area.
        let left = min(area.maxX - size.width, max(area.minX, right - size.width))
        place(panel, frame: NSRect(x: left, y: area.maxY - size.height, width: size.width, height: size.height))
        return size
    }

    private func drag(to point: NSPoint) {
        guard let panel = popup, let press = pressPoint else { return }
        let dx = point.x - press.x, dy = point.y - press.y   // AppKit y increases upwards.
        if let anchor = moveAnchor {
            guard movedDock != nil || max(abs(dx), abs(dy)) >= 3,
                  let screen = NSScreen.screens.first(where: { NSMouseInRect(point, $0.frame, false) }) else { return }
            let area = screen.visibleFrame
            let size = preferredSize(on: screen), width = min(area.width, size.width)
            let offset = area.trayOffset(left: point.x - anchor * width, width: width,
                                         fallback: dockOffset(on: screen) ?? 10_000)
            let frame = area.trayFrame(size: size, offset: offset)
            guard frame != panel.frame else { return }
            place(panel, frame: frame)
            movedDock = (screen, offset)
            return
        }
        guard let drag = resizeDrag, point != press || panel.frame != drag.frame else { return }
        var size = drag.frame.size
        switch drag.edge {
        case .top: size.height += dy
        case .bottom: size.height -= dy
        case .left: size.width -= dx
        case .bottomLeft:
            size.width -= dx
            size.height -= dy
        }
        if let size = resize(panel, on: drag.screen, to: size, right: drag.frame.maxX) { resizeDrag?.latest = size }
    }

    func startMove(_ panel: NSWindow) -> Bool {
        guard popup === panel, panel.isVisible, dockedLevel == nil else { return false }
        if NSEvent.pressedMouseButtons & 1 != 0, let press = pressPoint, resizeDrag == nil {
            // Keep the pointer at the same fraction of the titlebar on differently sized displays.
            moveAnchor = min(1, max(0, (press.x - panel.frame.minX) / panel.frame.width))
            drag(to: NSEvent.mouseLocation)
        }
        return true
    }

    func startResize(_ panel: NSWindow, edge: ResizeEdge) -> Bool {
        guard popup === panel, panel.isVisible, dockedLevel == nil else { return false }
        // A quick click can finish before the bridge call arrives. Keep its size.
        if NSEvent.pressedMouseButtons & 1 != 0, pressPoint != nil, moveAnchor == nil, let screen = selectedScreen {
            resizeDrag = (edge, panel.frame, screen, screen.trayDisplayKey, nil)
            drag(to: NSEvent.mouseLocation)
        }
        return true
    }

    func resizeBy(_ panel: NSWindow, dx: Int32, dy: Int32) -> Bool {
        guard popup === panel, panel.isVisible, dockedLevel == nil else { return false }
        finishGesture()
        guard let screen = selectedScreen else { return false }
        let size = panel.frame.size
        let requested = NSSize(width: size.width + CGFloat(dx), height: size.height + CGFloat(dy))
        if let resized = resize(panel, on: screen, to: requested, right: panel.frame.maxX) {
            saveResize(from: size, to: resized, on: screen, key: screen.trayDisplayKey)
            if resized.width != size.width { rememberResizedDock(on: screen) }
        }
        return true
    }

    @objc private func screensChanged(_ note: Notification) {
        finishGesture()
        if let panel = popup, let screen = selectedScreen { layout(panel, on: screen) }
    }

    func show(_ panel: NSWindow) -> Bool {
        guard let screen = selectedScreen, !screen.visibleFrame.isEmpty else {
            trayLog.error("Cannot present dashboard panel without a usable screen")
            return false
        }
        panel.level = .floating
        panel.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary, .ignoresCycle]
        layout(panel, on: screen)
        if popup !== panel {
            NotificationCenter.default.removeObserver(self, name: NSWindow.didResignKeyNotification, object: popup)
            popup = panel
            NotificationCenter.default.addObserver(self, selector: #selector(resignedKey(_:)),
                                                   name: NSWindow.didResignKeyNotification, object: panel)
            NotificationCenter.default.addObserver(self, selector: #selector(screensChanged(_:)),
                                                   name: NSApplication.didChangeScreenParametersNotification, object: nil)
        }
        watchForDismissal()
        panel.makeKeyAndOrderFront(nil)
        // This opening was requested by the user at the status item. The
        // previously active app may still own the keyboard after ordering.
        NSApp.activate(ignoringOtherApps: true)
        trayLog.notice("Dashboard panel ordered front")
        return true
    }

    @objc private func resignedKey(_ note: Notification) {
        guard !changingFullscreen, let panel = popup else { return }
        DispatchQueue.main.async { [weak self, weak panel] in
            guard let self, let panel, self.popup === panel, !panel.isKeyWindow else { return }
            self.clickedAway()
        }
    }
}

@_cdecl("gent_mac_install_tray")
public func installTray(_ pointer: UnsafeRawPointer, _ click: @escaping TrayClick, _ dismiss: @escaping TrayDismiss,
                        _ escapeKey: @escaping TrayEscape,
                        _ read: @escaping TraySizeRead, _ save: @escaping TraySizeSave,
                        _ readDock: @escaping TrayDockRead, _ saveDock: @escaping TrayDockSave) -> Bool {
    let item = Unmanaged<NSStatusItem>.fromOpaque(pointer).takeUnretainedValue()
    item.length = NSStatusItem.squareLength
    guard let button = item.button, let image = button.image else { return false }
    image.size = NSSize(width: 20, height: 20)
    button.image = image
    let control = TrayControl(button: button, click: click, dismiss: dismiss, escapeKey: escapeKey, read: read, save: save,
                              readDock: readDock, saveDock: saveDock)
    trayControl = control
    return true
}

@_cdecl("gent_mac_end_tray_tracking")
public func endTrayTracking() { trayControl?.stopWatching() }

@_cdecl("gent_mac_show_popup")
public func showPopup(_ pointer: UnsafeMutableRawPointer) -> Bool {
    let panel = Unmanaged<NSWindow>.fromOpaque(pointer).takeUnretainedValue()
    return trayControl?.show(panel) ?? false
}

@_cdecl("gent_mac_start_move")
public func startMove(_ pointer: UnsafeMutableRawPointer) -> Bool {
    let panel = Unmanaged<NSWindow>.fromOpaque(pointer).takeUnretainedValue()
    return trayControl?.startMove(panel) ?? false
}

@_cdecl("gent_mac_start_resize")
public func startResize(_ pointer: UnsafeMutableRawPointer, _ edgeCode: Int32) -> Bool {
    guard let edge = ResizeEdge(rawValue: edgeCode) else { return false }
    let panel = Unmanaged<NSWindow>.fromOpaque(pointer).takeUnretainedValue()
    return trayControl?.startResize(panel, edge: edge) ?? false
}

@_cdecl("gent_mac_set_tray_fullscreen")
public func setTrayFullscreen(_ pointer: UnsafeMutableRawPointer, _ enabled: Bool) -> Bool {
    let panel = Unmanaged<NSWindow>.fromOpaque(pointer).takeUnretainedValue()
    return trayControl?.setFullscreen(panel, enabled: enabled) ?? false
}

@_cdecl("gent_mac_resize_by")
public func resizeBy(_ pointer: UnsafeMutableRawPointer, _ dx: Int32, _ dy: Int32) -> Bool {
    let panel = Unmanaged<NSWindow>.fromOpaque(pointer).takeUnretainedValue()
    return trayControl?.resizeBy(panel, dx: dx, dy: dy) ?? false
}

// Only the application schemes and bundled data assets are needed by the shell.
// A content rule filters resource loads; it does not disable WebRTC transports.
@_cdecl("gent_mac_protect_webview")
public func protectWebView(_ pointer: UnsafeMutableRawPointer, _ boardSize: UnsafePointer<CChar>,
                           _ context: UnsafeMutableRawPointer,
                           _ ready: @escaping @convention(c) (UnsafeMutableRawPointer, Bool, Bool) -> Void) {
    let view = Unmanaged<WKWebView>.fromOpaque(pointer).takeUnretainedValue()
    let content = view.configuration.userContentController
    // Opaque dashboard frames have no shell bridge. Suppress WebKit's
    // page menu there without interfering with a board's own event handlers.
    let boardMenu = """
        if (window !== top) {
            window.addEventListener("contextmenu", event => event.preventDefault(), true);
        }
        """
    content.addUserScript(WKUserScript(source: boardMenu, injectionTime: .atDocumentStart,
                                       forMainFrameOnly: false, in: .world(name: "gent-board-menu")))
    content.addUserScript(WKUserScript(source: String(cString: boardSize), injectionTime: .atDocumentEnd,
                                       forMainFrameOnly: false, in: .world(name: "gent-board-size")))
    let rules = #"""
        [
          {"trigger":{"url-filter":"^https?://"},"action":{"type":"block"}},
          {"trigger":{"url-filter":"^wss?://"},"action":{"type":"block"}},
          {"trigger":{"url-filter":"^ftp://"},"action":{"type":"block"}}
        ]
        """#
    WKContentRuleListStore.default().compileContentRuleList(forIdentifier: "GentDesktopOffline",
                                                            encodedContentRuleList: rules) { list, _ in
        guard let list else { ready(context, false, false); return }
        content.add(list)
        ready(context, true, false)
    }
}

@_cdecl("gent_mac_launch")
public func launchUnmanaged() -> Int32 {
    guard Bundle.main.bundleIdentifier == "link.gent.notifications" else { return 1 }
    var session = SessionAttributeBits()
    let graphical = SessionGetInfo(callerSecuritySession, nil, &session) == errSecSuccess
        && session.contains(.sessionHasGraphicAccess)
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    let launcher = DesktopLauncher(graphical: graphical)
    app.delegate = launcher
    withExtendedLifetime(launcher) { app.run() }
    return 0
}

public typealias NativeReply = @convention(c) (UnsafePointer<UInt8>?, Int) -> Void

@_cdecl("gent_mac_initialize")
@MainActor public func initializeNotifications(_ diagnose: Bool, _ reply: @escaping NativeReply) {
    let send: NativeNotifications.Send = { fields in
        guard let data = try? JSONSerialization.data(withJSONObject: fields) else { return }
        data.withUnsafeBytes { raw in reply(raw.bindMemory(to: UInt8.self).baseAddress, raw.count) }
    }
    var center: UNUserNotificationCenter?
    if Bundle.main.bundleIdentifier == "link.gent.notifications" {
        let bundle = Bundle.main.bundleURL
        let launchedByServices = CommandLine.arguments.contains("--launch-services")
        let registration = launchedByServices ? nil : LSRegisterURL(bundle as CFURL, true)
        if diagnose {
            let preferred = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "link.gent.notifications")
            var info: [String: Any] = ["op":"notification_diagnostic", "stage":"lookup",
                "preferred":preferred == nil ? "missing" : preferred?.resolvingSymlinksInPath() == bundle.resolvingSymlinksInPath() ? "same" : "other",
                "translocated":bundle.pathComponents.contains("AppTranslocation")]
            if let registration { info["code"] = registration }
            send(info)
        }
        if registration == nil || registration == noErr {
            center = UNUserNotificationCenter.current()
            center?.delegate = presentation
        }
    }
    let notifications = NativeNotifications(center: center, tile: { label in
        let dock = NSApp.dockTile
        dock.badgeLabel = label
        dock.display()
        return (dock.badgeLabel ?? "") == (label ?? "")
    }, send: send)
    delivery = notifications
    notifications.prepare()
}

@_cdecl("gent_mac_notify")
@MainActor public func notify(_ bytes: UnsafePointer<UInt8>, _ count: Int) {
    guard let banner = try? JSONDecoder().decode(Banner.self, from: Data(bytes: bytes, count: count)) else { return }
    delivery?.receive(banner)
}


@_cdecl("gent_mac_badge")
@MainActor public func dockBadge(_ count: Int32) {
    delivery?.badge(Int(count))
}

@_cdecl("gent_mac_notification_access")
@MainActor public func notificationAccess(_ action: Int32) {
    if action == 2 {
        let pane: String
        if #available(macOS 13, *) { pane = "com.apple.Notifications-Settings.extension" }
        else { pane = "com.apple.preference.notifications" }
        let address = "x-apple.systempreferences:" + pane + "?id=link.gent.notifications"
        if let url = URL(string: address) { NSWorkspace.shared.open(url) }
    } else {
        delivery?.settings(request: action == 1)
    }
}
