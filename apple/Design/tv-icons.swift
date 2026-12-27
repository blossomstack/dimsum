// Draws the Apple TV icon layers and Top Shelf images from the same shapes as AppIcon.svg.
// Run from apple/: swift Design/tv-icons.swift
import AppKit

let catalog = "Dimsum/Assets.xcassets/AppIcon TV.brandassets"
let orangeTop = NSColor(srgbRed: 1, green: 0x9F / 255, blue: 0x33 / 255, alpha: 1)
let orangeBottom = NSColor(srgbRed: 0xF2 / 255, green: 0x6A / 255, blue: 0x0F / 255, alpha: 1)

enum Layer { case back, front, flat }

/// The dumpling of AppIcon.svg (drawn in its 1024 space), `height` tall, centered on `center`.
func drawDumpling(center: CGPoint, height: CGFloat) {
    let s = height / 460  // the bun spans y 300...760 in the SVG
    let t = NSAffineTransform()
    t.translateX(by: center.x, yBy: center.y)
    t.scaleX(by: s, yBy: -s)  // SVG y runs down
    t.translateX(by: -512, yBy: -530)
    t.concat()

    let bun = NSBezierPath()
    bun.move(to: NSPoint(x: 512, y: 300))
    bun.curve(to: NSPoint(x: 830, y: 600), controlPoint1: NSPoint(x: 700, y: 300), controlPoint2: NSPoint(x: 830, y: 450))
    bun.curve(to: NSPoint(x: 512, y: 760), controlPoint1: NSPoint(x: 830, y: 720), controlPoint2: NSPoint(x: 700, y: 760))
    bun.curve(to: NSPoint(x: 194, y: 600), controlPoint1: NSPoint(x: 324, y: 760), controlPoint2: NSPoint(x: 194, y: 720))
    bun.curve(to: NSPoint(x: 512, y: 300), controlPoint1: NSPoint(x: 194, y: 450), controlPoint2: NSPoint(x: 324, y: 300))
    NSColor.white.setFill()
    bun.fill()

    orangeBottom.setStroke()
    for angle in [-70.0, -35, 0, 35, 70] {
        let pleat = NSBezierPath()
        pleat.lineWidth = 18
        pleat.lineCapStyle = .round
        pleat.move(to: .zero)
        pleat.curve(to: NSPoint(x: 6, y: 130), controlPoint1: NSPoint(x: 26, y: 40), controlPoint2: NSPoint(x: 26, y: 90))
        let r = NSAffineTransform()
        r.translateX(by: 512, yBy: 392)
        r.rotate(byDegrees: angle)
        pleat.transform(using: r as AffineTransform)
        pleat.stroke()
    }
    orangeBottom.setFill()
    NSBezierPath(ovalIn: NSRect(x: 488, y: 368, width: 48, height: 48)).fill()
}

func render(_ w: Int, _ h: Int, _ layer: Layer, wordmark: Bool = false, to path: String) {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: w, pixelsHigh: h, bitsPerSample: 8,
                               samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                               colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    let size = CGSize(width: w, height: h)
    if layer != .front {
        NSGradient(starting: orangeBottom, ending: orangeTop)!.draw(in: NSRect(origin: .zero, size: size), angle: 90)
    }
    if layer != .back {
        let bun = size.height * (wordmark ? 0.42 : 0.56)
        if wordmark {
            let font = NSFont.systemFont(ofSize: bun * 0.62, weight: .bold)
            let text = NSAttributedString(string: "Dimsum", attributes: [.font: font, .foregroundColor: NSColor.white])
            let gap = bun * 0.35, bunWidth = bun * 636 / 460
            let x = (size.width - bunWidth - gap - text.size().width) / 2
            text.draw(at: CGPoint(x: x + bunWidth + gap, y: (size.height - text.size().height) / 2))
            drawDumpling(center: CGPoint(x: x + bunWidth / 2, y: size.height / 2), height: bun)
        } else {
            drawDumpling(center: CGPoint(x: size.width / 2, y: size.height / 2), height: bun)
        }
    }
    NSGraphicsContext.restoreGraphicsState()
    try! FileManager.default.createDirectory(atPath: (path as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
    try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: path))
}

func json(_ object: Any, _ dir: String) {
    try! FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
    let data = try! JSONSerialization.data(withJSONObject: object, options: [.prettyPrinted, .sortedKeys])
    try! data.write(to: URL(fileURLWithPath: dir + "/Contents.json"))
}

let info = ["author": "xcode", "version": 1] as [String: Any]

/// An icon of two layers, so it tilts with the remote: the bun floats over the orange.
func stack(_ name: String, _ w: Int, _ h: Int, scales: [Int]) {
    let dir = "\(catalog)/\(name).imagestack"
    json(["info": info, "layers": [["filename": "Front.imagestacklayer"], ["filename": "Back.imagestacklayer"]]], dir)
    for (layerName, layer) in [("Front", Layer.front), ("Back", Layer.back)] {
        let layerDir = "\(dir)/\(layerName).imagestacklayer"
        json(["info": info], layerDir)
        var images: [[String: String]] = []
        for scale in scales {
            let file = "\(layerName.lowercased())@\(scale)x.png"
            render(w * scale, h * scale, layer, to: "\(layerDir)/Content.imageset/\(file)")
            images.append(["filename": file, "idiom": "tv", "scale": "\(scale)x"])
        }
        json(["images": images, "info": info], "\(layerDir)/Content.imageset")
    }
}

func shelf(_ name: String, _ w: Int, _ h: Int) {
    let dir = "\(catalog)/\(name).imageset"
    var images: [[String: String]] = []
    for scale in [1, 2] {
        let file = "shelf@\(scale)x.png"
        render(w * scale, h * scale, .flat, wordmark: true, to: "\(dir)/\(file)")
        images.append(["filename": file, "idiom": "tv", "scale": "\(scale)x"])
    }
    json(["images": images, "info": info], dir)
}

try? FileManager.default.removeItem(atPath: catalog)
stack("App Icon", 400, 240, scales: [1, 2])
stack("App Icon - App Store", 1280, 768, scales: [1])
shelf("Top Shelf Image", 1920, 720)
shelf("Top Shelf Image Wide", 2320, 720)
json(["info": info, "assets": [
    ["filename": "App Icon - App Store.imagestack", "idiom": "tv", "role": "primary-app-icon", "size": "1280x768"],
    ["filename": "App Icon.imagestack", "idiom": "tv", "role": "primary-app-icon", "size": "400x240"],
    ["filename": "Top Shelf Image Wide.imageset", "idiom": "tv", "role": "top-shelf-image-wide", "size": "2320x720"],
    ["filename": "Top Shelf Image.imageset", "idiom": "tv", "role": "top-shelf-image", "size": "1920x720"],
]], catalog)
print("wrote \(catalog)")
