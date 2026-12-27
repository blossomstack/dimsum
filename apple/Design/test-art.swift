// Paints the stills, posters and album covers test-server.sh turns into a sample library:
// quiet landscapes that read like film frames, instead of test patterns.
// Usage: swift Design/test-art.swift <out dir>   (test-server.sh runs it)
import AppKit
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers

let out = URL(fileURLWithPath: CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "/tmp/dimsum-art")
try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)

func rgb(_ hex: UInt32, _ a: CGFloat = 1) -> CGColor {
    CGColor(srgbRed: CGFloat(hex >> 16 & 0xFF) / 255, green: CGFloat(hex >> 8 & 0xFF) / 255, blue: CGFloat(hex & 0xFF) / 255, alpha: a)
}

/// Same picture every run.
struct Rand {
    var s: UInt64
    mutating func next() -> CGFloat {
        s = s &* 6364136223846793005 &+ 1442695040888963407
        return CGFloat(s >> 33) / CGFloat(1 << 31)
    }
}

enum Motif { case dusk, sea, night, city, snow, bokeh, abstract, rings }

struct Scene {
    var motif: Motif
    var sky: (UInt32, UInt32)       // top, horizon
    var ground: UInt32              // nearest hills / sea / buildings
    var light: UInt32               // sun, moon, lamps
    var sun: CGPoint = CGPoint(x: 0.68, y: 0.62)  // fractions of width/height, y up
    var seed: UInt64 = 1
}

func linear(_ ctx: CGContext, _ top: CGColor, _ bottom: CGColor, _ rect: CGRect) {
    let g = CGGradient(colorsSpace: nil, colors: [bottom, top] as CFArray, locations: [0, 1])!
    ctx.saveGState(); ctx.clip(to: rect)
    ctx.drawLinearGradient(g, start: CGPoint(x: 0, y: rect.minY), end: CGPoint(x: 0, y: rect.maxY), options: [])
    ctx.restoreGState()
}

func glow(_ ctx: CGContext, _ c: CGPoint, _ r: CGFloat, _ color: UInt32, core: CGFloat = 0.25, alpha: CGFloat = 1) {
    let g = CGGradient(colorsSpace: nil, colors: [rgb(color, alpha), rgb(color, alpha * 0.35), rgb(color, 0)] as CFArray,
                       locations: [core, core + 0.05, 1])!
    ctx.drawRadialGradient(g, startCenter: c, startRadius: 0, endCenter: c, endRadius: r, options: [])
}

func mix(_ a: UInt32, _ b: UInt32, _ t: CGFloat) -> UInt32 {
    func ch(_ s: UInt32) -> UInt32 {
        let x = CGFloat(a >> s & 0xFF), y = CGFloat(b >> s & 0xFF)
        return UInt32((x + (y - x) * t).rounded()) << s
    }
    return ch(16) | ch(8) | ch(0)
}

/// Rolling hills: `layers` silhouettes fading into the haze toward the horizon.
func hills(_ ctx: CGContext, _ size: CGSize, _ s: Scene, layers: Int, top: CGFloat, rand: inout Rand) {
    for i in 0..<layers {
        let t = CGFloat(i) / CGFloat(max(layers - 1, 1))       // 0 far, 1 near
        let base = size.height * (top - 0.12 * t * CGFloat(layers) / 3)
        let amp = size.height * (0.03 + 0.05 * t)
        let freq = (1.5 + rand.next() * 2) / size.width * .pi
        let phase = rand.next() * 10
        let path = CGMutablePath()
        path.move(to: CGPoint(x: 0, y: 0))
        stride(from: 0, through: size.width, by: 8).forEach { x in
            let y = base + amp * sin(x * freq + phase) + amp * 0.4 * sin(x * freq * 2.7 + phase * 3)
            path.addLine(to: CGPoint(x: x, y: y))
        }
        path.addLine(to: CGPoint(x: size.width, y: 0)); path.closeSubpath()
        ctx.addPath(path)
        ctx.setFillColor(rgb(mix(s.sky.1, s.ground, 0.35 + 0.65 * t)))
        ctx.fillPath()
    }
}

