import SwiftUI

/// The top of Home and of every detail page: a full-bleed backdrop with the title set in
/// large type where a logo would go, a line of facts, and the actions.
/// With no logos and no synopses, type and the frame itself carry the page.
struct HeroHeader<Actions: View>: View {
    /// Home's hero: taller, with a bigger title.
    var prominent = false
    let backdrop: URL
    var blurred = false
    var eyebrow: String? = nil
    let title: String
    var meta: [String] = []
    var badges: [String] = []
    var progress: (value: Double, label: String)? = nil
    var height: CGFloat = DS.heroHeight
    var focusScope: Namespace.ID? = nil
    @ViewBuilder var actions: Actions

    var body: some View {
        ZStack(alignment: .bottomLeading) {
            Backdrop(url: backdrop, title: title, blurred: blurred)
                .frame(height: prominent ? DS.homeHeroHeight : height)
                .frame(maxWidth: .infinity)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: spacing) {
                if let eyebrow {
                    Text(eyebrow.uppercased())
                        .font(DS.Font.eyebrow).kerning(1.2)
                        .foregroundStyle(DS.Color.accent)
                }
                Text(title)
                    .font(prominent ? DS.Font.heroDisplay : DS.Font.display)
                    .foregroundStyle(.white)
                    .lineLimit(2)
                    .minimumScaleFactor(0.7)
                    .shadow(color: .black.opacity(0.4), radius: 12, y: 4)
                if !meta.isEmpty || !badges.isEmpty { MetaLine(parts: meta, badges: badges) }
                if let progress {
                    HStack(spacing: 14) {
                        ProgressBar(value: progress.value).frame(width: progressWidth)
                        Text(progress.label).font(DS.Font.cardSubtitle).foregroundStyle(DS.Color.secondary)
                    }
                }
                HStack(spacing: buttonSpacing) { actions }
                    .padding(.top, spacing)
                    .tvFocusSection()
                    .modifier(OptionalFocusScope(ns: focusScope))
            }
            .frame(maxWidth: textWidth, alignment: .leading)
            .pageMargins()
            .padding(.bottom, bottomPadding)
        }
    }

    #if os(tvOS)
    private let spacing: CGFloat = 14
    private let buttonSpacing: CGFloat = 24
    private let textWidth: CGFloat = 1200
    private let progressWidth: CGFloat = 260
    private let bottomPadding: CGFloat = 40
    #else
    private let spacing: CGFloat = 8
    private let buttonSpacing: CGFloat = 10
    private let textWidth: CGFloat = .infinity
    private let progressWidth: CGFloat = 120
    private let bottomPadding: CGFloat = 16
    #endif
}

private struct OptionalFocusScope: ViewModifier {
    let ns: Namespace.ID?

    @ViewBuilder func body(content: Content) -> some View {
        #if os(tvOS)
        if let ns { content.focusScope(ns) } else { content }
        #else
        content
        #endif
    }
}
