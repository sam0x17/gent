// Exercise the production authorization/submission sequence without opening a
// notification center, requesting OS permission, or displaying a banner.
import AppKit
import ImageIO
import UserNotifications

final class Center: NotificationCenterClient {
    var status: UNAuthorizationStatus
    var permitBadge = true
    var counts: [Int] = []
    var finish: (@Sendable (Error?) -> Void)?
    var holdAccess = false
    var pendingAccess: [@Sendable (UNAuthorizationStatus, Bool, Bool) -> Void] = []
    func access(_ reply: @escaping @Sendable (UNAuthorizationStatus, Bool, Bool) -> Void) {
        if holdAccess { pendingAccess.append(reply); return }
        reply(status, status == .authorized, permitBadge)
    }
    func writeBadge(_ count: Int, reply: @escaping @Sendable (Error?) -> Void) {
        precondition(finish == nil)
        counts.append(count)
        finish = reply
    }
    func complete(_ error: Error? = nil) {
        let reply = finish!
        finish = nil
        reply(error)
    }
    var permissionRequests = 0
    var permission: (@Sendable (Bool, Error?) -> Void)?
    var added: (@Sendable (Error?) -> Void)?
    var deliveredID: String?
    var request: UNNotificationRequest?

    init(_ status: UNAuthorizationStatus) { self.status = status }

    func wasDelivered(_ id: String, reply: @escaping @Sendable (Bool) -> Void) { reply(id == deliveredID) }

    func authorization(_ reply: @escaping @Sendable (UNAuthorizationStatus) -> Void) { reply(status) }

    func requestAuthorization(options: UNAuthorizationOptions,
                              completionHandler: @escaping @Sendable (Bool, Error?) -> Void) {
        precondition(options == [.alert, .badge])
        permissionRequests += 1
        permission = completionHandler
    }

    func add(_ request: UNNotificationRequest, withCompletionHandler reply: (@Sendable (Error?) -> Void)?) {
        self.request = request
        added = reply
    }
}

final class Stages { var received: [String] = [] }

final class Acknowledgment {
    var received: [Bool] = []
    func record(_ accepted: Bool) { received.append(accepted) }
}

let id = UUID()
let banner = Banner(id: id, attempt: UUID(), title: "Builder · Needs input", body: "Build 5 ready. · Ship to Beta?")
let cause = NSError(domain: NSPOSIXErrorDomain, code: 1, userInfo: [NSFilePathErrorKey: "/private/fixture"])
let error = NSError(domain: "private.fixture", code: 7, userInfo: [NSUnderlyingErrorKey: cause])
let projected = Banner.diagnostic("permission_error", status: .notDetermined, error: error) as NSDictionary
precondition(projected.isEqual(to: ["stage": "permission_error", "authorization": "not_determined",
                                    "domain": "other", "code": 7, "underlying_domain": NSPOSIXErrorDomain, "underlying_code": 1]))

for (granted, failure) in [(false, nil), (true, nil), (false, error as Error?)] {
    let center = Center(.notDetermined)
    let ack = Acknowledgment()
    let trace = Stages()
    banner.submit(using: NotificationPermission(center), trace: { stage, _, _ in trace.received.append(stage) }) { ack.record($0) }
    precondition(trace.received == ["settings_requested", "settings_received", "permission_requested"])
    precondition(ack.received.isEmpty && center.request == nil)
    center.permission!(granted, failure)
    precondition(trace.received.last == (failure != nil ? "permission_error" : granted ? "permission_granted" : "permission_not_granted"))
    precondition(ack.received == [false] && center.request == nil)
}

for status: UNAuthorizationStatus in [.denied, .authorized, .provisional] {
    for failure in [nil, error as Error?] {
        let center = Center(status)
        let ack = Acknowledgment()
        banner.submit(using: NotificationPermission(center)) { ack.record($0) }
        precondition(center.permission == nil)
        if status == .denied {
            precondition(ack.received == [false] && center.request == nil)
        } else {
            let request = center.request!
            precondition(request.identifier == id.uuidString.lowercased() && request.trigger == nil)
            precondition(request.content.title == banner.title && request.content.body == banner.body)
            precondition(ack.received.isEmpty)
            center.added!(failure)
            precondition(ack.received == [failure == nil])
        }
    }
}
let retry = Center(.authorized)
retry.deliveredID = id.uuidString.lowercased()
let duplicate = Acknowledgment()
banner.submit(using: NotificationPermission(retry)) { duplicate.record($0) }
precondition(duplicate.received == [true] && retry.request == nil)
print("macOS notification authorization and acknowledgment fixture passed")

