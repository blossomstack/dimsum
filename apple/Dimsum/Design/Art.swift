import SwiftUI
import UIKit

/// Decoded pictures, shared by every card, backdrop and cover. Remembers misses too,
/// so a library without art doesn't ask the server again on every scroll.
actor ImageCache {
    static let shared = ImageCache()
    private var images: [URL: UIImage] = [:]
    private var misses: Set<URL> = []
    private var loading: [URL: Task<UIImage?, Never>] = [:]

    func cached(_ url: URL) -> UIImage? { images[url] }

    func load(_ url: URL) async -> UIImage? {
        if let hit = images[url] { return hit }
        if misses.contains(url) || url.scheme == "about" { return nil }
        if let running = loading[url] { return await running.value }
        let task = Task<UIImage?, Never> {
            guard let (data, response) = try? await URLSession.shared.data(from: url),
                  (response as? HTTPURLResponse)?.statusCode == 200 else { return nil }
            return UIImage(data: data)?.preparingForDisplay()
        }
        loading[url] = task
        let image = await task.value
        loading[url] = nil
        if let image { images[url] = image } else { misses.insert(url) }
        return image
    }
}

/// A picture loaded through `ImageCache`, handed to `content` once there (nil while loading
/// or when there is none).
struct RemoteImage<Content: View>: View {
    let url: URL
    @ViewBuilder var content: (_ image: UIImage?, _ done: Bool) -> Content
    @State private var image: UIImage?
    @State private var done = false

    var body: some View {
        content(image, done)
            .task(id: url) {
                if let hit = await ImageCache.shared.cached(url) { image = hit; done = true; return }
                let loaded = await ImageCache.shared.load(url)
                withAnimation(DS.Motion.fade) { image = loaded; done = true }
            }
    }
}

/// Artwork for a card at a fixed aspect. Handles the three cases a self-hosted library has:
/// - a picture of the right shape (a frame in a 16:9 card, a cover in a square one): fill;
/// - a poster in a landscape card: the poster over a blurred, darkened copy of itself;
/// - nothing: a generated title card, so a bare file still gets a designed tile.
struct ArtView: View {
    let url: URL
    var aspect: CGFloat = 16 / 9
    /// For the generated card when there is no picture.
    var title: String
    var subtitle: String? = nil
    var symbol: String? = nil

    var body: some View {
        RemoteImage(url: url) { image, done in
            // The shape comes from the aspect alone; pictures fill it without sizing it.
            Color.clear
                .aspectRatio(aspect, contentMode: .fit)
                .overlay {
                    if let image {
                        let own = image.size.width / max(image.size.height, 1)
                        if aspect > 1.2 && own < 0.9 {
                            // A portrait poster in a landscape frame.
                            Image(uiImage: image).resizable().scaledToFit()
                                .shadow(color: .black.opacity(0.5), radius: 12)
                                .padding(.vertical, 12)
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                                .background {
                                    Image(uiImage: image).resizable().scaledToFill()
                                        .blur(radius: 30, opaque: true)
                                        .overlay(Color.black.opacity(0.35))
                                }
                        } else {
                            Image(uiImage: image).resizable().scaledToFill()
                        }
                    } else if done {
                        TitleCard(title: title, subtitle: subtitle, symbol: symbol, aspect: aspect)
                    } else {
                        TitleCard.palette(for: title).0.opacity(0.35)
                    }
                }
                .clipped()
        }
        .clipShape(RoundedRectangle(cornerRadius: DS.radius, style: .continuous))
    }
}

/// A designed tile for an item with no picture: a quiet two-tone gradient picked from the
/// title, and the title set in type. Same title, same card, everywhere.
struct TitleCard: View {
    let title: String
    var subtitle: String? = nil
    var symbol: String? = nil
    var aspect: CGFloat = 16 / 9

