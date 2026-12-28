import SwiftUI

/// Live TV guide: Favorites shelf for couch zapping, horizontal group filter pills,
/// and a focus-sectioned 16:9 channel grid with live EPG progress.
struct LiveTVView: View {
    @Environment(AppModel.self) private var model
    @State private var filter: Filter = .all
    @State private var playing: LivePlayRequest?

    enum Filter: Hashable {
        case all
        case favorites
        case group(String)

        var title: String {
            switch self {
            case .all: "All"
            case .favorites: "Favorites"
            case .group(let name): name
            }
        }
    }

    private var favoriteChannels: [IptvChannel] {
        model.iptvChannels.filter(\.favorite)
    }

    private var activeFilter: Filter {
        if case .group(let name) = filter, !model.iptvGroups.contains(where: { $0.name == name }) {
            return .all
        }
        return filter
    }

    private var filteredChannels: [IptvChannel] {
        switch activeFilter {
        case .all:
            model.iptvChannels
        case .favorites:
            favoriteChannels
        case .group(let name):
            model.iptvChannels.filter { $0.group == name }
        }
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: DS.shelfGap * 0.6) {
                    TVPageTitle(title: "Live TV")

                    if model.hasSyncingIptvSource {
                        syncingBanner
                            .pageMargins()
                    }

                    if !model.iptvLoaded && model.iptvChannels.isEmpty {
                        LoadingShelves(rows: 2)
                    } else if let error = model.iptvError, model.iptvChannels.isEmpty {
                        ErrorState(message: error) { Task { await model.loadIPTV() } }
                    } else if model.iptvChannels.isEmpty {
                        emptyChannelsState
                    } else {
                        if !favoriteChannels.isEmpty {
                            Shelf(title: "Favorites") {
                                ForEach(favoriteChannels) { channel in
                                    channelButton(channel, width: DS.landscape)
                                }
                            }
                        }

                        filterBar

                        let channels = filteredChannels
                        if channels.isEmpty && activeFilter == .favorites {
                            EmptyState(
                                title: "No favorite channels",
                                message: "Long-press any channel to add it to Favorites for quick access.",
                                symbol: "heart"
                            )
                        } else {
                            SectionHeader(
                                title: activeFilter == .all ? "Channels" : activeFilter.title,
                                subtitle: channelCountText(channels.count)
                            )
                            .pageMargins()

                            CardGrid(items: channels, width: DS.landscape) { channel in
                                channelButton(channel, width: gridWidth)
                            }
                        }
                    }
                }
                .padding(.vertical, DS.headerGap)
                .padding(.bottom, DS.shelfGap)
            }
            .canvas()
            .miniPlayerClearance()
            .pageTitle("Live TV")
            .profileToolbarButton()
            .modifier(LiveVideoLauncher(request: $playing))
            .task { await model.loadIPTV() }
            .task(id: model.hasSyncingIptvSource) {
                while model.hasSyncingIptvSource && !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(2))
                    guard !Task.isCancelled else { break }
                    await model.loadIPTV(includeSources: true)
                }
            }
            #if !os(tvOS)
            .refreshable { await model.loadIPTV() }
            #endif
        }
    }

    private var syncingBanner: some View {
        HStack(spacing: 12) {
            ProgressView()
                .controlSize(.small)
                .tint(DS.Color.accent)
            Text("Updating channels…")
                .font(DS.Font.meta)
                .foregroundStyle(DS.Color.secondary)
            Spacer()
        }
        .padding(.horizontal, isTV ? 24 : 14)
        .padding(.vertical, isTV ? 16 : 12)
        .background(DS.Color.raised, in: RoundedRectangle(cornerRadius: DS.radius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: DS.radius, style: .continuous)
                .strokeBorder(DS.Color.hairline, lineWidth: 1)
        )
    }

    private var emptyChannelsState: some View {
        VStack(spacing: 24) {
            EmptyState(
                title: model.hasSyncingIptvSource ? "Loading channels…" : "No live channels yet",
                message: model.hasSyncingIptvSource
                    ? "Your IPTV playlist is syncing and channels will appear shortly."
                    : (model.viewer?.owner == true
                        ? "Add or refresh an IPTV playlist in IPTV Sources to start watching Live TV."
                        : "Ask the server owner to add an IPTV source."),
                symbol: "tv"
            )
            if model.viewer?.owner == true {
                NavigationLink { IPTVSourcesView() } label: {
                    Label("Manage Sources", systemImage: "antenna.radiowaves.left.and.right")
                }
                .dsButton(.primary)
            }
        }
        .frame(maxWidth: .infinity)
    }

    private var filterBar: some View {
        let pills: [Filter] = [.all, .favorites] + model.iptvGroups.map { .group($0.name) }
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: isTV ? 16 : 10) {
                ForEach(pills, id: \.self) { pill in
                    Button(pill.title) { filter = pill }
                        .buttonStyle(PillButtonStyle(selected: activeFilter == pill))
                        .accessibilityIdentifier("live-filter:\(pill.title)")
                }
            }
            .pageMargins()
            .padding(.vertical, 4)
        }
        .scrollClipDisabled()
        .wideFocusRow()
    }

    private func channelButton(_ channel: IptvChannel, width: CGFloat?) -> some View {
        Button {
            playing = LivePlayRequest(channel: channel)
        } label: {
            ChannelCard(channel: channel, width: width)
        }
        .lockupButton()
        .accessibilityIdentifier("channel:\(channel.name)")
        .contextMenu {
            Button {
                playing = LivePlayRequest(channel: channel)
            } label: {
                Label("Watch Live", systemImage: "play.fill")
            }
            Button {
                model.toggleIptvFavorite(channel)
            } label: {
                Label(
                    channel.favorite ? "Remove from Favorites" : "Add to Favorites",
                    systemImage: channel.favorite ? "heart.slash" : "heart"
                )
            }
        }
    }

    private func channelCountText(_ count: Int) -> String {
        "\(count) \(count == 1 ? "channel" : "channels")"
    }

    #if os(tvOS)
    private let gridWidth: CGFloat? = DS.landscape
    private let isTV = true
    #else
    private let gridWidth: CGFloat? = nil
    private let isTV = false
    #endif
}

