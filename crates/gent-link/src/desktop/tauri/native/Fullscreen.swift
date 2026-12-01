import AppKit
import ObjectiveC

private var fullscreenHooksKey: UInt8 = 0

private final class FullscreenHooks: NSObject {
    private var monitor: Any?
    private let label: String
    private let changed: @convention(c) (UnsafePointer<CChar>, Bool) -> Void

    init(window: NSWindow, label: String, escape: @escaping @convention(c) (UnsafePointer<CChar>) -> Bool,
         changed: @escaping @convention(c) (UnsafePointer<CChar>, Bool) -> Void) {
        self.label = label
        self.changed = changed
        super.init()
        // TrayControl owns Escape for the popup, including its final dismissal.
        if label != "tray-dashboard" {
            var consumedEscape = false
            monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak window] event in
                guard let window, event.window === window, event.keyCode == 53,
                      event.modifierFlags.intersection([.shift, .control, .option, .command]).isEmpty else { return event }
                if !event.isARepeat { consumedEscape = label.withCString(escape) }
                return consumedEscape ? nil : event
            }
        }
        NotificationCenter.default.addObserver(self, selector: #selector(didEnter),
            name: NSWindow.didEnterFullScreenNotification, object: window)
        NotificationCenter.default.addObserver(self, selector: #selector(didExit),
            name: NSWindow.didExitFullScreenNotification, object: window)
    }

    @objc private func didExit(_ notification: Notification) {
        label.withCString { changed($0, false) }
    }

    @objc private func didEnter(_ notification: Notification) {
        label.withCString { changed($0, true) }
    }

    deinit {
        if let monitor { NSEvent.removeMonitor(monitor) }
        NotificationCenter.default.removeObserver(self)
    }
}

@_cdecl("gent_fullscreen_watch")
public func gentFullscreenWatch(_ pointer: UnsafeRawPointer, _ name: UnsafePointer<CChar>,
                                _ escape: @escaping @convention(c) (UnsafePointer<CChar>) -> Bool,
                                _ changed: @escaping @convention(c) (UnsafePointer<CChar>, Bool) -> Void) {
    let window = Unmanaged<NSWindow>.fromOpaque(pointer).takeUnretainedValue()
    guard objc_getAssociatedObject(window, &fullscreenHooksKey) == nil else { return }
    let label = String(cString: name)
    if label != "tray-dashboard" {
        // Tao calls toggleFullScreen: on this viewer. An accessory app's window
        // needs an explicit primary fullscreen role for AppKit to honor the toggle.
        window.collectionBehavior = window.collectionBehavior
            .subtracting([.fullScreenAuxiliary, .fullScreenNone]).union(.fullScreenPrimary)
    }
    let hooks = FullscreenHooks(window: window, label: label, escape: escape, changed: changed)
    objc_setAssociatedObject(window, &fullscreenHooksKey, hooks, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
}

@_cdecl("gent_fullscreen_state")
public func gentFullscreenState(_ pointer: UnsafeRawPointer) -> Int32 {
    let window = Unmanaged<NSWindow>.fromOpaque(pointer).takeUnretainedValue()
    return window.styleMask.contains(.fullScreen) ? 1 : 0
}
