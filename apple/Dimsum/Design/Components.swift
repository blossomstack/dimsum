import SwiftUI

// MARK: Lockups

extension View {
    /// A card's button: on tvOS the system lockup (borderless), where the artwork lifts with a
    /// specular highlight and the caption stays readable; on iOS a plain press.
    @ViewBuilder func lockupButton() -> some View {
        #if os(tvOS)
        buttonStyle(.borderless)
        #else
        buttonStyle(.plain)
        #endif
    }

    /// The part of a lockup that lifts and shines on focus: the artwork, not its caption.
    @ViewBuilder func lockupArt() -> some View {
        #if os(tvOS)
        hoverEffect(.highlight)
        #else
        self
        #endif
    }
}

/// Title, then one or two quiet lines, under a lockup's artwork.
struct Caption: View {
    var eyebrow: String? = nil
    let title: String
    var subtitle: String? = nil
    var alignment: HorizontalAlignment = .leading
    var accentTitle = false

    var body: some View {
        VStack(alignment: alignment, spacing: 2) {
            if let eyebrow {
                Text(eyebrow.uppercased()).font(DS.Font.eyebrow).kerning(0.5).foregroundStyle(DS.Color.tertiary)
            }
            Text(title).font(DS.Font.cardTitle).foregroundStyle(accentTitle ? DS.Color.accent : DS.Color.primary).lineLimit(1)
            if let subtitle {
                Text(subtitle).font(DS.Font.cardSubtitle).foregroundStyle(DS.Color.secondary).lineLimit(1)
            }
        }
        .multilineTextAlignment(alignment == .center ? .center : .leading)
    }
}

/// 16:9 lockup: frames, episodes, Up Next. The workhorse of a library without posters.
struct LandscapeCard: View {
    let url: URL
    var eyebrow: String? = nil
    let title: String
    var subtitle: String? = nil
    var progress: Double? = nil
    var watched = false
    /// nil fills a grid column.
    var width: CGFloat? = DS.landscape
    /// What the generated card says when there is no picture (defaults to the title).
    var artTitle: String? = nil
    var symbol: String? = "film"

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ArtView(url: url, aspect: 16 / 9, title: artTitle ?? title, symbol: symbol)
                .overlay(alignment: .bottom) {
                    if let progress { ProgressBar(value: progress).padding(.horizontal, 14).padding(.bottom, 12) }
                }
                .overlay(alignment: .topTrailing) { if watched { WatchedMark().padding(10) } }
                .lockupArt()
            Caption(eyebrow: eyebrow, title: title, subtitle: subtitle)
        }
        .frame(width: width)
        .accessibilityElement(children: .combine)
    }
}

/// 2:3 lockup for real posters (when a folder has them, or once metadata arrives).
struct PosterCard: View {
    let url: URL
    let title: String
    var subtitle: String? = nil
    var width: CGFloat = DS.poster

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ArtView(url: url, aspect: 2 / 3, title: title, subtitle: subtitle).lockupArt()
            Caption(title: title, subtitle: subtitle)
        }
        .frame(width: width)
        .accessibilityElement(children: .combine)
    }
}

/// Equalizer/waveform when playing, paused icon when paused, tinted in Dimsum accent.
struct TrackPlayingIndicator: View {
    let isPlaying: Bool

    var body: some View {
        if isPlaying {
            Image(systemName: "waveform")
                .foregroundStyle(DS.Color.accent)
                .symbolEffect(.variableColor.iterative, isActive: true)
                .accessibilityLabel("Playing")
        } else {
            Image(systemName: "pause.fill")
                .foregroundStyle(DS.Color.accent.opacity(0.75))
                .accessibilityLabel("Paused")
        }
    }
}