// MARK: 16:9 Live Channel Card

/// 16:9 dark-glass live channel lockup: padded channel logo (or typographic monogram fallback),
/// LIVE badge, favorite indicator, live EPG progress bar, and current/up-next caption.
struct ChannelCard: View {
    let channel: IptvChannel
    /// nil fills a grid column on iPhone.
    var width: CGFloat? = DS.landscape

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            tile
                .lockupArt()

            VStack(alignment: .leading, spacing: 2) {
                Text(channel.name)
                    .font(DS.Font.cardTitle)
                    .foregroundStyle(DS.Color.primary)
                    .lineLimit(1)

                if let now = channel.now, !now.title.isEmpty {
                    Text(now.title)
                        .font(DS.Font.cardSubtitle)
                        .foregroundStyle(DS.Color.secondary)
                        .lineLimit(1)
                } else if !channel.group.isEmpty {
                    Text(channel.group)
                        .font(DS.Font.cardSubtitle)
                        .foregroundStyle(DS.Color.tertiary)
                        .lineLimit(1)
                }

                if let next = channel.next, !next.title.isEmpty {
                    Text("Up next: \(next.title)")
                        .font(DS.Font.cardSubtitle)
                        .foregroundStyle(DS.Color.tertiary)
                        .lineLimit(1)
                }
            }
        }
        .frame(width: width, alignment: .topLeading)
        .accessibilityElement(children: .combine)
    }

    private var tile: some View {
        Color.clear
            .aspectRatio(16 / 9, contentMode: .fit)
            .overlay {
                ZStack {
                    darkGlassBackground
                    logoContent
                }
            }
            .overlay(
                RoundedRectangle(cornerRadius: DS.radius, style: .continuous)
                    .strokeBorder(DS.Color.hairline, lineWidth: 1)
            )
            .overlay(alignment: .topLeading) {
                liveBadge
                    .padding(badgeInset)
            }
            .overlay(alignment: .topTrailing) {
                if channel.favorite {
                    favoriteBadge
                        .padding(badgeInset)
                }
            }
            .overlay(alignment: .bottom) {
                if let progress = channel.now?.progress() {
                    ProgressBar(value: progress)
                        .padding(.horizontal, 12)
                        .padding(.bottom, 10)
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: DS.radius, style: .continuous))
    }

    private var darkGlassBackground: some View {
        ZStack {
            LinearGradient(
                colors: [Color(hex: 0x141824), Color(hex: 0x1D2334)],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
            RadialGradient(
                colors: [.white.opacity(0.09), .clear],
                center: .topTrailing,
                startRadius: 0,
                endRadius: isTV ? 320 : 180
            )
        }
    }

    @ViewBuilder
    private var logoContent: some View {
        if let url = channel.logoURL {
            RemoteImage(url: url) { image, done in
                if let image {
                    Image(uiImage: image)
                        .resizable()
                        .scaledToFit()
                        .padding(.horizontal, logoPadH)
                        .padding(.vertical, logoPadV)
                        .shadow(color: .black.opacity(0.45), radius: 8, y: 2)
                } else if done {
                    monogramFallback
                } else {
                    Color.clear
                }
            }
        } else {
            monogramFallback
        }
    }

    private var monogramFallback: some View {
        let (a, b) = TitleCard.palette(for: channel.name)
        return GeometryReader { geo in
            let h = geo.size.height
            ZStack {
                LinearGradient(colors: [a.opacity(0.42), b.opacity(0.28)], startPoint: .topLeading, endPoint: .bottomTrailing)
                Image(systemName: "tv")
                    .font(.system(size: h * 0.44, weight: .ultraLight))
                    .foregroundStyle(.white.opacity(0.08))
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
                    .padding(h * 0.08)
                Text(Self.monogram(for: channel.name))
                    .font(.system(size: max(h * 0.28, 16), weight: .bold, design: .rounded))
                    .tracking(1.2)
                    .foregroundStyle(.white.opacity(0.92))
                    .lineLimit(1)
                    .minimumScaleFactor(0.6)
                    .padding(.horizontal, 16)
            }
        }
    }

    private var liveBadge: some View {
        HStack(spacing: isTV ? 6 : 4) {
            Circle()
                .fill(Color(red: 1.0, green: 0.27, blue: 0.23))
                .frame(width: isTV ? 8 : 6, height: isTV ? 8 : 6)
            Text("LIVE")
                .font(.system(isTV ? .caption2 : .caption2, weight: .bold))
                .kerning(0.8)
                .foregroundStyle(.white)
        }
        .padding(.horizontal, isTV ? 10 : 7)
        .padding(.vertical, isTV ? 5 : 3)
        .background(.black.opacity(0.62), in: Capsule())
        .overlay(Capsule().strokeBorder(.white.opacity(0.14), lineWidth: 0.75))
    }

    private var favoriteBadge: some View {
        Image(systemName: "heart.fill")
            .font(.system(isTV ? .caption : .caption2, weight: .bold))
            .foregroundStyle(.pink)
            .padding(isTV ? 8 : 6)
            .background(.black.opacity(0.62), in: Circle())
            .overlay(Circle().strokeBorder(.white.opacity(0.14), lineWidth: 0.75))
            .accessibilityLabel("Favorite")
    }

    static func monogram(for name: String) -> String {
        let words = name
            .components(separatedBy: CharacterSet.alphanumerics.inverted)
            .filter { !$0.isEmpty }
        guard !words.isEmpty else { return "TV" }
        if words.count == 1 {
            return String(words[0].prefix(3)).uppercased()
        }
        return words.prefix(3).compactMap(\.first).map(String.init).joined().uppercased()
    }

    #if os(tvOS)
    private let isTV = true
    private let logoPadH: CGFloat = 40
    private let logoPadV: CGFloat = 28
    private let badgeInset: CGFloat = 12
    #else
    private let isTV = false
    private let logoPadH: CGFloat = 20
    private let logoPadV: CGFloat = 16
    private let badgeInset: CGFloat = 8
    #endif
}
