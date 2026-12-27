import SwiftUI

/// Design tokens: one place for spacing, sizes, type, color and motion.
/// tvOS numbers follow the HIG grid (1920×1080 pt, 80 pt side / 60 pt top-bottom safe area,
/// 40 pt gutters, column widths 410/320/260 pt for 4/5/6 columns). See apple/design/DESIGN.md.
enum DS {
    #if os(tvOS)
    /// Side margin: the tvOS safe area.
    static let margin: CGFloat = 80
    static let gutter: CGFloat = 40
    /// Between shelves (title center to the row above is ≥ 100 pt with the header).
    static let shelfGap: CGFloat = 64
    static let headerGap: CGFloat = 20
    static let landscape: CGFloat = 410   // 4 columns
    static let wideLandscape: CGFloat = 560 // 3 columns, Up Next
    static let square: CGFloat = 260      // 6 columns
    static let poster: CGFloat = 260      // 6 columns
    static let circle: CGFloat = 217      // 7 columns
    static let radius: CGFloat = 12
    static let heroHeight: CGFloat = 860
    /// Home fills the screen, with the first shelf's title peeking in.
    static let homeHeroHeight: CGFloat = 1000
    static let detailTop: CGFloat = 300
    #else
    static let margin: CGFloat = 20
    static let gutter: CGFloat = 12
    static let shelfGap: CGFloat = 28
    static let headerGap: CGFloat = 10
    static let landscape: CGFloat = 250
    static let wideLandscape: CGFloat = 300
    static let square: CGFloat = 160
    static let poster: CGFloat = 130
    static let circle: CGFloat = 110
    static let radius: CGFloat = 10
    static let heroHeight: CGFloat = 520
    static let homeHeroHeight: CGFloat = 560
    static let detailTop: CGFloat = 0
    #endif

    enum Color {
        /// The canvas: near-black with a hint of blue, so frames and covers pop.
        static let canvas = SwiftUI.Color(red: 0.035, green: 0.039, blue: 0.055)
        static let raised = SwiftUI.Color.white.opacity(0.08)
        static let hairline = SwiftUI.Color.white.opacity(0.12)
        static let primary = SwiftUI.Color.white
        static let secondary = SwiftUI.Color.white.opacity(0.62)
        static let tertiary = SwiftUI.Color.white.opacity(0.38)
        /// Dimsum orange, for progress and "playing" only.
        static let accent = SwiftUI.Color(red: 1, green: 0.62, blue: 0.2)
    }

    /// Text styles map to the HIG tables, so tvOS 27's text size setting scales them.
    enum Font {
        /// Title treatment on heroes and detail pages, where a logo would go.
        static let display = SwiftUI.Font.system(.largeTitle, design: .default, weight: .bold)
        /// Home's hero title, a size up from `display` (scales with it).
        #if os(tvOS)
        static let heroDisplay = SwiftUI.Font.system(size: 100, weight: .heavy)
        #else
        static let heroDisplay = SwiftUI.Font.system(.largeTitle, design: .default, weight: .heavy)
        #endif
        static let pageTitle = SwiftUI.Font.system(.title, weight: .bold)
        static let shelfTitle = SwiftUI.Font.system(.title3, weight: .semibold)
        static let cardTitle = SwiftUI.Font.system(.callout, weight: .medium)
        static let cardSubtitle = SwiftUI.Font.system(.caption)
        static let meta = SwiftUI.Font.system(.callout, weight: .medium)
        static let eyebrow = SwiftUI.Font.system(.caption, weight: .bold)
        static let body = SwiftUI.Font.body
    }

    enum Motion {
        static let focus = Animation.spring(response: 0.3, dampingFraction: 0.75)
        static let fade = Animation.easeOut(duration: 0.35)
    }

    #if os(tvOS)
    static let focusScale: CGFloat = 1.08
    #else
    static let focusScale: CGFloat = 1
    #endif
}

extension View {
    /// tvOS product pages are full screen, like Apple TV's: no tab bar over the backdrop.
    @ViewBuilder func hidesTabBarOnTV() -> some View {
        #if os(tvOS)
        modifier(HidesTVNavBar())
        #else
        self
        #endif
    }

    /// Reserves space at the bottom of iOS scroll views when the floating mini-player is visible.
    @ViewBuilder func miniPlayerClearance() -> some View {
        #if os(iOS)
        modifier(MiniPlayerClearance())
        #else
        self
        #endif
    }

    /// A row of pills or buttons that the remote reaches from anywhere below it.
    func wideFocusRow() -> some View {
        frame(maxWidth: .infinity, alignment: .leading).tvFocusSection()
    }

    /// The scope a hero's default focus applies in (tvOS).
    @ViewBuilder func tvFocusScope(_ ns: Namespace.ID) -> some View {
        #if os(tvOS)
        focusScope(ns)
        #else
        self
        #endif
    }

    /// Marks a hero's main button as the scope's default focus (tvOS).
    @ViewBuilder func heroDefaultFocus(in ns: Namespace.ID) -> some View {
        #if os(tvOS)
        prefersDefaultFocus(true, in: ns)
        #else
        self
        #endif
    }

    /// The page canvas, always dark: frames and covers carry the color.
    func canvas() -> some View {
        background(DS.Color.canvas.ignoresSafeArea())
    }

    /// Keeps a tvOS page's content on the safe-area grid while letting rows scroll edge to edge.
    func pageMargins() -> some View {
        padding(.horizontal, DS.margin)
    }

    /// Makes a container one target for swipes on tvOS (a row of buttons beside a grid).
    @ViewBuilder func tvFocusSection() -> some View {
        #if os(tvOS)
        focusSection()
        #else
        self
        #endif
    }
}

#if os(tvOS)
private struct HidesTVNavBar: ViewModifier {
    @Environment(AppModel.self) private var model

    func body(content: Content) -> some View {
        content
            .onAppear { model.tvNavHiddenCount += 1 }
            .onDisappear { model.tvNavHiddenCount = max(0, model.tvNavHiddenCount - 1) }
    }
}
#else
private struct MiniPlayerClearance: ViewModifier {
    @Environment(AppModel.self) private var model

    func body(content: Content) -> some View {
        content.safeAreaPadding(.bottom, model.audio.current != nil ? 76 : 0)
    }
}
#endif