/// 1:1 lockup: albums and songs.
struct SquareCard: View {
    let url: URL
    let title: String
    var subtitle: String? = nil
    var width: CGFloat? = DS.square
    /// nil = not active, true = playing, false = paused.
    var playing: Bool? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            ArtView(url: url, aspect: 1, title: title, subtitle: subtitle, symbol: "music.note")
                .overlay(alignment: .bottomTrailing) {
                    if let playing {
                        TrackPlayingIndicator(isPlaying: playing)
                            .font(.system(.callout, weight: .semibold))
                            .padding(8)
                            .background(.black.opacity(0.72), in: Circle())
                            .padding(10)
                    }
                }
                .lockupArt()
            Caption(title: title, subtitle: subtitle, accentTitle: playing != nil)
        }
        .frame(width: width)
        .accessibilityElement(children: .combine)
        .accessibilityValue(playing.map { $0 ? "Playing" : "Paused" } ?? "")
    }
}

/// Round lockup: artists, using one of their covers.
struct CircleCard: View {
    let url: URL
    let title: String
    var subtitle: String? = nil

    var body: some View {
        VStack(spacing: 14) {
            ArtView(url: url, aspect: 1, title: title, symbol: "music.mic")
                .clipShape(Circle())
                .lockupArt()
                .clipShape(Circle())
            Caption(title: title, subtitle: subtitle, alignment: .center)
        }
        .frame(width: DS.circle)
        .accessibilityElement(children: .combine)
    }
}

/// A real poster, shown beside a detail page's title only when the folder has one (portrait art).
struct PosterInset: View {
    let url: URL

    var body: some View {
        RemoteImage(url: url) { image, _ in
            if let image, image.size.width / max(image.size.height, 1) < 0.9 {
                Image(uiImage: image).resizable().scaledToFit()
                    .frame(width: DS.poster)
                    .clipShape(RoundedRectangle(cornerRadius: DS.radius, style: .continuous))
                    .shadow(color: .black.opacity(0.5), radius: 30, y: 16)
                    .transition(.opacity)
            }
        }
        .accessibilityHidden(true)
    }
}

// MARK: Small parts

struct ProgressBar: View {
    let value: Double
    #if os(tvOS)
    var height: CGFloat = 6
    #else
    var height: CGFloat = 4
    #endif

    var body: some View {
        GeometryReader { geo in
            ZStack(alignment: .leading) {
                Capsule().fill(.white.opacity(0.3))
                Capsule().fill(DS.Color.accent).frame(width: max(geo.size.width * min(max(value, 0), 1), height))
            }
        }
        .frame(height: height)
        .shadow(color: .black.opacity(0.4), radius: 4)
    }
}

struct WatchedMark: View {
    var body: some View {
        Image(systemName: "checkmark")
            .font(.system(.caption, weight: .heavy))
            .foregroundStyle(.black)
            .padding(8)
            .background(.white, in: Circle())
            .shadow(color: .black.opacity(0.35), radius: 6)
            .accessibilityLabel("Watched")
    }
}

/// "HD", "CC", "5.1", "Hi-Res": outlined, small caps, quiet.
struct Badge: View {
    let text: String
    var symbol: String? = nil

    init(_ text: String, symbol: String? = nil) {
        self.text = text
        self.symbol = symbol
    }

    var body: some View {
        HStack(spacing: 4) {
            if let symbol { Image(systemName: symbol) }
            Text(text)
        }
        .font(.system(.caption2, weight: .bold))
        .foregroundStyle(DS.Color.secondary)
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .overlay(RoundedRectangle(cornerRadius: 5, style: .continuous).strokeBorder(DS.Color.secondary, lineWidth: 1.5))
    }
}

/// "2021 · 4 min · HD · CC": facts separated by dots, badges at the end.
struct MetaLine: View {
    let parts: [String]
    var badges: [String] = []

    var body: some View {
        HStack(spacing: 14) {
            if !parts.isEmpty {
                Text(parts.joined(separator: "  ·  ")).font(DS.Font.meta).foregroundStyle(DS.Color.secondary)
            }
            ForEach(badges, id: \.self) { Badge($0) }
        }
    }
}

/// A section header over a shelf or grid.
struct SectionHeader: View {
    let title: String
    var subtitle: String? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(DS.Font.shelfTitle).foregroundStyle(DS.Color.primary)
            if let subtitle { Text(subtitle).font(DS.Font.cardSubtitle).foregroundStyle(DS.Color.tertiary) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityAddTraits(.isHeader)
    }
}

