// Paints crisp transparent broadcast channel logos for test-server.sh's IPTV fixture.
// Usage: swift Design/test-iptv-logos.swift <out dir>
import AppKit
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers

let out = URL(fileURLWithPath: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "/tmp/dimsum-iptv-logos")
try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

struct LogoSpec {
    let file: String
    let badge: String
    let accent: NSColor
    let wordmark: String
}

let specs: [LogoSpec] = [
    LogoSpec(file: "world-news", badge: "24", accent: NSColor(srgbRed: 0.92, green: 0.24, blue: 0.24, alpha: 1), wordmark: "WORLD NEWS"),
    LogoSpec(file: "metro-news", badge: "MN", accent: NSColor(srgbRed: 0.24, green: 0.56, blue: 0.96, alpha: 1), wordmark: "METRO NEWS"),
    LogoSpec(file: "cinema-one", badge: "C1", accent: NSColor(srgbRed: 0.96, green: 0.65, blue: 0.22, alpha: 1), wordmark: "CINEMA ONE"),
    LogoSpec(file: "sports-arena", badge: "SA", accent: NSColor(srgbRed: 0.18, green: 0.78, blue: 0.48, alpha: 1), wordmark: "SPORTS ARENA"),
    LogoSpec(file: "alpine-outdoor", badge: "AO", accent: NSColor(srgbRed: 0.36, green: 0.78, blue: 0.86, alpha: 1), wordmark: "ALPINE"),
]

let width = 560
let height = 220

for spec in specs {
    guard let rep = NSBitmapImageRep(
        bitmapDataPlanes: nil,
        pixelsWide: width,
        pixelsHigh: height,
        bitsPerSample: 8,
        samplesPerPixel: 4,
        hasAlpha: true,
        isPlanar: false,
        colorSpaceName: .deviceRGB,
        bytesPerRow: 0,
        bitsPerPixel: 0
    ) else { continue }

    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)

    // Left rounded emblem pill
    let emblemRect = NSRect(x: 24, y: 58, width: 104, height: 104)
    let emblemPath = NSBezierPath(roundedRect: emblemRect, xRadius: 24, yRadius: 24)
    spec.accent.setFill()
    emblemPath.fill()

    // Subtle top sheen on emblem
    let sheen = NSGradient(starting: NSColor.white.withAlphaComponent(0.28), ending: NSColor.clear)
    sheen?.draw(in: emblemPath, angle: -90)

    let badgeAttr: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: 44, weight: .black),
        .foregroundColor: NSColor.white,
    ]
    let badgeSize = spec.badge.size(withAttributes: badgeAttr)
    spec.badge.draw(
        at: NSPoint(x: emblemRect.midX - badgeSize.width / 2, y: emblemRect.midY - badgeSize.height / 2),
        withAttributes: badgeAttr
    )

    // Right clean white wordmark
    let wordAttr: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: 42, weight: .heavy),
        .foregroundColor: NSColor.white,
        .kern: 1.5,
    ]
    let wordSize = spec.wordmark.size(withAttributes: wordAttr)
    spec.wordmark.draw(
        at: NSPoint(x: 152, y: CGFloat(height) / 2 - wordSize.height / 2 + 10),
        withAttributes: wordAttr
    )

    // Subtle HD sub-bar
    let subAttr: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: 18, weight: .bold),
        .foregroundColor: NSColor.white.withAlphaComponent(0.62),
        .kern: 3.0,
    ]
    "LIVE HD".draw(at: NSPoint(x: 154, y: CGFloat(height) / 2 - wordSize.height / 2 - 22), withAttributes: subAttr)

    NSGraphicsContext.restoreGraphicsState()

    if let png = rep.representation(using: .png, properties: [:]) {
        try? png.write(to: out.appendingPathComponent("\(spec.file).png"))
    }
}