func paint(_ s: Scene, _ size: CGSize, _ ctx: CGContext) {
    var rand = Rand(s: s.seed &* 2654435761)
    let full = CGRect(origin: .zero, size: size)
    let w = size.width, h = size.height
    let sun = CGPoint(x: s.sun.x * w, y: s.sun.y * h)
    let unit = min(w, h)
    switch s.motif {
    case .dusk:
        linear(ctx, rgb(s.sky.0), rgb(s.sky.1), full)
        glow(ctx, sun, unit * 0.55, s.light, core: 0.12, alpha: 0.9)
        hills(ctx, size, s, layers: 4, top: 0.5, rand: &rand)
    case .snow:
        linear(ctx, rgb(s.sky.0), rgb(s.sky.1), full)
        glow(ctx, sun, unit * 0.5, s.light, core: 0.08, alpha: 0.7)
        // Peaks rather than hills.
        for i in 0..<3 {
            let t = CGFloat(i) / 2
            let path = CGMutablePath()
            path.move(to: .zero)
            var x: CGFloat = -w * 0.1
            while x < w * 1.1 {
                let peak = h * (0.42 + 0.18 * rand.next() - 0.12 * t)
                path.addLine(to: CGPoint(x: x + w * 0.09, y: peak))
                path.addLine(to: CGPoint(x: x + w * 0.18, y: h * (0.3 - 0.1 * t)))
                x += w * (0.14 + 0.08 * rand.next())
            }
            path.addLine(to: CGPoint(x: w, y: 0)); path.closeSubpath()
            ctx.addPath(path); ctx.setFillColor(rgb(mix(s.sky.1, s.ground, 0.3 + 0.7 * t))); ctx.fillPath()
        }
        for _ in 0..<260 {
            let p = CGPoint(x: rand.next() * w, y: rand.next() * h), r = 1 + rand.next() * unit * 0.005
            ctx.setFillColor(rgb(0xFFFFFF, 0.25 + 0.5 * rand.next()))
            ctx.fillEllipse(in: CGRect(x: p.x - r, y: p.y - r, width: r * 2, height: r * 2))
        }
    case .sea:
        let horizon = h * 0.42
        linear(ctx, rgb(s.sky.0), rgb(s.sky.1), CGRect(x: 0, y: horizon, width: w, height: h - horizon))
        glow(ctx, CGPoint(x: sun.x, y: max(sun.y, horizon + unit * 0.06)), unit * 0.5, s.light, core: 0.1, alpha: 0.9)
        linear(ctx, rgb(mix(s.sky.1, s.ground, 0.5)), rgb(s.ground), CGRect(x: 0, y: 0, width: w, height: horizon))
        // The sun's path on the water.
        for i in 0..<40 {
            let y = horizon - CGFloat(i) * horizon / 40 - rand.next() * 6
            let len = (unit * 0.04 + CGFloat(i) * unit * 0.006) * (0.5 + rand.next())
            ctx.setFillColor(rgb(s.light, 0.55 - CGFloat(i) * 0.011))
            ctx.fill(CGRect(x: sun.x - len / 2 + (rand.next() - 0.5) * CGFloat(i) * 3, y: y, width: len, height: max(2, unit * 0.004)))
        }
        // A far headland.
        let land = CGMutablePath()
        land.move(to: CGPoint(x: 0, y: horizon))
        stride(from: 0, through: w * 0.38, by: 6).forEach { x in
            land.addLine(to: CGPoint(x: x, y: horizon + unit * 0.06 * sin(x / (w * 0.38) * .pi) + unit * 0.01 * sin(x / 13)))
        }
        land.addLine(to: CGPoint(x: w * 0.38, y: horizon)); land.closeSubpath()
        ctx.addPath(land); ctx.setFillColor(rgb(mix(s.sky.1, s.ground, 0.7))); ctx.fillPath()
    case .night:
        linear(ctx, rgb(s.sky.0), rgb(s.sky.1), full)
        for _ in 0..<220 {
            let p = CGPoint(x: rand.next() * w, y: h * (0.35 + 0.65 * rand.next())), r = 0.6 + rand.next() * unit * 0.0025
            ctx.setFillColor(rgb(0xFFFFFF, 0.3 + 0.6 * rand.next()))
            ctx.fillEllipse(in: CGRect(x: p.x - r, y: p.y - r, width: r * 2, height: r * 2))
        }
        glow(ctx, sun, unit * 0.32, s.light, core: 0.16, alpha: 0.95)
        hills(ctx, size, s, layers: 3, top: 0.36, rand: &rand)
        // Fireflies in the garden.
        for _ in 0..<40 {
            let p = CGPoint(x: rand.next() * w, y: rand.next() * h * 0.3)
            glow(ctx, p, unit * (0.008 + 0.012 * rand.next()), s.light, core: 0.2, alpha: 0.9)
        }
    case .city:
        linear(ctx, rgb(s.sky.0), rgb(s.sky.1), full)
        glow(ctx, sun, unit * 0.6, s.light, core: 0.02, alpha: 0.5)
        for layer in 0..<2 {
            var x: CGFloat = -10
            while x < w {
                let bw = w * (0.04 + 0.06 * rand.next()), bh = h * (0.2 + 0.4 * rand.next()) * (layer == 0 ? 1.2 : 0.8)
                let r = CGRect(x: x, y: 0, width: bw, height: bh)
                ctx.setFillColor(rgb(mix(s.sky.1, s.ground, layer == 0 ? 0.55 : 1))); ctx.fill(r)
                if layer == 1 {
                    var wy = bh - h * 0.03
                    while wy > h * 0.02 {
                        var wx = x + bw * 0.12
                        while wx < x + bw - bw * 0.15 {
                            if rand.next() > 0.55 {
                                ctx.setFillColor(rgb(s.light, 0.35 + 0.5 * rand.next()))
                                ctx.fill(CGRect(x: wx, y: wy, width: bw * 0.1, height: h * 0.012))
                            }
                            wx += bw * 0.2
                        }
                        wy -= h * 0.03
                    }
                }
                x += bw + w * 0.004
            }
        }
    case .bokeh:
        linear(ctx, rgb(s.sky.0), rgb(s.sky.1), full)
        for _ in 0..<70 {
            let p = CGPoint(x: rand.next() * w, y: rand.next() * h), r = unit * (0.03 + 0.09 * rand.next())
            let c = rand.next() > 0.5 ? s.light : s.ground
            ctx.setFillColor(rgb(c, 0.08 + 0.25 * rand.next()))
            ctx.fillEllipse(in: CGRect(x: p.x - r, y: p.y - r, width: r * 2, height: r * 2))
        }
        glow(ctx, sun, unit * 0.5, s.light, core: 0.05, alpha: 0.5)
    case .abstract:
        linear(ctx, rgb(s.sky.0), rgb(s.sky.1), full)
        for i in 0..<9 {
            let y = h * CGFloat(i) / 9
            ctx.setFillColor(rgb(i % 2 == 0 ? s.ground : s.light, 0.18 + 0.05 * CGFloat(i % 3)))
            ctx.fill(CGRect(x: 0, y: y, width: w * (0.3 + 0.7 * rand.next()), height: h / 18))
        }
        ctx.setFillColor(rgb(s.light, 0.9))
        ctx.fillEllipse(in: CGRect(x: sun.x - unit * 0.16, y: sun.y - unit * 0.16, width: unit * 0.32, height: unit * 0.32))
    case .rings:
        linear(ctx, rgb(s.sky.0), rgb(s.sky.1), full)
        for i in (1...12).reversed() {
            let r = unit * 0.06 * CGFloat(i)
            ctx.setStrokeColor(rgb(i % 3 == 0 ? s.light : s.ground, 0.25 + 0.04 * CGFloat(12 - i)))
            ctx.setLineWidth(unit * 0.012)
            ctx.strokeEllipse(in: CGRect(x: sun.x - r, y: sun.y - r, width: r * 2, height: r * 2))
        }
    }
    // Vignette and grain, so it reads as a photograph rather than a vector drawing.
    let v = CGGradient(colorsSpace: nil, colors: [rgb(0, 0), rgb(0, 0.45)] as CFArray, locations: [0.55, 1])!
    ctx.drawRadialGradient(v, startCenter: CGPoint(x: w / 2, y: h / 2), startRadius: 0,
                           endCenter: CGPoint(x: w / 2, y: h / 2), endRadius: hypot(w, h) / 2, options: [.drawsAfterEndLocation])
    for _ in 0..<Int(w * h / 90) {
        ctx.setFillColor(rgb(rand.next() > 0.5 ? 0xFFFFFF : 0, 0.05))
        ctx.fill(CGRect(x: rand.next() * w, y: rand.next() * h, width: 1.5, height: 1.5))
    }
}