// Drive the same native adapter as the Tauri presenter with a fake center.
MainActor.assumeIsolated {
    for status: UNAuthorizationStatus in [.notDetermined, .denied, .authorized, .provisional] {
        let center = Center(status)
        NativeNotifications(center: center) { _ in preconditionFailure("unexpected startup reply") }.prepare()
        precondition(center.permissionRequests == (status == .notDetermined || status == .authorized ? 1 : 0))
        precondition(center.request == nil)
    }
    var replies: [[String: Any]] = []
    func checkReply(_ index: Int, _ accepted: Bool) {
        let expected: [String: Any] = ["op": "notification_result",
                                       "attempt": banner.attempt.uuidString.lowercased(), "accepted": accepted]
        let deadline = Date(timeIntervalSinceNow: 2)
        while replies.count <= index && Date() < deadline { RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01)) }
        precondition(replies.count == index + 1 && NSDictionary(dictionary: replies[index]).isEqual(to: expected))
    }
    let firstLaunch = Center(.notDetermined)
    let adapter = NativeNotifications(center: firstLaunch) { replies.append($0) }
    adapter.prepare()
    precondition(firstLaunch.permissionRequests == 1 && firstLaunch.request == nil && replies.isEmpty)
    adapter.receive(banner)
    checkReply(0, false)
    precondition(firstLaunch.permissionRequests == 1 && firstLaunch.request == nil)
    firstLaunch.status = .authorized
    firstLaunch.permission!(true, nil)
    adapter.prepare()
    adapter.receive(banner)
    precondition(firstLaunch.permissionRequests == 1 && firstLaunch.request?.identifier == id.uuidString.lowercased())
    precondition(firstLaunch.request?.content.body == banner.body && replies.count == 1)
    firstLaunch.added!(nil)
    checkReply(1, true)
    NativeNotifications(center: nil) { replies.append($0) }.receive(banner)
    checkReply(2, false)
    print("Native adapter shares the outstanding permission request and acknowledges each actual submission result")

    // Verify badge permission migration, initial count, out-of-order changes,
    // denied access, temporary failure and Settings rechecks without a GUI session.
    func until(_ test: () -> Bool) {
        let deadline = Date(timeIntervalSinceNow: 2)
        while !test() && Date() < deadline { RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.01)) }
        precondition(test())
    }
    let upgrade = Center(.authorized)
    var labels: [String?] = []
    var reports: [[String:Any]] = []
    var confirmsTile = true
    let dock = NativeNotifications(center: upgrade, tile: { label in
        labels.append(label)
        return confirmsTile
    }) { reports.append($0) }
    dock.prepare()
    dock.badge(3)
    // A valid existing grant works even if registration never completes.
    until { upgrade.counts == [3] && labels == ["3"] }
    precondition(upgrade.permissionRequests == 1)
    upgrade.permission!(true,nil)
    dock.badge(4)
    until { labels.last == "4" }
    dock.badge(0)
    until { labels.last == .some(nil) }
    // The notification service still has the first request. Both newer
    // labels reached AppKit, including the clear.
    precondition(upgrade.counts == [3])
    let cleared = labels.count
    upgrade.complete()
    until { upgrade.counts == [3,0] }
    precondition(labels.count == cleared)
    upgrade.complete()
    until { labels.count > cleared }
    precondition(labels.last == .some(nil))
    dock.badge(105)
    until { upgrade.counts == [3,0,105] && labels.last == "99+" }
    let beforeFailure = labels.count
    upgrade.complete(error)
    until { labels.count > beforeFailure }
    precondition(labels.last == "99+")
    dock.badge(105)
    until { upgrade.counts == [3,0,105,105] }
    upgrade.permitBadge = false
    dock.settings(request:true)
    until { reports.count == 1 }
    precondition(labels.last == .some(nil) && reports[0]["badges"] as? Bool == false)
    precondition(reports[0]["alerts"] as? Bool == true && upgrade.permissionRequests == 1)
    // The old write completing after revocation cannot restore the label.
    upgrade.complete()
    upgrade.permitBadge = true
    dock.settings(request:false)
    until { upgrade.counts == [3,0,105,105,105] && reports.count == 2 }
    precondition(labels.last == "99+" && reports[1]["badges"] as? Bool == true)
    precondition(reports[1]["inbox_count"] as? Int == 105 && reports[1]["tile_applied"] as? Bool == true)
    confirmsTile = false
    dock.settings(request:false)
    until { reports.count == 3 }
    precondition(reports[2]["tile_applied"] as? Bool == false)
    upgrade.complete()
    let denied = Center(.denied)
    let blocked = NativeNotifications(center: denied) { reports.append($0) }
    blocked.prepare()
    blocked.badge(1)
    blocked.settings(request:true)
    until { reports.count == 4 }
    precondition(denied.permissionRequests == 0 && denied.counts.isEmpty)
    precondition(reports.last!["authorization"] as? String == "denied")
    let undecided = Center(.notDetermined)
    NativeNotifications(center: undecided) { _ in }.settings(request:true)
    precondition(undecided.permissionRequests == 1)
    let delayed = Center(.authorized)
    delayed.holdAccess = true
    var applied: [String?] = []
    let changing = NativeNotifications(center: delayed, tile: { applied.append($0); return true }) { _ in }
    changing.badge(6)
    changing.badge(0)
    precondition(delayed.pendingAccess.count == 2)
    delayed.pendingAccess[1](.denied, false, false)
    delayed.pendingAccess[0](.authorized, true, true)
    delayed.holdAccess = false
    changing.settings(request:false)
    until { applied.count >= 2 }
    precondition(applied == [nil, nil] && delayed.counts == [0])
    delayed.complete()
    print("Native Dock registration, serialized count, clear, retry and permission controls passed")
}