// MARK: Shelves and grids

/// A titled horizontal row of lockups that scrolls edge to edge, aligned to the safe area,
/// with neighbors peeking in from the right.
struct Shelf<Content: View>: View {
    let title: String
    var subtitle: String? = nil
    @ViewBuilder var content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: DS.headerGap) {
            SectionHeader(title: title, subtitle: subtitle).pageMargins()
            ScrollView(.horizontal, showsIndicators: false) {
                LazyHStack(alignment: .top, spacing: DS.gutter) { content }
                    .pageMargins()
            }
            .scrollClipDisabled()
        }
        .tvFocusSection()
    }
}

/// A grid on the HIG's fixed columns on tvOS; adaptive on iPhone.
/// On tvOS, renders explicit rows with `.tvFocusSection()` instead of `LazyVGrid`, because
/// `LazyVGrid` inside a `ScrollView` evicts off-screen rows from UIFocusSystem (breaking Up/Down
/// scrolling) and drops focus when moving down into a shorter final row.
struct CardGrid<Item: Identifiable, Content: View>: View {
    let items: [Item]
    let width: CGFloat
    @ViewBuilder var content: (Item) -> Content

    var body: some View {
        #if os(tvOS)
        let rows = chunked(items, size: tvColumnCount)
        VStack(alignment: .leading, spacing: rowSpacing) {
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                HStack(alignment: .top, spacing: DS.gutter) {
                    ForEach(row) { item in
                        content(item)
                            .frame(width: width, alignment: .topLeading)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .tvFocusSection()
            }
        }
        .pageMargins()
        .padding(.top, DS.headerGap)
        #else
        LazyVGrid(columns: iosColumns, alignment: .leading, spacing: rowSpacing) {
            ForEach(items) { item in
                content(item)
            }
        }
        .pageMargins()
        .padding(.top, DS.headerGap)
        #endif
    }

    #if os(tvOS)
    private var tvColumnCount: Int {
        max(Int((1760 + DS.gutter) / (width + DS.gutter)), 1)
    }

    private func chunked(_ list: [Item], size: Int) -> [[Item]] {
        stride(from: 0, to: list.count, by: size).map {
            Array(list[$0..<min($0 + size, list.count)])
        }
    }
    #else
    private var iosColumns: [GridItem] {
        // Two frames or three covers across a phone.
        let count = width >= DS.landscape ? 2 : 3
        return Array(repeating: GridItem(.flexible(), spacing: DS.gutter, alignment: .top), count: count)
    }
    #endif

    private var rowSpacing: CGFloat {
        #if os(tvOS)
        56
        #else
        20
        #endif
    }
}

// MARK: Buttons

enum DSButtonKind { case primary, secondary, icon }

extension View {
    /// Primary (Play), secondary (From Start) and round icon buttons. tvOS keeps the system
    /// platter, which lifts and turns white on focus; labels stay white, never tinted.
    func dsButton(_ kind: DSButtonKind) -> some View {
        buttonStyle(DSButtonStyle(kind: kind))
    }
}

/// tvOS: a glassy platter that lifts and turns white with dark text when focused (Apple TV's
/// Play button). iPhone: white primary, translucent secondary.
struct DSButtonStyle: ButtonStyle {
    let kind: DSButtonKind

    func makeBody(configuration: Configuration) -> some View {
        Face(configuration: configuration, kind: kind)
    }

    private struct Face: View {
        let configuration: ButtonStyleConfiguration
        let kind: DSButtonKind
        @Environment(\.isFocused) private var focused
        @Environment(\.isEnabled) private var enabled