    var body: some View {
        let (a, b) = Self.palette(for: title)
        GeometryReader { geo in
            let w = geo.size.width
            ZStack(alignment: .bottomLeading) {
                LinearGradient(colors: [a, b], startPoint: .topLeading, endPoint: .bottomTrailing)
                RadialGradient(colors: [.white.opacity(0.18), .clear], center: .topTrailing, startRadius: 0, endRadius: w * 0.9)
                if let symbol {
                    Image(systemName: symbol)
                        .font(.system(size: w * 0.32, weight: .light))
                        .foregroundStyle(.white.opacity(0.14))
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
                        .padding(w * 0.06)
                }
                VStack(alignment: .leading, spacing: w * 0.01) {
                    Text(title)
                        .font(.system(size: max(w * (aspect < 1.2 ? 0.11 : 0.085), 11), weight: .bold, design: .serif))
                        .lineLimit(3)
                        .minimumScaleFactor(0.6)
                    if let subtitle {
                        Text(subtitle.uppercased())
                            .font(.system(size: max(w * 0.035, 8), weight: .semibold))
                            .kerning(1)
                            .opacity(0.7)
                    }
                }
                .foregroundStyle(.white)
                .padding(w * 0.07)
            }
        }
    }

    /// Muted, film-like pairs: dusk, teal, plum, olive, slate, rust, ink, rose.
    private static let pairs: [(UInt32, UInt32)] = [
        (0x2d1e4a, 0xb4615a), (0x0f3a46, 0x5f9ea0), (0x3b1f3f, 0x9a5b8c), (0x2f3a1f, 0x8a9a5b),
        (0x1f2a3a, 0x5b7a9a), (0x3a1f14, 0xc0703f), (0x101828, 0x3a4a78), (0x3f1f2a, 0xc47a8a),
    ]

    static func palette(for title: String) -> (Color, Color) {
        let n = title.unicodeScalars.reduce(UInt32(5381)) { ($0 &* 33) ^ $1.value }
        let (a, b) = pairs[Int(n % UInt32(pairs.count))]
        return (Color(hex: a), Color(hex: b))
    }
}

extension Color {
    init(hex: UInt32) {
        self.init(red: Double(hex >> 16 & 0xFF) / 255, green: Double(hex >> 8 & 0xFF) / 255, blue: Double(hex & 0xFF) / 255)
    }
}

/// A full-bleed picture behind a hero or detail page, darkened where text sits:
/// from the leading edge and up from the bottom into the canvas. `blurred` for covers and
/// low-resolution frames, which would look soft at full size anyway.
struct Backdrop: View {
    let url: URL
    var title: String
    var blurred = false

    var body: some View {
        RemoteImage(url: url) { image, _ in
            // Sized by its container; the picture fills it without widening it.
            DS.Color.canvas.overlay {
                if let image {
                    Image(uiImage: image).resizable().scaledToFill()
                        .blur(radius: blurred ? 60 : 0, opaque: true)
                        .saturation(blurred ? 1.3 : 1)
                        .transition(.opacity)
                } else {
                    let (a, b) = TitleCard.palette(for: title)
                    LinearGradient(colors: [a, b], startPoint: .topLeading, endPoint: .bottomTrailing).opacity(0.6)
                }
            }
            .clipped()
            .overlay { Self.scrim(blurred: blurred) }
        }
        .clipped()
    }

    static func scrim(blurred: Bool) -> some View {
        ZStack {
            LinearGradient(stops: [.init(color: .black.opacity(blurred ? 0.55 : 0.75), location: 0),
                                   .init(color: .black.opacity(blurred ? 0.35 : 0.25), location: 0.5),
                                   .init(color: .clear, location: 0.8)],
                           startPoint: .leading, endPoint: .trailing)
            LinearGradient(stops: [.init(color: DS.Color.canvas, location: 0),
                                   .init(color: DS.Color.canvas.opacity(0.6), location: 0.25),
                                   .init(color: .clear, location: 0.6)],
                           startPoint: .bottom, endPoint: .top)
            if blurred { Color.black.opacity(0.25) }
        }
    }
}