// Check that the packaged app contains the full-resolution Dock artwork.
func pixels(_ image: CGImage) -> Data {
    let stride = 4 * image.width
    let context = CGContext(data: nil, width: image.width, height: image.height, bitsPerComponent: 8,
                            bytesPerRow: stride, space: CGColorSpaceCreateDeviceRGB(),
                            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    context.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
    return Data(bytes: context.data!, count: stride * image.height)
}

let app = Bundle(url: URL(fileURLWithPath: CommandLine.arguments[1]))!
precondition(app.executableURL?.lastPathComponent == "GentDesktop")
precondition(app.bundleIdentifier == "link.gent.notifications")
precondition(app.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String == "Gent")
let resource = app.object(forInfoDictionaryKey: "CFBundleIconFile") as! String
let icon = CGImageSourceCreateWithURL(app.url(forResource: resource, withExtension: nil)! as CFURL, nil)!
let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: CommandLine.arguments[2]) as CFURL, nil)!
let inkling = (0..<CGImageSourceGetCount(source))
    .compactMap { CGImageSourceCreateImageAtIndex(source, $0, nil) }
    .first { $0.width == 1024 && $0.height == 1024 }!
let decoded = (0..<CGImageSourceGetCount(icon)).compactMap { CGImageSourceCreateImageAtIndex(icon, $0, nil) }
precondition(decoded.contains { $0.width == inkling.width && $0.height == inkling.height && pixels($0) == pixels(inkling) })
// Sample solid interiors of the hat and body, away from antialiased edges.
for image in decoded {
    let rgba = pixels(image)
    for (x, y) in [(40, 27), (50, 67)] {
        let offset = ((image.height * y / 100) * image.width + image.width * x / 100) * 4
        precondition(rgba[offset..<(offset + 4)].allSatisfy { $0 == 255 },
                     "Dock artwork must be opaque white at \(image.width) px")
    }
}
print("Gent bundle identity and Inkling pixels verified")