/// A title set on the picture, the way a poster or record sleeve would.
func title(_ ctx: CGContext, _ size: CGSize, _ text: String, _ sub: String?, font: String, at y: CGFloat, scale: CGFloat) {
    let scrim = CGGradient(colorsSpace: nil, colors: [rgb(0, 0.65), rgb(0, 0)] as CFArray, locations: [0, 1])!
    ctx.drawLinearGradient(scrim, start: .zero, end: CGPoint(x: 0, y: size.height * 0.5), options: [])
    let ns = NSGraphicsContext(cgContext: ctx, flipped: false)
    NSGraphicsContext.saveGraphicsState(); NSGraphicsContext.current = ns
    let para = NSMutableParagraphStyle(); para.alignment = .center
    let big = NSFont(name: font, size: size.width * scale) ?? .boldSystemFont(ofSize: size.width * scale)
    let attrs: [NSAttributedString.Key: Any] = [.font: big, .foregroundColor: NSColor.white, .paragraphStyle: para, .kern: size.width * scale * 0.08]
    let str = NSAttributedString(string: text.uppercased(), attributes: attrs)
    let box = CGRect(x: size.width * 0.06, y: size.height * y, width: size.width * 0.88, height: size.width * scale * 2.6)
    str.draw(with: box, options: [.usesLineFragmentOrigin])
    if let sub {
        let small: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: size.width * 0.028, weight: .medium),
                                                    .foregroundColor: NSColor(white: 1, alpha: 0.75), .paragraphStyle: para,
                                                    .kern: size.width * 0.006]
        NSAttributedString(string: sub.uppercased(), attributes: small)
            .draw(with: CGRect(x: 0, y: size.height * y - size.width * 0.07, width: size.width, height: size.width * 0.05),
                  options: [.usesLineFragmentOrigin])
    }
    NSGraphicsContext.restoreGraphicsState()
}