        var body: some View {
            #if os(tvOS)
            let lit = focused
            #else
            let lit = kind == .primary
            #endif
            configuration.label
                .font(font)
                .labelStyle(.titleAndIcon)
                .padding(.horizontal, kind == .icon ? 0 : padH)
                .frame(minWidth: kind == .icon ? height : nil, minHeight: height)
                .foregroundStyle(lit ? Color.black : Color.white)
                .background {
                    if kind == .icon {
                        Circle().fill(lit ? Color.white : Color.white.opacity(0.16))
                    } else {
                        RoundedRectangle(cornerRadius: radius, style: .continuous)
                            .fill(lit ? Color.white : Color.white.opacity(0.16))
                    }
                }
                .environment(\.colorScheme, .dark)
                .scaleEffect(focused ? DS.focusScale : (configuration.isPressed ? 0.96 : 1))
                .shadow(color: .black.opacity(focused ? 0.45 : 0), radius: 20, y: 12)
                .opacity(enabled ? 1 : 0.5)
                .animation(DS.Motion.focus, value: focused)
        }

        #if os(tvOS)
        private let font = Font.system(.callout, weight: .semibold)
        private let height: CGFloat = 76
        private let padH: CGFloat = 36
        private let radius: CGFloat = 14
        #else
        private let font = Font.system(.subheadline, weight: .semibold)
        private let height: CGFloat = 44
        private let padH: CGFloat = 18
        private let radius: CGFloat = 12
        #endif
    }
}

/// List rows on TV (tracks, settings): flat until focused, then a lifted light platter.
struct RowButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        Row(configuration: configuration)
    }

    private struct Row: View {
        let configuration: ButtonStyleConfiguration
        @Environment(\.isFocused) private var focused

        var body: some View {
            configuration.label
                .padding(.horizontal, rowPadding)
                .padding(.vertical, rowPadding * 0.55)
                .foregroundStyle(focused ? Color.black : Color.white)
                .environment(\.colorScheme, focused ? .light : .dark)
                .background {
                    RoundedRectangle(cornerRadius: DS.radius, style: .continuous)
                        .fill(focused ? Color.white : Color.clear)
                        .shadow(color: .black.opacity(focused ? 0.35 : 0), radius: 16, y: 8)
                }
                .scaleEffect(focused ? 1.02 : (configuration.isPressed ? 0.98 : 1))
                .animation(DS.Motion.focus, value: focused)
                .contentShape(Rectangle())
        }
    }
}

#if os(tvOS)
private let rowPadding: CGFloat = 24
#else
private let rowPadding: CGFloat = 12
#endif

// MARK: States

/// Nothing here: a symbol, a line and what to do about it.
struct EmptyState: View {
    let title: String
    var message: String? = nil
    var symbol = "film.stack"

    var body: some View {
        ContentUnavailableView {
            Label(title, systemImage: symbol)
        } description: {
            if let message { Text(message) }
        }
        .foregroundStyle(DS.Color.secondary)
        .frame(maxWidth: .infinity, minHeight: 400)
    }
}

/// Couldn't load: the reason and Try Again.
struct ErrorState: View {
    let message: String
    let retry: () -> Void

    var body: some View {
        ContentUnavailableView {
            Label("Can't reach your library", systemImage: "wifi.exclamationmark")
        } description: {
            Text(message)
        } actions: {
            Button("Try Again", action: retry).dsButton(.primary)
        }
        .frame(maxWidth: .infinity, minHeight: 400)
    }
}

/// Loading: ghost shelves in the shape of what's coming, rather than a spinner.
struct LoadingShelves: View {
    var rows = 2
    @State private var pulse = false

    var body: some View {
        VStack(alignment: .leading, spacing: DS.shelfGap) {
            ForEach(0..<rows, id: \.self) { _ in
                VStack(alignment: .leading, spacing: DS.headerGap) {
                    RoundedRectangle(cornerRadius: 6).fill(DS.Color.raised).frame(width: 240, height: 28)
                    HStack(spacing: DS.gutter) {
                        ForEach(0..<5, id: \.self) { _ in
                            RoundedRectangle(cornerRadius: DS.radius).fill(DS.Color.raised)
                                .frame(width: DS.landscape, height: DS.landscape * 9 / 16)
                        }
                    }
                }
            }
        }
        .pageMargins()
        .opacity(pulse ? 0.5 : 1)
        .animation(.easeInOut(duration: 0.9).repeatForever(), value: pulse)
        .onAppear { pulse = true }
        .accessibilityLabel("Loading")
    }
}
