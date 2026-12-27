// Run from the client root on a Mac with "xcrun swift scripts/notifications-macos/app_icon.swift".
// Rasterize the Desktop Inkling directly at every Dock and Finder resolution.
import AppKit
import SwiftUI

let root = URL(fileURLWithPath: "crates/gent-link", isDirectory: true)
let source = root.appendingPathComponent("src/desktop/tauri/ui/inkling-night.svg")
let output = root.appendingPathComponent("branding/Inkling.icns")
let temporary = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
let set = temporary.appendingPathComponent("Inkling.iconset")
try FileManager.default.createDirectory(at: set, withIntermediateDirectories: true)
defer { try? FileManager.default.removeItem(at: temporary) }

func frame(_ pixels: Int) throws -> Data {
    let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: pixels, pixelsHigh: pixels,
        bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
        colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    let graphics = NSGraphicsContext(bitmapImageRep: bitmap)!
    NSGraphicsContext.saveGraphicsState()
    defer { NSGraphicsContext.restoreGraphicsState() }
    NSGraphicsContext.current = graphics
    let ctx = graphics.cgContext
    let scale = CGFloat(pixels) / 1024
    ctx.scaleBy(x: scale, y: scale)

    // Follow the 824 px macOS icon grid with continuous corners. Give the
    // smallest Finder sizes a little more space for the hat and the eyes.
    let tile = RoundedRectangle(cornerRadius: 184, style: .continuous)
        .path(in: CGRect(x: 100, y: 100, width: 824, height: 824)).cgPath
    ctx.saveGState()
    ctx.setShadow(offset: CGSize(width: 0, height: -14 * scale), blur: 23 * scale,
                  color: CGColor(gray: 0, alpha: 0.32))
    ctx.addPath(tile)
    ctx.setFillColor(CGColor(gray: 0.12, alpha: 1))
    ctx.fillPath()
    ctx.restoreGState()
    ctx.saveGState()
    ctx.addPath(tile)
    ctx.clip()
    let colors = [NSColor(srgbRed: 0.28, green: 0.33, blue: 0.42, alpha: 1).cgColor,
                  NSColor(srgbRed: 0.14, green: 0.16, blue: 0.20, alpha: 1).cgColor,
                  NSColor(srgbRed: 0.075, green: 0.085, blue: 0.11, alpha: 1).cgColor]
    let gradient = CGGradient(colorsSpace: CGColorSpace(name: CGColorSpace.sRGB),
                              colors: colors as CFArray, locations: [0, 0.62, 1])!
    ctx.drawLinearGradient(gradient, start: CGPoint(x: 512, y: 924),
                           end: CGPoint(x: 512, y: 100), options: [.drawsBeforeStartLocation, .drawsAfterEndLocation])
    ctx.addPath(tile)
    ctx.setLineWidth(6)
    ctx.setStrokeColor(CGColor(gray: 1, alpha: 0.17))
    ctx.strokePath()
    ctx.restoreGState()

    let size: CGFloat = pixels <= 32 ? 794 : 730
    let mark = NSImage(contentsOf: source)!
    mark.cacheMode = .never
    let bounds = CGRect(x: 512 - size / 2, y: 502 - size / 2, width: size, height: size)
    // The dark Dock tile uses the night mark's silhouette in pure white.
    // Isolate the mask so the gradient still shows through the eyes and hat.
    ctx.beginTransparencyLayer(auxiliaryInfo: nil)
    mark.draw(in: bounds)
    ctx.setBlendMode(.sourceIn)
    ctx.setFillColor(CGColor(gray: 1, alpha: 1))
    ctx.fill(bounds)
    ctx.endTransparencyLayer()
    return bitmap.representation(using: .png, properties: [:])!
}

for points in [16, 32, 128, 256, 512] {
    for ratio in 1...2 {
        let suffix = ratio == 1 ? "" : "@2x"
        let name = "icon_\(points)x\(points)\(suffix).png"
        try frame(points * ratio).write(to: set.appendingPathComponent(name))
    }
}
let tool = Process()
tool.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
tool.arguments = ["-c", "icns", set.path, "-o", output.path]
try tool.run()
tool.waitUntilExit()
exit(tool.terminationStatus)