func render(_ name: String, _ size: CGSize, _ draw: (CGContext) -> Void) {
    let ctx = CGContext(data: nil, width: Int(size.width), height: Int(size.height), bitsPerComponent: 8, bytesPerRow: 0,
                        space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
    draw(ctx)
    let url = out.appendingPathComponent(name + ".png")
    let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.png.identifier as CFString, 1, nil)!
    CGImageDestinationAddImage(dest, ctx.makeImage()!, nil)
    CGImageDestinationFinalize(dest)
}

let frame = CGSize(width: 1280, height: 720)
let poster = CGSize(width: 1000, height: 1500)
let square = CGSize(width: 1000, height: 1000)

// Film and episode stills: name -> scene.
let stills: [(String, Scene)] = [
    ("paper-boats", Scene(motif: .sea, sky: (0x9fb8c9, 0xf6d5b8), ground: 0x2f5d6b, light: 0xfff1d6, sun: CGPoint(x: 0.7, y: 0.55), seed: 3)),
    ("long-tide", Scene(motif: .sea, sky: (0x1b2440, 0xe0794e), ground: 0x0d1b2a, light: 0xffc27a, sun: CGPoint(x: 0.35, y: 0.47), seed: 5)),
    ("northbound", Scene(motif: .snow, sky: (0x4a6c8c, 0xd9e4ec), ground: 0x22344a, light: 0xffffff, sun: CGPoint(x: 0.25, y: 0.75), seed: 7)),
    ("city-of-glass", Scene(motif: .city, sky: (0x0b1026, 0x3a2b5c), ground: 0x05060d, light: 0xffd27f, sun: CGPoint(x: 0.5, y: 0.2), seed: 11)),
    ("lantern-summer", Scene(motif: .dusk, sky: (0x2d1e4a, 0xf08a5d), ground: 0x1a1325, light: 0xffd08a, sun: CGPoint(x: 0.6, y: 0.5), seed: 13)),
    ("night-garden-1-1", Scene(motif: .night, sky: (0x050b1f, 0x1f3b5a), ground: 0x061210, light: 0xd8f3a0, sun: CGPoint(x: 0.75, y: 0.78), seed: 17)),
    ("night-garden-1-2", Scene(motif: .night, sky: (0x0a0820, 0x3b2a5e), ground: 0x0b0a14, light: 0xf7d9a8, sun: CGPoint(x: 0.22, y: 0.7), seed: 19)),
    ("night-garden-2-1", Scene(motif: .night, sky: (0x061a1a, 0x2a6b5e), ground: 0x041210, light: 0xf2b5d4, sun: CGPoint(x: 0.55, y: 0.82), seed: 23)),
    ("coastline-1-1", Scene(motif: .sea, sky: (0x6d8fb3, 0xe9eef2), ground: 0x335a74, light: 0xffffff, sun: CGPoint(x: 0.8, y: 0.8), seed: 29)),
    ("coastline-1-2", Scene(motif: .sea, sky: (0x40304f, 0xf2a07b), ground: 0x2a2440, light: 0xffd1a1, sun: CGPoint(x: 0.5, y: 0.46), seed: 31)),
    ("coastline-1-3", Scene(motif: .dusk, sky: (0x6b7f99, 0xcfd6c4), ground: 0x2e3f36, light: 0xfff7e0, sun: CGPoint(x: 0.3, y: 0.7), seed: 37)),
    ("coastline-1-4", Scene(motif: .sea, sky: (0x0b1430, 0x2c4a7a), ground: 0x060c1c, light: 0xdfe8ff, sun: CGPoint(x: 0.62, y: 0.72), seed: 41)),
    ("beach-day", Scene(motif: .sea, sky: (0x4d9de0, 0xcfeaf7), ground: 0x1f7a8c, light: 0xffffff, sun: CGPoint(x: 0.82, y: 0.85), seed: 43)),
    ("birthday", Scene(motif: .bokeh, sky: (0x3d1f2b, 0x8c4a3a), ground: 0xf2a65a, light: 0xffe0a3, sun: CGPoint(x: 0.4, y: 0.45), seed: 47)),
    ("first-snow", Scene(motif: .snow, sky: (0xa9bccf, 0xf1f4f7), ground: 0x5b7088, light: 0xffffff, sun: CGPoint(x: 0.7, y: 0.8), seed: 53)),
]
for (name, scene) in stills { render(name, frame) { paint(scene, frame, $0) } }

