import SwiftUI

#if os(iOS)
enum LiveTVViewMode: String {
    case list
    case grid
}
#endif

/// Live TV guide: Favorites shelf, Source + clean Category filtering, inline channel filter (iOS),
/// compact Channel Guide List (iPhone default) with Grid toggle, focus-sectioned 16:9 grid (tvOS),
/// and paged loading for large playlists.
struct LiveTVView: View {
    @Environment(AppModel.self) private var model
    @State private var selectedSourceId: Int? = nil
    @State private var filter: Filter = .all
    @State private var filterText = ""
    @State private var lastQueryText = ""
    @State private var playing: LivePlayRequest?
    #if os(iOS)
    @AppStorage("liveTVViewMode") private var viewMode: LiveTVViewMode = .list
    #endif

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

        var groupName: String? {
            if case .group(let name) = self { return name }
            return nil
        }
    }

    private struct QueryKey: Equatable {
        let sourceId: Int?
        let filter: Filter
        let query: String
    }

    private var trimmedQuery: String {
        filterText.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private var activeFilter: Filter {
        if case .group(let name) = filter, !model.iptvGroups.contains(where: { $0.name == name }) {
            return .all
        }
        return filter
    }

    private var queryKey: QueryKey {
        QueryKey(sourceId: selectedSourceId, filter: activeFilter, query: trimmedQuery)
    }

    private var selectedSource: IptvFilterSource? {
        guard let selectedSourceId else { return nil }
        return model.iptvFilterSources.first { $0.id == selectedSourceId }
    }

    private var hasAnyChannels: Bool {
        model.iptvTotalAllChannels > 0 || !model.iptvChannels.isEmpty || !model.iptvFavoriteChannels.isEmpty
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

                    if !model.iptvLoaded && !hasAnyChannels {
                        LoadingShelves(rows: 2)
                    } else if let error = model.iptvError, !hasAnyChannels {
                        ErrorState(message: error) { Task { await refreshAll() } }
                    } else if !hasAnyChannels {
                        emptyChannelsState
                    } else {
                        if !model.iptvFavoriteChannels.isEmpty && trimmedQuery.isEmpty {
                            Shelf(title: "Favorites") {
                                ForEach(model.iptvFavoriteChannels) { channel in
                                    channelButton(channel, width: DS.landscape)
                                }
                            }
                        }

                        if model.iptvFilterSources.count > 1 {
                            sourceSelector
                        }

                        filterBar

                        if model.isLoadingIPTVChannels && model.iptvChannels.isEmpty {
                            HStack {
                                Spacer()
                                ProgressView()
                                    .tint(DS.Color.secondary)
                                    .padding(.vertical, 60)
                                Spacer()
                            }
                        } else if model.iptvChannels.isEmpty && !trimmedQuery.isEmpty {
                            ContentUnavailableView.search(text: trimmedQuery)
                                .frame(maxWidth: .infinity, minHeight: 280)
                        } else if model.iptvChannels.isEmpty && activeFilter == .favorites {
                            EmptyState(
                                title: "No favorite channels",
                                message: isTV
                                    ? "Long-press any channel to add it to Favorites for quick access."
                                    : "Tap the heart or long-press any channel to add it to Favorites.",
                                symbol: "heart"
                            )
                        } else if model.iptvChannels.isEmpty {
                            EmptyState(
                                title: "No channels match",
                                message: "Try a different source or category.",
                                symbol: "tv"
                            )
                        } else {
                            SectionHeader(
                                title: sectionTitle,
                                subtitle: channelCountText(model.iptvTotalChannels)
                            )
                            .pageMargins()

                            channelContent

                            if model.hasMoreIPTVChannels {
                                loadMoreFooter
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
            #if os(iOS)
            .searchable(
                text: $filterText,
                placement: .navigationBarDrawer(displayMode: .automatic),
                prompt: "Filter channels"
            )
            .autocorrectionDisabled()
            .toolbar {
                ToolbarItemGroup(placement: .topBarTrailing) {
                    Button {
                        withAnimation(.easeInOut(duration: 0.2)) {
                            viewMode = viewMode == .list ? .grid : .list
                        }
                    } label: {
                        Image(systemName: viewMode == .list ? "square.grid.2x2" : "list.bullet")
                            .font(.callout.weight(.medium))
                            .foregroundStyle(DS.Color.primary)
                    }
                    .accessibilityLabel(viewMode == .list ? "Grid View" : "List View")
                    .accessibilityIdentifier("live-layout-toggle")
                    ProfileAvatarButton(size: 30)
                }
            }
            #endif
            .modifier(LiveVideoLauncher(request: $playing))
            .task {
                if !model.iptvLoaded {
                    await model.loadIPTV()
                } else {
                    await model.loadIPTVFilters(sourceId: selectedSourceId)
                    await model.refreshIPTVFavorites(sourceId: selectedSourceId)
                }
            }
            .task(id: selectedSourceId) {
                await model.loadIPTVFilters(sourceId: selectedSourceId)
                await model.refreshIPTVFavorites(sourceId: selectedSourceId)
                if case .group(let name) = filter, !model.iptvGroups.contains(where: { $0.name == name }) {
                    filter = .all
                }
            }
            .task(id: queryKey) {
                let q = queryKey.query
                let queryChanged = q != lastQueryText
                lastQueryText = q
                if queryChanged && !q.isEmpty {
                    try? await Task.sleep(for: .milliseconds(250))
                    guard !Task.isCancelled else { return }
                }
                await model.loadIPTVChannels(
                    sourceId: queryKey.sourceId,
                    group: queryKey.filter.groupName,
                    query: q,
                    favoritesOnly: queryKey.filter == .favorites
                )
            }
            .task(id: model.hasSyncingIptvSource) {
                while model.hasSyncingIptvSource && !Task.isCancelled {
                    try? await Task.sleep(for: .seconds(2))
                    guard !Task.isCancelled else { break }
                    await model.loadIPTV(includeSources: true)
                }
            }
            #if !os(tvOS)
            .refreshable { await refreshAll() }
            #endif
        }
    }

    private func refreshAll() async {
        await model.loadIPTV(includeSources: model.viewer?.owner == true)
    }

    private var sectionTitle: String {
        if !trimmedQuery.isEmpty {
            return "Results"
        }
        if activeFilter == .all {
            return selectedSource?.name ?? "Channels"
        }
        return activeFilter.title
    }

    @ViewBuilder
    private var channelContent: some View {
        #if os(iOS)
        if viewMode == .list {
            LazyVStack(spacing: 0) {
                ForEach(model.iptvChannels) { channel in
                    ChannelRow(
                        channel: channel,
                        onPlay: { playing = LivePlayRequest(channel: channel) },
                        onToggleFavorite: { model.toggleIptvFavorite(channel) }
                    )
                }
            }
            .pageMargins()
        } else {
            CardGrid(items: model.iptvChannels, width: DS.landscape) { channel in
                channelButton(channel, width: gridWidth)
            }
        }
        #else
        CardGrid(items: model.iptvChannels, width: DS.landscape) { channel in
            channelButton(channel, width: gridWidth)
        }
        #endif
    }

    private var loadMoreFooter: some View {
        HStack {
            Spacer()
            if model.isLoadingMoreIPTV {
                ProgressView().tint(.white)
            } else {
                Button("Load More") {
                    Task { await model.loadMoreChannels() }
                }
                .dsButton(.secondary)
            }
            Spacer()
        }
        .padding(.top, DS.headerGap)
        .onAppear {
            Task { await model.loadMoreChannels() }
        }
    }

    // MARK: Source & Category Filters

    @ViewBuilder
    private var sourceSelector: some View {
        #if os(tvOS)
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 16) {
                Button("All Sources") { selectedSourceId = nil }
                    .buttonStyle(PillButtonStyle(selected: selectedSourceId == nil))
                    .accessibilityIdentifier("live-source:All")
                ForEach(model.iptvFilterSources) { source in
                    Button("\(source.name) (\(source.channelCount.formatted()))") {
                        selectedSourceId = source.id
                    }
                    .buttonStyle(PillButtonStyle(selected: selectedSourceId == source.id))
                    .accessibilityIdentifier("live-source:\(source.name)")
                }
            }
            .pageMargins()
            .padding(.vertical, 4)
        }
        .scrollClipDisabled()
        .wideFocusRow()
        #else
        HStack(spacing: 10) {
            Menu {
                Button {
                    selectedSourceId = nil
                } label: {
                    if selectedSourceId == nil {
                        Label("All Sources (\(model.iptvTotalAllChannels.formatted()))", systemImage: "checkmark")
                    } else {
                        Text("All Sources (\(model.iptvTotalAllChannels.formatted()))")
                    }
                }
                Divider()
                ForEach(model.iptvFilterSources) { source in
                    Button {
                        selectedSourceId = source.id
                    } label: {
                        if selectedSourceId == source.id {
                            Label("\(source.name) (\(source.channelCount.formatted()))", systemImage: "checkmark")
                        } else {
                            Text("\(source.name) (\(source.channelCount.formatted()))")
                        }
                    }
                }
            } label: {
                HStack(spacing: 6) {
                    Image(systemName: "antenna.radiowaves.left.and.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(DS.Color.accent)
                    Text(selectedSource?.name ?? "All Sources")
                        .font(.callout.weight(.semibold))
                        .foregroundStyle(DS.Color.primary)
                        .lineLimit(1)
                    Text("(\((selectedSource?.channelCount ?? model.iptvTotalAllChannels).formatted()))")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(DS.Color.secondary)
                    Image(systemName: "chevron.down")
                        .font(.caption2.weight(.bold))
                        .foregroundStyle(DS.Color.secondary)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 8)
                .background(DS.Color.raised, in: Capsule())
                .overlay(Capsule().strokeBorder(DS.Color.hairline, lineWidth: 1))
            }
            .accessibilityIdentifier("live-source-menu")
            Spacer()
        }
        .pageMargins()
        #endif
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
        "\(count.formatted()) \(count == 1 ? "channel" : "channels")"
    }

    #if os(tvOS)
    private let gridWidth: CGFloat? = DS.landscape
    private let isTV = true
    #else
    private let gridWidth: CGFloat? = nil
    private let isTV = false
    #endif
}

// MARK: Compact iPhone Channel Guide Row

#if os(iOS)
/// Scannable compact Live TV row for iPhone (~8 channels per screen):
/// 64×40 dark-glass logo tile on the left, channel name + live EPG + slim progress bar
/// in the middle, and a subtle live dot + one-tap favorite heart on the right.
struct ChannelRow: View {
    let channel: IptvChannel
    let onPlay: () -> Void
    let onToggleFavorite: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Button(action: onPlay) {
                HStack(spacing: 12) {
                    logoTile
                    VStack(alignment: .leading, spacing: 3) {
                        Text(channel.name)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(DS.Color.primary)
                            .lineLimit(1)

                        if let now = channel.now, !now.title.isEmpty {
                            Text(now.title)
                                .font(.caption)
                                .foregroundStyle(DS.Color.secondary)
                                .lineLimit(1)
                        } else if !channel.group.isEmpty {
                            Text(channel.group)
                                .font(.caption)
                                .foregroundStyle(DS.Color.tertiary)
                                .lineLimit(1)
                        }

                        if let progress = channel.now?.progress() {
                            ProgressBar(value: progress, height: 3)
                                .padding(.top, 2)
                        }
                    }
                    Spacer(minLength: 8)
                    Circle()
                        .fill(Color(red: 1.0, green: 0.27, blue: 0.23))
                        .frame(width: 6, height: 6)
                        .accessibilityHidden(true)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("channel:\(channel.name)")
            .contextMenu {
                Button(action: onPlay) {
                    Label("Watch Live", systemImage: "play.fill")
                }
                Button(action: onToggleFavorite) {
                    Label(
                        channel.favorite ? "Remove from Favorites" : "Add to Favorites",
                        systemImage: channel.favorite ? "heart.slash" : "heart"
                    )
                }
            }

            Button(action: onToggleFavorite) {
                Image(systemName: channel.favorite ? "heart.fill" : "heart")
                    .font(.callout.weight(.medium))
                    .foregroundStyle(channel.favorite ? AnyShapeStyle(.pink) : AnyShapeStyle(DS.Color.tertiary))
                    .frame(width: 34, height: 34)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(channel.favorite ? "Remove \(channel.name) from Favorites" : "Add \(channel.name) to Favorites")
            .accessibilityIdentifier("channel-fav:\(channel.name)")
        }
        .padding(.vertical, 9)
        .overlay(alignment: .bottom) {
            Rectangle()
                .fill(DS.Color.hairline)
                .frame(height: 0.5)
                .padding(.leading, 76)
        }
    }

    private var logoTile: some View {
        ZStack {
            LinearGradient(
                colors: [Color(hex: 0x141824), Color(hex: 0x1D2334)],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
            if let url = channel.logoURL {
                RemoteImage(url: url) { image, done in
                    if let image {
                        Image(uiImage: image)
                            .resizable()
                            .scaledToFit()
                            .clipShape(RoundedRectangle(cornerRadius: 5, style: .continuous))
                            .padding(.horizontal, 6)
                            .padding(.vertical, 5)
                    } else if done {
                        compactMonogram
                    } else {
                        Color.clear
                    }
                }
            } else {
                compactMonogram
            }
        }
        .frame(width: 64, height: 40)
        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .strokeBorder(DS.Color.hairline, lineWidth: 0.75)
        )
    }

    private var compactMonogram: some View {
        let (a, b) = TitleCard.palette(for: channel.name)
        return ZStack {
            LinearGradient(colors: [a.opacity(0.45), b.opacity(0.30)], startPoint: .topLeading, endPoint: .bottomTrailing)
            Text(ChannelCard.monogram(for: channel.name))
                .font(.system(size: 13, weight: .bold, design: .rounded))
                .tracking(0.8)
                .foregroundStyle(.white.opacity(0.92))
                .lineLimit(1)
                .minimumScaleFactor(0.6)
                .padding(.horizontal, 4)
        }
    }
}
#endif

// MARK: 16:9 Live Channel Card

/// 16:9 dark-glass live channel lockup: padded channel logo (with rounded corners for opaque logos)
/// or typographic monogram fallback, LIVE badge, favorite indicator, live EPG progress bar,
/// and current/up-next caption.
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
                        .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                        .padding(.top, logoPadTop)
                        .padding(.bottom, logoPadBottom)
                        .padding(.horizontal, logoPadH)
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
    private let logoPadH: CGFloat = 36
    private let logoPadTop: CGFloat = 48
    private let logoPadBottom: CGFloat = 26
    private let badgeInset: CGFloat = 12
    #else
    private let isTV = false
    private let logoPadH: CGFloat = 18
    private let logoPadTop: CGFloat = 30
    private let logoPadBottom: CGFloat = 18
    private let badgeInset: CGFloat = 8
    #endif
}