// Posters for two films and one show; the rest of the library has only its frames.
let posters: [(String, Scene, String, String?, String)] = [
    ("long-tide-poster", stills[1].1, "The Long Tide", "A film by Ana Reyes", "Didot"),
    ("northbound-poster", stills[2].1, "Northbound", "A film", "Futura-Medium"),
    ("night-garden-poster", stills[5].1, "Night Garden", "A series", "Baskerville"),
]
for (name, scene, text, sub, font) in posters {
    render(name, poster) { ctx in
        paint(scene, poster, ctx)
        title(ctx, poster, text, sub, font: font, at: 0.12, scale: 0.1)
    }
}

// Album covers.
let covers: [(String, Scene, String)] = [
    ("quiet-hours", Scene(motif: .rings, sky: (0x1d3557, 0x83c5be), ground: 0xa8dadc, light: 0xf1faee, sun: CGPoint(x: 0.5, y: 0.5), seed: 61), "Quiet Hours"),
    ("first-light", Scene(motif: .dusk, sky: (0xf4a261, 0xfde2c4), ground: 0xe76f51, light: 0xfffbe8, sun: CGPoint(x: 0.5, y: 0.6), seed: 67), "First Light"),
    ("long-weekend", Scene(motif: .abstract, sky: (0x2a9d8f, 0xe9c46a), ground: 0x264653, light: 0xf4a261, sun: CGPoint(x: 0.7, y: 0.65), seed: 71), "Long Weekend"),
    ("harbour-sessions", Scene(motif: .sea, sky: (0x6d597a, 0xeaac8b), ground: 0x355070, light: 0xffe5d9, sun: CGPoint(x: 0.5, y: 0.5), seed: 73), "Harbour Sessions"),
    ("glass-rooms", Scene(motif: .city, sky: (0x457b9d, 0xa8dadc), ground: 0x1d3557, light: 0xf1faee, sun: CGPoint(x: 0.5, y: 0.6), seed: 79), "Glass Rooms"),
]
for (name, scene, text) in covers {
    render(name, square) { ctx in
        paint(scene, square, ctx)
        title(ctx, square, text, nil, font: "AvenirNext-DemiBold", at: 0.07, scale: 0.065)
    }
}
print("art in \(out.path)")
